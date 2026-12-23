"""Link each guest component at its private virtual base, with a versioned package header."""

import binascii
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

_TOOLS = str(Path(__file__).resolve().parents[2] / "tools")
if _TOOLS not in sys.path:
    sys.path.insert(0, _TOOLS)
import violet_build_cas as cas



# An Open Runtime panic logs, before its fault, the words on its stack (top
# 0x02c00000, supervisor.c OPEN_STACK_TOP) that point into its code: return
# addresses to give to llvm-addr2line with build/sel4/*/packages/open.elf.
# Panic messages and locations would cost tens of KiB of the catalog's window.
# Other components keep the bare udf.
OPEN_PANIC = (
    "#[panic_handler] fn panic(_: &core::panic::PanicInfo)->!{"
    "let w=process::Log::write;let sp:usize;"
    "unsafe{core::arch::asm!(\"mov {}, sp\",out(reg) sp)};"
    "w(b\"[open] PANIC stack:\");"
    "let hex=|v:usize|{let mut b=[b' ';9];for k in 0..8{let d=(v>>(28-4*k))&15;b[k+1]=if d<10{b'0'+d as u8}else{b'a'+d as u8-10};}b};"
    "let mut n=0;let mut a=sp;"
    "while a+8<=0x0280_0000+0x0040_0000&&n<24{let v=unsafe{(a as *const usize).read_volatile()};"
    "if (0x0010_0000..0x0040_0000).contains(&v){w(&hex(v));n+=1;}a+=8;}"
    "w(b\"\\n\");"
    "unsafe{core::arch::asm!(\"udf #1\",options(noreturn))}}\n"
)

# A process manager panic (an allocation failure included) records the
# return addresses on its stack before its fault (system/procmgr/process.rs
# `panicked`); the supervisor keeps them as the last fault, which
# `moto-debug` prints. A message would cost kilobytes of the catalog's window.
PROCMGR_PANIC = "#[panic_handler] fn panic(_: &core::panic::PanicInfo)->!{process::panicked()}\n"

def companion_key(repo, dest):
    """The iPhone companion's Shield-signing public key, pinned into the image.

    On a real pairing this is the Secure Enclave key's public half. For the
    emulator the Mac makes a P-256 key once (build/shield/companion-signing.pem)
    and hands the private half to the companion in the iOS Simulator, which has
    no Secure Enclave. Only the public key enters the image.
    """
    from sign import _seed_sec1_pem, public_point
    key = Path(os.environ.get("VIOLET_SHIELD_KEY", repo / "build/shield/companion-signing.pem"))
    if not key.exists():
        key.parent.mkdir(parents=True, exist_ok=True)
        seed = os.environ.get("VIOLET_DEV_KEY_SEED")
        tmp = key.with_suffix(".new")
        if seed:
            tmp.write_text(_seed_sec1_pem(b"violet-companion-key\0" + seed.encode()))
        else:
            subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", tmp], check=True)
        tmp.chmod(0o600)
        tmp.replace(key)
    public = public_point(key)
    out = dest / "companion_key.rs"
    text = "pub const COMPANION_KEY: [u8; 65] = [" + ",".join(map(str, public)) + "];\n"
    if not out.is_file() or out.read_text() != text:
        out.write_text(text)
    return out


def sentinel_key_path(repo, environ=None):
    """Where the handset Sentinel's build secret is kept (QEMU uses none).

    VIOLET_SENTINEL_SEAL names the file. A release (VIOLET_RELEASE=1) must name
    it: the build fails rather than invent one. A developer build keeps it
    beside the developer signing key when VIOLET_DEVELOPER_KEY_DIR is set
    (image/packages/sign.py), so every worktree shares it, else in this tree.
    """
    environ = os.environ if environ is None else environ
    if environ.get("VIOLET_SENTINEL_SEAL"):
        return Path(environ["VIOLET_SENTINEL_SEAL"])
    if environ.get("VIOLET_RELEASE") == "1":
        raise SystemExit("VIOLET_RELEASE=1 needs VIOLET_SENTINEL_SEAL: the Sentinel's sealing secret (system/sentinel/README.md)")
    if environ.get("VIOLET_DEVELOPER_KEY_DIR"):
        return Path(environ["VIOLET_DEVELOPER_KEY_DIR"]) / "sentinel-seal.bin"
    return repo / "build/sentinel/seal-secret.bin"


def sentinel_key(repo, dest):
    """The handset Sentinel's sealing secret (system/sentinel/seal.rs), built into its package only.

    32 random bytes, made once where `sentinel_key_path` says. Phones built
    from the same file share it, and a Sentinel built with another secret
    opens nothing the old one sealed. A QEMU Sentinel has no build secret: it
    derives its key from the device root key (cfg device_root_key).
    """
    key = sentinel_key_path(repo)
    if not key.exists() and os.environ.get("VIOLET_SENTINEL_SEAL"):
        raise SystemExit(f"VIOLET_SENTINEL_SEAL: {key} not found")
    if not key.exists():
        key.parent.mkdir(parents=True, exist_ok=True)
        tmp = key.with_suffix(".new")
        tmp.write_bytes(os.urandom(32))
        tmp.chmod(0o600)
        tmp.replace(key)
    secret = key.read_bytes()
    if len(secret) != 32:
        raise SystemExit(f"{key} is not a 32-byte sealing secret")
    out = dest / "sentinel_key.rs"
    out.write_text("pub const SEAL_SECRET: [u8; 32] = [" + ",".join(map(str, secret)) + "];\n")
    return out


BASE = 0x100000


def component_script(arch):
    """Every component's linker script: linked at BASE, its entry first.

    AArch64 also drops the unwind tables clang and rustc emit there (panics
    abort; nothing unwinds). The AArch32 text is the one the build always used.
    """
    discard = "*(.ARM.exidx*) *(.ARM.extab*)" + (" *(.eh_frame*)" if arch == "aarch64" else "")
    return f"""ENTRY(process_entry)
SECTIONS {{
 . = {BASE:#x};
 .text : {{ KEEP(*(.entry)) *(.text*) *(.rodata*) . = ALIGN(4096); }}
 .data : {{ *(.data*) *(.got*) }}
 .bss (NOLOAD) : {{ *(.bss*) *(COMMON) }}
 image_end = .;
 /DISCARD/ : {{ {discard} }}
}}"""


def link_flags(arch):
    """ld.lld flags beyond the script. lld's AArch64 default page size is 64 KiB;
    the supervisor maps packages in 4 KiB pages on both architectures."""
    return ["-z", "max-page-size=4096"] if arch == "aarch64" else []


def package_image(data, skip_bss_at=None):
    """(code size, image bytes) of a linked component ELF (ELF32 or ELF64).

    The image is every allocated section from BASE, NOBITS left zero, except a
    NOBITS section at `skip_bss_at` (the handset Radio's private RAM, which is
    outside its image). The code (.text) must start at BASE and fill whole pages.
    """
    import violet_arch
    sections, idx = violet_arch.sections(data)
    st = sections[idx]
    strings = data[st[4] : st[4] + st[5]]
    allocated = [s for s in sections if s[2] & 2 and s[5]]
    code = next(s for s in allocated if strings[s[0] :].split(b"\0")[0] == b".text")
    if code[3] != BASE or code[5] % 4096:
        raise ValueError(f".text must start at {BASE:#x} and fill whole pages")
    if skip_bss_at is not None:
        allocated = [s for s in allocated if not (s[1] == 8 and s[3] == skip_bss_at)]
    end = max(s[3] + s[5] for s in allocated)
    image = bytearray(end - BASE)
    for s in allocated:
        if s[1] != 8:
            image[s[3] - BASE : s[3] - BASE + s[5]] = data[s[4] : s[4] + s[5]]
    return code[5], image


def components(repo, out, cc, common, incs, rustc, objects, only=None, selected=None, storage_backend=None, target="qemu", touch_backend=None, power_backend=None, radio_backend=None, radio_objects=(), audio_backend=None, camera_backend=None, fingerprint_backend=None, fingerprint_objects=(), gpu_backend=None):
    from package_format import package_abi, radio_abi
    # The architecture comes from VIOLET_ARCH (violet_arch.py): aarch32 unless set.
    # It decides the Rust target, the link, and the architecture recorded in
    # every package's ABI word (package_format.ARCH_ABI); `common` and `incs`
    # (the C flags and libsel4 headers) come from the caller for the same one.
    import violet_arch
    violet_arch.require_components()
    arch = violet_arch.selected()

    platform_include = repo / "platform/sel4/include"
    dest = out / "packages"
    dest.mkdir(exist_ok=True)

    def run(args):
        subprocess.run(args, check=True, cwd=out)

    glyphs = (repo / "src/glyphs.h").read_text()
    alphabet = re.search(r'alphabet\[\] = "([^"]+)"', glyphs)[1]
    rows = re.findall(r"\{([\d, ]+)\}", glyphs)
    glyphs_text = (
        'const ALPHABET:&[u8]=b"'
        + alphabet
        + '";\nconst GLYPHS:&[[u8;5]]=&['
        + ",".join("[" + row + "]" for row in rows)
        + "];"
    )
    glyphs_path = out / "glyphs.rs"
    if not glyphs_path.is_file() or glyphs_path.read_text() != glyphs_text:
        glyphs_path.write_text(glyphs_text)

    os.environ["VIOLET_GLYPHS_RS"] = str(glyphs_path)
    scripts = {
        "launcher": repo / "apps/launcher/process.rs",
        "runtime": repo / "runtime/process.rs",
        "display": repo / "services/display/process.rs",
        "radio": radio_backend or repo / "services/radio/process.rs",
        "power": repo / "services/power/process.rs",
        "audio": repo / "services/audio/process.rs",
        "camera": repo / "services/camera/process.rs",
        "open": repo / "runtime/open/mod.rs",
        "sentinel": repo / "system/sentinel/process.rs",
        "procmgr": repo / "system/procmgr/process.rs",
        "net": repo / "services/net/process.rs",
        "bluetooth": repo / "services/bluetooth/process.rs",
        "files": repo / "services/files/process.rs",
        "fingerprint": repo / "services/fingerprint/process.rs",
    }
    if gpu_backend is not None:
        scripts["gpu"] = repo / "services/gpu/process.rs"
    board = repo / "targets" / ("moto-g-pure" if target == "moto" else "qemu")
    if target == "moto":
        scripts["radio"] = board / "radio.rs"
        scripts["usb-diagnostics"] = repo / "services/usb-diagnostics/process.rs"
    script = dest / "component.ld"
    ld_text = component_script(arch)
    if not script.is_file() or script.read_text() != ld_text:
        script.write_text(ld_text)

    repo_res = repo.resolve()
    out_res = out.resolve()
    c_remap = cas.c_remap_flags(repo_res, out_res)
    cc_path = Path(cc)
    cc_ver = cas.tool_version(cc_path, "--version")
    ld_path = cc_path.with_name("ld.lld")
    ld_ver = cas.tool_version(ld_path, "--version")
    rustc_ver = cas.tool_version(rustc, "-vV")
    rustc_sys = cas.rust_sysroot(rustc)
    rust_remap = cas.rust_remap_flags(repo_res, out_res, sysroot=rustc_sys)

    def _norm_tok(tok):
        s = str(tok)
        s = s.replace(str(out_res), "/violet-out").replace(str(out), "/violet-out")
        s = s.replace(str(repo_res), "/violet").replace(str(repo), "/violet")
        if rustc_sys:
            s = s.replace(str(rustc_sys), "/violet-rust")
        return s

    common_mapped = list(common) + c_remap

    def run(args, env=None):
        subprocess.run([str(a) for a in args], check=True, cwd=out, env=env)

    # CAS-cache runtime/transport.c -> transport.o
    transport_src = repo / "runtime/transport.c"
    transport = dest / "transport.o"
    t_key = hashlib.sha256("\0".join([
        "transport-v1", cc_ver, *map(_norm_tok, common_mapped + incs), cas.sha256_file(transport_src)
    ]).encode()).hexdigest()[:16]
    t_cas = cas.cas_dir(repo_res, "objs", f"transport-{t_key}")
    t_meta_p = t_cas / "meta.json"
    t_obj_cas = t_cas / "transport.o"
    t_hit = False
    if t_meta_p.is_file() and t_obj_cas.is_file():
        t_meta = json.loads(t_meta_p.read_text())
        if cas.verify_closure(t_meta["deps"], repo_res, out_res) and cas.sha256_file(t_obj_cas) == t_meta["sha256"]:
            if not transport.is_file() or cas.sha256_file(transport) != t_meta["sha256"]:
                cas.apfs_clone_file(t_obj_cas, transport)
            t_hit = True
    if not t_hit:
        with cas.cas_lock(t_cas / ".lock"):
            t_dep = dest / "transport.d"
            run(common_mapped + incs + ["-DNDEBUG", "-I", platform_include, "-MMD", "-MF", t_dep, "-c", transport_src, "-o", transport])
            deps = cas.parse_dep_info(t_dep)
            closure = cas.encode_closure(deps, repo_res, out_res)
            if closure is not None:
                cas.apfs_clone_file(transport, t_obj_cas)
                t_meta_p.write_text(json.dumps({"sha256": cas.sha256_file(t_obj_cas), "deps": closure}))
    manifest = json.loads((repo / "image/catalog/components.json").read_text())
    from sign import config as signing_config, _private_scalar, _pem_sha

    package_signer = signing_config(repo, target)
    if package_signer.private:
        _private_scalar(str(package_signer.private), _pem_sha(package_signer.private))
    from sign import version_overrides
    test_versions = version_overrides(package_signer)
    unknown = set(test_versions) - {item.get("name") for item in manifest}
    if unknown:
        raise SystemExit(f"VIOLET_PACKAGE_VERSIONS names no component: {sorted(unknown)}")
    # Built-in library apps (IDs 11–14) name their source; they ship with the APP1 trailer.
    for item in manifest:
        if "entry" in item:
            item["entry"] = repo / item["entry"]
            scripts[item["name"]] = item["entry"]
    if target == "moto":
        manifest.append({"id": 21, "name": "usb-diagnostics", "required": True})
    if fingerprint_backend is not None and arch == "aarch64":
        manifest.append({"id": 30, "name": "fingerprint", "required": False, "version": 1})
    if gpu_backend is not None and arch == "aarch64":
        manifest.append({"id": 31, "name": "gpu", "required": False})
    # The network bridge (services/net) and the file bridge (services/files)
    # are AArch64's: the 32-bit Open Runtime keeps its sockets
    # (runtime/open/net.rs) and /data (data.rs) itself, as its catalog window
    # has no room for another package.
    # So is the Bluetooth service (services/bluetooth/process.rs): the 32-bit
    # Open Runtime runs the HCI multiplexer and the host itself.
    if arch == "aarch32":
        manifest = [item for item in manifest if item["name"] not in ("net", "bluetooth", "files")]
    # VIOLET_NO_BLUETOOTH=1 (the 64-bit Moto G Pure, targets/moto-g-pure/build64.py):
    # an image without the Bluetooth service, to fit the catalog limit. Its
    # Open Runtime is built to answer for the missing service (cfg no_bluetooth).
    no_bluetooth = os.environ.get("VIOLET_NO_BLUETOOTH") == "1"
    if no_bluetooth:
        if arch != "aarch64" or target != "moto":
            sys.exit("VIOLET_NO_BLUETOOTH=1 is for the 64-bit Moto G Pure image (make moto) only")
        manifest = [item for item in manifest if item["name"] != "bluetooth"]
    # VIOLET_OPEN_OPT=z builds the Open Runtime for size where it is built for
    # speed by default (the 64-bit Moto G Pure, below).
    open_opt = os.environ.get("VIOLET_OPEN_OPT", "")
    if open_opt not in ("", "s", "z"):
        sys.exit("VIOLET_OPEN_OPT is s (speed and size) or z (size)")
    if selected is not None:
        manifest = [item for item in manifest if item["name"] in selected]
    # Components a measurement image leaves out to make room in QEMU's 1 MiB
    # catalog (tools/loop_bench.py: Camera, which QEMU has no camera for).
    left_out = {n for n in os.environ.get("VIOLET_CATALOG_SKIP", "").split(",") if n}
    manifest = [item for item in manifest if item["name"] not in left_out]
    names = [item["name"] for item in manifest]
    external = os.environ.get("VIOLET_APP_DIR") if selected is None else None
    if external:
        folder = Path(external).resolve()
        entry = json.loads((folder / "app.json").read_text())
        if not 11 <= entry["id"] <= 14 or not re.fullmatch(
            r"[A-Z0-9 -]{1,16}", entry["title"]
        ):
            raise ValueError(
                "app ID must be 11–14 and title must fit 16 display characters"
            )
        name = f"app-{entry['id']}"
        entry["name"] = name
        entry["entry"] = folder / "process.rs"
        scripts[name] = entry["entry"]
        manifest.append(entry)
        names.append(name)
        only = name
    if only is not None and only not in [*names, "package_manager"]:
        raise ValueError(f"Unknown component: {only}")
    # Open apps' wall clock starts at the source's commit time (no RTC driver yet).
    if "VIOLET_BUILD_EPOCH" not in os.environ:
        stamp = subprocess.run(["git", "log", "-1", "--format=%ct"], cwd=repo, capture_output=True, text=True).stdout.strip()
        os.environ["VIOLET_BUILD_EPOCH"] = os.environ.get("SOURCE_DATE_EPOCH", stamp or "1795000000")
    # Package manager is always loaded from the factory recovery image.
    manifest.append({"id": 9, "name": "package_manager"})
    scripts["package_manager"] = repo / "system/package-manager/process.rs"
    env_snapshot = os.environ.copy()
    env_kv = {
        k: env_snapshot.get(k, "")
        for k in (
            "VIOLET_ARCH", "VIOLET_BUILD_EPOCH", "VIOLET_LOOP_METER", "VIOLET_FOGONA_BEAM",
            "VIOLET_PHONE_BAND", "VIOLET_DISPLAY_OVERLAY", "VIOLET_SENTINEL_FAULT",
            "VIOLET_TEST_FAULT", "VIOLET_RELEASE", "VIOLET_CORES", "VIOLET_RELEASE_PARITY",
            "VIOLET_NO_BLUETOOTH", "VIOLET_OPEN_OPT",
        )
    }
    for env_file_var in ("VIOLET_GLYPHS_RS", "VIOLET_FIRMWARE_RS", "VIOLET_CATALOG_VOLUME_RS"):
        p = env_snapshot.get(env_file_var)
        env_kv[env_file_var + ":sha"] = cas.sha256_file(p) if p and Path(p).is_file() else ""
    obj_hashes = [cas.sha256_file(o) for o in objects]
    transport_hash = cas.sha256_file(transport)
    from package_format import package_abi, package_window, radio_abi, touch_assets_abi

    def _build_component(item):
        name = item["name"]
        modules = {"protocol": repo / "runtime/protocol.rs"}
        if name == "power":
            modules["power_backend"] = power_backend or board / "power.rs"
        if name == "audio":
            modules["audio_backend"] = audio_backend or board / "audio.rs"
        if name == "camera":
            modules["camera_backend"] = camera_backend or board / "camera.rs"
            if target == "moto":
                sys.path.insert(0, str(repo / "tools"))
                from sensor_tables import generate

                generate(dest / "sensor_tables.rs", repo / "build/downloads")
                modules["sensor_tables"] = dest / "sensor_tables.rs"
        if name == "fingerprint":
            modules["fingerprint_backend"] = fingerprint_backend
        if name == "gpu":
            modules["gpu_backend"] = gpu_backend
        if name in scripts:
            modules["process"] = scripts[name]
        if name == "launcher" or "entry" in item:
            modules.update(
                sdk=repo / "runtime/sdk.rs", drawing=repo / "apps/drawing.rs"
            )
        if name == "open":
            modules["companion_key"] = companion_key(repo, dest)
        if name == "sentinel" and target == "moto":
            modules["sentinel_key"] = sentinel_key(repo, dest)
        body = "process::run()"
        if name == "runtime":
            modules["lanes"] = repo / "runtime/lanes.rs"
            modules["router"] = repo / "runtime/router.rs"
            body = "if identity>=15 {lanes::work(identity-15+4)} else {process::run()}"
        if name == "touch":
            if touch_backend is not None:
                modules["touch"] = touch_backend
            else:
                modules.update(
                    touch=repo / "services/touch/touch.rs",
                    spi=repo / "services/touch/spi.rs",
                )
            body = 'unsafe { extern "C" {fn touch_task();} touch_task(); }'
        if name == "storage":
            modules.update(
                storage=repo / "services/storage/storage.rs",
                block=storage_backend or repo / "services/storage/block.rs",
                journal=repo / "services/storage/journal.rs",
                blockdev=repo / "services/storage/blockdev.rs",
            )
            body = "storage::storage_task()"
        crate = dest / (name + ".rs")
        prelude = "extern crate alloc;\n" if name in ("open", "sentinel", "procmgr", "net", "bluetooth", "files") else ""
        crate_text = (
            "#![no_std]\n#![allow(dead_code)]\n" + prelude
            + "".join(
                f"#[path={json.dumps(cas.rel_module_path(v, dest, repo_res))}] mod {k};\n" for k, v in modules.items()
            )
            + (OPEN_PANIC if name == "open" else PROCMGR_PANIC if name == "procmgr" else '#[panic_handler] fn panic(_: &core::panic::PanicInfo)->!{unsafe{core::arch::asm!("udf #1",options(noreturn))}}\n')
            + '#[no_mangle] pub extern "C" fn component_main(identity:u32){let _=identity;'
            + body
            + "}\n"
        )
        if not crate.is_file() or crate.read_text() != crate_text:
            crate.write_text(crate_text)
        crate_norm = "".join(f"{k}:{_norm_tok(v)};" for k, v in sorted(modules.items())) + prelude + body
        lib = dest / (name + ".a")
        elf = dest / (name + ".elf")
        vpk = dest / (name + ".vpk")
        dep_file = dest / (name + ".d")
        rustc_cmd = [
            rustc,
            "--edition=2021",
            "--crate-type=staticlib",
            "--target=" + violet_arch.rust_target(),
            "-Cpanic=abort",
            f"-Copt-level={open_opt}" if name == "open" and open_opt else
            "-Copt-level=s" if name == "open" and arch == "aarch64" and target == "moto" else
            "-Copt-level=z" if name in ("open", "sentinel", "procmgr", "net", "bluetooth", "files")
            # Preview draws the full handset overlay. Use the same size profile as
            # the Play display to keep the catalog inside the QEMU root window.
            or (target == "qemu" and name == "display" and env_snapshot.get("VIOLET_PHONE_BAND") == "1")
            or (arch == "aarch64" and target == "moto")
            or (arch == "aarch32" and name in ("runtime", "display", "storage", "radio", "audio", "touch", "power", "camera", "launcher"))
            or (target == "fogona" and name in ("fingerprint", "power", "touch", "storage", "radio", "display", "camera", "audio")) else "-Copt-level=s",
            "-Clto=fat",
            *(["--cfg", "preserve_plain_volume"] if name == "storage" and target == "fogona" else []),
            *(["--cfg", "files_bridge"] if name == "files" else []),
            *(["--cfg", "open_runtime"] if name == "open" else []),
            *(["--cfg", "no_bluetooth"] if name == "open" and no_bluetooth else []),
            *(["--cfg", "small_catalog"] if target == "qemu" and arch == "aarch32" and name in ("open", "display") else []),
            *(["--cfg", "loop_meter"] if name == "open" and env_snapshot.get("VIOLET_LOOP_METER") == "1" else []),
            *(["--cfg", "heap_free"] if name == "procmgr" else []),
            *(["-Ctarget-feature=+thumb-mode"] if arch == "aarch32" else []),
            "-Ccodegen-units=1",
            *(["--cfg", "daily_audio", "--cfg", "fogona_speaker"] if audio_backend and name == "power" else []),
            *(["--cfg", "fogona_dsp_protect"] if audio_backend and target == "fogona" and name == "audio" else []),
            *(["--cfg", "fogona_slot_health"] if target == "fogona" and name == "storage" else []),
            *(["--cfg", "fogona_power"] if target == "fogona" and name == "power" else []),
            *(["--cfg", "fogona_usb_status"] if target == "fogona" and name == "open" else []),
            *(["--cfg", "fogona_wlan"] if radio_objects and name in ("radio", "launcher") else []),
            *(["--cfg", "moto_touch_assets"] if target == "moto" and name == "touch" else []),
            *(["--cfg", "moto_board"] if target=="moto" and name in ("power", "open", "launcher", "display", "procmgr", "files", "storage") else []),
            *(["--cfg", "fogona_board"] if target=="fogona" and name in ("open", "procmgr", "files", "storage", "display") else []),
            *(["--cfg", "fogona_beam"] if target == "fogona" and name in ("open", "display")
              and env_snapshot.get("VIOLET_FOGONA_BEAM") == "1" else []),
            *(["--cfg", "band_over_app"] if name in ("open", "display") and (target == "fogona" or (target == "qemu" and env_snapshot.get("VIOLET_PHONE_BAND") == "1")) else []),
            *(["--cfg", "fogona_fp_rpmb"] if target=="fogona" and name == "storage" and fingerprint_backend else []),
            *(["--cfg", "fp_service"] if name == "display" and fingerprint_backend is not None else []),
            *(["--cfg", "fogona_gpu"] if gpu_backend is not None and name == "display" else []),
            *(["--cfg", "sha2_instructions"] if target=="fogona" and name == "open" else []),
            *(["--cfg", "motion_slow"] if name == "open" and env_snapshot.get("VIOLET_MOTION_SLOW") == "1" else []),
            *(["--cfg", "qemu_board"] if target=="qemu" and name in ("open", "display") else []),
            *(["--cfg", "qemu_vaud"] if target == "qemu" and arch == "aarch64" and name == "audio" else []),
            *(["--cfg", "wide_sockets"] if target == "moto" and name == "net" and arch == "aarch64" else []),
            *(["--cfg", "fogona_wide_sockets"] if target == "fogona" and name == "net" and arch == "aarch64" else []),
            *(["--cfg", "display_overlay"] if target == "moto" and name == "display" and arch == "aarch64"
              and env_snapshot.get("VIOLET_DISPLAY_OVERLAY") != "0" else []),
            *(["--cfg", "sentinel_fault"] if name == "open" and env_snapshot.get("VIOLET_SENTINEL_FAULT") == "1" else []),
            *(["--cfg", "device_root_key"] if name == "sentinel" and target != "moto" else []),
            *(["--cfg", "open_fault_probe"] if name == "open" and env_snapshot.get("VIOLET_TEST_FAULT") == "1"
              and env_snapshot.get("VIOLET_RELEASE") != "1" else []),
            *(["--cfg", "net_fault_probe"] if name in ("open", "net") and target == "qemu" and arch == "aarch64"
              and env_snapshot.get("VIOLET_RELEASE") != "1" else []),
            *(["--cfg", "bt_fault_probe"] if name in ("open", "bluetooth") and target == "qemu" and arch == "aarch64"
              and env_snapshot.get("VIOLET_RELEASE") != "1" else []),
            *(["--cfg", "bt_service"] if name == "display" and arch == "aarch64" else []),
            # The Mac emulator's frame doorbell (docs/design/doorbell-frame-signaling.md):
            # QEMU virt's second PL011, armed at boot by the host's parameter word.
            *(["--cfg", "frame_doorbell"] if target == "qemu" and arch == "aarch64" and name == "display" else []),
            *(["--cfg", "files_fault_probe"] if name in ("open", "files") and target == "qemu" and arch == "aarch64"
              and env_snapshot.get("VIOLET_RELEASE") != "1" else []),
            *(["--cfg", "boot_trace", "--cfg", "package_catalog"] if target == "moto" and name == "storage" else []),
            *(["--cfg", "large_catalog"] if target == "qemu" and name == "storage" else []),
            *(["--cfg", "large_slices"] if target == "qemu" and arch == "aarch64" and name == "procmgr" else []),
            *(["--cfg", "disk_root_key"] if target == "moto" and name == "storage" else []),
            *(["--cfg", "slot_mark"] if target == "moto" and name == "storage" and arch == "aarch64" else []),
            *(["--cfg", "emmc_dma"] if target == "moto" and name == "storage" and arch == "aarch64" else []),
            *(["--cfg", "disk_reports_aes"] if target in ("moto", "fogona") and name == "storage" and arch == "aarch64" else []),
            *rust_remap,
            f"--emit=dep-info={dep_file},link",
            crate,
            "-o",
            lib,
        ]
        fogona_radio = bool(radio_objects) and name == "radio"
        moto_radio = (target == "moto" and name == "radio") or fogona_radio
        version = int(test_versions.get(name, item.get("version", 1)))
        abi = radio_abi(5 if fogona_radio else 4, arch) if moto_radio else package_abi(item["id"], arch)
        if target == "moto" and name == "touch":
            abi = touch_assets_abi(arch)
        extra_hashes = []
        if target == "moto" and name == "touch":
            extra_hashes.append(cas.sha256_file(out / "touch-assets.bin"))
        extra_hashes.extend(cas.sha256_file(o) for o in (radio_objects if name == "radio" else ()) )
        extra_hashes.extend(cas.sha256_file(o) for o in (fingerprint_objects if name == "fingerprint" else ()))
        extra_hashes.extend(cas.sha256_file(v) for v in modules.values())
        if name == "open":
            bear_tar = repo / "build/sel4/downloads/bearssl-0.6.tar.gz"
            if bear_tar.is_file():
                extra_hashes.append(cas.sha256_file(bear_tar))
        elif name in ("bluetooth", "radio"):
            bear_tar = repo / "build/sel4/downloads/bearssl-0.6.tar.gz"
            if bear_tar.is_file():
                extra_hashes.append(cas.sha256_file(bear_tar))
        link_script_text = (
            ld_text.replace(".bss (NOLOAD)", ". = 0x02800000; .bss (NOLOAD)")
            + f'\nASSERT(SIZEOF(.bss) <= {(0x100000 if fogona_radio else 0x30000):#x}, "Radio private RAM exceeded")\n'
        ) if moto_radio else ld_text
        pub_hex = package_signer.keys[package_signer.key_id].hex()
        comp_digest = hashlib.sha256(json.dumps({
            "v": 1,
            "name": name,
            "id": item["id"],
            "title": item.get("title", ""),
            "abi": abi,
            "version": version,
            "target": target,
            "arch": arch,
            "pub": pub_hex,
            "key_id": package_signer.key_id,
            "sign_cmd": package_signer.command or "",
            "rustc_ver": rustc_ver,
            "cc_ver": cc_ver,
            "ld_ver": ld_ver,
            "flags": [_norm_tok(x) for x in rustc_cmd if not str(x).startswith("--emit=dep-info=")],
            "common": [_norm_tok(x) for x in common_mapped + incs],
            "crate": crate_norm,
            "ld": link_script_text,
            "env": env_kv,
            "transport": transport_hash,
            "objs": obj_hashes,
            "extra": extra_hashes,
        }, sort_keys=True).encode()).hexdigest()[:20]

        comp_cas = cas.cas_dir(repo_res, "components", f"{name}-{comp_digest}")
        meta_path = comp_cas / "manifest.json"
        cas_a, cas_elf, cas_vpk = comp_cas / f"{name}.a", comp_cas / f"{name}.elf", comp_cas / f"{name}.vpk"

        def _hit():
            if not (meta_path.is_file() and cas_a.is_file() and cas_elf.is_file() and cas_vpk.is_file()):
                return False
            meta = json.loads(meta_path.read_text())
            if not cas.verify_closure(meta["deps"], repo_res, out_res):
                return False
            if (cas.sha256_file(cas_a) != meta["a"] or cas.sha256_file(cas_elf) != meta["elf"]
                    or cas.sha256_file(cas_vpk) != meta["vpk"]):
                return False
            for src_p, dst_p, expected_h in ((cas_a, lib, meta["a"]), (cas_elf, elf, meta["elf"]), (cas_vpk, vpk, meta["vpk"])):
                if not dst_p.is_file() or cas.sha256_file(dst_p) != expected_h:
                    cas.apfs_clone_file(src_p, dst_p)
            return True

        if _hit():
            return name

        with cas.cas_lock(comp_cas / ".lock"):
            if _hit():
                return name
            run(rustc_cmd, env=env_snapshot)
            dep_paths = list(cas.parse_dep_info(dep_file))
            tls_objects = []
            if name == "open":
                shim = dest / "open-sel4.o"
                shim_d = dest / "open-sel4.d"
                run([*common_mapped, *incs, "-DNDEBUG", "-std=gnu11", "-I", platform_include, "-MMD", "-MF", shim_d, "-c", repo / "runtime/open/sel4.c", "-o", shim], env=env_snapshot)
                dep_paths.extend(cas.parse_dep_info(shim_d))
                tls_objects.append(shim)
                sys.path.insert(0, str(repo / "services/radio"))
                from build_tls import build as build_crypto
                bearssl = build_crypto(repo, out, common_mapped)[1]
                crypto = dest / "sentinel-crypto.o"
                crypto_d = dest / "sentinel-crypto.d"
                run([*common_mapped, "-I", repo / "build/sel4/bearssl-0.6/inc", "-I", repo / "services/radio/freestanding",
                     "-MMD", "-MF", crypto_d, "-c", repo / "services/sentinel/crypto.c", "-o", crypto], env=env_snapshot)
                dep_paths.extend(cas.parse_dep_info(crypto_d))
                bt_crypto = dest / "bluetooth-crypto.o"
                bt_d = dest / "bluetooth-crypto.d"
                run([*common_mapped, "-I", repo / "build/sel4/bearssl-0.6/inc", "-I", repo / "services/radio/freestanding",
                     "-MMD", "-MF", bt_d, "-c", repo / "services/bluetooth/crypto.c", "-o", bt_crypto], env=env_snapshot)
                dep_paths.extend(cas.parse_dep_info(bt_d))
                tls_objects += [crypto, bt_crypto, bearssl]
            if name == "bluetooth":
                sys.path.insert(0, str(repo / "services/radio"))
                from build_tls import build as build_crypto
                bearssl = build_crypto(repo, out, common_mapped)[1]
                bt_crypto = dest / "bluetooth-service-crypto.o"
                bt_d = dest / "bluetooth-service-crypto.d"
                run([*common_mapped, "-I", repo / "build/sel4/bearssl-0.6/inc", "-I", repo / "services/radio/freestanding",
                     "-MMD", "-MF", bt_d, "-c", repo / "services/bluetooth/crypto.c", "-o", bt_crypto], env=env_snapshot)
                dep_paths.extend(cas.parse_dep_info(bt_d))
                tls_objects += [bt_crypto, bearssl]
            if name == "procmgr":
                shim = dest / "procmgr-sel4.o"
                shim_d = dest / "procmgr-sel4.d"
                run([*common_mapped, *incs, "-DNDEBUG", "-std=gnu11", "-I", platform_include, "-MMD", "-MF", shim_d, "-c", repo / "system/procmgr/sel4.c", "-o", shim], env=env_snapshot)
                dep_paths.extend(cas.parse_dep_info(shim_d))
                tls_objects.append(shim)
            if name == "radio" and target == "qemu" and radio_backend is None:
                sys.path.insert(0, str(repo / "services/radio"))
                from build_tls import build
                tls_objects = build(repo, out, common_mapped)
                platform_tls = dest / "tls-platform.o"
                pt_d = dest / "tls-platform.d"
                run([*common_mapped, "-I", repo / "services/radio/freestanding", "-MMD", "-MF", pt_d, "-c",
                     board / "tls_platform.c", "-o", platform_tls], env=env_snapshot)
                dep_paths.extend(cas.parse_dep_info(pt_d))
                tls_objects.append(platform_tls)
            if name == "radio" and target == "moto":
                sys.path.insert(0, str(board))
                from build_supplicant import objects as supplicant_objects
                from build_ip import objects as ip_objects
                sys.path.insert(0, str(repo / "services/radio"))
                from build_tls import build
                tls_objects.extend(supplicant_objects(repo, out, common_mapped))
                tls_objects.extend(ip_objects(repo, out, [*common_mapped, "-DVIOLET_WIDE_SOCKETS"] if arch == "aarch64" else common_mapped))
                tls_objects.extend(build(repo, out, common_mapped))
                eap_tls = dest / "eap-tls.o"
                run([*common_mapped, "-I", repo / "build/sel4/bearssl-0.6/inc", "-I", repo / "services/radio/freestanding",
                     "-c", board / "eap_tls_bearssl.c", "-o", eap_tls], env=env_snapshot)
                tls_objects.append(eap_tls)
            if name == "radio":
                tls_objects.extend(radio_objects)
            if name == "fingerprint":
                tls_objects.extend(fingerprint_objects)
            link_script = script
            if moto_radio:
                link_script = dest / "radio.ld"
                if not link_script.is_file() or link_script.read_text() != link_script_text:
                    link_script.write_text(link_script_text)
            run([
                ld_path,
                "--gc-sections",
                *link_flags(arch),
                "-T",
                link_script,
                "--start-group",
                transport,
                *objects,
                *tls_objects,
                lib,
                "--end-group",
                "-o",
                elf,
            ], env=env_snapshot)
            code_size, image = package_image(elf.read_bytes(), 0x02800000 if moto_radio else None)
            if "entry" in item:
                image += b"APP1" + item["title"].encode("ascii").ljust(16, b"\0")
                if len(image) > 65512:
                    raise ValueError("application exceeds 64 KiB package slot")
            if target == "moto" and name == "touch":
                image += hashlib.sha256((out / "touch-assets.bin").read_bytes()).digest()
            window = package_window(item["id"])
            if len(image) > window:
                raise SystemExit(f"{name}: {len(image):#x} bytes, over its {window:#x}-byte package window")
            header = struct.pack(
                "<4s5I",
                b"VPK2",
                abi,
                item["id"],
                code_size,
                len(image),
                binascii.crc32(image),
            )
            vpk.write_bytes(package_signer.sign(header + image, version))
            closure = cas.encode_closure(dep_paths, repo_res, out_res)
            if closure is not None and not package_signer.command:
                cas.apfs_clone_file(lib, cas_a)
                cas.apfs_clone_file(elf, cas_elf)
                cas.apfs_clone_file(vpk, cas_vpk)
                tmp_m = meta_path.with_name(f".manifest.{os.getpid()}.tmp")
                tmp_m.write_text(json.dumps({
                    "a": cas.sha256_file(cas_a),
                    "elf": cas.sha256_file(cas_elf),
                    "vpk": cas.sha256_file(cas_vpk),
                    "deps": closure,
                }))
                os.replace(tmp_m, meta_path)
            return name

    from concurrent.futures import ThreadPoolExecutor
    selected_items = [
        item for item in sorted(manifest, key=lambda item: item["name"] != "open")
        if not only or item["name"] == only
    ]
    with ThreadPoolExecutor(min(len(selected_items) or 1, os.cpu_count() or 1)) as pool:
        list(pool.map(_build_component, selected_items))
    if only:
        return
    from package_format import factory_limit, pack

    (out / "catalog.bin").write_bytes(
        pack([(dest / (n + ".vpk")).read_bytes() for n in names], limit=factory_limit(target, arch), arch=arch)
    )
