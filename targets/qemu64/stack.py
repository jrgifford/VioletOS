"""Build the VioletOS system itself for AArch64 on QEMU virt: the supervisor, its
services, the Open Runtime and Sentinel as signed AArch64 packages, and the open
apps for aarch64 Linux, on the same delta-checked 64-bit kernel and entry stub
as the bring-up image.

    python3 targets/qemu64/stack.py [--out DIR]     default build/sel4/qemu-aarch64
    make qemu-image                                 the same (the default QEMU image)
    VIOLET_ARCH=aarch64 python3 tools/run.py VIEWER boots it

It is the QEMU half of platform/sel4/loader/build.py with one architecture
parameter: every compiler, linker and package step is the AArch32 build's, for
VIOLET_ARCH=aarch64 (image/packages/violet_arch.py). Packages carry AArch64 in
their signed ABI word (image/packages/package_format.py ARCH_ABI), so this
supervisor and the AArch32 one each refuse the other's.

Verified boot is the AArch32 QEMU loader's (verify.c in the entry stub: a
signed manifest for the kernel and the supervisor, the rollback floor).
The user timer is the timekeeper's alone (kernel/sel4/aarch64/ellis-timer.patch);
a kernel without the grant has none, and differences.json, which
test_system.py --arch aarch64 prints and checks, then says so. Not here yet:
parts of the 64-bit app ABI (violet_arch.APP_ABI_UNPORTED). The build
stops, naming the reason, where a layer is not ported (violet_arch.UNPORTED),
and the release gate (tools/elf_check.py, which reads ELF64) refuses any app
it would not load. Apps whose toolchain is missing (an AArch64 musl and Python
from tools/build_python.py, Rust's aarch64-unknown-linux-musl) are skipped and named.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "targets/board"))
sys.path.insert(0, str(REPO / "image/packages"))
sys.path.insert(0, str(REPO / "tools"))
import board as boards  # noqa: E402
import violet_build_cas as cas  # noqa: E402
import violet_toolchain as tc  # noqa: E402


def module(name, path):
    """Load `path` as `name`: two build.py files (this target's and the package builder) take part."""
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded

ARCH = "aarch64"
# The root task's window from its link base: image, built-in catalog, stack.
# The handsets' size (their build64.py and build.py), in the board's 4 MiB root
# region: a catalog of package_format.py FACTORY_LIMIT leaves over a MiB of it,
# so the build stops at that limit long before the stack is short.
ROOT_BYTES = 0x300000


def rust_flags(rustc, board, out=None):
    return [rustc, "--edition=2021", "--target=" + boards.ARCHES[board["arch"]]["rust_target"], "-Cpanic=abort",
            "-Copt-level=s", "-Ccodegen-units=1", "-Ctarget-cpu=" + board["cpu"],
            *cas.rust_remap_flags(REPO, out, sysroot=cas.rust_sysroot(rustc))]


def find_rustc(target):
    """A rustc with `target`'s standard library via tools/violet_toolchain.py."""
    rustc = tc.find_rustc(target, repo=REPO)
    if rustc is not None:
        return str(rustc)
    sys.exit(f"No rustc with the {target} target: rustup target add {target} (or python3 targets/qemu64/toolchain.py)")


def build(out):
    os.environ["VIOLET_ARCH"] = ARCH
    import violet_arch
    # Before minutes of kernel build: stop now if the components cannot be built for this architecture.
    violet_arch.require_components()
    image = module("qemu64_image_build", HERE / "build.py")
    packages = module("violet_package_build", REPO / "image/packages/build.py")
    board = boards.load("qemu64")
    if board["arch"] != ARCH:
        sys.exit(f"the qemu64 board is {board['arch']}, not {ARCH}")
    out.mkdir(parents=True, exist_ok=True)
    out = out.resolve()
    bearssl = REPO / "build/sel4/bearssl-0.6"
    if not bearssl.is_dir():
        sys.exit(f"{bearssl} is missing: make qemu-image fetches it (pinned, kernel/sel4/build.py)")
    # Branch B (`initfs.cpio`) is completely independent of kernel/packages/root: run in an isolated subprocess!
    extra_apps = [str(HERE / "test-apps")] + [d for d in os.environ.get("VIOLET_OPEN_EXTRA_APPS", "").split(":") if d]
    initfs_env = dict(os.environ, VIOLET_ARCH=ARCH, VIOLET_OPEN_EXTRA_APPS=":".join(extra_apps))
    initfs_proc = subprocess.Popen(
        [sys.executable, str(REPO / "tools/build_initfs.py"), str(out / "initfs.cpio"), "--arch", ARCH],
        cwd=REPO, env=initfs_env,
    )
    kernel = None
    try:
        kernel = image.build_kernel(board, out)
        cc, incs = image.kernel_tools(kernel)
        headers = [p.read_text() for inc in incs for p in Path(inc[2:]).glob("**/gen_config.h")]
        try:
            timer = image.layout.user_timer((Path(kernel) / "CMakeCache.txt").read_text(), headers)
        except ValueError as why:
            sys.exit(f"qemu-aarch64: {why}")
        ld, objcopy = (image._llvm_sibling(cc, n) for n in ("ld.lld", "llvm-objcopy"))
        rustc = find_rustc(boards.ARCHES[ARCH]["rust_target"])
        c_remap = cas.c_remap_flags(REPO, out)
        common = [cc, *violet_arch.clang_flags(), "-mstrict-align", "-Oz", "-ffreestanding", "-fno-builtin",
                  "-fno-stack-protector", "-fno-unwind-tables", "-fno-asynchronous-unwind-tables", "-fno-pic",
                  "-ffunction-sections", "-fdata-sections", *c_remap]
        platform_include = REPO / "platform/sel4/include"
        loader = REPO / "platform/sel4/loader"
        # Match kernel/sel4/aarch64/build.py `cores("qemu")` = board["cores"] (4) unless VIOLET_CORES overrides.
        defines = ["-DNDEBUG", f"-DROOT_BYTES={ROOT_BYTES:#x}", "-DVIOLET_CORES=" + str(image.cores(board)),
                   "-DVIOLET_QEMU"]

        def run(command, **kwargs):
            subprocess.run([str(c) for c in command], cwd=out, check=True, **kwargs)

        sys.path.insert(0, str(REPO / "services/touch"))
        from firmware import prepare
        prepare(out, "qemu", None)
        os.environ["VIOLET_FIRMWARE_RS"] = str(out / "firmware.rs")
        os.environ["VIOLET_CATALOG_VOLUME_RS"] = str(REPO / "system/package-manager/catalog_volume.rs")

        from concurrent.futures import ThreadPoolExecutor
        shims = []
        shim_sources = [REPO / "services/touch/events.c", REPO / "services/storage/storage_ipc.c",
                        REPO / "platform/sel4/board/watchdog.c", REPO / "targets/qemu/fixture.c", loader / "strings.c"]
        with ThreadPoolExecutor(len(shim_sources)) as pool:
            def _compile_shim(source):
                obj = out / ("component-" + source.name + ".o")
                run(common + incs + defines + ["-DVIOLET_COMPONENT", "-I", out, "-I", platform_include, "-std=gnu11", "-c", source, "-o", obj])
                return obj
            shims = list(pool.map(_compile_shim, shim_sources))
        packages.components(REPO, out, cc, common, incs, rustc, shims, None, None, None, "qemu")

        (out / "catalog.S").write_text('.section .rodata.catalog,"a"\n.balign 4\n.global builtin_catalog,builtin_catalog_end\n'
                                       'builtin_catalog: .incbin "catalog.bin"\nbuiltin_catalog_end:\n.balign 4\n'
                                       '.global recovery_manager\nrecovery_manager: .incbin "packages/package_manager.vpk"\n')
        run(common + ["-c", out / "catalog.S", "-o", "catalog.o"])
        from sign import config as signing_config, write_keys, summary as sign_summary
        signer = signing_config(REPO, "qemu")
        os.environ["VIOLET_PACKAGE_KEYS_RS"] = str(write_keys(signer, out))
        sys.path.insert(0, str(REPO / "services/radio"))
        from build_tls import build as build_crypto
        bearssl_objs = build_crypto(REPO, out, common)
        rust = rust_flags(rustc, board, out)
        rustc_ver = cas.tool_version(rustc, "-vV")
        repo_res, out_res = REPO.resolve(), out.resolve()

        def _cas_rust_step(tag, cmd_args, src_path, out_name, extra_env_vars=()):
            out_file = out / out_name
            dep_file = out / (out_name + ".d")
            env_hashes = {k: cas.sha256_file(os.environ[k]) if os.environ.get(k) and Path(os.environ[k]).is_file() else os.environ.get(k, "")
                          for k in extra_env_vars}
            norm = [str(x).replace(str(out_res), "/violet-out").replace(str(REPO), "/violet") for x in cmd_args]
            k = hashlib.sha256(json.dumps({
                "tag": tag, "ver": rustc_ver, "cmd": norm, "env": env_hashes,
                "src": cas.sha256_file(src_path),
            }, sort_keys=True).encode()).hexdigest()[:16]
            cdir = cas.cas_dir(REPO, "root64", f"{tag}-{k}")
            meta_p = cdir / "meta.json"
            cfile = cdir / out_name
            if meta_p.is_file() and cfile.is_file():
                meta = json.loads(meta_p.read_text())
                if cas.verify_closure(meta["deps"], repo_res, out_res) and cas.sha256_file(cfile) == meta["sha256"]:
                    cas.apfs_clone_file(cfile, out_file)
                    return
            with cas.cas_lock(cdir / ".lock"):
                run(rust + cmd_args + [f"--emit=dep-info={dep_file},link", src_path, "-o", out_file])
                closure = cas.encode_closure(cas.parse_dep_info(dep_file), repo_res, out_res)
                if closure is not None:
                    cas.apfs_clone_file(out_file, cfile)
                    meta_p.write_text(json.dumps({"sha256": cas.sha256_file(cfile), "deps": closure}))

        with ThreadPoolExecutor(4) as pool:
            f_verify_c = pool.submit(run, common + ["-I", bearssl / "inc", "-I", REPO / "services/radio/freestanding", "-c",
                                                   REPO / "system/package-manager/verify_crypto.c", "-o", "verify-crypto.o"])
            f_pkg_v = pool.submit(_cas_rust_step, "pkg-verify", ["--crate-type=lib", "--emit=obj"],
                                  REPO / "system/package-manager/verify.rs", "package-verify.o", ("VIOLET_PACKAGE_KEYS_RS",))
            f_vol = pool.submit(_cas_rust_step, "volume", ["--crate-type=staticlib", "--cfg", "package_volume", "--cfg", "large_catalog"],
                                REPO / "system/package-manager/volume.rs", "volume.a", ("VIOLET_CATALOG_VOLUME_RS",))
            f_entry = pool.submit(run, common + [f"-DROOT_BYTES={ROOT_BYTES:#x}", "-c", loader / "root64.S", "-o", "supervisor-entry.o"])
            f_strings = pool.submit(run, common + incs + defines + ["-I", out, "-I", platform_include, "-std=gnu11", "-c", loader / "strings.c", "-o", "strings.o"])
            f_sup = pool.submit(run, common + incs + defines + ["-I", out, "-I", platform_include, "-std=gnu11", "-c", REPO / "system/supervisor/supervisor.c", "-o", "supervisor.o"])
            f_loader_v = pool.submit(_cas_rust_step, "loader-verified", ["--crate-type=staticlib"],
                                     REPO / "boot/loader/verified_lib.rs", "loader-verified.a")
            for fut in (f_verify_c, f_pkg_v, f_vol, f_entry, f_strings, f_sup, f_loader_v):
                fut.result()

        root_va = boards.number(board["memory"]["regions"]["root"]["va"], "root va")
        if root_va != 0x100000:
            sys.exit(f"the supervisor's AArch64 entry (platform/sel4/loader/root64.S) puts its stack above 0x100000, not {root_va:#x}")
        (out / "root.ld").write_text(f"ENTRY(_start)\nSECTIONS {{ . = {root_va:#x}; .image : {{ KEEP(*(.entry)) *(.text*) *(.rodata*) "
                                     ". = ALIGN(4096); writable_start = .; *(.data*) *(.got*) *(.bss*) *(COMMON) image_end = .; } "
                                     "/DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) } }")
        run([ld, "--gc-sections", "-z", "max-page-size=4096", "-T", "root.ld", "supervisor-entry.o", "supervisor.o", "strings.o",
             "volume.a", "catalog.o", "package-verify.o", "verify-crypto.o", bearssl_objs[1], "-o", "root.elf"])
        run([objcopy, "-O", "binary", "root.elf", "root.bin"])
        root = (out / "root.bin").read_bytes()
        print(f"root.bin: {len(root)} bytes, {ROOT_BYTES - len(root)} left for the root stack (at least 8192 required)")
        if len(root) > ROOT_BYTES - 8192:
            sys.exit(f"root.bin is {len(root)} bytes: under 8192 bytes would be left for the root task's stack")
        print(sign_summary(signer))
    except BaseException:
        if initfs_proc.poll() is None:
            initfs_proc.terminate()
        initfs_proc.wait()
        raise

    if initfs_proc.wait() != 0:
        raise SystemExit(f"build_initfs.py failed with exit code {initfs_proc.returncode}")

    from boot_manifest import build as boot_manifest, verify as check_boot_manifest, system_version
    bind_apps = signer.release or os.environ.get("VIOLET_BOOT_BIND_APPS") == "1"
    apps = (out / "initfs.cpio").read_bytes() if bind_apps else None
    try:
        boot_version = system_version(root, os.environ.get("VIOLET_SYSTEM_VERSION"), signer.release)
    except ValueError as e:
        sys.exit(f"verified boot: {e}")

    def verify(kernel_image, root_window):
        signed = boot_manifest(signer, boot_version, kernel_image, root_window, apps)
        check_boot_manifest(signed, signer.keys, "qemu", kernel_image, root_window, apps, require_apps=signer.release)
        return signed, ["loader-verified.a", "verify-crypto.o", bearssl_objs[1], "strings.o"]

    entry = image.symbols(image._llvm_sibling(cc, "llvm-nm"), out / "root.elf")["_start"]
    kernel_bytes = image.boot_image(out, board, kernel, root.ljust(ROOT_BYTES, b"\0"), entry, image.c_flags(cc, board), run, verify)
    print("Verified boot: the entry stub checks the kernel and the root task" +
          (" and the /apps image." if bind_apps else "; the /apps image is NOT bound (developer image)."))

    differences = image.layout.differences(timer)
    (out / "differences.json").write_text(json.dumps({"verified_boot": True, "boot_apps_bound": bind_apps, "user_timer": timer,
                                                      "differences": differences}, indent=2) + "\n")
    print(f"qemu-aarch64: kernel {kernel_bytes} bytes, supervisor {len(root)} bytes")
    for d in differences:
        print(f"qemu-aarch64: security difference from AArch32: {d}")
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=REPO / "build/sel4/qemu-aarch64")
    build(parser.parse_args().out)


if __name__ == "__main__":
    main()
