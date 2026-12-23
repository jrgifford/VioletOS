"""Compile every service package for AArch64, the way image/packages/build.py builds them for AArch32.

    python3 services/check_aarch64.py [--open] [--no-link] [--if-available]

What it proves, in seconds and without a kernel build or an emulator:

1. Rust. Each component crate (the same `#[path]` modules, cfgs and panic
   handler build.py writes) compiles with one rustc for aarch64-unknown-none,
   with full code generation (staticlib), for both the QEMU and the handset
   component sets. Errors here are CP15 code, `cfg(target_arch = "arm")`-only
   items and anything else the 64-bit target does not have.
2. C. Every C file linked into a package (runtime/transport.c, the touch and
   storage shims, the board shims, BearSSL and its glue, the Sentinel's and
   the package verifier's crypto) compiles with clang for aarch64-none-elf
   against the AArch64 kernel's generated libsel4, with the warnings that mark
   a word-size bug made errors: a 32-bit object handed to a seL4_Word pointer
   (an 8-byte store into 4 bytes) and a 32-bit asm operand for a 64-bit
   register. Skipped, with a note, when the AArch64 kernel's build directory
   (build/tests/aarch64/qemu64, made by `make qemu64-image`) is absent.
3. Link (QEMU set). Each package links at 0x100000 with the AArch64 form of
   component.ld, its .text starts there, and its image fits the package window
   the supervisor gives that identity (package_format.package_window). The
   sizes are printed beside the AArch32 packages of the last QEMU build.

Nothing it writes leaves build/tests/aarch64-services. It changes no build:
the packages are made by image/packages/build.py (for AArch64 through
targets/qemu64/stack.py); this is the seconds-long compile check of the same
crates that make test-unit runs. The crate table below must stay in step
with build.py's; a component added there and not here is reported.
"""
from concurrent.futures import ThreadPoolExecutor
import argparse
import fcntl
import glob
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "build/tests/aarch64-services"
TARGET = "aarch64-unknown-none"
KERNEL = REPO / "build/tests/aarch64/qemu64/kernel"
sys.path.insert(0, str(REPO / "image/packages"))
sys.path.insert(0, str(REPO / "tools"))
import violet_arch  # noqa: E402
from package_format import package_window  # noqa: E402
from run_unit_tests import CompileCAS, write_if_changed  # noqa: E402

# The AArch64 form of build.py's component.ld. The same layout (.entry first
# at 0x100000, code and constants, then data, then zeroed data) plus the
# AArch64 unwind tables in the discard list; the linker is also told 4 KiB
# pages (-z max-page-size), as lld's AArch64 default is 64 KiB.
LINK_SCRIPT = """ENTRY(process_entry)
SECTIONS {
 . = 0x100000;
 .text : { KEEP(*(.entry)) *(.text*) *(.rodata*) . = ALIGN(4096); }
 .data : { *(.data*) *(.got*) }
 .bss (NOLOAD) : { *(.bss*) *(COMMON) }
 image_end = .;
 /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) *(.eh_frame*) *(.eh_frame_hdr*) }
}"""

# Package identities (image/catalog/components.json, plus the two build.py adds).
IDENTITY = {"package_manager": 9, "usb-diagnostics": 21}


def rustc():
    """A rustc whose toolchain has aarch64-unknown-none: $RUSTC_AARCH64, else one under build/."""
    if os.environ.get("RUSTC_AARCH64"):
        return Path(os.environ["RUSTC_AARCH64"])
    for candidate in (os.environ.get("HOST_RUSTC"), shutil.which("rustc")):
        if not candidate:
            continue
        root = subprocess.run([candidate, "--print", "sysroot"], capture_output=True, text=True).stdout.strip()
        if root and (Path(root) / "lib/rustlib" / TARGET).is_dir():
            return Path(candidate)
    common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"], cwd=REPO,
                            capture_output=True, text=True).stdout.strip()
    roots = [REPO / "build"] + ([Path(common).parent / "build"] if common else [])
    for root in roots:
        for std in sorted(glob.glob(str(root / "*/rustup/toolchains/*/lib/rustlib" / TARGET))):
            tool = Path(std).parents[2] / "bin/rustc"
            if tool.exists():
                return tool
    return None


def generated(out):
    """The inputs build.py generates before it compiles: glyphs, touch fixture firmware, test package keys."""
    out.mkdir(parents=True, exist_ok=True)
    glyphs = (REPO / "src/glyphs.h").read_text()
    alphabet = re.search(r'alphabet\[\] = "([^"]+)"', glyphs)[1]
    rows = re.findall(r"\{([\d, ]+)\}", glyphs)
    write_if_changed(
        out / "glyphs.rs",
        ('const ALPHABET:&[u8]=b"' + alphabet + '";\nconst GLYPHS:&[[u8;5]]=&['
         + ",".join("[" + row + "]" for row in rows) + "];").encode(),
    )
    sys.path.insert(0, str(REPO / "services/touch"))
    from firmware import prepare
    # The QEMU fixture firmware stands in on both sets: the crate's code is
    # the same, only the bytes it carries differ.
    prepare(out, "qemu", None)
    # No key is trusted by these builds; they are never loaded.
    write_if_changed(
        out / "package_keys.rs",
        b"pub const TARGET: u32 = 0;\npub const RELEASE: bool = false;\npub const KEYS: &[(u32, [u8; 65])] = &[];\n",
    )
    env = dict(os.environ, VIOLET_GLYPHS_RS=str(out / "glyphs.rs"), VIOLET_FIRMWARE_RS=str(out / "firmware.rs"),
               VIOLET_CATALOG_VOLUME_RS=str(REPO / "system/package-manager/catalog_volume.rs"),
               VIOLET_PACKAGE_KEYS_RS=str(out / "package_keys.rs"))
    env.setdefault("VIOLET_BUILD_EPOCH", "1795000000")
    return env


def crates(target, out, with_open):
    """(name, identity, crate text, rustc flags) for each component: build.py's table."""
    board = REPO / "targets" / ("moto-g-pure" if target == "moto" else "qemu")
    scripts = {
        "launcher": REPO / "apps/launcher/process.rs",
        "runtime": REPO / "runtime/process.rs",
        "display": REPO / "services/display/process.rs",
        "radio": REPO / "services/radio/process.rs",
        "power": REPO / "services/power/process.rs",
        "audio": REPO / "services/audio/process.rs",
        "camera": REPO / "services/camera/process.rs",
        "open": REPO / "runtime/open/mod.rs",
        "sentinel": REPO / "system/sentinel/process.rs",
        "procmgr": REPO / "system/procmgr/process.rs",
        "net": REPO / "services/net/process.rs",
        "bluetooth": REPO / "services/bluetooth/process.rs",
        "files": REPO / "services/files/process.rs",
        "package_manager": REPO / "system/package-manager/process.rs",
    }
    if target == "moto":
        scripts["radio"] = board / "radio.rs"
        scripts["usb-diagnostics"] = REPO / "services/usb-diagnostics/process.rs"
    manifest = json.loads((REPO / "image/catalog/components.json").read_text())
    for item in manifest:
        if "entry" in item:
            scripts[item["name"]] = REPO / item["entry"]
    if target == "moto":
        manifest.append({"id": 21, "name": "usb-diagnostics"})
        keep = {"launcher", "runtime", "touch", "display", "storage", "power", "radio", "usb-diagnostics",
                "audio", "open", "camera", "sentinel", "procmgr", "net", "bluetooth", "files"}
        manifest = [item for item in manifest if item["name"] in keep]
    manifest.append({"id": 9, "name": "package_manager"})
    result = []
    for item in manifest:
        name = item["name"]
        if name == "open" and not with_open:
            continue
        modules = {"protocol": REPO / "runtime/protocol.rs"}
        if name in ("power", "audio", "camera"):
            modules[name + "_backend"] = board / (name + ".rs")
        if name == "camera" and target == "moto":
            tables = out / "sensor_tables.rs"
            sys.path.insert(0, str(REPO / "tools"))
            import sensor_tables
            downloads = REPO / "build/downloads"
            if not all((downloads / Path(path).name).exists() for path, _, _ in sensor_tables.SOURCES.values()):
                print(f"{target} camera: skipped, Motorola's sensor tables are not in build/downloads")
                continue
            sensor_tables.generate(tables, downloads)
            modules["sensor_tables"] = tables
        if name in scripts:
            modules["process"] = scripts[name]
        if name == "launcher" or "entry" in item:
            modules.update(sdk=REPO / "runtime/sdk.rs", drawing=REPO / "apps/drawing.rs")
        if name == "open":
            # The real key is the companion's; a fixed test point is enough to compile.
            key = out / "companion_key.rs"
            write_if_changed(key, b"pub const COMPANION_KEY: [u8; 65] = [4" + b",0" * 64 + b"];\n")
            modules["companion_key"] = key
        if name == "sentinel" and target == "moto":
            seal = out / "sentinel_key.rs"
            write_if_changed(seal, b"pub const SEAL_SECRET: [u8; 32] = [0; 32];\n")
            modules["sentinel_key"] = seal
        body = "process::run()"
        if name == "runtime":
            modules["lanes"] = REPO / "runtime/lanes.rs"
            modules["router"] = REPO / "runtime/router.rs"
            body = "if identity>=15 {lanes::work(identity-15+4)} else {process::run()}"
        if name == "touch":
            modules.update(touch=REPO / "services/touch/touch.rs", spi=REPO / "services/touch/spi.rs")
            body = 'unsafe { extern "C" {fn touch_task();} touch_task(); }'
        if name == "storage":
            modules.update(storage=REPO / "services/storage/storage.rs",
                           block=(board / "emmc.rs") if target == "moto" else REPO / "services/storage/block.rs",
                           journal=REPO / "services/storage/journal.rs",
                           blockdev=REPO / "services/storage/blockdev.rs")
            body = "storage::storage_task()"
        prelude = "extern crate alloc;\n" if name in ("open", "sentinel", "procmgr", "net", "bluetooth", "files") else ""
        text = ("#![no_std]\n#![allow(dead_code)]\n" + prelude
                + "".join(f"#[path={json.dumps(os.path.relpath(v, out))}] mod {k};\n" for k, v in modules.items())
                + '#[panic_handler] fn panic(_: &core::panic::PanicInfo)->!{unsafe{core::arch::asm!("udf #1",options(noreturn))}}\n'
                + '#[no_mangle] pub extern "C" fn component_main(identity:u32){let _=identity;' + body + "}\n")
        small = name in ("open", "sentinel", "procmgr", "net", "bluetooth", "files")
        # build.py links every AArch64 package with fat LTO.
        flags = ["-Copt-level=z" if small else "-Copt-level=s", "-Clto=fat", "-Ccodegen-units=1"]
        if target == "moto" and name in ("power", "open", "launcher", "display", "procmgr"):
            flags += ["--cfg", "moto_board"]
        if name == "open":
            flags += ["--cfg", "open_runtime"]
        if name == "files":
            flags += ["--cfg", "files_bridge"]
        if target == "qemu" and name == "audio":
            flags += ["--cfg", "qemu_vaud"]
        if name == "procmgr":
            # Its heap reports what is free (image/packages/build.py).
            flags += ["--cfg", "heap_free"]
        if name == "sentinel" and target != "moto":
            flags += ["--cfg", "device_root_key"]
        if target == "moto" and name == "storage":
            flags += ["--cfg", "boot_trace", "--cfg", "package_catalog", "--cfg", "disk_root_key"]
        result.append((name, item["id"], text, flags))
    return result


def compile_rust(cas, tool, env, target, out, crate):
    name, _, text, flags = crate
    source = out / (name + ".rs")
    write_if_changed(source, text.encode("utf-8"))
    lib = out / (name + ".a")
    log = out / (name + ".log")
    rel_src = os.path.relpath(source, REPO)
    compile_env = {
        k: env[k]
        for k in ("VIOLET_GLYPHS_RS", "VIOLET_FIRMWARE_RS", "VIOLET_CATALOG_VOLUME_RS",
                  "VIOLET_PACKAGE_KEYS_RS", "VIOLET_BUILD_EPOCH")
        if k in env
    }
    ok, stderr, _ = cas.compile_rustc(
        tool,
        ["--edition=2021", "--crate-type=staticlib", "--target=" + TARGET, "-Cpanic=abort", *flags, rel_src],
        lib, cwd=REPO, extra_env=compile_env, log_path=log, mode=0o644,
    )
    errors = len(re.findall(r"^error", stderr, re.M))
    return target, name, ok, errors


def kernel_compiler():
    """clang and the AArch64 libsel4 include flags, from the AArch64 kernel's own build commands."""
    tools_meta = KERNEL / "violet-kernel-tools.json"
    if tools_meta.is_file():
        data = json.loads(tools_meta.read_text())
        cc = Path(data.get("cc", ""))
        incs = data.get("incs", [])
        if cc.exists() and incs and all(a.startswith("-I") and Path(a[2:]).is_dir() for a in incs):
            return cc, incs
    if not (KERNEL / "build.ninja").exists() or not shutil.which("ninja"):
        return None
    commands = subprocess.run(["ninja", "-C", KERNEL, "-t", "commands", "sel4"], capture_output=True, text=True).stdout
    line = next((s for s in commands.splitlines() if " -c " in s and s.endswith("/sel4_bootinfo.c")), None)
    if not line:
        return None
    args = shlex.split(line)
    incs = [a for a in args if a.startswith("-I") and ("libsel4" in a or "autoconf" in a or "gen_config" in a)]
    # seL4's toolchain file runs the compiler through ccache when it finds one.
    return Path(args[1] if Path(args[0]).name == "ccache" else args[0]), incs


def c_flags(cc):
    """The QEMU package build's C flags (platform/sel4/loader/build.py `common`) with the AArch64 arch part.

    -mstrict-align is AArch64's -mno-unaligned-access: services touch device
    memory, where an unaligned access faults."""
    return [cc, *violet_arch.clang_flags({"VIOLET_ARCH": "aarch64"}), "-mstrict-align", "-Oz", "-ffreestanding",
            "-fno-builtin", "-fno-stack-protector", "-fno-unwind-tables", "-fno-pic", "-ffunction-sections",
            "-fdata-sections", "-Werror=incompatible-pointer-types", "-Werror=asm-operand-widths",
            "-Werror=implicit-function-declaration", "-Werror=int-conversion"]


def compile_c(cas, common, incs, out, with_open):
    """Compile every C file the QEMU packages link; return (component objects, per-package extras, failures)."""
    include = REPO / "platform/sel4/include"
    defines = ["-DNDEBUG", "-DROOT_BYTES=0x300000", "-DVIOLET_CORES=1", "-DVIOLET_QEMU"]
    sys.path.insert(0, str(REPO / "services/touch"))
    from firmware import prepare
    prepare(out, "qemu", None)  # firmware.h, for events.c
    c_flags_rest = [str(f) for f in common[1:]]
    cc_bin = str(common[0])

    def cc_job(spec):
        source, extra, name = spec
        obj = out / ((name or source.name) + ".o")
        log = out / ((name or source.name) + ".log")
        ok, err, _ = cas.compile_cc(cc_bin, [*c_flags_rest, *extra, "-c", str(source)], obj, cwd=REPO, mode=0o644, log_path=log)
        if not ok:
            first = err.strip().splitlines()[0] if err and err.strip() else "failed"
            return obj, f"{source.relative_to(REPO)}: {first}"
        return obj, None

    base_specs = [(REPO / "runtime/transport.c", [*incs, "-I", include], None)]
    for s in (REPO / "services/touch/events.c", REPO / "services/storage/storage_ipc.c",
              REPO / "platform/sel4/board/watchdog.c", REPO / "targets/qemu/fixture.c",
              REPO / "platform/sel4/loader/strings.c"):
        base_specs.append((s, [*incs, *defines, "-DVIOLET_COMPONENT", "-I", out, "-I", include, "-std=gnu11"], "component-" + s.name))

    bearssl = REPO / "build/sel4/bearssl-0.6"
    free = ["-I", REPO / "services/radio/freestanding"]
    has_bearssl = (bearssl / "src").exists()
    if has_bearssl:
        base_specs.extend([
            (REPO / "targets/qemu/tls_platform.c", free, None),
            (REPO / "services/sentinel/crypto.c", ["-I", bearssl / "inc", *free], None),
            (REPO / "system/package-manager/verify_crypto.c", ["-I", bearssl / "inc", *free], None),
            (REPO / "system/procmgr/sel4.c", [*incs, "-DNDEBUG", "-std=gnu11", "-I", include], "procmgr-sel4.c"),
            (REPO / "services/bluetooth/crypto.c", ["-I", bearssl / "inc", *free], "bluetooth-crypto.c"),
        ])
        if with_open:
            base_specs.append((REPO / "runtime/open/sel4.c", [*incs, "-DNDEBUG", "-std=gnu11", "-I", include], None))

    failures = []
    with ThreadPoolExecutor(min(len(base_specs), os.cpu_count() or 4)) as pool:
        c_results = list(pool.map(cc_job, base_specs))
    objs = []
    for obj, fail in c_results:
        objs.append(obj)
        if fail:
            failures.append(fail)

    extras = {}
    if has_bearssl:
        sys.path.insert(0, str(REPO / "services/radio"))
        from build_tls import build as build_tls
        try:
            OUT.mkdir(parents=True, exist_ok=True)
            with (OUT / ".build_tls.lock").open("a+") as lk:
                fcntl.flock(lk, fcntl.LOCK_EX)
                tls = build_tls(REPO, OUT, list(common))
        except subprocess.CalledProcessError as error:
            failures.append(f"BearSSL / services/radio/tls.c: {error}")
            tls = []
        platform_obj = objs[6]
        crypto_obj = objs[7]
        procmgr_obj = objs[9]
        bt_obj = objs[10]
        extras = {
            "radio": [*tls, platform_obj],
            "procmgr": [procmgr_obj],
            "bluetooth": [bt_obj, *tls[1:]],
        }
        if with_open:
            extras["open"] = [objs[11], crypto_obj, *tls[1:]]
    else:
        print("C: BearSSL sources absent (build/sel4/bearssl-0.6): radio, the Sentinel's crypto and the verifier not compiled")
    return objs[:6], extras, failures


def link(cc, out, name, identity, objects, extras):
    lib = out / (name + ".a")
    elf = out / (name + ".elf")
    run = subprocess.run([cc.with_name("ld.lld"), "--gc-sections", "-z", "max-page-size=4096", "-T", out / "component.ld",
                          "--start-group", *objects, *extras, lib, "--end-group", "-o", elf], capture_output=True, text=True)
    if run.returncode:
        return f"link failed: {run.stderr.strip().splitlines()[0]}"
    data = elf.read_bytes()
    if data[4] != 2 or int.from_bytes(data[18:20], "little") != 183:
        return "not an AArch64 ELF64"
    # The supervisor starts every package at its first byte: process_entry (.entry).
    if int.from_bytes(data[24:32], "little") != 0x100000:
        return f"not an AArch64 ELF64 entered at 0x100000 (entry {int.from_bytes(data[24:32], 'little'):#x})"
    rows, names = violet_arch.sections(data)
    strings = data[rows[names][4]: rows[names][4] + rows[names][5]]
    allocated = [r for r in rows if r[2] & 2 and r[5]]
    code = next(r for r in allocated if strings[r[0]:].split(b"\0")[0] == b".text")
    if code[3] != 0x100000 or code[5] % 4096:
        return f".text at {code[3]:#x}, {code[5]:#x} bytes"
    size = max(r[3] + r[5] for r in allocated) - 0x100000
    window = package_window(identity)
    old = REPO / "build/sel4/qemu/packages" / (name + ".vpk")
    before = f", AArch32 {old.stat().st_size:#x} (last build, with header)" if old.exists() else ""
    if size > window:
        return f"OVER: {size:#x} > its {window:#x} window"
    return f"{size:#x} bytes, fits its {window:#x} window{before}"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--open", action="store_true", help="also the Open Runtime (runtime/open), with fat LTO: slower")
    parser.add_argument("--no-link", action="store_true", help="Rust and C only")
    parser.add_argument("--targets", default="qemu,moto")
    parser.add_argument("--if-available", action="store_true",
                        help="succeed with a note when no toolchain has aarch64-unknown-none (make test-unit)")
    options = parser.parse_args()
    tool = rustc()
    if tool is None:
        message = f"no Rust toolchain with {TARGET}: set RUSTC_AARCH64, or add the target under build/*/rustup"
        if options.if_available:
            print("aarch64 services: skipped,", message)
            return
        raise SystemExit(message)
    cas = CompileCAS()
    targets = options.targets.split(",")
    target_data = {}
    all_jobs = []
    for target in targets:
        out = OUT / target
        out.mkdir(parents=True, exist_ok=True)
        env = generated(out)
        table = crates(target, out, options.open)
        expected = {c[0] for c in table}
        for old_a in out.glob("*.a"):
            if old_a.stem not in expected:
                old_a.unlink(missing_ok=True)
        target_data[target] = (out, table)
        for c in table:
            all_jobs.append((target, out, env, c))

    with ThreadPoolExecutor(os.cpu_count() or 4) as pool:
        results = list(pool.map(lambda j: compile_rust(cas, tool, j[2], j[0], j[1], j[3]), all_jobs))

    failed = []
    for target, name, ok, errors in results:
        out = target_data[target][0]
        log = out / (name + ".log")
        print(f"{target} {name}: " + ("ok" if ok else f"FAILED ({errors} errors, {log})"))
        if not ok:
            failed.append(f"{target} {name}")

    if "qemu" in target_data:
        out, table = target_data["qemu"]
        compiler = kernel_compiler()
        if compiler is None:
            print(f"C: skipped, no AArch64 kernel build at {KERNEL.relative_to(REPO)} (make qemu64-image makes one)")
        else:
            cc, incs = compiler
            objects, extras, failures = compile_c(cas, c_flags(cc), incs, out, options.open)
            for failure in failures:
                print("C FAILED:", failure)
            failed += failures
            print(f"C: {'ok' if not failures else f'{len(failures)} failed'} (transport, touch and storage shims, board shims, BearSSL and its glue, Sentinel and verifier crypto)")
            if not options.no_link and not failures:
                write_if_changed(out / "component.ld", LINK_SCRIPT.encode())
                link_items = [(n, i) for n, i, _, _ in table if (out / (n + ".a")).exists()]
                with ThreadPoolExecutor(min(len(link_items), os.cpu_count() or 4)) as pool:
                    verdicts = list(pool.map(
                        lambda item: (item[0], link(cc, out, item[0], item[1], objects, extras.get(item[0], []))),
                        link_items,
                    ))
                for name, verdict in verdicts:
                    print(f"link {name}: {verdict}")
                    if verdict.startswith(("link failed", "not", ".text", "OVER")):
                        failed.append(f"link {name}")
    if failed:
        raise SystemExit("aarch64 services: " + ", ".join(failed))
    print("aarch64 services: all compiled")


if __name__ == "__main__":
    main()
