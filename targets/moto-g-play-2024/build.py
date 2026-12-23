"""Build a bootable VioletOS AArch64 boot.img (Android boot v4) for Moto G Play 2024 (fogona).

    python3 targets/moto-g-play-2024/build.py [--out DIR] [--timeout-sec N]

By default this builds the daily image: Wi-Fi, the audio DSP (speakers,
headphones and the microphone) and the RETUS speaker presets, all read from the
shared factory firmware cache (build/moto-fogona in the primary checkout). A
Wi-Fi image cannot leave the DSP firmware out: without it the phone has no
microphone and Violet hears silence. `--no-radio` builds the bare display and
touch bring-up image.

Default output: build/sel4/fogona/boot.img. The handset trials used a temporary
`fastboot boot`. See README.md in this directory for the slot B handoff.
"""
import argparse
import fcntl
import gzip
import hashlib
import importlib.util
import os
import re
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
if str(REPO / "tools") not in sys.path:
    sys.path.insert(0, str(REPO / "tools"))
import violet_toolchain as tc
from fogona_firmware import firmware_cache, require_touch, touch_path, verify_touch
ARCH = "aarch64"
ROOT_PA = 0xc0400000
ROOT_BYTES = 0x300000
FOGONA_BOOT_PARTITION_BYTES = 96 * 1024 * 1024
FOGONA_BOOT_MANIFEST_RESERVE = 4096
FOGONA_BOOT_V4_MAX_BYTES = FOGONA_BOOT_PARTITION_BYTES - FOGONA_BOOT_MANIFEST_RESERVE
FOGONA_ABL_KERNEL_BASE = 0x40000000
FOGONA_ABL_KERNEL_END = 0x45700000
FOGONA_ABL_LEGACY_FDT_PA = 0x44bdf000
FOGONA_ABL_VENDOR_RAMDISK_BYTES = 7_544_559
FOGONA_ABL_DTB_RESERVE = 0x00200000
FOGONA_ABL_PAGE_GUARD = 4096
FOGONA_ABL_BOOTCONFIG_RESERVE = 4096
FOGONA_ABL_FDT_SAFETY_MARGIN = 8192


CACHED = {
    "wlan_firmware": ("wlan-firmware-efs.tar", "extract_wlan.py FACTORY.zip --out {cache}/wlan-firmware-efs.tar"),
    "audio_firmware": ("audio-dsp.tar", "extract_wlan.py FACTORY.zip --audio-dsp --out {cache}/audio-dsp.tar"),
    "speaker_acdb": ("service-ref/vendor-files/etc/acdbdata/bengal_idp/IDP_acdb_cal.acdb", "extract_speaker.py FACTORY.zip"),
    "speaker_profile": ("service-ref/vendor-files/firmware/aw882xx_acf.bin", "extract_speaker.py FACTORY.zip"),
}


def daily_inputs(args):
    """Fill the daily image's inputs from the shared cache; exit if any is missing."""
    cache = firmware_cache()
    missing = []
    for name, (rel, how) in CACHED.items():
        if getattr(args, name) is None:
            cand = cache / rel
            if name == "wlan_firmware" and not cand.is_file() and (cache / "wlan-firmware.tar").is_file():
                cand = cache / "wlan-firmware.tar"
            setattr(args, name, cand)
        if not getattr(args, name).is_file():
            missing.append(f"  {getattr(args, name)}\n    build/sel4/venv/bin/python targets/moto-g-play-2024/{how.format(cache=cache)}")
    if missing:
        sys.exit("The daily Fogona image needs the Wi-Fi and audio DSP firmware and the speaker files. Missing:\n"
                 + "\n".join(missing) + "\nSee targets/moto-g-play-2024/README.md#factory-zip-and-extracted-firmware.")


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


def find_rustc(target):
    """Find rustc with the target installed, including the hermetic toolchain and checkout rustup."""
    rustc = tc.find_rustc(target, repo=REPO)
    if rustc is not None:
        return str(rustc)
    if shutil.which("rustup"):
        r = subprocess.run(["rustup", "which", "rustc"], capture_output=True, text=True)
        if r.returncode == 0 and r.stdout.strip():
            cand = Path(r.stdout.strip())
            sysroot = tc.rust_sysroot(cand)
            if sysroot and (sysroot / "lib/rustlib" / target).is_dir():
                return str(cand)
    sys.exit(f"No rustc with target {target}: run `rustup target add {target}` "
             "or prepare the checkout's toolchain with `python3 targets/qemu64/toolchain.py`")


def cmake_cache_matches(cache, expected):
    """Return True if CMakeCache.txt exists and every expected option matches."""
    if not cache.is_file():
        return False
    text = cache.read_text()
    for key, value in expected.items():
        m = re.search(rf"^{re.escape(key)}:[^=]*=(.*)$", text, re.M)
        if not m or m.group(1).strip() != value:
            return False
    return True


def kernel_source(parent, out):
    """Cache the patched source by its pinned archive and ordered patch contents."""
    patches = [
        path.read_bytes()
        for path in (
            REPO / "kernel/sel4/aarch64/linux-svc.patch",
            REPO / "kernel/sel4/aarch64/ellis-timer.patch",
            HERE / "fogona-reset.patch",
        )
    ]
    key = hashlib.sha256(parent.KERNEL[2].encode("ascii"))
    for patch in patches:
        key.update(hashlib.sha256(patch).digest())
    cache = out / f"sel4-{key.hexdigest()}"
    cache.mkdir(parents=True, exist_ok=True)
    src = cache / "upstream"
    with (cache / "source.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not src.is_dir():
            # Publish only a fully patched tree, so an interrupted build can retry.
            with tempfile.TemporaryDirectory(dir=cache) as staging:
                fresh = Path(staging) / "upstream"
                parent.source(parent.KERNEL, fresh)
                git_env = {**os.environ, "GIT_CEILING_DIRECTORIES": staging}
                for patch in patches:
                    subprocess.run(["git", "apply"], input=patch, cwd=fresh, env=git_env, check=True)
                fresh.rename(src)
    return src


def build_kernel(out, timeout_sec=0, cores=8):
    """Build seL4 17.0.0 AArch64 for fogona with linux-svc + ellis-timer + fogona-reset patches."""
    parent = module("violet_kernel_build", REPO / "kernel/sel4/build.py")
    clang_bin = tc.find_llvm_bin("clang", repo=REPO)
    if clang_bin is None:
        sys.exit("Install the hermetic toolchain or set ANDROID_NDK_HOME to the Android NDK directory.")
    py = parent._kernel_python()
    env = os.environ.copy()
    cmake_bin = tc.find_cmake(repo=REPO, env=env)
    ninja_bin = tc.find_ninja(repo=REPO, env=env)
    tool_dirs = [str(p.parent) for p in (py, clang_bin, cmake_bin, ninja_bin) if p is not None]
    env.update(
        PATH=os.pathsep.join([*dict.fromkeys(tool_dirs), env.get("PATH", "")]),
        CMAKE_POLICY_VERSION_MINIMUM="3.5",
    )
    src = kernel_source(parent, out)

    plat = src / "src/plat/fogona"
    plat.mkdir(parents=True, exist_ok=True)
    parent.update(plat / "board.dts", (HERE / "board.dts").read_bytes())
    parent.update(plat / "config.cmake", (HERE / "config.cmake").read_bytes())
    parent.update(src / "src/drivers/serial/violet-pstore.c", (HERE / "violet-pstore.c").read_bytes())
    parent.update(
        src / "include/arch/arm/arch/object/ellis_timer.h",
        (REPO / "kernel/sel4/aarch64/ellis_timer.h").read_bytes(),
    )
    parent.update(src / "include/fogona_reset_trace.h", (HERE / "reset_trace.h").read_bytes())
    constants = Path("sel4/plat/api/constants.h")
    headers = src / "libsel4/sel4_plat_include"
    (headers / "fogona" / constants).parent.mkdir(parents=True, exist_ok=True)
    parent.update(headers / "fogona" / constants, (headers / "imx8mm-evk" / constants).read_bytes())

    # seL4's default tick period is 2 ms (500 Hz).
    el1_ticks = timeout_sec * 500 if timeout_sec > 0 else 0
    parent.update(
        src / "include/fogona_timeout.h",
        f"#pragma once\n#undef VIOLET_FOGONA_EL1_TIMEOUT_TICKS\n#define VIOLET_FOGONA_EL1_TIMEOUT_TICKS {el1_ticks}\n".encode(),
    )
    kernel = src.parent / "kernel"
    cache = kernel / "CMakeCache.txt"
    kernel_options = {
        "KernelPlatform": "fogona",
        "KernelSel4Arch": "aarch64",
        "KernelIsMCS": "OFF",
        "KernelPrinting": "ON",
        "KernelDebugBuild": "OFF",
        "KernelVerificationBuild": "OFF",
        "KernelIRQReporting": "ON",
        "KernelColourPrinting": "OFF",
        "KernelArmExportVCNTUser": "ON",
        "KernelArmExportPTMRUser": "OFF",
        "KernelAllowSMCCalls": "ON",
        "KernelMaxNumNodes": str(cores),
        "KernelRootCNodeSizeBits": "16",
        "KernelArmHypervisorSupport": "OFF",
    }
    watched_keys = (
        "KernelMaxNumNodes",
        "KernelDebugBuild",
        "KernelPrinting",
        "KernelIRQReporting",
        "KernelColourPrinting",
    )
    if cache.is_file() and not cmake_cache_matches(cache, {k: kernel_options[k] for k in watched_keys}):
        shutil.rmtree(kernel)
    subprocess.run(
        [
            str(cmake_bin or "cmake"), "-GNinja", "-S", src, "-B", kernel,
            "-DCMAKE_TOOLCHAIN_FILE=" + str(src / "llvm.cmake"),
            "-DTRIPLE=aarch64-none-elf",
            "-DPYTHON3=" + str(py),
            *[f"-D{k}={v}" for k, v in kernel_options.items()],
        ],
        env=env,
        check=True,
    )
    generated = [
        "include/sel4/" + f for f in ("shared_types_gen.h", "syscall.h", "invocation.h")
    ] + [
        "include/interfaces/sel4_client.h",
        "arch_include/arm/sel4/arch/invocation.h",
        "sel4_arch_include/aarch64/sel4/sel4_arch/invocation.h",
        "sel4_arch_include/aarch64/sel4/sel4_arch/types_gen.h",
    ]
    subprocess.run(
        [str(ninja_bin or "ninja"), "-C", kernel, "kernel.elf", *["libsel4/" + f for f in generated]],
        env=env,
        check=True,
    )
    # The DT reserves the whole console even when seL4 maps only one frame.
    # Check the compiled board's actual mappings before packaging it.
    devices = (kernel / "gen_headers/plat/machine/devices_gen.h").read_text()
    frames = {int(pa, 16) for pa in re.findall(r"\.paddr = (0x[0-9a-fA-F]+),", devices)}
    if not all(pa in frames for pa in range(0xaf000000, 0xaf010000, 4096)):
        sys.exit("Fogona kernel must map all 16 pages of the 64 KiB RAM console.")
    return kernel


def _page_align(size, page=4096):
    return ((size + page - 1) // page) * page


def abl_fdt_pa(ramdisk_bytes_len):
    """Conservative SM6225 ABL live FDT PA after loading vendor + boot ramdisks."""
    ramdisk_span = (
        _page_align(
            FOGONA_ABL_VENDOR_RAMDISK_BYTES
            + ramdisk_bytes_len
            + FOGONA_ABL_BOOTCONFIG_RESERVE
        )
        + FOGONA_ABL_PAGE_GUARD
    )
    ramdisk_pa = FOGONA_ABL_KERNEL_END - ramdisk_span
    return ramdisk_pa - (
        FOGONA_ABL_DTB_RESERVE + FOGONA_ABL_PAGE_GUARD + FOGONA_ABL_FDT_SAFETY_MARGIN
    )


def meter_matches_initfs(path, enabled):
    """Never reuse a dashboard without its packet gate, or a gate without its controller."""
    data = path.read_bytes()
    if data.startswith(b"VGZ1"):
        data = gzip.decompress(data[8:])
    return (b"etc/cell-meter\0" in data) == enabled


def resolve_initfs_layout(requested, embedded_end_pa):
    """Resolve `initfs_layout` ('auto'|'image'|'ramdisk') given embedded loader end PA."""
    if requested not in ("auto", "image", "ramdisk"):
        raise ValueError(f"unsupported initfs_layout: {requested!r}")
    if requested == "ramdisk":
        return "ramdisk"
    if embedded_end_pa <= FOGONA_ABL_LEGACY_FDT_PA:
        return "image"
    if requested == "image":
        raise ValueError(
            f"embedded loader extent {embedded_end_pa:#x} exceeds legacy ABL FDT "
            f"{FOGONA_ABL_LEGACY_FDT_PA:#x}; use --initfs-layout ramdisk or auto"
        )
    return "ramdisk"


def pack_boot_v4(image_bytes, out_path, ramdisk_bytes=b""):
    """Pack an uncompressed AArch64 Image and optional ramdisk into Android boot v4."""
    page = 4096
    hdr_size = 1584
    hdr = bytearray(page)
    hdr[0:8] = b"ANDROID!"
    struct.pack_into("<I", hdr, 8, len(image_bytes))   # kernel_size
    struct.pack_into("<I", hdr, 12, len(ramdisk_bytes))  # ramdisk_size
    struct.pack_into("<I", hdr, 16, 0)                 # os_version
    struct.pack_into("<I", hdr, 20, hdr_size)          # header_size
    struct.pack_into("<I", hdr, 40, 4)                 # header_version = 4
    struct.pack_into("<I", hdr, 1580, 0)               # signature_size = 0
    kernel_pad = (-len(image_bytes)) % page
    ramdisk_pad = (-len(ramdisk_bytes)) % page
    payload = (
        bytes(hdr)
        + image_bytes
        + bytes(kernel_pad)
        + ramdisk_bytes
        + bytes(ramdisk_pad)
    )
    if len(payload) > FOGONA_BOOT_V4_MAX_BYTES:
        raise ValueError(
            f"boot.img {len(payload):#x} exceeds 96 MiB slot + VOT1 tail ceiling "
            f"({FOGONA_BOOT_V4_MAX_BYTES:#x})"
        )
    out_path.write_bytes(payload)
    return out_path


def pack_empty_init_boot_v4(out_path):
    """Pack a 4 KiB empty Android boot v4 stub (ramdisk_size=0) for init_boot_<slot>."""
    return pack_boot_v4(b"", out_path)


def pack_fptz(data):
    """Zero-run pack an FPTA split-ELF blob ("FPTZ") so daily WLAN+audio+FP fits under stock DTB."""
    out = bytearray(struct.pack("<4sI", b"FPTZ", len(data)))
    i, n = 0, len(data)
    while i < n:
        if data[i] == 0:
            j = i
            while j < n and data[j] == 0:
                j += 1
            if j - i >= 16:
                out += struct.pack("<I", 0x80000000 | (j - i))
                i = j
                continue
        j = i
        while j < n:
            if data[j] == 0:
                k = j
                while k < n and data[k] == 0:
                    k += 1
                if k - j >= 16:
                    break
                j = k
            else:
                j += 1
        lit = data[i:j]
        out += struct.pack("<I", len(lit)) + lit
        if len(lit) & 3:
            out += bytes(4 - (len(lit) & 3))
        i = j
    return bytes(out)


def make_vrk(path):
    """Create a deterministic valid VRK1 64-byte device root key blob if missing."""
    if path.exists() and len(path.read_bytes()) == 64:
        return
    head = b"VRK1\x01\x00\x00\x00" + hashlib.sha256(b"violetos-fogona-dev-root-key").digest()
    blob = head + hashlib.sha256(head).digest()[:24]
    path.write_bytes(blob)


def usb_test_defines(environ):
    """VIOLET_TEST_USB_PROMPTS=1, for test images only (usb_access.h): with USB access on, a
    computer may also see and answer the phone's own questions and its passcode pad. The image
    carries a mark, and the release key signs none that has it (tools/ota_bundle.py)."""
    value = environ.get("VIOLET_TEST_USB_PROMPTS", "")
    if value in ("", "0"):
        return []
    if value != "1":
        raise SystemExit(f"VIOLET_TEST_USB_PROMPTS is 1 or unset, not {value!r}.")
    if environ.get("VIOLET_RELEASE") == "1":
        raise SystemExit("VIOLET_TEST_USB_PROMPTS is for test images. A release never has it.")
    print("TEST IMAGE: a computer can answer this phone's own questions. Do not carry it.")
    return ["-DFOGONA_USB_TEST_PROMPTS"]


def build(out, timeout_sec=0, skip_initfs=False, wlan_firmware=None, audio_firmware=None, speaker_acdb=None, speaker_profile=None, audio_bench=False, cores=8, fp_probe=False, fp_service=False, fp_radio_raw=None, gpu_firmware=None, gpu_zap_dir=None, ipa_firmware=None, firmware_source="ufs", allow_any_signed_modem=True, initfs_layout="auto"):
    usb_test = usb_test_defines(os.environ)
    usb_host = os.environ.get("VIOLET_FOGONA_USB_HOST") == "1"
    if usb_host:
        if os.environ.get("VIOLET_RELEASE") != "0" or timeout_sec <= 0 or usb_test:
            raise SystemExit("USB host requires a timed developer trial without USB test prompts")
    touch_fw_path = touch_path()
    touch_bytes = require_touch(touch_fw_path)
    if firmware_source not in ("ufs", "embed"):
        raise ValueError(f"unsupported firmware_source: {firmware_source!r}")
    if initfs_layout not in ("auto", "image", "ramdisk"):
        raise ValueError(f"unsupported initfs_layout: {initfs_layout!r}")
    os.environ["VIOLET_ARCH"] = ARCH
    sys.path.insert(0, str(REPO / "targets/board"))
    sys.path.insert(0, str(REPO / "image/packages"))
    sys.path.insert(0, str(REPO / "tools"))
    sys.path.insert(0, str(REPO / "targets/qemu64"))
    import violet_arch
    violet_arch.require_components()

    out.mkdir(parents=True, exist_ok=True)
    out = out.resolve()

    rustc = find_rustc("aarch64-unknown-none")
    host_rustc = find_rustc("aarch64-unknown-linux-musl")
    os.environ["RUSTC"] = rustc
    os.environ["VIOLET_HOST_RUSTC"] = host_rustc

    bearssl = REPO / "build/sel4/bearssl-0.6"
    if not bearssl.is_dir():
        sys.exit(f"{bearssl} is missing: run `make qemu-image` once to fetch BearSSL")

    kernel = build_kernel(out, timeout_sec=timeout_sec, cores=cores)
    qemu64 = module("qemu64_image_build", REPO / "targets/qemu64/build.py")
    packages = module("violet_package_build", REPO / "image/packages/build.py")
    stack = module("qemu64_stack_build", REPO / "targets/qemu64/stack.py")

    cc, incs = qemu64.kernel_tools(kernel)
    ld, objcopy, nm = (qemu64._llvm_sibling(cc, n) for n in ("ld.lld", "llvm-objcopy", "llvm-nm"))

    common = [
        cc, *violet_arch.clang_flags(), "-mstrict-align", "-Oz",
        "-ffreestanding", "-fno-builtin", "-fno-stack-protector",
        "-fno-unwind-tables", "-fno-asynchronous-unwind-tables",
        "-fno-pic", "-ffunction-sections", "-fdata-sections",
    ]
    platform_include = REPO / "platform/sel4/include"
    loader_dir = REPO / "platform/sel4/loader"
    defines = [
        "-DNDEBUG",
        f"-DROOT_BYTES={ROOT_BYTES:#x}",
        f"-DVIOLET_CORES={cores}",
        "-DVIOLET_QEMU",
        "-DVIOLET_FOGONA",
        f"-DVIOLET_FOGONA_TIMEOUT_SEC={timeout_sec}",
        *usb_test,
        *(["-DFOGONA_USB_HOST"] if usb_host else []),
    ]

    def run(cmd, **kwargs):
        subprocess.run([str(c) for c in cmd], cwd=out, check=True, **kwargs)

    # 1. Build all AArch64 VioletOS components (with Fogona's Rust Touch backend).
    sys.path.insert(0, str(REPO / "services/touch"))
    from firmware import prepare
    prepare(out, "qemu", None)
    os.environ["VIOLET_FIRMWARE_RS"] = str(out / "firmware.rs")
    os.environ["VIOLET_CATALOG_VOLUME_RS"] = str(REPO / "system/package-manager/catalog_volume.rs")

    wlan = HERE / "wlan"
    if wlan_firmware is not None and None in (audio_firmware, speaker_acdb, speaker_profile):
        # The microphone, speakers and headphones all run on the audio DSP. A
        # Wi-Fi image without it boots fine and silently has no microphone.
        raise ValueError("a Wi-Fi image needs --audio-firmware, --speaker-acdb and --speaker-profile")
    daily_audio = wlan_firmware is not None
    radio_objects = []
    if audio_bench:
        if not daily_audio:
            raise ValueError("--audio-bench requires the daily audio image")
        defines.append("-DFOGONA_AUDIO_BENCH")
    if daily_audio:
        defines.append("-DFOGONA_DAILY_AUDIO")
    fp_objects = []
    if fp_service:
        defines.append("-DFOGONA_FP_SERVICE")
        fp_smc_obj = out / "component-fp_smc.c.o"
        run(common + incs + defines + [
            "-DVIOLET_COMPONENT", "-I", out, "-I", platform_include, "-I", HERE,
            "-std=gnu11", "-Wall", "-Wextra", "-Werror", "-c", HERE / "fp_smc.c", "-o", fp_smc_obj,
        ])
        fp_objects.append(fp_smc_obj)
    if gpu_firmware is not None:
        defines.append("-DFOGONA_GPU")
    meter_enabled = bool(os.environ.get("VIOLET_METER_DIR"))
    if wlan_firmware is not None:
        defines.append("-DFOGONA_WLAN_LOADER")
        sys.path.insert(0, str(REPO / "targets/moto-g-pure"))
        from build_supplicant import objects as supplicant_objects
        from build_ip import objects as ip_objects
        for source in ["modem_smem.c", "firmware_services.c", "radio_platform.c", "qmi_cellular.c", "qmap.c", "ipa_gsi.c"] + (["audio_transport.c", "../ssc_wire.c", "../fastrpc_vfs.c"] if daily_audio else []):
            src_path = HERE / source[3:] if source.startswith("../") else wlan / source
            obj = out / (src_path.name + ".o")
            run(common + (["-DFOGONA_METER"] if meter_enabled else [])
                + (["-DFOGONA_DAILY_AUDIO"] if daily_audio else []) + ["-DFOGONA_RADIO", "-DFOGONA_JOIN", "-DFOGONA_WPA",
                          "-I", bearssl / "inc", "-I", REPO / "services/radio/freestanding",
                          "-I", wlan, "-I", HERE, "-c", src_path, "-o", obj])
            radio_objects.append(obj)
        radio_objects.extend(supplicant_objects(REPO, out, common))
        # Wide socket rings (runtime/open/net.rs `fogona_wide_sockets`, fogona_supervisor.h).
        radio_objects.extend(ip_objects(REPO, out, [*common, "-DVIOLET_WIDE_SOCKETS", "-DVIOLET_FOGONA_WIDE_SOCKETS"]))
        sys.path.insert(0, str(REPO / "services/radio"))
        from build_tls import build as radio_tls
        radio_objects.extend(radio_tls(REPO, out, common))

    shims = []
    for source in [
        HERE / "poweroff.c",
        REPO / "services/touch/events.c",
        REPO / "services/storage/storage_ipc.c",
        REPO / "platform/sel4/board/watchdog.c",
        loader_dir / "strings.c",
    ]:
        obj = out / ("component-" + source.name + ".o")
        run(common + incs + defines + [
            "-DVIOLET_COMPONENT", "-I", out, "-I", platform_include, "-I", HERE,
            "-std=gnu11", "-c", source, "-o", obj,
        ])
        shims.append(obj)

    packages.components(
        REPO, out, cc, common, incs, rustc, shims,
        storage_backend=HERE / "storage.rs", target="fogona",
        touch_backend=HERE / "touch.rs", power_backend=HERE / "power.rs",
        radio_backend=HERE / "radio.rs", radio_objects=radio_objects,
        audio_backend=HERE / "audio.rs" if daily_audio else None,
        camera_backend=HERE / "camera.rs",
        fingerprint_backend=HERE / "fingerprint.rs" if fp_service else None,
        fingerprint_objects=fp_objects,
        gpu_backend=HERE / "gpu.rs" if gpu_firmware is not None else None,
    )

    # 2. Build the Supervisor root task with built-in catalog and Fogona board wiring.
    (out / "catalog.S").write_text(
        '.section .rodata.catalog,"a"\n.balign 4\n'
        '.global builtin_catalog,builtin_catalog_end\n'
        'builtin_catalog: .incbin "catalog.bin"\nbuiltin_catalog_end:\n.balign 4\n'
        '.global recovery_manager\nrecovery_manager: .incbin "packages/package_manager.vpk"\n'
    )
    run(common + ["-c", out / "catalog.S", "-o", "catalog.o"])

    from sign import config as signing_config, write_keys, summary as sign_summary
    signer = signing_config(REPO, "fogona")
    os.environ["VIOLET_PACKAGE_KEYS_RS"] = str(write_keys(signer, out))
    sys.path.insert(0, str(REPO / "services/radio"))
    from build_tls import build as build_crypto
    run(common + [
        "-I", bearssl / "inc", "-I", REPO / "services/radio/freestanding",
        "-c", REPO / "system/package-manager/verify_crypto.c", "-o", "verify-crypto.o",
    ])
    rust = stack.rust_flags(rustc, {"arch": ARCH, "cpu": "cortex-a53"})
    if usb_host:
        run(rust + ["--crate-type=lib", "--emit=obj", HERE / "usb_host.rs", "-o", "usb_host.o"])
    run(rust + ["--crate-type=lib", "--emit=obj", REPO / "system/package-manager/verify.rs", "-o", "package-verify.o"])
    run(rust + ["--crate-type=staticlib", "--cfg", "package_volume", REPO / "system/package-manager/volume.rs", "-o", "volume.a"])
    run(common + [f"-DROOT_BYTES={ROOT_BYTES:#x}", "-c", loader_dir / "root64.S", "-o", "supervisor-entry.o"])
    for source in (loader_dir / "strings.c", REPO / "system/supervisor/supervisor.c"):
        run(common + incs + defines + [
            "-I", out, "-I", platform_include, "-I", HERE,
            "-std=gnu11", "-c", source, "-o", source.stem + ".o",
        ])
    (out / "root.ld").write_text(
        "ENTRY(_start)\nSECTIONS { . = 0x100000; .image : { KEEP(*(.entry)) *(.text*) *(.rodata*) "
        ". = ALIGN(4096); writable_start = .; *(.data*) *(.got*) *(.bss*) *(COMMON) image_end = .; } "
        "/DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) } }\n"
    )
    run([
        ld, "--gc-sections", "-z", "max-page-size=4096", "-T", "root.ld",
        "supervisor-entry.o", "supervisor.o", "strings.o", *(["usb_host.o"] if usb_host else []), "volume.a",
        "catalog.o", "package-verify.o", "verify-crypto.o", build_crypto(REPO, out, common)[1],
        "-o", "root.elf",
    ])
    run([objcopy, "-O", "binary", "root.elf", "root.bin"])
    root = (out / "root.bin").read_bytes()
    root_entry = qemu64.symbols(nm, out / "root.elf")["_start"]
    print(f"fogona root.bin: {len(root)} bytes (entry {root_entry:#x}, {ROOT_BYTES - len(root)} stack headroom)")
    if len(root) > ROOT_BYTES - 8192:
        sys.exit(f"root.bin ({len(root)}) exceeds ROOT_BYTES ({ROOT_BYTES:#x})")
    print(sign_summary(signer))

    # 3. Build /apps initfs.cpio (reuse existing if --skip-initfs and present).
    initfs_path = out / "initfs.cpio"
    if not (skip_initfs and initfs_path.exists() and meter_matches_initfs(initfs_path, meter_enabled)):
        # (9 Dec) the handset's image has a hard edge, ABL's FDT (0x44bdf000): its apps are built as a
        # release is (fat LTO, one codegen unit), never the quicker development codegen of
        # tools/build_initfs.py `_cargo_dev_profile_env` (thin LTO, 4 units: +520 KiB of apps, past the FDT)
        os.environ.setdefault("VIOLET_RELEASE_PARITY", "1")
        saved_skip = os.environ.get("VIOLET_OPEN_SKIP")
        saved_extra = os.environ.get("VIOLET_OPEN_EXTRA_APPS")
        if saved_skip is None:
            # Clean-boot starter lineup (same for cellular IPA and non-IPA builds since
            # initfs.cpio lives in boot v4 ramdisk and modem/adsp load from UFS):
            # home + agent (system), Missions + Apps (store) + Arcade + Settings (Home tiles;
            # Fingerprint ID is integrated into Settings), and Hypernova + Meld + Moon Lander
            # (inside Arcade). Optional apps install from Apps/Store.
            os.environ["VIOLET_OPEN_SKIP"] = (
                "ladybird,gputest,community,recorder,maps,notes,pixels,compass,chess,"
                "calculator,health,themes,sounds,photosync,bitchat,music,myviolet"
            )
        if gpu_firmware is not None:
            gpu_apps = str(HERE / "gpu-apps")
            os.environ["VIOLET_OPEN_EXTRA_APPS"] = (
                f"{saved_extra}:{gpu_apps}" if saved_extra else gpu_apps
            )
        # Bundles installed over USB (fogona-host bundle-push), such as
        # upstream Ladybird, are dynamically linked: their programs start
        # through musl's loader, which only the system image may carry.
        saved_ldso = os.environ.get("VIOLET_OPEN_LDSO")
        if saved_ldso is None:
            os.environ["VIOLET_OPEN_LDSO"] = "1"
        # Every Fogona handset image points Settings › Updates at the signed
        # production feed by default; override with VIOLET_UPDATE_URL=... or
        # pass VIOLET_UPDATE_URL="" to omit the update server.
        saved_update_url = os.environ.get("VIOLET_UPDATE_URL")
        if saved_update_url is None:
            os.environ["VIOLET_UPDATE_URL"] = "https://downloads.tellviolet.com/os/fogona/feed.json"
        elif saved_update_url == "":
            os.environ.pop("VIOLET_UPDATE_URL", None)
        try:
            from build_initfs import main as build_initfs
            build_initfs(initfs_path, arch=ARCH, bundle_python=True, compress=True, board="play")
        finally:
            if saved_skip is None:
                os.environ.pop("VIOLET_OPEN_SKIP", None)
            if gpu_firmware is not None:
                if saved_extra is None:
                    os.environ.pop("VIOLET_OPEN_EXTRA_APPS", None)
                else:
                    os.environ["VIOLET_OPEN_EXTRA_APPS"] = saved_extra
            if saved_ldso is None:
                os.environ.pop("VIOLET_OPEN_LDSO", None)
            if saved_update_url is None:
                os.environ.pop("VIOLET_UPDATE_URL", None)
            elif saved_update_url == "":
                os.environ["VIOLET_UPDATE_URL"] = ""
        if gpu_firmware is not None:
            built_gputest = out / "initfs-build/gputest"
            if built_gputest.exists():
                shutil.copy2(built_gputest, out / "gputest")

    # 4. Link the fogona ARM64 Image loader embedding kernel.elf, root.bin, initfs.cpio, vrk.bin,
    #    and the Chipone ICNL9916C SRAM touch firmware.
    vrk_path = out / "vrk.bin"
    make_vrk(vrk_path)
    touch_fw_inc = f'touch_fw_blob: .incbin "{touch_fw_path}"\ntouch_fw_blob_end:\n'
    has_dsp_fw = (wlan_firmware is not None or audio_firmware is not None)
    use_ufs_fw = has_dsp_fw and firmware_source == "ufs"
    use_embed_lz4 = has_dsp_fw and firmware_source == "embed"
    fw_mod = module("fogona_fw_manifest", HERE / "fw_manifest.py") if has_dsp_fw else None
    manifest_inc = ""
    if fw_mod is not None:
        manifest_path = out / "fw-manifest.bin"
        manifest_path.write_bytes(fw_mod.build_manifest(
            wlan_firmware, audio_firmware, allow_any_signed=allow_any_signed_modem
        ))
        manifest_inc = (
            '.balign 16\n.global fg_fw_manifest_blob,fg_fw_manifest_blob_end\n'
            f'fg_fw_manifest_blob: .incbin "{manifest_path}"\nfg_fw_manifest_blob_end:\n'
        )
    modem_inc = '.balign 16\n.global modem_blob,modem_blob_end\nmodem_blob:\nmodem_blob_end:\n'
    ipa_inc = 'ipa_fw_blob:\nipa_fw_blob_end:\n'
    if ipa_firmware is not None:
        ipa_mod = module("fogona_ipa_firmware", HERE / "ipa_firmware.py")
        ipa_blob = out / "ipa_fw.bin"
        ipa_mod.pack(ipa_firmware, ipa_blob)
        ipa_inc = ('.balign 16\n.global ipa_fw_blob,ipa_fw_blob_end\n'
                   f'ipa_fw_blob: .incbin "{ipa_blob}"\nipa_fw_blob_end:\n')
    if wlan_firmware is not None:
        if use_embed_lz4:
            modem = module("fogona_modem_firmware", HERE / "modem_firmware.py")
            modem_raw = out / "modem.bin"
            modem.pack(wlan_firmware, modem_raw)
            modem_blob = out / "modem.bin.fgz4"
            fw_mod.pack_embed_fgz4(modem_raw, modem_blob)
            modem_inc = ('.balign 16\n.global modem_blob,modem_blob_end\n'
                         f'modem_blob: .incbin "{modem_blob}"\nmodem_blob_end:\n')
        with tarfile.open(wlan_firmware) as archive:
            for symbol, name, allowed in (
                ("rfs_fsg_blob", "modem_fsg", {
                    (89000, "4446010d0523c15434071da3f47c74c816e464e23e910490f506da81fa10de4f"),
                    (86952, "b8d4c7eef11c18b484ab4b266af8bb97ceebf6d50aa760c5f8008139c4616165"),
                }),
                ("wlan_dsp_blob", "wlanmdsp.mbn", {
                    (3820116, "8b0c00b5c14725c8a51f737dc0bdbdae221b4ab040baf12f2d9f0ba275a7910e"),
                    (3820064, "d2dc5a304d486d93b9681bbda5ee4d5e21875ad45adcd39dd51d30fd8c88cabe"),
                }),
                ("wlan_board_blob", "bdwlan_fogona_epa.bin", {
                    (26328, "411677bd19a34eb9baba36ee5a70ac4b2192cad422defeb912bfae5422c87b8d"),
                }),
                ("wlan_regdb_blob", "regdb.bin", {
                    (19348, "cb0eb41653dea5dd3766bc6766e666dfd3c15653ab596b8a5324056b36327b8e"),
                }),
            ):
                member = archive.getmember(name)
                if not member.isfile():
                    raise SystemExit(f"Invalid Fogona firmware member {name}")
                blob = out / name
                with archive.extractfile(member) as source:
                    content = source.read()
                if (len(content), hashlib.sha256(content).hexdigest()) not in allowed:
                    raise SystemExit(f"Unexpected Fogona RETUS firmware digest for {name}")
                if name == "wlanmdsp.mbn" and use_ufs_fw:
                    modem_inc += f'.balign 16\n.global {symbol},{symbol}_end\n{symbol}:\n{symbol}_end:\n'
                    continue
                if name == "wlanmdsp.mbn" and use_embed_lz4:
                    lz4_blob = out / f"{name}.fgz4"
                    lz4_blob.write_bytes(fw_mod.fgz4_compress(content))
                    blob = lz4_blob
                else:
                    blob.write_bytes(content)
                modem_inc += (f'.balign 16\n.global {symbol},{symbol}_end\n'
                              f'{symbol}: .incbin "{blob}"\n{symbol}_end:\n')
    audio_inc = ""
    if audio_firmware is not None:
        if use_ufs_fw:
            audio_inc = '.balign 16\n.global audio_blob,audio_blob_end\naudio_blob:\naudio_blob_end:\n'
        else:
            modem = module("fogona_modem_firmware", HERE / "modem_firmware.py")
            audio_raw = out / "adsp.bin"
            modem.pack(audio_firmware, audio_raw, audio=True)
            audio_blob = out / "adsp.bin.fgz4"
            fw_mod.pack_embed_fgz4(audio_raw, audio_blob)
            audio_inc = ('.balign 16\n.global audio_blob,audio_blob_end\n'
                         f'audio_blob: .incbin "{audio_blob}"\naudio_blob_end:\n')
    if speaker_acdb is not None:
        if audio_firmware is None:
            raise ValueError("--speaker-acdb requires the audio DSP trial")
        graph = module("fogona_speaker_graph", HERE / "speaker_graph.py")
        commands_bytes, cal_bytes = graph.speaker_artifacts(speaker_acdb.read_bytes(), daily_audio)
        speaker_blob = out / "speaker-parameters.bin"
        speaker_blob.write_bytes(commands_bytes)
        cal_blob = out / "speaker-calibration.bin"
        cal_blob.write_bytes(cal_bytes)
        audio_inc += ('.balign 4\n.global speaker_parameters,speaker_parameters_end\n'
                      f'speaker_parameters: .incbin "{speaker_blob}"\nspeaker_parameters_end:\n'
                      '.balign 4096\n.global speaker_calibration,speaker_calibration_end\n'
                      f'speaker_calibration: .incbin "{cal_blob}"\nspeaker_calibration_end:\n')
    if speaker_profile is not None:
        if speaker_acdb is None:
            raise ValueError("--speaker-profile requires --speaker-acdb")
        profiles = graph.music_profiles(speaker_profile.read_bytes())
        for channel, data in enumerate(profiles):
            path = out / f"speaker-music-{channel}.bin"
            path.write_bytes(data)
            audio_inc += (f'.balign 4\n.global speaker_music_{channel}\n'
                          f'speaker_music_{channel}: .incbin "{path}"\n')
    fp_inc = ""
    if fp_probe or fp_service:
        fp_dir = out / "fp-ta"
        fpc_blob = fp_dir / "fpctzapp.fpta"
        need_extract = (
            fp_radio_raw is not None
            or not fpc_blob.is_file()
            or (fp_probe and not (fp_dir / "fngap64.fpta").is_file())
        )
        if need_extract:
            py = REPO / "build/sel4/venv/bin/python3"
            extract_cmd = [py, HERE / "extract_fp_ta.py", "--out-dir", fp_dir]
            if fp_radio_raw is not None:
                extract_cmd += ["--radio-raw", fp_radio_raw]
            run(extract_cmd)
        if fp_service and not fp_probe:
            packed_fpc = fp_dir / "fpctzapp.fptz"
            packed_fpc.write_bytes(pack_fptz(fpc_blob.read_bytes()))
            fpc_blob = packed_fpc
        fp_inc = (
            '.balign 16\n.global fp_fpc_ta_blob,fp_fpc_ta_blob_end\n'
            f'fp_fpc_ta_blob: .incbin "{fpc_blob}"\nfp_fpc_ta_blob_end:\n'
        )
        if fp_probe:
            fp_inc += (
                '.balign 16\n.global fp_chipone_ta_blob,fp_chipone_ta_blob_end\n'
                f'fp_chipone_ta_blob: .incbin "{fp_dir / "fngap64.fpta"}"\nfp_chipone_ta_blob_end:\n'
            )
    gpu_inc = ""
    if gpu_firmware is not None:
        gpu_dir = Path(gpu_firmware).resolve()
        zap_dir = Path(gpu_zap_dir).resolve() if gpu_zap_dir is not None else gpu_dir
        for sym, base_dir, fname in (
            ("gpu_sqe_blob", gpu_dir, "a630_sqe.fw"),
            ("gpu_zap_mdt_blob", zap_dir, "a610_zap.mdt"),
            ("gpu_zap_b02_blob", zap_dir, "a610_zap.b02"),
        ):
            fpath = base_dir / fname
            if not fpath.is_file():
                raise SystemExit(f"Missing Adreno 610 firmware blob: {fpath}")
            gpu_inc += (f'.balign 16\n.global {sym},{sym}_end\n'
                        f'{sym}: .incbin "{fpath}"\n{sym}_end:\n')
    payload_base = (
        '.section .payload,"a"\n'
        '.balign 16\n.global kernel_elf,kernel_elf_end\n'
        f'kernel_elf: .incbin "{kernel / "kernel.elf"}"\nkernel_elf_end:\n'
        '.balign 16\n.global root_bin,root_bin_end\n'
        f'root_bin: .incbin "{out / "root.bin"}"\nroot_bin_end:\n'
        '.balign 16\n.global vrk_blob,vrk_blob_end\n'
        f'vrk_blob: .incbin "{vrk_path}"\nvrk_blob_end:\n'
        '.balign 16\n.global touch_fw_blob,touch_fw_blob_end\n'
        f'{touch_fw_inc}'
        f'{manifest_inc}{modem_inc}{ipa_inc}{audio_inc}{fp_inc}{gpu_inc}'
    )
    loader_flags = [
        cc, "--target=aarch64-none-elf", "-mcpu=cortex-a53", "-mgeneral-regs-only",
        "-mstrict-align", "-O2", "-ffreestanding", "-fno-builtin", "-fno-stack-protector",
        "-fno-unwind-tables", "-fno-asynchronous-unwind-tables", "-fno-pic",
        "-I", bearssl / "inc", "-I", REPO / "services/radio/freestanding",
        f"-DVIOLET_CORES={cores}",
        f"-DROOT_PA={ROOT_PA:#x}ul", f"-DROOT_BYTES={ROOT_BYTES:#x}ul", f"-DROOT_ENTRY={root_entry:#x}ul",
    ]
    if wlan_firmware is not None:
        loader_flags += ["-DFOGONA_WLAN_LOADER", "-I", wlan]
    if use_ufs_fw:
        loader_flags.append("-DFOGONA_UFS_FIRMWARE")
    if use_embed_lz4:
        loader_flags.append("-DFOGONA_EMBED_LZ4")
    if ipa_firmware is not None:
        loader_flags += ["-DFOGONA_IPA_FIRMWARE"]
    if daily_audio:
        loader_flags.append("-DFOGONA_DAILY_AUDIO")
    if audio_bench:
        loader_flags.append("-DFOGONA_AUDIO_BENCH")
    if audio_firmware and wlan_firmware:
        loader_flags.append("-DFOGONA_COMBINED_FIRMWARE")
    if speaker_acdb is not None:
        loader_flags += ["-DFOGONA_SPEAKER_GRAPH"]
    if audio_firmware is not None:
        loader_flags += ["-DFOGONA_AUDIO_PAYLOAD"]
    if fp_probe:
        loader_flags.append("-DFOGONA_FP_PROBE")
    if fp_service:
        loader_flags.append("-DFOGONA_FP_SERVICE")
    if gpu_firmware is not None:
        loader_flags += ["-DFOGONA_GPU"]
    run(loader_flags + ["-c", HERE / "loader/head.S", "-o", "loader-head.o"])
    run(loader_flags + ["-c", HERE / "loader/loader.c", "-o", "loader-main.o"])
    run(loader_flags + ["-c", loader_dir / "strings.c", "-o", "loader-strings.o"])
    bearssl_flags = loader_flags + [
        "-DBR_USE_UNIX_TIME=0", "-DBR_USE_URANDOM=0", "-DBR_USE_GETENTROPY=0",
        "-I", bearssl / "src",
    ]
    for obj_name, src in (
        ("loader-sha2small.o", bearssl / "src/hash/sha2small.c"),
        ("loader-dec32be.o", bearssl / "src/codec/dec32be.c"),
        ("loader-enc32be.o", bearssl / "src/codec/enc32be.c"),
    ):
        run(bearssl_flags + ["-c", src, "-o", obj_name])
    loader_objects = [
        "loader-strings.o", "loader-sha2small.o", "loader-dec32be.o", "loader-enc32be.o",
    ]
    if use_ufs_fw:
        run(loader_flags + ["-Wall", "-Wextra", "-Werror", "-c", HERE / "loader/ufs_fw.c", "-o", "loader-ufs-fw.o"])
        loader_objects.append("loader-ufs-fw.o")
    if use_embed_lz4:
        run(loader_flags + ["-Wall", "-Wextra", "-Werror", "-c", HERE / "loader/lz4.c", "-o", "loader-lz4.o"])
        loader_objects.append("loader-lz4.o")
    if wlan_firmware is not None:
        run(loader_flags + ["-c", wlan / "modem_boot.c", "-o", "loader-modem.o"])
        run(loader_flags + ["-c", wlan / "bootstrap.c", "-o", "loader-wlan.o"])
        loader_objects.extend(["loader-modem.o", "loader-wlan.o"])
    else:
        run(loader_flags + ["-c", HERE / "loader/modem.c", "-o", "loader-modem.o"])
        run(loader_flags + ["-c", HERE / "loader/modem_smem.c", "-o", "loader-modem-smem.o"])
        loader_objects.extend(["loader-modem.o", "loader-modem-smem.o"])
    if fp_probe:
        run(loader_flags + ["-Wall", "-Wextra", "-Werror", "-c", HERE / "loader/fp_probe.c", "-o", "loader-fp-probe.o"])
        loader_objects.append("loader-fp-probe.o")
    if audio_firmware is not None:
        run(loader_flags + ["-DFOGONA_AUDIO_DSP", "-c", HERE / "loader/modem.c", "-o", "loader-adsp.o"])
        loader_objects.append("loader-adsp.o")
        if wlan_firmware is not None:
            run(loader_flags + ["-c", HERE / "loader/modem_smem.c", "-o", "loader-audio-smem.o"])
            loader_objects.append("loader-audio-smem.o")
        if speaker_acdb is not None:
            run([rustc, *(["--cfg", "daily_audio"] if daily_audio else []), *(["--cfg", "fogona_music"] if speaker_profile else []),
                 "--target", "aarch64-unknown-none", "--edition=2021", "--crate-type=lib",
                 "--emit=obj", "--cfg", "fogona_speaker", "-Copt-level=s", "-Cpanic=abort", "-Ctarget-feature=+strict-align,-neon",
                 HERE / "loader/speaker.rs", "-o", "loader-speaker.o"])
            loader_objects.append("loader-speaker.o")
    if gpu_firmware is not None:
        run(loader_flags + ["-c", HERE / "loader/gpu.c", "-o", "loader-gpu.o"])
        loader_objects.append("loader-gpu.o")
    def link_loader_image(embed_initfs):
        initfs_inc = (
            '.balign 16\n.global initfs_cpio,initfs_cpio_end\n'
            + (
                f'initfs_cpio: .incbin "{initfs_path}"\ninitfs_cpio_end:\n'
                if embed_initfs
                else 'initfs_cpio:\ninitfs_cpio_end:\n'
            )
        )
        (out / "loader-payload.S").write_text(payload_base + initfs_inc)
        run(loader_flags + ["-c", out / "loader-payload.S", "-o", "loader-payload.o"])
        run([
            ld, "-z", "max-page-size=4096", "-T", HERE / "loader/link.ld",
            *(["--defsym=fogona_loader_base=0x40000000"] if wlan_firmware is not None or audio_firmware is not None else []),
            "loader-head.o", "loader-main.o", *loader_objects, "loader-payload.o", "-o", "loader.elf",
        ])
        run([objcopy, "-O", "binary", "loader.elf", "Image"])
        data = (out / "Image").read_bytes()
        if data[0x38:0x3c] != b"ARM\x64":
            sys.exit("fogona loader Image missing ARM64 magic")
        ext, = struct.unpack_from("<Q", data, 16)
        return data, ext

    initfs_bytes = initfs_path.read_bytes()
    want_embed_first = initfs_layout in ("auto", "image")
    image_bytes, extent = link_loader_image(want_embed_first)
    loader_end_pa = FOGONA_ABL_KERNEL_BASE + max(len(image_bytes), extent)
    resolved_layout = resolve_initfs_layout(initfs_layout, loader_end_pa)
    if want_embed_first and resolved_layout == "ramdisk":
        image_bytes, extent = link_loader_image(False)

    boot_img = out / "boot.img"
    if image_bytes[64:104] != b"FGIMAGE1" + bytes(32):
        raise ValueError("missing loader build stamp")
    if image_bytes[104:152] != b"FGINITFS" + bytes(40):
        raise ValueError("missing loader initfs metadata stamp")

    if resolved_layout == "ramdisk":
        fdt_pa = abl_fdt_pa(len(initfs_bytes))
        max_loader_extent = fdt_pa - FOGONA_ABL_KERNEL_BASE
        if max(len(image_bytes), extent) > max_loader_extent:
            raise ValueError(
                f"loader extent {FOGONA_ABL_KERNEL_BASE + max(len(image_bytes), extent):#x} "
                f"would overlap dynamic ABL FDT at {fdt_pa:#x} "
                f"(ramdisk={len(initfs_bytes):,} B)"
            )
        initfs_meta = struct.pack("<Q", len(initfs_bytes)) + hashlib.sha256(initfs_bytes).digest()
        image_bytes = image_bytes[:112] + initfs_meta + image_bytes[152:]
        ramdisk_bytes = initfs_bytes
    else:
        fdt_pa = FOGONA_ABL_LEGACY_FDT_PA
        ramdisk_bytes = b""

    image_bytes = image_bytes[:72] + hashlib.sha256(image_bytes).digest() + image_bytes[104:]
    verify_touch(image_bytes, touch_bytes)
    if (b"VIOLETUSBTESTIMAGE" in image_bytes) != bool(usb_test):
        raise SystemExit("Only a test image has usb_access.h's FG_USB_TEST_MARK, and each has it.")
    pack_boot_v4(image_bytes, boot_img, ramdisk_bytes=ramdisk_bytes)
    pack_empty_init_boot_v4(out / "empty_init_boot.img")
    print(
        f"fogona: built {boot_img} ({len(boot_img.read_bytes()):,} bytes, "
        f"kernel={len(image_bytes):,}, ramdisk={len(ramdisk_bytes):,}, "
        f"initfs={resolved_layout}, fdt_budget={fdt_pa:#x}, "
        f"fw={firmware_source if has_dsp_fw else 'none'}, "
        f"cores={cores}, timeout={timeout_sec}s)"
    )
    return boot_img


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--out", type=Path, default=REPO / "build/sel4/fogona")
    p.add_argument("--cores", type=int, default=int(os.environ.get("VIOLET_CORES", "8")),
                   help="CPU core count for seL4 SMP (1..8, default: VIOLET_CORES or 8)")
    p.add_argument("--timeout-sec", type=int, default=0,
                   help="Auto-reboot timeout in seconds (0 = disable the timeout)")
    p.add_argument("--skip-initfs", action="store_true",
                   help="Reuse existing build/sel4/fogona/initfs.cpio if present")
    p.add_argument("--no-radio", action="store_true",
                   help="bare display and touch bring-up image: no Wi-Fi, audio DSP, speakers or microphone")
    p.add_argument("--wlan-firmware", type=Path, help="the extracted WLAN firmware tar (default: the shared firmware cache)")
    p.add_argument("--audio-firmware", type=Path, help="the signed Khaje audio DSP firmware tar (default: the shared firmware cache)")
    p.add_argument("--ipa-firmware", type=Path, help="optional signed SM6225 ipa_fws firmware tar (from extract_ipa.py)")
    p.add_argument("--audio-bench", action="store_true", help="allow bounded microphone capture and route overrides over diagnostic USB")
    p.add_argument("--speaker-acdb", type=Path, help="include the factory speaker device graph in the audio trial")
    p.add_argument("--speaker-profile", type=Path, help="use RETUS Music presets for daily speakers with WLAN, or for the standalone tone")
    p.add_argument("--fp-probe", action="store_true", help="include Phase 1 read-only UFS/GPIO/QSEECOM fingerprint probe in the EL1 loader")
    p.add_argument("--fp-service", action="store_true", help="include Phase 2 isolated FINGERPRINT seL4 service and RO TA staging")
    p.add_argument("--fp-radio-raw", type=Path, help="override stock fogona radio.raw path for --fp-probe/--fp-service TA extraction")
    p.add_argument("--no-gpu", action="store_true", help="omit Adreno 610 firmware and GPU service bring-up")
    p.add_argument("--gpu-firmware", type=Path, help="directory containing Adreno 610 SQE firmware (a630_sqe.fw, and default for a610_zap.{mdt,b02})")
    p.add_argument("--gpu-zap-dir", type=Path, help="optional directory containing Motorola-signed a610_zap.{mdt,b02} (defaults to --gpu-firmware)")
    p.add_argument("--firmware-source", choices=("ufs", "embed"), default="ufs",
                   help="load modem/adsp/wlanmdsp verified from UFS modem_{a,b} (default: ufs) or embed FGZ4 blobs")
    p.add_argument("--strict-fw-manifest", dest="allow_any_signed_modem", action="store_false", default=True,
                   help="require UFS modem/adsp/wlanmdsp to match a pinned FGFW1 SHA-256 entry (default: allow any Qualcomm TrustZone PAS-signed factory build, checking pinned entries first)")
    p.add_argument("--allow-any-signed-modem", dest="allow_any_signed_modem", action="store_true",
                   help=argparse.SUPPRESS)
    p.add_argument("--initfs-layout", choices=("auto", "image", "ramdisk"), default="auto",
                   help="place initfs.cpio in Image when below 0x44bdf000 (auto, default), force image, or boot v4 ramdisk (for OTA / stubbed init_boot)")
    args = p.parse_args()
    if not 1 <= args.cores <= 8:
        p.error("--cores must be between 1 and 8")
    if args.no_gpu and (args.gpu_firmware is not None or args.gpu_zap_dir is not None):
        p.error("--no-gpu takes no --gpu-firmware or --gpu-zap-dir")
    if args.no_radio:
        if any(getattr(args, name) is not None for name in CACHED):
            p.error("--no-radio takes no firmware")
    elif args.wlan_firmware is not None or args.audio_firmware is None:
        # The daily image, or a Wi-Fi trial: always with the audio DSP.
        daily_inputs(args)
    if args.ipa_firmware is None:
        cached_ipa = firmware_cache() / "ipa-firmware.tar"
        if cached_ipa.exists():
            args.ipa_firmware = cached_ipa
    if not args.no_radio and not args.no_gpu and args.gpu_firmware is None:
        cache = firmware_cache()
        for cand in (cache / "gpu-firmware", cache / "service-ref/vendor-files/firmware"):
            if not (cand / "a630_sqe.fw").is_file():
                continue
            zap_dir = None
            for zcand in [args.gpu_zap_dir, cand, cache / "gpu-zap"]:
                if zcand and (zcand / "a610_zap.mdt").is_file() and (zcand / "a610_zap.b02").is_file():
                    zap_dir = zcand
                    break
            if zap_dir is not None:
                args.gpu_firmware = cand
                if args.gpu_zap_dir is None and zap_dir != cand:
                    args.gpu_zap_dir = zap_dir
                break
    build(args.out, timeout_sec=args.timeout_sec, skip_initfs=args.skip_initfs, wlan_firmware=args.wlan_firmware, audio_firmware=args.audio_firmware, speaker_acdb=args.speaker_acdb, speaker_profile=args.speaker_profile, audio_bench=args.audio_bench, cores=args.cores, fp_probe=args.fp_probe, fp_service=args.fp_service, fp_radio_raw=args.fp_radio_raw, gpu_firmware=args.gpu_firmware, gpu_zap_dir=args.gpu_zap_dir, ipa_firmware=args.ipa_firmware, firmware_source=args.firmware_source, allow_any_signed_modem=args.allow_any_signed_modem, initfs_layout=args.initfs_layout)


if __name__ == "__main__":
    main()
