"""Build the open apps' file system image: a cpio "newc" archive that QEMU loads
at 0x4a000000 for the Open Runtime. Each folder in apps/open becomes /apps/NAME.
A folder with main.rs is built as a static Rust std program for
armv7-unknown-linux-musleabihf, and one with main.go as a Go program for
linux/arm (GOARM=7); any other files are copied as they are, so a script with
a #! line runs without a build step.

VIOLET_ARCH=aarch64 builds the same image for AArch64 programs instead
(aarch64-unknown-linux-musl, Go linux/arm64, C against the AArch64 musl that
tools/build_python.py builds, Python from its AArch64 tree), for the AArch64
system's image (targets/qemu64/stack.py). ARCHES below holds every
architecture-specific choice; the AArch32 ones are the build's original values.
"""
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import glob
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
import violet_build_cas as cas
import violet_toolchain as tc
LIMIT = 0x06000000
TARGET = "armv7-unknown-linux-musleabihf"

# Both phones' cores are Cortex-A53s (QEMU runs -cpu max): tune for them and
# let rustc vectorize fills, copies and blends with NEON, which the
# armv7-unknown-linux-musleabihf target leaves off (docs/8ms-frame-pipeline-rfc.md).
CPU_FLAGS = ["-C", "target-cpu=cortex-a53", "-C", "target-feature=+neon"]

# Each architecture's app build. NEON is part of AArch64 (no feature to add);
# its atomics stay ARMv8.0 load/store-exclusive (no LSE, which the A53 lacks,
# and no run-time HWCAP probe), as for its C library (tools/build_python.py).
ARCHES = {
    "aarch32": {"target": TARGET, "cpu": CPU_FLAGS,
                "cflags": "--target=armv7-linux-musleabihf -march=armv7-a -mfpu=neon -mfloat-abi=hard",
                "c_flags": ["--target=armv7-linux-musleabihf", "-march=armv7-a", "-mfpu=vfpv3-d16", "-mfloat-abi=hard"],
                "go": {"GOARCH": "arm", "GOARM": "7"}, "loader": "lib/ld-musl-armhf.so.1",
                "seal": ROOT / "build/open-toolchain/relro-seal.o", "elf": (1, 40)},
    "aarch64": {"target": "aarch64-unknown-linux-musl",
                "cpu": ["-C", "target-cpu=cortex-a53", "-C", "target-feature=-outline-atomics"],
                "cflags": "--target=aarch64-linux-musl -march=armv8-a -mcpu=cortex-a53 -mno-outline-atomics",
                "c_flags": ["--target=aarch64-linux-musl", "-march=armv8-a", "-mcpu=cortex-a53", "-mno-outline-atomics"],
                "go": {"GOARCH": "arm64"}, "loader": "lib/ld-musl-aarch64.so.1",
                "seal": ROOT / "build/open-toolchain/aarch64/relro-seal.o", "elf": (2, 183)},
}


def arch_of(arch=None):
    """`arch`, or VIOLET_ARCH (aarch64 unless set)."""
    if arch is None:
        pkg_dir = ROOT / "image/packages"
        if (pkg_dir / "violet_arch.py").is_file():
            sys.path.insert(0, str(pkg_dir))
            import violet_arch
            arch = violet_arch.selected()
        else:
            arch = os.environ.get("VIOLET_ARCH") or "aarch64"
    return arch


def app(arch=None):
    return ARCHES[arch_of(arch)]


def toolchain(target=TARGET):
    """rustc with the musl target installed, and the linker (ld.lld or rust-lld) that ships with it."""
    rustc = tc.find_rustc(target, repo=ROOT)
    if rustc is not None:
        sysroot = tc.rust_sysroot(rustc)
        host = tc.rust_host(rustc) or ""
        if sysroot:
            return Path(rustc), lld_for(sysroot, host, rustc=rustc)
        lld, _ = tc.find_lld(rustc, repo=ROOT)
        if lld is not None:
            return Path(rustc), lld
    raise SystemExit(f"Install the Rust target first: rustup target add {target}"
                     + (" (or python3 targets/qemu64/toolchain.py)" if target != TARGET else ""))


def lld_for(sysroot, host, env=None, rustc=None):
    """The linker for musl targets: the hermetic toolchain's ld.lld when using
    the hermetic rustc, otherwise the toolchain's rust-lld (adding sysroot/lib
    to DYLD_FALLBACK_LIBRARY_PATH when it dynamically links libLLVM)."""
    target_env = os.environ if env is None else env
    root = tc.find_toolchain_root(ROOT, target_env)
    hermetic_rustc = bool(root and rustc and Path(rustc).parent == Path(root) / "bin")
    if root and (hermetic_rustc or os.path.normpath(str(sysroot)) == os.path.normpath(str(root))):
        cand = Path(root) / "bin/ld.lld"
        if cand.is_file():
            return cand
    lib = str(Path(sysroot) / "lib")
    paths = [p for p in target_env.get("DYLD_FALLBACK_LIBRARY_PATH", "").split(":") if p]
    if lib not in paths:
        target_env["DYLD_FALLBACK_LIBRARY_PATH"] = ":".join(paths + [lib])
    return Path(sysroot) / "lib/rustlib" / host / "bin/rust-lld"


def pie():
    """Whether programs are built position-independent (the default; VIOLET_OPEN_PIE=0 turns it off)."""
    return os.environ.get("VIOLET_OPEN_PIE") != "0"


def _cargo_dev_profile_env(env):
    """In non-release builds, allow faster thin-LTO / multi-CGU codegen while preserving VIOLET_RELEASE=1 parity."""
    if env.get("VIOLET_RELEASE") != "1" and env.get("VIOLET_RELEASE_PARITY") != "1":
        env.setdefault("CARGO_PROFILE_RELEASE_LTO", "thin")
        env.setdefault("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "4")


def relro_seal(out=None, arch="aarch32"):
    """tools/relro_seal.rs as an object for every static PIE's link (its
    .init_array entry makes PT_GNU_RELRO read-only before main), built with
    the apps' rustc when the source is newer than the object. An object with
    no .init_array entry seals nothing, so the build stops rather than link it."""
    a = ARCHES[arch]
    source = ROOT / "tools/relro_seal.rs"
    rustc, _ = toolchain(a["target"])
    rustc_ver = cas.tool_version(rustc, "-vV")
    rustc_sys = cas.rust_sysroot(rustc)
    key = hashlib.sha256("\0".join([
        "relro-seal-v1", arch, a["target"], rustc_ver, cas.sha256_file(source),
    ]).encode()).hexdigest()[:16]
    cas_dir_p = cas.cas_dir(ROOT, "initfs")
    cas_obj = cas_dir_p / f"relro-{key}.o"
    cas_sha = cas_dir_p / f"relro-{key}.sha256"
    requested = Path(out or a["seal"])
    if not tc.is_writable_dir(requested.parent):
        out = cas_obj if cas.cas_writable(cas_dir_p) else Path(tempfile.gettempdir()) / f"violet-relro-{key}.o"
    else:
        out = requested
    if cas_obj.is_file() and cas_sha.is_file() and cas.sha256_file(cas_obj) == cas_sha.read_text().strip():
        expected = cas_sha.read_text().strip()
        if not out.is_file() or cas.sha256_file(out) != expected:
            cas.apfs_clone_file(cas_obj, out)
        return out
    with cas.cas_lock(cas_obj.with_suffix(".lock")):
        if cas_obj.is_file() and cas_sha.is_file() and cas.sha256_file(cas_obj) == cas_sha.read_text().strip():
            cas.apfs_clone_file(cas_obj, out)
            return out
        out.parent.mkdir(parents=True, exist_ok=True)
        part = out.with_name(f"{out.name}.{os.getpid()}")
        subprocess.run([rustc, "--edition=2021", "--crate-type=lib", "--emit=obj", "-C", "opt-level=2",
                        "-C", "panic=abort", "-C", "relocation-model=pic", "-C", "codegen-units=1",
                        "--target", a["target"], *cas.rust_remap_flags(ROOT, sysroot=rustc_sys),
                        source, "-o", part], check=True)
        if arch != "aarch32" and not seals(part.read_bytes()):
            part.unlink()
            raise SystemExit(f"tools/relro_seal.rs built for {a['target']} has no .init_array entry: "
                             "it would leave every program's RELRO writable. Port its seal to this architecture first.")
        part.replace(out)
        if cas.cas_writable(cas_dir_p):
            try:
                if out != cas_obj:
                    cas.apfs_clone_file(out, cas_obj)
                cas_sha.write_text(cas.sha256_file(out))
            except OSError:
                pass
    return out


def seals(obj):
    """Whether a relocatable object has a non-empty .init_array (ELF32 or ELF64)."""
    sys.path.insert(0, str(ROOT / "image/packages"))
    import violet_arch
    rows, names = violet_arch.sections(obj)
    strings = obj[rows[names][4]:rows[names][4] + rows[names][5]]
    return any(strings[r[0]:].split(b"\0")[0].startswith(b".init_array") and r[5] for r in rows)


def pie_flags(rustc, seal=None, arch="aarch32"):
    """The Rust apps are linked as static position-independent executables,
    which the Open Runtime loads at a random address. rustc has no static-PIE
    mode for this target, so the link is spelled out: musl's self-relocating
    start file (rcrt1.o) in place of crt1.o, and no text relocations.
    tools/elf_check.py then refuses any program in the image that is not a
    PIE. VIOLET_OPEN_PIE=0 goes back to fixed-address programs (a development
    build: the image build says so)."""
    if not pie():
        return []
    sysroot = Path(cas.rust_sysroot(rustc))
    crt = sysroot / "lib/rustlib" / ARCHES[arch]["target"] / "lib/self-contained"
    # -z relro: constant pointer tables in PT_GNU_RELRO, which relro_seal.o
    # makes read-only once rcrt1 has relocated them (tools/relro_seal.rs).
    link = ["-pie", "--no-dynamic-linker", "-static", "-z", "text", "-z", "relro", crt / "rcrt1.o", crt / "crti.o",
            crt / "crtbeginS.o", f"-L{crt}", seal or relro_seal(arch=arch), crt / "crtendS.o", crt / "crtn.o"]
    return ["-C", "relocation-model=pic", "-C", "link-self-contained=no",
            *[part for arg in link for part in ("-C", f"link-arg={arg}")]]


def build_rust(source, out, arch="aarch32"):
    a = ARCHES[arch]
    rustc, lld = toolchain(a["target"])
    rustc_sys = cas.rust_sysroot(rustc)
    seal = relro_seal(arch=arch) if pie() else None
    cmd = [
        rustc, "--edition=2021", "-O", "-C", "strip=symbols", "--target", a["target"], *a["cpu"],
        *pie_flags(rustc, seal=seal, arch=arch), *cas.rust_remap_flags(ROOT, out.parent, sysroot=rustc_sys),
        "-C", f"linker={lld}", "-C", "linker-flavor=ld.lld",
    ]
    key = hashlib.sha256(json.dumps({
        "v": 1, "arch": arch, "rustc": cas.tool_version(rustc, "-vV"),
        "pie": pie(), "seal": cas.sha256_file(seal) if seal else "",
        "flags": [str(x).replace(str(ROOT), "/violet") for x in cmd],
        "src": cas.sha256_file(source),
    }, sort_keys=True).encode()).hexdigest()[:16]
    cas_dir = cas.cas_dir(ROOT, "initfs", f"rust-{Path(out).name}-{key}")
    meta_p = cas_dir / "meta.json"
    cas_bin = cas_dir / Path(out).name
    if meta_p.is_file() and cas_bin.is_file():
        meta = json.loads(meta_p.read_text())
        if cas.verify_closure(meta["deps"], ROOT, out.parent) and cas.sha256_file(cas_bin) == meta["sha256"]:
            cas.apfs_clone_file(cas_bin, out)
            return
    with cas.cas_lock(cas_dir / ".lock"):
        dep = Path(out).with_suffix(".d")
        env = os.environ.copy()
        lld_for(Path(rustc_sys), next(l.split()[1] for l in cas.tool_version(rustc, "-vV").splitlines() if l.startswith("host:")), env=env, rustc=rustc)
        subprocess.run([*cmd, f"--emit=dep-info={dep},link", source, "-o", out], env=env, check=True)
        closure = cas.encode_closure(cas.parse_dep_info(dep), ROOT, out.parent)
        if closure is not None and cas.cas_writable(cas_dir):
            try:
                cas.apfs_clone_file(out, cas_bin)
                meta_p.write_text(json.dumps({"sha256": cas.sha256_file(cas_bin), "deps": closure}))
            except OSError:
                pass


def cargo_build_env(arch):
    """The Cargo workspace in apps/ (the built-in apps and their shared crate),
    for ARMv7 (or AArch64) musl. ring, under rustls, compiles C with clang + llvm-ar."""
    a = ARCHES[arch]
    TARGET = a["target"]
    rustc, _ = toolchain(TARGET)
    sysroot = Path(cas.rust_sysroot(rustc))
    host = next(l.split()[1] for l in cas.tool_version(rustc, "-vV").splitlines() if l.startswith("host:"))
    env = dict(os.environ)
    lld = lld_for(sysroot, host, env=env, rustc=rustc)
    cargo = tc.find_cargo(rustc, repo=ROOT, env=env)
    if cargo is None:
        raise SystemExit("Install cargo alongside rustc")
    clang = tc.find_llvm_bin("clang", repo=ROOT, env=env)
    ar = tc.find_llvm_bin("llvm-ar", repo=ROOT, env=env)
    if clang is None or ar is None:
        raise SystemExit("Install the hermetic toolchain or Android NDK (its clang builds ring for the Rust apps)")
    key = TARGET.replace("-", "_")
    from plain_path import plain
    default_ch = tc.find_cargo_home(ROOT, env=env)
    if "CARGO_HOME" not in env:
        if default_ch and tc.is_writable_dir(default_ch):
            env["CARGO_HOME"] = str(default_ch)
        elif default_ch:
            cas_ch = cas.cas_dir(ROOT, "cargo-home")
            if cas.cas_writable(cas_ch) and not (cas_ch / "registry").is_dir():
                cas.apfs_clone_tree(default_ch.resolve(), cas_ch)
                if sys.platform == "darwin":
                    subprocess.run(["/bin/chmod", "-R", "u+w", str(cas_ch)], check=False)
            env["CARGO_HOME"] = str(cas_ch)
        else:
            env["CARGO_HOME"] = str(ROOT / "build/cargo-home")
    cargo_home = env["CARGO_HOME"]
    target_dir = ROOT / "build/open-cargo"
    if not tc.is_writable_dir(target_dir):
        target_dir = cas.cas_dir(ROOT, "open-cargo")
    remap_rust = cas.rust_remap_flags(ROOT, target_dir, cargo_home=cargo_home, sysroot=str(sysroot))
    remap_c = " ".join(cas.c_remap_flags(plain(ROOT), plain(target_dir), cargo_home=str(plain(cargo_home))))
    seal = relro_seal(arch=arch) if pie() else None
    env.update({
        f"CC_{key}": str(clang),
        f"AR_{key}": str(ar),
        f"CFLAGS_{key}": f"{a['cflags']} {remap_c}".strip(),
        f"CARGO_TARGET_{key.upper()}_LINKER": str(lld),
        # (9 Dec) no unwind tables: the apps abort on a panic (tools/no-unwind.ld)
        "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(map(str, [
            "-C", "linker-flavor=ld.lld", *a["cpu"], *pie_flags(rustc, seal=seal, arch=arch),
            *remap_rust, "-C", f"link-arg=-T{ROOT / 'tools/no-unwind.ld'}",
        ])),
        "CARGO_TARGET_DIR": str(target_dir),
        "RUSTC": str(rustc),
        "VIOLET_HOST_RUSTC": str(rustc),
    })
    host_cc, sdk = tc.find_host_cc_linker(repo=ROOT, env=env)
    if host_cc:
        env.setdefault("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", str(host_cc))
        if sdk and not env.get("SDKROOT"):
            env["SDKROOT"] = str(sdk)
    tc_root = tc.find_toolchain_root(ROOT, env)
    tc._prepend_path(env, [Path(tc_root) / "bin" if tc_root else None, rustc.parent, clang.parent])
    _cargo_dev_profile_env(env)
    return cargo, env


def cargo_package(folder):
    """Resolve a build target even if its desktop fixture shares the app ID."""
    manifest = (folder / "Cargo.toml").read_text()
    section = manifest.split("[package]", 1)[1].split("[", 1)[0]
    return re.search(r'^name\s*=\s*"([^"]+)"', section, re.M).group(1)


def build_cargo(work, arch="aarch32"):
    cargo, env = cargo_build_env(arch)
    TARGET = ARCHES[arch]["target"]
    skip = {n for n in os.environ.get("VIOLET_OPEN_SKIP", "").split(",") if n}
    listed = re.search(r"members\s*=\s*\[(.*?)\]", (ROOT / "apps/Cargo.toml").read_text(), re.S).group(1)
    members = [ROOT / "apps" / m for m in re.findall(r'"([^"]+)"', listed)]
    chosen = [arg for folder in members if folder.name not in skip for arg in ("-p", cargo_package(folder))] if skip else ["--workspace"]
    subprocess.run([cargo, "build", "--release", "--target", TARGET, "--features", "violet/image-fonts", *chosen], cwd=ROOT / "apps", env=env, check=True)
    return ROOT / "build/open-cargo" / TARGET / "release"


def ladybird_toolchain(version, TARGET=TARGET):
    """A rustc at least as new as Ladybird's pinned Rust, with the musl target.
    VIOLET_LADYBIRD_RUSTC names one; otherwise the hermetic toolchain, rustup's
    toolchain of that version or newer (in ~/.rustup or in a RUSTUP_HOME under build/),
    or rustc on PATH."""
    import glob
    import shutil
    wanted = tuple(int(n) for n in version.split("."))
    exact = sorted(glob.glob(str(Path.home() / f".rustup/toolchains/{version}-*/bin/rustc")))
    all_home = sorted(glob.glob(str(Path.home() / ".rustup/toolchains/*/bin/rustc")))
    all_build = sorted(glob.glob(str(ROOT / "build/*/rustup/toolchains/*/bin/rustc")))
    hermetic = tc.toolchain_bin("rustc", repo=ROOT)
    candidates = [os.environ.get("VIOLET_LADYBIRD_RUSTC"), str(hermetic) if hermetic else None,
                  *exact, *all_home, *all_build, shutil.which("rustc")]
    seen = set()
    for rustc in filter(None, candidates):
        if rustc in seen or not Path(rustc).exists():
            continue
        seen.add(rustc)
        info = cas.tool_version(rustc, "-vV")
        release = next((line.split()[1] for line in info.splitlines() if line.startswith("release:")), "0")
        have = tuple(int(n) for n in release.split("-")[0].split(".") if n.isdigit())
        host = next((line.split()[1] for line in info.splitlines() if line.startswith("host:")), "")
        sysroot = Path(cas.rust_sysroot(rustc))
        if have >= wanted and (sysroot / "lib/rustlib" / TARGET).is_dir():
            return Path(rustc), sysroot, host
    raise SystemExit(f"Ladybird needs Rust {version} with the musl target: "
                     f"rustup toolchain install {version} --target {TARGET}")


def build_ladybird(folder, arch="aarch32"):
    """The Ladybird browser: its own Cargo workspace on Ladybird's Rust HTML
    parser, fetched at a pinned commit, built with Ladybird's Rust version."""
    import shutil
    a = ARCHES[arch]
    TARGET = a["target"]
    sys.path.insert(0, str(ROOT / "tools"))
    import fetch_ladybird
    checkout = fetch_ladybird.main()
    version = next(line.split('"')[1] for line in (checkout / "rust-toolchain.toml").read_text().splitlines()
                   if line.strip().startswith("channel"))
    rustc, sysroot, host = ladybird_toolchain(version, TARGET)
    cargo = rustc.parent / "cargo"
    if not cargo.exists():
        cargo = Path(shutil.which("cargo") or "cargo")
    key = TARGET.replace("-", "_")
    env = dict(os.environ)
    env.pop("RUSTFLAGS", None)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    lld = lld_for(sysroot, host, env=env)
    from plain_path import plain
    cargo_home = env.setdefault("CARGO_HOME", str(ROOT / "build/cargo-home"))
    p_root = plain(ROOT)
    p_lb = plain(ROOT / "build/ladybird-cargo")
    p_ch = plain(Path(cargo_home))
    p_sys = plain(sysroot)
    remap_c = " ".join(cas.c_remap_flags(p_root, p_lb, cargo_home=str(p_ch)))
    seal = relro_seal(arch=arch) if pie() else None
    env.update({
        f"CARGO_TARGET_{key.upper()}_LINKER": str(lld),
        "CARGO_TARGET_DIR": str(ROOT / "build/ladybird-cargo"),
        "RUSTC": str(rustc),
        "LD_LIBRARY_PATH": str(lld.parents[3]),
    })
    # Pass --remap-path-prefix and canonical local crate metadata through RUSTC_WRAPPER so Cargo
    # does not fold checkout-specific paths into `-C metadata` / v0 symbol order.
    target_remap = [f"--remap-path-prefix={s}={dst}" for s, dst in cas.prefix_mappings(p_root, p_lb, p_ch, p_sys)]
    for raw, dst in cas.prefix_mappings(ROOT, ROOT / "build/ladybird-cargo", Path(cargo_home), sysroot):
        flag = f"--remap-path-prefix={raw}={dst}"
        if flag not in target_remap:
            target_remap.append(flag)
    env.pop(f"CARGO_TARGET_{key.upper()}_RUSTFLAGS", None)
    env["RUSTC_WRAPPER"] = str(ROOT / "tools/rustc_wrapper.py")
    env["VIOLET_RUSTC_REMAP"] = "\x1f".join(target_remap)
    env["VIOLET_RUSTC_CANONICAL_CRATES"] = "ak,libweb_html_tokenizer,violet,ladybird"
    if "DYLD_FALLBACK_LIBRARY_PATH" in env:
        env["VIOLET_RUSTC_DYLD"] = env["DYLD_FALLBACK_LIBRARY_PATH"]
    clang = tc.find_llvm_bin("clang", repo=ROOT, env=env)
    ar = tc.find_llvm_bin("llvm-ar", repo=ROOT, env=env)
    if clang and ar:
        env.update({f"CC_{key}": str(clang), f"AR_{key}": str(ar),
                    f"CFLAGS_{key}": f"{a['cflags']} {remap_c}".strip()})
    host_cc, sdk = tc.find_host_cc_linker(repo=ROOT, env=env)
    if host_cc:
        env.setdefault("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", str(host_cc))
        if sdk and not env.get("SDKROOT"):
            env["SDKROOT"] = str(sdk)
    _cargo_dev_profile_env(env)
    build = ["rustc", "--release", "--locked", "--target", TARGET, "--bin", "ladybird", "--", *map(str, pie_flags(rustc, seal=seal, arch=arch))] if pie() \
        else ["build", "--release", "--locked", "--target", TARGET]
    subprocess.run([cargo, *build], cwd=folder, env=env, check=True)
    return ROOT / "build/ladybird-cargo" / TARGET / "release/ladybird"


def build_go(folder, out, arch="aarch32"):
    """A standard Go program for linux/arm (ARMv7, hard float) or linux/arm64, statically linked."""
    import shutil
    go = os.environ.get("VIOLET_GO") or shutil.which("go") or "/opt/homebrew/bin/go"
    if not Path(go).exists():
        raise SystemExit("Install Go to build Go apps (for example: brew install go)")
    env = dict(os.environ, GOOS="linux", **ARCHES[arch]["go"], CGO_ENABLED="0",
               GOCACHE=str(out.parent / "go-cache"), GOPATH=str(out.parent / "go-path"), GOFLAGS="-trimpath")
    if not (folder / "go.mod").exists():
        env["GO111MODULE"] = "off"
    subprocess.run([go, "build", "-ldflags=-s -w", "-o", out.resolve(), "."], cwd=folder, env=env, check=True)


def c_toolchain(arch="aarch32"):
    """clang from the hermetic toolchain (or Android NDK) with the musl sysroot."""
    sys.path.insert(0, str(ROOT / "tools"))
    import build_python
    clang = tc.find_llvm_bin("clang", repo=ROOT)
    if clang is None:
        raise SystemExit("Install the hermetic toolchain or Android NDK (clang not found)")
    t = build_python.TARGETS[arch]
    sysroot = t.sysroot
    if not (sysroot / "lib/libc.a").exists():
        hermetic_sysroot = tc.find_musl_sysroot(arch, repo=ROOT)
        if hermetic_sysroot is not None:
            sysroot = hermetic_sysroot
        else:
            raise SystemExit("Build the musl sysroot first: " + f"VIOLET_ARCH={arch} "
                             + "python3 tools/build_python.py musl")
    builtins = tc.find_builtins(arch, clang_bin=clang, repo=ROOT)
    if builtins is None:
        raise SystemExit(f"Missing compiler-rt builtins ({t.builtins})")
    flags = [*ARCHES[arch]["c_flags"], f"--sysroot={sysroot}", "-isystem", str(sysroot / "include")]
    link = ["-static", "-fuse-ld=lld", "-nostdlib", str(sysroot / "lib/crt1.o"), str(sysroot / "lib/crti.o")]
    if pie():
        # A static PIE: musl's self-relocating start file, no text relocations,
        # and its RELRO sealed read-only before main (tools/relro_seal.rs).
        flags.append("-fPIE")
        link = ["-static-pie", "-Wl,-z,text", "-Wl,-z,relro", "-fuse-ld=lld", "-nostdlib", str(sysroot / "lib/rcrt1.o"),
                str(sysroot / "lib/crti.o"), str(relro_seal(arch=arch))]
    tail = [f"-L{sysroot / 'lib'}", "-lc", str(builtins), str(sysroot / "lib/crtn.o")]
    return clang, flags, link, tail


def build_c(folder, out, arch="aarch32"):
    """A static C program against musl, from every .c file in the folder."""
    clang, flags, link, tail = c_toolchain(arch)
    flags = [*flags, *cas.c_remap_flags(ROOT, out.parent)]
    sources = sorted(Path(p) for p in folder.glob("*.c"))
    src_hashes = [cas.sha256_file(p) for p in sources]
    sysroot_libc = Path(next(f[10:] for f in flags if str(f).startswith("--sysroot="))) / "lib/libc.a"
    key = hashlib.sha256(json.dumps({
        "v": 1, "arch": arch, "cc": cas.tool_version(clang, "--version"),
        "libc": cas.sha256_file(sysroot_libc),
        "flags": [str(x).replace(str(ROOT), "/violet") for x in flags + link],
        "srcs": src_hashes,
    }, sort_keys=True).encode()).hexdigest()[:16]
    cas_dir = cas.cas_dir(ROOT, "initfs", f"c-{Path(out).name}-{key}")
    meta_p = cas_dir / "meta.json"
    cas_bin = cas_dir / Path(out).name
    if meta_p.is_file() and cas_bin.is_file():
        meta = json.loads(meta_p.read_text())
        if cas.verify_closure(meta["deps"], ROOT, out.parent) and cas.sha256_file(cas_bin) == meta["sha256"]:
            cas.apfs_clone_file(cas_bin, out)
            return
    with cas.cas_lock(cas_dir / ".lock"):
        dep = Path(out).with_suffix(".d")
        subprocess.run([clang, *flags, "-O2", *link, "-MMD", "-MF", dep, *map(str, sources), "-lm", *tail, "-o", out], check=True)
        closure = cas.encode_closure(cas.parse_dep_info(dep), ROOT, out.parent)
        if closure is not None and cas.cas_writable(cas_dir):
            try:
                cas.apfs_clone_file(out, cas_bin)
                meta_p.write_text(json.dumps({"sha256": cas.sha256_file(cas_bin), "deps": closure}))
            except OSError:
                pass


# The dynamic loader the Open Runtime runs (runtime/open/elf.rs): musl's libc.so.
LOADER = "lib/ld-musl-armhf.so.1"


# The loader maps a shared library's segments in 64 KiB units, not
# AT_PAGESZ (4 KiB): the runtime's W^X rule (runtime/open/vma.rs) lets no
# region but code into a 64 KiB window that holds code, and musl first
# reserves a library's whole span with its first segment's rights (read and
# execute for most libraries), so a data segment mapped over that span in
# 4 KiB units would share a window with the leftover code mapping and be
# refused (EACCES). Linkers already place segments 64 KiB apart and
# congruent modulo 64 KiB (AArch64's max-page-size), so whole 64 KiB units
# map the same bytes at the same addresses.
LOADER_SEGMENTS = [
    ("\taddr_max += PAGE_SIZE-1;\n\taddr_max &= -PAGE_SIZE;\n\taddr_min &= -PAGE_SIZE;\n\toff_start &= -PAGE_SIZE;\n",
     "\taddr_max += SEG_ALIGN-1;\n\taddr_max &= -SEG_ALIGN;\n\taddr_min &= -SEG_ALIGN;\n\toff_start &= -SEG_ALIGN;\n"),
    ("\t\tthis_min = ph->p_vaddr & -PAGE_SIZE;\n\t\tthis_max = ph->p_vaddr+ph->p_memsz+PAGE_SIZE-1 & -PAGE_SIZE;\n\t\toff_start = ph->p_offset & -PAGE_SIZE;\n",
     "\t\tthis_min = ph->p_vaddr & -SEG_ALIGN;\n\t\tthis_max = ph->p_vaddr+ph->p_memsz+SEG_ALIGN-1 & -SEG_ALIGN;\n\t\toff_start = ph->p_offset & -SEG_ALIGN;\n"),
    ("\t\tif ((ph->p_vaddr & -PAGE_SIZE) != addr_min || DL_NOMMU_SUPPORT)\n",
     "\t\tif ((ph->p_vaddr & -SEG_ALIGN) != addr_min || DL_NOMMU_SUPPORT)\n"),
    ("\t\t\tsize_t pgbrk = brk+PAGE_SIZE-1 & -PAGE_SIZE;\n\t\t\tmemset((void *)brk, 0, pgbrk-brk & PAGE_SIZE-1);\n",
     "\t\t\tsize_t pgbrk = brk+SEG_ALIGN-1 & -SEG_ALIGN;\n\t\t\tmemset((void *)brk, 0, pgbrk-brk & SEG_ALIGN-1);\n"),
]


# pthread_getattr_np finds the main thread's stack by probing with mremap
# one page at a time down to its end: about 3800 system calls (1.3 to 1.6 s
# on the Moto) for each Ladybird process that asks (AK::StackInfo). Each
# probe asks whether the page `l` bytes below the top is mapped, and the
# answer turns from yes to no once, so the edge is found by doubling and
# then halving: about 2 log2(pages) probes, the same answer.
STACK_PROBE = (
    "\t\twhile (mremap(p-l-PAGE_SIZE, PAGE_SIZE, 2*PAGE_SIZE, 0)==MAP_FAILED && errno==ENOMEM)\n"
    "\t\t\tl += PAGE_SIZE;\n"
    "\t\ta->_a_stacksize = l;\n",
    "#define MAPPED(x) (mremap(p-(x)-PAGE_SIZE, PAGE_SIZE, 2*PAGE_SIZE, 0)==MAP_FAILED && errno==ENOMEM)\n"
    "\t\tsize_t lo = 0, hi = l;\n"
    "\t\twhile (hi < (uintptr_t)p && MAPPED(hi)) lo = hi, hi *= 2;\n"
    "\t\twhile (hi - lo > PAGE_SIZE) {\n"
    "\t\t\tsize_t mid = lo + (hi-lo)/2 & -PAGE_SIZE;\n"
    "\t\t\tif (MAPPED(mid)) lo = mid; else hi = mid;\n"
    "\t\t}\n"
    "\t\ta->_a_stacksize = hi;\n",
)
# Changes with what the loader's source carries, so older builds are redone.
LOADER_MARKER = ".violet-loader-2"


def loader_source(source, copy):
    """A copy of the musl source whose ldso/dynlink.c maps in 64 KiB units
    (LOADER_SEGMENTS) and whose stack probe is a search (STACK_PROBE); the
    static sysroot keeps building from `source`."""
    marker = copy / LOADER_MARKER
    if marker.exists():
        return copy
    if copy.exists():
        shutil.rmtree(copy)
    shutil.copytree(source, copy)
    path = copy / "ldso/dynlink.c"
    text = path.read_text()
    for old, new in LOADER_SEGMENTS:
        if text.count(old) != 1:
            raise SystemExit(f"musl {path}: the map_library line to patch was not found once:\n{old}")
        text = text.replace(old, new)
    anchor = "static struct builtin_tls {"
    if text.count(anchor) != 1:
        raise SystemExit(f"musl {path}: no place for SEG_ALIGN")
    text = text.replace(anchor, "#define SEG_ALIGN (PAGE_SIZE > 65536 ? PAGE_SIZE : 65536)\n\n" + anchor)
    path.write_text(text)
    path = copy / "src/thread/pthread_getattr_np.c"
    text = path.read_text()
    if text.count(STACK_PROBE[0]) != 1:
        raise SystemExit(f"musl {path}: the stack probe to patch was not found once")
    path.write_text(text.replace(STACK_PROBE[0], STACK_PROBE[1]))
    marker.write_text("")
    return copy


def musl_loader(arch="aarch32"):
    """musl's shared libc.so, which is also its dynamic loader, built once
    (out of tree, from the musl source tools/build_python.py fetches) into
    build/open-toolchain/musl-shared (build/open-toolchain/aarch64/musl-shared).
    Only images that set VIOLET_OPEN_LDSO=1 (make test-abi) ship it, as
    /lib/ld-musl-armhf.so.1 (/lib/ld-musl-aarch64.so.1)."""
    sys.path.insert(0, str(ROOT / "tools"))
    import build_python
    t = build_python.TARGETS[arch]
    work = t.work / "musl-shared"
    lib = work / "lib/libc.so"
    built = work / LOADER_MARKER
    if lib.exists() and built.exists():
        return lib
    # A loader built before LOADER_SEGMENTS (or from other sources) is redone whole.
    if work.exists():
        shutil.rmtree(work)
    t = t.plain()   # musl's configure and Makefile split paths with spaces
    work = t.work / "musl-shared"
    source = loader_source(build_python.fetch(build_python.MUSL, t.work), t.work / "musl-loader-src")
    clang_bin = tc.find_llvm_bin("clang", repo=ROOT) or (build_python.ndk_bin() / "clang")
    ar_bin = tc.find_llvm_bin("llvm-ar", repo=ROOT) or (build_python.ndk_bin() / "llvm-ar")
    ranlib_bin = tc.find_llvm_bin("llvm-ranlib", repo=ROOT) or (build_python.ndk_bin() / "llvm-ranlib")
    builtins = build_python.plain(tc.find_builtins(arch, clang_bin=clang_bin, repo=ROOT) or build_python.builtins_for(t))
    clang_p = build_python.plain(clang_bin)
    tools = {"AR": str(build_python.plain(ar_bin)), "RANLIB": str(build_python.plain(ranlib_bin))}
    work.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CC=f"{clang_p} {t.flags}", **tools)
    subprocess.run([source / "configure", "--prefix=/", f"--target={t.triple}", "--disable-static"],
                   cwd=work, env=env, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["make", f"-j{os.cpu_count()}", *[f"{k}={v}" for k, v in tools.items()], f"LIBCC={builtins}", "lib/libc.so"],
                   cwd=work, check=True, stdout=subprocess.DEVNULL)
    built.write_text("")
    return lib


def stripped(lib):
    """(9 Dec) musl's libc.so without its static symbol table (.symtab, .strtab: 249 KB, 55 KB
    gzipped in the boot image); its dynamic symbols, which the loader and the programs it starts
    use, stay."""
    strip = tc.find_llvm_bin("llvm-strip", repo=ROOT)
    if strip is None:
        sys.path.insert(0, str(ROOT / "tools"))
        import build_python
        strip = build_python.ndk_bin() / "llvm-strip"
    out = lib.with_name(lib.name + ".stripped")
    subprocess.run([strip, "--strip-all", lib, "-o", out], check=True)
    return out.read_bytes()


def build_c_dynamic(folder, out, arch="aarch32"):
    """A C program linked against musl's libc.so, run by /lib/ld-musl-armhf.so.1
    (a folder with a file named "dynamic"; only with VIOLET_OPEN_LDSO=1)."""
    if os.environ.get("VIOLET_OPEN_LDSO") != "1":
        raise SystemExit("dynamically linked programs need VIOLET_OPEN_LDSO=1")
    sys.path.insert(0, str(ROOT / "tools"))
    import build_python
    t = build_python.TARGETS[arch]
    clang, flags, _, _ = c_toolchain(arch)
    sysroot = Path(next(f[10:] for f in flags if str(f).startswith("--sysroot=")))
    lib = musl_loader(arch)
    LOADER = ARCHES[arch]["loader"]
    builtins = tc.find_builtins(arch, clang_bin=clang, repo=ROOT)
    if builtins is None:
        raise SystemExit(f"Missing compiler-rt builtins ({t.builtins})")
    sources = sorted(str(p) for p in folder.glob("*.c"))
    subprocess.run([clang, *flags, "-O2", "-fPIE", "-pie", "-fuse-ld=lld", "-nostdlib", sysroot / "lib/Scrt1.o",
                    sysroot / "lib/crti.o", *sources, f"-L{lib.parent}", "-lc", builtins, sysroot / "lib/crtn.o",
                    f"-Wl,-dynamic-linker,/{LOADER}", "-o", out], check=True)


def root_certificates():
    """The build machine's trusted roots, extracted canonically for determinism."""
    override = os.environ.get("VIOLET_SSL_CERTS")
    if override:
        p = Path(override)
        if not p.is_file():
            raise SystemExit(f"VIOLET_SSL_CERTS: {p} not found")
        raw = p.read_bytes()
    else:
        keychain = Path("/System/Library/Keychains/SystemRootCertificates.keychain")
        if keychain.exists():
            st = keychain.stat()
            cache_key = hashlib.sha256(f"macos-kc-v1\0{st.st_size}\0{st.st_mtime_ns}".encode()).hexdigest()[:16]
            cached = cas.cas_dir(ROOT, "initfs") / f"ca-{cache_key}.crt"
            if cached.is_file():
                return cached.read_bytes()
            pem = subprocess.run(["security", "find-certificate", "-a", "-p", str(keychain)],
                                 capture_output=True, check=True).stdout
            if pem.count(b"BEGIN CERTIFICATE") > 50:
                raw = pem
            else:
                raw = b""
        else:
            raw = b""
            for bundle in ("/etc/ssl/certs/ca-certificates.crt", "/etc/ssl/cert.pem"):
                if Path(bundle).is_file():
                    raw = Path(bundle).read_bytes()
                    break
    # Canonicalize by sorting unique PEM blocks so iteration order never varies.
    blocks = sorted(set(re.findall(
        rb"-----BEGIN CERTIFICATE-----\s+.*?-----END CERTIFICATE-----\s*",
        raw, re.S,
    )))
    out = b"".join(b.rstrip() + b"\n" for b in blocks) if blocks else raw
    if not override:
        keychain = Path("/System/Library/Keychains/SystemRootCertificates.keychain")
        if keychain.exists():
            st = keychain.stat()
            cache_key = hashlib.sha256(f"macos-kc-v1\0{st.st_size}\0{st.st_mtime_ns}".encode()).hexdigest()[:16]
            cas_initfs = cas.cas_dir(ROOT, "initfs")
            cached = cas_initfs / f"ca-{cache_key}.crt"
            if cas.cas_writable(cas_initfs):
                tmp = cached.with_name(f".{cached.name}.{os.getpid()}.{threading.get_ident()}.tmp")
                try:
                    tmp.write_bytes(out)
                    os.replace(tmp, cached)
                except OSError:
                    pass
                finally:
                    tmp.unlink(missing_ok=True)
    return out


# An app's manifest: what it may use (runtime/open/policy.rs). "caps:" names
# capabilities, "data:" files directly in /data it shares, "why:" why it asks
# for them in its own words (a sentence Studio's prompt prints under the
# question: runtime/open/sysui.rs `manifest_why`); '#' starts a comment.
# An app without one gets only its own /data, the screen and touch.
MANIFEST = "manifest.txt"
CAPS = ("net", "audio-out", "mic", "bluetooth", "camera", "hci", "wifi-admin", "system", "install-apps", "biometrics", "location", "llm", "usb-serial")
SHARE = re.compile(r"[A-Za-z0-9_-][A-Za-z0-9._-]{0,22}")
SERVE = ("apps", "lan")
WHY = 96


def read_manifest(text, where, others=()):
    """The manifest's lines, checked: a typo here would silently take a power
    away (or, in a shared name, hand another app's files out), so it fails the build."""
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        key, sep, rest = line.partition(":")
        words = rest.replace(",", " ").split()
        if not sep or key.strip() not in ("caps", "data", "tmp", "serve", "why"):
            raise SystemExit(f"{where}:{n}: expected 'caps: ...', 'data: ...', 'tmp: ...', 'serve: ...' or 'why: ...'")
        if key.strip() == "why":
            # as written (its commas too): what Display's prompt type has, ASCII, ’ and ·
            why = " ".join(rest.split())
            bad = sorted({c for c in why if not (" " <= c <= "~" or c in "\u2019\u00b7")})
            if not why or bad or len(why) > WHY:
                raise SystemExit(f"{where}:{n}: why: is one sentence of at most {WHY} characters in ASCII, ’ and · (got {bad or len(why)})")
            out.append(f"why: {why}")
            continue
        if key.strip() == "serve":
            # Who its sockets serve (runtime/open/loopback.rs serve_words):
            # other apps over loopback, and the network on the wildcard.
            bad = [w for w in words if w not in SERVE]
            if bad:
                raise SystemExit(f"{where}:{n}: unknown serve: words {bad} (known: {' '.join(SERVE)})")
        elif key.strip() == "caps":
            bad = [w for w in words if w not in CAPS]
            if bad:
                raise SystemExit(f"{where}:{n}: unknown capabilities {bad} (known: {' '.join(CAPS)})")
        elif key.strip() == "tmp":
            # Reserved /tmp names (.NAME and .NAME.*): only image apps that list them.
            bad = [w for w in words if not (w.startswith(".") and SHARE.fullmatch(w[1:]))]
            if bad:
                raise SystemExit(f"{where}:{n}: a tmp: name starts with '.' (got {bad})")
        else:
            for w in words:
                owner = w.split(".", 1)[0]
                if not SHARE.fullmatch(w) or owner in others:
                    raise SystemExit(f"{where}:{n}: cannot share /data/{w} (a hidden name, a path, or another app's own)")
        out.append(f"{key.strip()}: {' '.join(words)}")
    return out


def pack_manifests(apps):
    """/apps/.manifests: "@NAME", then that app's checked manifest lines."""
    names = {a.name for a in apps}
    text = ""
    for a in sorted(apps, key=lambda a: a.name):
        m = a / MANIFEST
        if m.exists():
            lines = read_manifest(m.read_text(), m, names - {a.name})
            text += f"@{a.name}\n" + "".join(line + "\n" for line in lines)
    return text


def envelope(manifest_text, program):
    """An Agent-built program with its manifest after it (the manifest, its
    u16 LE length, "VMF1"), as runtime/open/policy.rs `envelope` reads it.
    At the end, so the program still starts as itself (the Mac tells a
    Python app by its "#!")."""
    import struct
    body = "".join(line + "\n" for line in read_manifest(manifest_text, "manifest")).encode()
    return program + body + struct.pack("<H", len(body)) + b"VMF1"


def entry(name, data, mode, mtime=0):
    name = name.encode() + b"\0"
    fields = [0, mode, 0, 0, 1, mtime, len(data), 0, 0, 0, 0, len(name), 0]
    head = b"070701" + b"".join(b"%08x" % f for f in fields)
    blob = head + name
    blob += bytes(-len(blob) % 4) + data
    return blob + bytes(-len(blob) % 4)


# Test programs left out of the handset image, which must fit its boot partition
# (Python alone is 17 MB); QEMU runs them all.
def release_gate(files, fixed_ok, allow_fixed, arch="aarch32"):
    """tools/elf_check.py over every ELF file in the image ({name: (bytes,
    mode)}), wherever it is: execve runs any of them. Returns the programs let
    through with a fixed base; raises SystemExit for any it refuses.

    The checker skips any file it cannot read. For AArch32 that is how the
    gate has always worked; for another architecture every ELF file must be
    one of that architecture's programs and one the checker reads, or the
    build stops: an unread program would ship with no W^X, PIE or RELRO check."""
    sys.path.insert(0, str(ROOT / "tools"))
    import elf_check
    elves = {name: data for name, (data, _) in files.items() if data[:4] == b"\x7fELF"}
    if arch != "aarch32":
        unread = refused_by_class(elves, arch, elf_check.inspect)
        if unread:
            raise SystemExit(f"the release gate (tools/elf_check.py) cannot check these {arch} files, "
                             "so the image is not built:\n  " + "\n  ".join(unread))
    return elf_check.check(elves, fixed_ok=fixed_ok, allow_fixed=allow_fixed, arch=arch)


def refused_by_class(elves, arch, inspect):
    """"name: why" for each ELF file that is not `arch`'s, or that `inspect` cannot read."""
    import struct
    elf_class, machine = ARCHES[arch]["elf"]
    out = []
    for name, data in sorted(elves.items()):
        if len(data) < 20 or data[4] != elf_class or data[5] != 1 or struct.unpack_from("<H", data, 18)[0] != machine:
            out.append(f"{name}: not a little-endian {arch} ELF file")
        elif inspect(data, arch) is None:
            out.append(f"{name}: tools/elf_check.py does not read it")
    return out


HANDSET_SKIP = {"gonet", "pyhello", "pynet", "pypaint", "pytone"}


def refresh_python_api(files):
    """The cached interpreter can predate the SDK used by the Mac app builder."""
    if "bin/python3" not in files:
        return
    files["lib/python3.12/violet.py"] = ((ROOT / "apps/lib/python/violet.py").read_bytes(), 0o100644)
    for name in list(files):
        if name.startswith("lib/python3.12/__pycache__/violet.") and name.endswith(".pyc"):
            del files[name]


def main(out, python=True, compress=False, skip=(), arch=None, bundle_python=False, board=None):
    """compress=True writes "VGZ1", the gzip length, then the gzip of the
    archive (the handset carries it compressed in its boot image's ramdisk).
    `arch` is the programs' architecture: VIOLET_ARCH (aarch64) unless given.
    `board` ("play" or "pure", else VIOLET_WHATS_NEW_BOARD) is the handset whose features of
    "What's new" are packed; without one the notes are packed whole (QEMU)."""
    arch = arch_of(arch)
    sys.path.insert(0, str(ROOT / "tools"))
    import build_python
    out = Path(out)
    work = out.parent / "initfs-build"
    work.mkdir(parents=True, exist_ok=True)
    files = {}
    # VIOLET_OPEN_EXTRA_APPS adds folders of apps (the Violet Shield demo adds
    # apps/shield-demo); VIOLET_OPEN_SKIP leaves out more apps by name.
    folders = [ROOT / "apps/open"] + [Path(d) for d in os.environ.get("VIOLET_OPEN_EXTRA_APPS", "").split(":") if d]
    skip = set(skip) | {n for n in os.environ.get("VIOLET_OPEN_SKIP", "").split(",") if n}
    apps = sorted((a for d in folders for a in d.iterdir()), key=lambda a: a.name)
    fonts = ROOT / "apps/lib/violet/fonts"
    # each font with the outlines no system text reaches emptied (tools/font_trim.py): every
    # application parses the outlines of the fonts it draws with when it starts
    sys.path.insert(0, str(ROOT / "tools"))
    from font_trim import trim as trim_font
    font_trim_sha = cas.sha256_file(ROOT / "tools/font_trim.py")
    glyphs_h_sha = cas.sha256_file(ROOT / "src/glyphs.h") if (ROOT / "src/glyphs.h").is_file() else ""
    font_assets = [asset for asset in sorted(fonts.rglob("*")) if asset.is_file()]

    def _load_asset(asset):
        data = asset.read_bytes()
        if asset.suffix == ".ttf":
            fkey = hashlib.sha256(f"{font_trim_sha}\0{glyphs_h_sha}\0{cas.sha256_bytes(data)}".encode()).hexdigest()[:16]
            cas_initfs = cas.cas_dir(ROOT, "initfs")
            cf = cas_initfs / f"font-{fkey}.ttf"
            if cf.is_file():
                data = cf.read_bytes()
            else:
                data = trim_font(data)
                if cas.cas_writable(cas_initfs):
                    tmp = cf.with_name(f".{cf.name}.{os.getpid()}.{threading.get_ident()}.tmp")
                    try:
                        tmp.write_bytes(data)
                        os.replace(tmp, cf)
                    except OSError:
                        pass
                    finally:
                        tmp.unlink(missing_ok=True)
        return f"etc/fonts/{asset.relative_to(fonts)}", (data, 0o100444)

    allow_fixed = __import__("elf_check").fixed_allowed() if "elf_check" in sys.modules else None
    sys.path.insert(0, str(ROOT / "tools"))
    import elf_check
    allow_fixed = elf_check.fixed_allowed()
    release_strict = os.environ.get("VIOLET_RELEASE") == "1"

    active_apps = [a for a in apps if a.is_dir() and a.name not in skip and
                   (a.name != "wireguard" or (arch == "aarch64" and board == "play"))]
    standalone = {"ladybird", "wireguard"}
    need_cargo = any((a / "Cargo.toml").exists() for a in active_apps if a.name not in standalone)
    if pie():
        try:
            relro_seal(arch=arch)
        except (SystemExit, subprocess.CalledProcessError) as e:
            if release_strict:
                raise
            print(f"skipping relro_seal: {e}", file=sys.stderr)

    def _build_one(app):
        if app.name == "wireguard":
            cargo, env = cargo_build_env(arch)
            target = ARCHES[arch]["target"]
            subprocess.run([cargo, "build", "--release", "--locked", "--target", target,
                            "--manifest-path", str(app / "Cargo.toml"), "--bin", "wireguard",
                            "--features", "violet/image-fonts"], cwd=app, env=env, check=True)
            binary = Path(env["CARGO_TARGET_DIR"]) / target / "release" / "wireguard"
            return ("bin", app.name, binary.read_bytes(), False)
        if app.name == "ladybird":
            try:
                return ("bin", app.name, build_ladybird(app, arch).read_bytes(), False)
            except (SystemExit, subprocess.CalledProcessError) as e:
                if release_strict:
                    raise
                print(f"skipping ladybird: {e}", file=sys.stderr)
                return None
        if (app / "main.go").exists():
            binary = work / app.name
            try:
                build_go(app, binary, arch)
            except (SystemExit, subprocess.CalledProcessError) as e:
                if release_strict:
                    raise
                print(f"skipping {app.name}: {e}", file=sys.stderr)
                return None
            return ("bin", app.name, binary.read_bytes(), elf_check.fixed_test_program(ROOT, app))
        if (app / "main.c").exists():
            binary = work / app.name
            try:
                (build_c_dynamic if (app / "dynamic").exists() else build_c)(app, binary, arch)
            except (SystemExit, StopIteration, subprocess.CalledProcessError) as e:
                if release_strict:
                    raise
                print(f"skipping {app.name}: {e}", file=sys.stderr)
                return None
            return ("bin", app.name, binary.read_bytes(), False)
        if (app / "main.rs").exists():
            binary = work / app.name
            try:
                build_rust(app / "main.rs", binary, arch)
            except (SystemExit, subprocess.CalledProcessError) as e:
                if release_strict:
                    raise
                print(f"skipping {app.name}: {e}", file=sys.stderr)
                return None
            return ("bin", app.name, binary.read_bytes(), False)
        if (app / "Cargo.toml").exists():
            return ("cargo", app, None, False)
        tree = []
        for path in sorted(app.rglob("*")):
            if path.is_file() and path != app / MANIFEST:
                rel = f"apps/{app.name}/{path.relative_to(app)}"
                tree.append((rel, path.read_bytes(), 0o100755 if os.access(path, os.X_OK) else 0o100644))
        return ("dir", app.name, tree, False)

    with ThreadPoolExecutor(min(8, os.cpu_count() or 1)) as pool:
        certs_fut = pool.submit(root_certificates)
        font_futs = [pool.submit(_load_asset, asset) for asset in font_assets]
        cargo_fut = pool.submit(build_cargo, work, arch) if need_cargo else None
        app_futs = [(app, pool.submit(_build_one, app)) for app in active_apps if not (app / "Cargo.toml").exists() or app.name in standalone]

        for ff in font_futs:
            k, v = ff.result()
            files[k] = v
        if any(a.name == "wireguard" for a in active_apps):
            files["etc/wireguard-license"] = ((ROOT / "apps/open/wireguard/LICENSE-BORINGTUN").read_bytes(), 0o100444)
        # (8 Dec) the marker pictures, flattened (tools/import_faceplate.py marks): read at start, as the fonts
        for asset in sorted((ROOT / "apps/lib/violet/marks").glob("*.bin")):
            files[f"etc/marks/{asset.name}"] = (asset.read_bytes(), 0o100444)

        fixed_ok = set()
        for _, af in app_futs:
            res = af.result()
            if res is None:
                continue
            kind, name, payload, is_fixed = res
            if kind == "bin":
                files[f"apps/{name}"] = (payload, 0o100755)
                if is_fixed:
                    fixed_ok.add(f"apps/{name}")
            elif kind == "dir":
                for rel, data, mode in payload:
                    files[rel] = (data, mode)

        if cargo_fut is not None:
            try:
                cargo_out = cargo_fut.result()
            except (SystemExit, subprocess.CalledProcessError) as e:
                if release_strict:
                    raise
                print(f"skipping the Rust apps: {e}", file=sys.stderr)
                cargo_out = None
            if cargo_out:
                for app in active_apps:
                    if app.name not in standalone and (app / "Cargo.toml").exists():
                        files[f"apps/{app.name}"] = ((cargo_out / cargo_package(app)).read_bytes(), 0o100755)
    if board == "play" and (meter := os.environ.get("VIOLET_METER_DIR")):
        cargo, env = cargo_build_env(arch)
        target = ARCHES[arch]["target"]
        subprocess.run([cargo, "build", "--release", "--locked", "--target", target,
                        "--manifest-path", str(Path(meter).resolve() / "Cargo.toml"),
                        "--features", "violet/image-fonts"], env=env, check=True)
        binary = Path(env["CARGO_TARGET_DIR"]) / target / "release" / "meter"
        files["apps/meter"] = (binary.read_bytes(), 0o100755)
        files["etc/cell-meter"] = (b"1", 0o100444)
    # Ship the handoff's offline region by default: Lastbook's own map set, the centre of
    # Berlin (Faceplate round 23). A regional Lastbook import can replace it without changing
    # the apps (VIOLET_LASTBOOK_MAP: a .vmap, or a Lastbook map database that is packed here;
    # empty ships no map). Every map is OpenStreetMap data under the ODbL: its notice ships
    # beside it, always, whichever map it is.
    map_file = os.environ.get("VIOLET_LASTBOOK_MAP", "" if "maps" in skip else ROOT / "apps/lib/atlas/maps/berlin.vmap")
    if map_file:
        from pack_lastbook import pack
        src = Path(map_file)
        if src.suffix != ".vmap":
            packed = work / "region.vmap"
            pack(src, packed)
            src = packed
        notice = ROOT / "apps/lib/atlas/maps/NOTICE"
        if not notice.is_file():
            raise SystemExit(f"{notice} is missing: a map is never shipped without its notice")
        files["etc/lastbook-map.vmap"] = (src.read_bytes(), 0o100444)
        files["etc/lastbook-map-notice"] = (notice.read_bytes(), 0o100444)
    # Name lookups go to the Open Runtime's own DNS answerer; certificates for TLS.
    files["etc/resolv.conf"] = (b"nameserver 10.0.0.53\noptions attempts:2 timeout:2\n", 0o100644)
    files["etc/hosts"] = (b"127.0.0.1 localhost\n", 0o100644)
    files["etc/nsswitch.conf"] = (b"hosts: files dns\n", 0o100644)
    files["etc/ssl/certs/ca-certificates.crt"] = (certs_fut.result(), 0o100644)
    # Bake OS git commit SHA for Phone Twin base_commit identification (zero Rust rebuild cost).
    base_commit = os.environ.get("VIOLET_BASE_COMMIT", "").strip()
    if not base_commit:
        try:
            r = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True, text=True, timeout=5)
            if r.returncode == 0 and r.stdout.strip():
                base_commit = r.stdout.strip()
        except Exception:
            base_commit = ""
    if base_commit:
        files["etc/violet-commit"] = (f"{base_commit}\n".encode(), 0o100444)
    # Optional "What's new" release notes for Home (never fails a build if absent). A handset's
    # image has only its board's features: the phone itself cannot tell which handset it is.
    wn_override = os.environ.get("VIOLET_WHATS_NEW_FILE", "").strip()
    sys_ver = os.environ.get("VIOLET_SYSTEM_VERSION", "").strip()
    wn_path = Path(wn_override) if wn_override else (ROOT / "image/whats-new" / f"v{sys_ver}.json" if sys_ver else None)
    if wn_path is not None and wn_path.is_file():
        import whats_new_shared
        wn_board = board or os.environ.get("VIOLET_WHATS_NEW_BOARD", "").strip() or None
        files["etc/whats-new.json"] = (whats_new_shared.pack_for_board(wn_path.read_bytes(), wn_board), 0o100444)
    built = lambda name: f"apps/{name}" in files or any(k.startswith(f"apps/{name}/") for k in files)
    titles = [f"{a.name}\t{(a / 'app.txt').read_text().strip()}" for a in apps
              if (a / "app.txt").exists() and built(a.name)]
    if "etc/cell-meter" in files:
        titles.append("meter\tMeter")
    files["apps/.home"] = ("\n".join(titles).encode() + b"\n", 0o100644)
    files["apps/.manifests"] = (pack_manifests([a for a in apps if a.is_dir() and built(a.name)]).encode(), 0o100644)
    # Python from tools/build_python.py, when it has been built.
    extra = os.environ.get("VIOLET_INITFS_EXTRA")
    # VIOLET_OPEN_NO_PYTHON=1 leaves Python out, as on the handset (make test-agent installs it as a package).
    python = python and os.environ.get("VIOLET_OPEN_NO_PYTHON") != "1"
    if not bundle_python and not extra and python and (build_python.TARGETS[arch].pyroot / "bin/python3").exists():
        target = build_python.TARGETS[arch]
        if not build_python.runtime_current(target):
            build_python.build_python(target)
        extra = str(target.pyroot)
        # A python3 linked before the current rules (fixed address, or RELRO not sealed) is relinked, not shipped.
        stale = elf_check.inspect((Path(extra) / "bin/python3").read_bytes())
        if stale is not None and not allow_fixed and (elf_check.problems(stale) or not stale["pie"]):
            raise SystemExit(f"{extra}/bin/python3 was linked before the current release rules "
                             f"({'; '.join(elf_check.problems(stale)) or 'not position-independent'}): "
                             "relink it with python3 tools/build_python.py python (or set VIOLET_OPEN_NO_PYTHON=1)")
    if extra:
        # A prepared tree (for example /bin/python3 and /lib) merged at the root.
        for path in sorted(Path(extra).rglob("*")):
            if path.is_file():
                rel = str(path.relative_to(extra))
                files[rel] = (path.read_bytes(), 0o100755 if os.access(path, os.X_OK) else 0o100644)
        if Path(extra) == build_python.TARGETS[arch].pyroot:
            refresh_python_api(files)
        if "bin/python3" in files and "lib/python3.12/violet.py" in files and "lib/python3.12/violet_font.bin" not in files:
            from build_python_package import font
            files["lib/python3.12/violet_font.bin"] = (font(), 0o100644)
    if bundle_python and python:
        from build_python_package import runtime_files
        target = build_python.TARGETS[arch]
        binary = target.pyroot / "bin/python3"
        if (not build_python.runtime_current(target) or not build_python.has_https(binary)
                or build_python.stale(binary, not allow_fixed)):
            build_python.build_python(target)
        files.update(runtime_files(arch))
    # musl's dynamic loader, for dynamically linked programs (make test-abi).
    if os.environ.get("VIOLET_OPEN_LDSO") == "1":
        files[ARCHES[arch]["loader"]] = (stripped(musl_loader(arch)), 0o100755)
    # The loader refuses programs that break W^X: fail here, not on the phone.
    # The release gate: every program is position-independent, so its code
    # moves on every start, and seals its RELRO. Only Go test programs
    # (fixed_ok) are let through. Every ELF file is a program execve may run,
    # wherever it is in the tree.
    fixed = release_gate(files, fixed_ok, allow_fixed, arch)
    if fixed:
        print(f"{'NOT A RELEASE BUILD (VIOLET_OPEN_PIE=0): ' if allow_fixed else 'test programs with a '}"
              f"fixed code address (not PIE; stack, heap and mappings still move): {' '.join(fixed)}", file=sys.stderr)
    blob = bytearray()
    dirs = sorted({str(Path(p).parent) for p in files if str(Path(p).parent) != "."} |
                  {str(q) for p in files for q in Path(p).parents if str(q) != "."})
    for d in dirs:
        blob += entry(d, b"", stat.S_IFDIR | 0o755)
    for name, (data, mode) in sorted(files.items()):
        blob += entry(name, data, mode)
    blob += entry("TRAILER!!!", b"", 0)
    if len(blob) > LIMIT:
        raise SystemExit(f"open apps image is {len(blob)} bytes; the window holds {LIMIT}")
    if compress:
        import gzip, struct
        try:
            from zopfli.gzip import compress as pack_gzip
            # Firmware and the catalog share the space below the stock device tree.
            # Keep the existing gzip wire format and spend the extra work on the host.
            packed = pack_gzip(bytes(blob), numiterations=2)
        except ModuleNotFoundError:
            packed = gzip.compress(bytes(blob), compresslevel=9, mtime=0)
        blob = b"VGZ1" + struct.pack("<I", len(packed)) + packed
    out_bytes = bytes(blob)
    if not out.is_file() or out.read_bytes() != out_bytes:
        tmp_out = out.with_name(f".{out.name}.{os.getpid()}.tmp")
        tmp_out.write_bytes(out_bytes)
        os.replace(tmp_out, out)
    print(f"open apps image: {len(files)} files, {len(out_bytes)} bytes -> {out}")


if __name__ == "__main__":
    import argparse
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("out", nargs="?")
    ap.add_argument("--arch")
    ap.add_argument("--gzip", action="store_true")
    args = ap.parse_args()
    sel_arch = arch_of(args.arch)
    default = ROOT / ("build/sel4/qemu/initfs.cpio" if sel_arch == "aarch32" else "build/sel4/qemu-aarch64/initfs.cpio")
    main(Path(args.out) if args.out else default, compress=args.gzip, arch=sel_arch)
