#!/usr/bin/env python3
"""Parallel 32-core DAG + sound compile-CAS runner for VioletOS host unit tests.

Replaces the serial bash loop in `make test-unit` with a dependency-aware task
DAG while keeping EVERY test binary, Python suite, Swift host check, Cargo
test, and AArch64 cross-compile executing on every run. Only compilation
artifacts (`rustc`, `cc`, `ar`, `swiftc`) are cached in a content-addressed
store (`build/tests/cas` or `$VIOLET_UNIT_CAS`) keyed on toolchain identity,
SDK version, normalized flags, relevant env vars, and transitive dep-info /
`-MMD` dependency hashes.
"""
from __future__ import annotations

import argparse
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import fcntl
import glob
import hashlib
import heapq
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

REPO = Path(__file__).resolve().parents[1]
REPO_REAL = REPO.resolve()
HOST_SYSTEM = os.uname().sysname
IGNORED_ENV_KEYS = frozenset({
    "VIOLET_UNIT_CAS",
    "VIOLET_UNIT_CAS_DISABLE",
    "VIOLET_UNIT_JOBS",
    "RUSTC_WRAPPER",
})
COMPILER_ENV_KEYS = (
    "SDKROOT",
    "MACOSX_DEPLOYMENT_TARGET",
    "DEVELOPER_DIR",
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "LIBRARY_PATH",
)
# Every test_*.py in the repository runs in `make test-unit`: name a file
# test_<something>.py and it is picked up (discover_python_tests). A test that
# needs a phone, macOS or an optional tool skips itself. Only these are left
# out, because they are not host unit tests:
NOT_HOST_TESTS = (
    "targets/qemu/",  # boot QEMU; their own make targets run them (test-system, test-open, ...)
    "targets/moto-g-pure/test_boot.py",  # boots the handset image in QEMU (make test-moto-ui, test-moto-diagnostics)
    "targets/moto-g-pure/test_ui.py",  # the same
    "targets/moto-g-pure/test_ip_live.py",  # the handset's IP stack in QEMU (make test-moto-ip-live)
    "targets/moto-g-pure/test_supplicant.py",  # needs hostap's sources, a download (make test-wpa)
    "system/package-manager/test_signed_boot.py",  # boots QEMU (make test-packages)
    "services/radio/test_tls.py",  # needs BearSSL's source from an image build (make test-radio-tls)
    "companion/mac/scripts/test_staging_update.py",  # installs a Developer-ID-signed Violet Agent and updates it
    "benchmarks/",  # apps that models wrote in benchmark runs, kept as results
)
SYSTEM_INCLUDE_PREFIXES = (
    "/Applications/",
    "/Library/Developer/",
    "/System/Library/",
    "/usr/include/",
    "/usr/lib/",
)


def _absolute(tool: Path) -> Path:
    """`tool` as an absolute path, without following links (a rustup proxy is told which tool
    it is by its name). The Makefile's fallback is a path from the repository's root, and the
    cargo tests and the tests of this runner start the tools from other folders."""
    return Path(os.path.abspath(tool))


def resolve_rustc(explicit: str | None = None) -> Path:
    """Locate host rustc (matching Makefile HOST_RUSTC fallback order)."""
    return _absolute(_find_rustc(explicit))


def _find_rustc(explicit: str | None = None) -> Path:
    candidates: list[str] = []
    if explicit:
        candidates.append(explicit)
    if os.environ.get("HOST_RUSTC"):
        candidates.append(os.environ["HOST_RUSTC"])
    which_rustc = shutil.which("rustc")
    if which_rustc:
        candidates.append(which_rustc)
    for cand in candidates:
        p = Path(cand)
        if p.exists():
            return p
    common = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd=REPO, capture_output=True, text=True,
    ).stdout.strip()
    roots = [REPO / "build"] + ([Path(common).parent / "build"] if common else [])
    for root in roots:
        for found in sorted(glob.glob(str(root / "*/rustup/toolchains/*/bin/rustc"))):
            p = Path(found)
            if p.exists():
                return p
    raise SystemExit("HOST_RUSTC not found (set HOST_RUSTC or install rustc 1.91.1)")


def resolve_cargo(rustc_path: Path, explicit: str | None = None) -> Path:
    """Locate host cargo matching rustc."""
    return _absolute(_find_cargo(rustc_path, explicit))


def _find_cargo(rustc_path: Path, explicit: str | None = None) -> Path:
    if explicit and Path(explicit).exists():
        return Path(explicit)
    if os.environ.get("HOST_CARGO") and Path(os.environ["HOST_CARGO"]).exists():
        return Path(os.environ["HOST_CARGO"])
    sibling = rustc_path.with_name("cargo")
    if sibling.exists():
        return sibling
    which_cargo = shutil.which("cargo")
    if which_cargo:
        return Path(which_cargo)
    raise SystemExit("HOST_CARGO not found")


def resolve_cc(explicit: str | None = None) -> str:
    """Locate host C compiler."""
    return explicit or os.environ.get("CC") or shutil.which("cc") or "cc"


def file_sha256(path: Path) -> str:
    """Compute SHA-256 digest of a file."""
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1 << 16)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def norm_path(path: str | Path) -> str:
    """Normalize paths under the repo worktree so CAS shares cleanly across clones."""
    p = Path(os.path.abspath(str(path)))
    for base in (REPO, REPO_REAL):
        try:
            rel = p.relative_to(base)
            return "$REPO" if str(rel) == "." else f"$REPO/{rel.as_posix()}"
        except ValueError:
            pass
    try:
        real_p = p.resolve()
        rel = real_p.relative_to(REPO_REAL)
        return "$REPO" if str(rel) == "." else f"$REPO/{rel.as_posix()}"
    except (OSError, ValueError):
        return p.as_posix()


def resolve_norm(norm: str) -> Path:
    """Resolve a normalized `$REPO/...` path back to disk."""
    if norm == "$REPO":
        return REPO
    if norm.startswith("$REPO/"):
        return REPO / norm[len("$REPO/"):]
    return Path(norm)


def normalize_text_paths(value: str) -> str:
    """Replace worktree path prefixes in a flag/env string with `$REPO`."""
    out = value.replace(str(REPO_REAL), "$REPO").replace(str(REPO), "$REPO")
    return out


def write_if_changed(path: Path, data: bytes) -> None:
    """Atomically write `path` only when its contents differ."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists() and path.read_bytes() == data:
        return
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tf:
        tf.write(data)
        tmp = Path(tf.name)
    tmp.replace(path)


def parse_depfile(text: str) -> tuple[list[str], list[tuple[str, str | None]]]:
    """Parse Makefile `.d` dependency lines and rustc `# env-dep:` comments."""
    env_deps: list[tuple[str, str | None]] = []
    merged_lines: list[str] = []
    acc = ""
    for raw in text.splitlines():
        if raw.startswith("#"):
            if raw.startswith("# env-dep:"):
                spec = raw[len("# env-dep:"):]
                if "=" in spec:
                    k, v = spec.split("=", 1)
                    env_deps.append((k, v))
                else:
                    env_deps.append((spec, None))
            continue
        if raw.endswith("\\"):
            acc += raw[:-1] + " "
        else:
            merged_lines.append(acc + raw)
            acc = ""
    if acc:
        merged_lines.append(acc)

    deps: list[str] = []
    seen: set[str] = set()
    for line in merged_lines:
        if ":" not in line:
            continue
        # Handle Windows drive letters harmlessly; on POSIX first `: ` or trailing `:` separates target.
        idx = line.find(": ")
        if idx == -1:
            if line.rstrip().endswith(":"):
                continue
            idx = line.find(":")
        rhs = line[idx + 1:].strip()
        if not rhs:
            continue
        # Tokenize splitting on unescaped whitespace.
        tok = []
        i = 0
        n = len(rhs)
        while i < n:
            ch = rhs[i]
            if ch == "\\" and i + 1 < n and rhs[i + 1] in (" ", "\\", "\t", "#"):
                tok.append(rhs[i + 1])
                i += 2
            elif ch in (" ", "\t"):
                if tok:
                    path_str = "".join(tok)
                    if path_str not in seen:
                        seen.add(path_str)
                        deps.append(path_str)
                    tok = []
                i += 1
            else:
                tok.append(ch)
                i += 1
        if tok:
            path_str = "".join(tok)
            if path_str not in seen:
                seen.add(path_str)
                deps.append(path_str)
    return deps, env_deps


class CompileCAS:
    """Content-addressed compiler cache with strict transitive dependency checking."""

    def __init__(self, root: Path | None = None, disabled: bool | None = None) -> None:
        self.root = Path(root or os.environ.get("VIOLET_UNIT_CAS", REPO / "build/tests/cas"))
        self.blobs = self.root / "blobs"
        self.manifests = self.root / "manifests"
        self.disabled = (
            disabled
            if disabled is not None
            else os.environ.get("VIOLET_UNIT_CAS_DISABLE") == "1"
        )
        if not self.disabled:
            self.blobs.mkdir(parents=True, exist_ok=True)
            self.manifests.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._tool_cache: dict[tuple[str, ...], str] = {}
        self.hits = 0
        self.misses = 0

    def _record_stat(self, hit: bool) -> None:
        with self._lock:
            if hit:
                self.hits += 1
            else:
                self.misses += 1

    def _memo_cmd(self, key: tuple[str, ...], cmd: list[str]) -> str:
        with self._lock:
            cached = self._tool_cache.get(key)
        if cached is not None:
            return cached
        res = subprocess.run(cmd, capture_output=True, text=True)
        val = (res.stdout + res.stderr).strip()
        with self._lock:
            self._tool_cache[key] = val
        return val

    def sdk_identity(self) -> str:
        if HOST_SYSTEM == "Darwin":
            return self._memo_cmd(("xcrun", "--show-sdk-version"), ["xcrun", "--show-sdk-version"])
        return self._memo_cmd(("ld", "--version"), ["ld", "--version"]).splitlines()[0] if shutil.which("ld") else ""

    def cc_identity(self, cc_bin: str) -> str:
        ver = self._memo_cmd(("cc", str(cc_bin), "--version"), [str(cc_bin), "--version"])
        return f"{ver}\nSDK={self.sdk_identity()}"

    def rustc_identity(self, tool: str | Path, include_linker: bool = True, cc_bin: str = "cc") -> str:
        ver = self._memo_cmd(("rustc", str(tool), "-vV"), [str(tool), "-vV"])
        if include_linker:
            return f"{ver}\nCC={self.cc_identity(cc_bin)}"
        return ver

    def swiftc_identity(self, swiftc_bin: str = "swiftc") -> str:
        ver = self._memo_cmd(("swiftc", swiftc_bin, "--version"), [swiftc_bin, "--version"])
        return f"{ver}\nSDK={self.sdk_identity()}"

    def _atomic_write_bytes(self, dest: Path, data: bytes, mode: int | None = None) -> None:
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as tf:
            tf.write(data)
            tmp = Path(tf.name)
        if mode is not None:
            os.chmod(tmp, mode)
        tmp.replace(dest)

    def _atomic_copy_blob(self, blob_path: Path, dest: Path, mode: int) -> None:
        dest.parent.mkdir(parents=True, exist_ok=True)
        try:
            if dest.exists() and os.path.samefile(blob_path, dest):
                if (dest.stat().st_mode & 0o777) != mode:
                    os.chmod(dest, mode)
                return
        except OSError:
            pass
        # Prefer hardlinking the immutable CAS blob so no writable fd is ever opened
        # on the target executable (prevents Linux ETXTBSY under concurrent forks).
        tmp_link = dest.with_name(f".{dest.name}.{os.getpid()}.{threading.get_ident()}.tmp")
        try:
            if (blob_path.stat().st_mode & 0o777) != mode:
                os.chmod(blob_path, mode)
            tmp_link.unlink(missing_ok=True)
            os.link(blob_path, tmp_link)
            os.replace(tmp_link, dest)
            return
        except OSError:
            tmp_link.unlink(missing_ok=True)
        with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as tf:
            tmp = Path(tf.name)
        try:
            shutil.copyfile(blob_path, tmp)
            os.chmod(tmp, mode)
            tmp.replace(dest)
        except Exception:
            tmp.unlink(missing_ok=True)
            raise

    def _store_blob(self, src_file: Path) -> str:
        digest = file_sha256(src_file)
        blob = self.blobs / digest
        if not blob.exists():
            src_mode = (src_file.stat().st_mode & 0o777) or 0o644
            with tempfile.NamedTemporaryFile(dir=self.blobs, delete=False) as tf:
                tmp = Path(tf.name)
            try:
                shutil.copyfile(src_file, tmp)
                os.chmod(tmp, src_mode)
                tmp.replace(blob)
            except Exception:
                tmp.unlink(missing_ok=True)
                raise
        return digest

    def _verify_deps(self, manifest: dict, env: dict[str, str]) -> bool:
        blob = self.blobs / manifest["blob"]
        if not blob.exists():
            return False
        for dep_norm, expected_sha in manifest.get("deps", []):
            p = resolve_norm(dep_norm)
            if not p.is_file() or file_sha256(p) != expected_sha:
                return False
        for key, norm_val, expected_sha in manifest.get("env_deps", []):
            cur = env.get(key)
            if norm_val is None:
                if cur is not None:
                    return False
                continue
            if cur is None or normalize_text_paths(cur) != norm_val:
                return False
            if expected_sha is not None:
                p = Path(cur)
                if not p.is_file() or file_sha256(p) != expected_sha:
                    return False
        return True

    def _toolchain_env_snapshot(self, env: dict[str, str]) -> list[list[str | None]]:
        snap: list[list[str | None]] = []
        for k in COMPILER_ENV_KEYS:
            v = env.get(k)
            if v is None:
                snap.append([k, None, None])
            else:
                snap.append([k, normalize_text_paths(v), None])
        return snap

    def _collect_env_snapshot(self, env: dict[str, str], keys_filter: set[str] | None = None) -> list[list[str | None]]:
        snap: list[list[str | None]] = self._toolchain_env_snapshot(env)
        seen = {row[0] for row in snap}
        for k in sorted(env):
            if k in IGNORED_ENV_KEYS or k in seen:
                continue
            if keys_filter is not None and k not in keys_filter:
                if not (k.startswith("VIOLET_") or k.startswith("CARGO_") or k.startswith("RUST")):
                    continue
            v = env[k]
            fsha = file_sha256(Path(v)) if (os.path.sep in v or k.endswith("_RS")) and Path(v).is_file() else None
            snap.append([k, normalize_text_paths(v), fsha])
        return snap

    def _deliver_hit(self, manifest_path: Path, env: dict[str, str], dest: Path, mode: int,
                     log_path: Path | None = None) -> tuple[bool, str] | None:
        if self.disabled or not manifest_path.exists():
            return None
        try:
            manifest = json.loads(manifest_path.read_text())
        except (OSError, json.JSONDecodeError):
            return None
        if not self._verify_deps(manifest, env):
            return None
        blob = self.blobs / manifest["blob"]
        self._atomic_copy_blob(blob, dest, mode)
        stderr = manifest.get("stderr", "")
        if log_path is not None:
            write_if_changed(log_path, stderr.encode("utf-8", errors="replace"))
        self._record_stat(hit=True)
        return True, stderr

    def compile_rustc(
        self,
        tool: str | Path,
        args: list[str],
        dest: Path,
        cwd: Path = REPO,
        extra_env: dict[str, str] | None = None,
        log_path: Path | None = None,
        cc_bin: str = "cc",
        mode: int = 0o755,
    ) -> tuple[bool, str, bool]:
        """Compile with rustc using CAS + `--emit=dep-info`. Returns `(ok, stderr, hit)`."""
        env = dict(os.environ)
        if extra_env:
            env.update(extra_env)

        needs_linker = "--emit=metadata" not in args and "--crate-type=staticlib" not in args and "--crate-type=rlib" not in args
        emit_kind = "metadata" if "--emit=metadata" in args else "link"

        # Inspect flags for linked archives, externs, and CLI source files.
        clean_args: list[str] = []
        lib_dirs: list[Path] = []
        linked_libs: list[str] = []
        extern_paths: list[Path] = []
        cli_inputs: list[Path] = []
        skip_next = False
        value_flags = {
            "-o", "--edition", "--crate-type", "--crate-name", "--target",
            "-C", "-A", "-W", "-D", "-F", "-L", "-l", "--cfg", "--extern",
            "--emit", "--remap-path-prefix",
        }
        def norm_cwd_arg(val: str) -> str:
            p = Path(val)
            return norm_path(p if p.is_absolute() else (cwd / p))

        link_arg_paths: list[Path] = []
        i = 0
        while i < len(args):
            a = str(args[i])
            if a == "-o" and i + 1 < len(args):
                i += 2
                continue
            if a == "--emit" and i + 1 < len(args):
                i += 2
                continue
            if a.startswith("--emit="):
                i += 1
                continue
            if a == "-L" and i + 1 < len(args):
                val = str(args[i + 1])
                lib_dirs.append(Path(cwd, val) if not Path(val).is_absolute() else Path(val))
                clean_args.extend([a, norm_cwd_arg(val)])
                i += 2
                continue
            if a.startswith("-L") and len(a) > 2:
                val = a[2:]
                lib_dirs.append(Path(cwd, val) if not Path(val).is_absolute() else Path(val))
                clean_args.append("-L" + norm_cwd_arg(val))
            elif a == "-l" and i + 1 < len(args):
                val = str(args[i + 1])
                linked_libs.append(val)
                clean_args.extend([a, val])
                i += 2
                continue
            elif a.startswith("-l") and len(a) > 2:
                linked_libs.append(a[2:])
                clean_args.append(a)
            elif a == "--extern" and i + 1 < len(args):
                val = str(args[i + 1])
                if "=" in val:
                    ename, ext_p = val.split("=", 1)
                    extern_paths.append(Path(cwd, ext_p) if not Path(ext_p).is_absolute() else Path(ext_p))
                    clean_args.extend([a, f"{ename}={norm_cwd_arg(ext_p)}"])
                else:
                    clean_args.extend([a, val])
                i += 2
                continue
            elif (a == "-C" and i + 1 < len(args)) or a.startswith("-Clink-arg="):
                val = str(args[i + 1]) if a == "-C" else a[len("-C"):]
                if val.startswith("link-arg="):
                    la = val[len("link-arg="):]
                    lp = Path(cwd, la) if not Path(la).is_absolute() else Path(la)
                    if lp.is_file():
                        link_arg_paths.append(lp)
                    norm_val = "link-arg=" + norm_cwd_arg(la)
                else:
                    norm_val = normalize_text_paths(val)
                if a == "-C":
                    clean_args.extend([a, norm_val])
                    i += 2
                    continue
                clean_args.append("-C" + norm_val)
            elif a in value_flags and i + 1 < len(args):
                clean_args.extend([a, normalize_text_paths(str(args[i + 1]))])
                i += 2
                continue
            elif not a.startswith("-"):
                p = Path(cwd, a) if not Path(a).is_absolute() else Path(a)
                if p.is_file():
                    cli_inputs.append(p)
                clean_args.append(norm_cwd_arg(a))
            else:
                clean_args.append(normalize_text_paths(a))
            i += 1

        # Resolve linked static archives & extern files so changes invalidate CAS.
        extra_files: list[tuple[str, str]] = []
        for lib_spec in linked_libs:
            name = lib_spec[len("static="):] if lib_spec.startswith("static=") else lib_spec
            for ldir in lib_dirs:
                cand = ldir / f"lib{name}.a"
                if cand.is_file():
                    extra_files.append((norm_path(cand), file_sha256(cand)))
                    break
        for ep in extern_paths:
            if ep.is_file():
                extra_files.append((norm_path(ep), file_sha256(ep)))
        for lp in link_arg_paths:
            extra_files.append((norm_path(lp), file_sha256(lp)))
        for inp in cli_inputs:
            extra_files.append((norm_path(inp), file_sha256(inp)))

        explicit_env_keys = set(extra_env.keys()) if extra_env else set()
        env_snap = self._collect_env_snapshot(env, explicit_env_keys)

        primary_payload = {
            "kind": "rustc",
            "id": self.rustc_identity(tool, include_linker=needs_linker, cc_bin=cc_bin),
            "cwd": norm_path(cwd),
            "args": clean_args,
            "emit": emit_kind,
            "inputs": sorted(extra_files),
            "env": env_snap,
            "suffix": dest.suffix,
        }
        key = hashlib.sha256(json.dumps(primary_payload, sort_keys=True).encode()).hexdigest()
        manifest_path = self.manifests / f"rustc-{key}.json"
        hit = self._deliver_hit(manifest_path, env, dest, mode, log_path=log_path)
        if hit is not None:
            return hit[0], hit[1], True

        self._record_stat(hit=False)
        dest.parent.mkdir(parents=True, exist_ok=True)
        run_args = [str(a) for a in args if a != "--emit=metadata" and not str(a).startswith("--emit=")]
        with tempfile.TemporaryDirectory(dir=dest.parent) as td:
            td_path = Path(td)
            tmp_out = td_path / dest.name
            tmp_dep = td_path / "out.d"
            cmd = [
                str(tool),
                *run_args,
                f"--emit=dep-info={tmp_dep},{emit_kind}",
                f"--remap-path-prefix={REPO}=.",
                f"--remap-path-prefix={REPO_REAL}=.",
                "-o", str(tmp_out),
            ]
            run = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
            if log_path is not None:
                write_if_changed(log_path, run.stderr.encode("utf-8", errors="replace"))
            if run.returncode != 0:
                return False, run.stderr, False

            deps: list[list[str]] = []
            seen_deps: set[str] = set()
            for norm, sha in extra_files:
                if norm not in seen_deps:
                    seen_deps.add(norm)
                    deps.append([norm, sha])

            raw_env_deps: list[tuple[str, str | None]] = []
            if tmp_dep.exists():
                dep_paths, raw_env_deps = parse_depfile(tmp_dep.read_text())
                for dp in dep_paths:
                    p = Path(dp)
                    if not p.is_absolute():
                        p = cwd / p
                    np = norm_path(p)
                    if np not in seen_deps and p.is_file():
                        seen_deps.add(np)
                        deps.append([np, file_sha256(p)])

            env_deps: list[list[str | None]] = list(env_snap)
            recorded_env_keys = {row[0] for row in env_deps}
            for ek, _ev in raw_env_deps:
                if ek in IGNORED_ENV_KEYS or ek in recorded_env_keys:
                    continue
                recorded_env_keys.add(ek)
                cur = env.get(ek)
                if cur is None:
                    env_deps.append([ek, None, None])
                else:
                    fsha = file_sha256(Path(cur)) if os.path.sep in cur and Path(cur).is_file() else None
                    env_deps.append([ek, normalize_text_paths(cur), fsha])

            if not self.disabled and tmp_out.exists():
                blob_sha = self._store_blob(tmp_out)
                manifest_data = {
                    "blob": blob_sha,
                    "deps": deps,
                    "env_deps": env_deps,
                    "stderr": run.stderr,
                }
                self._atomic_write_bytes(
                    manifest_path,
                    json.dumps(manifest_data, separators=(",", ":")).encode("utf-8"),
                    0o644,
                )
            if tmp_out.exists():
                os.chmod(tmp_out, mode)
                tmp_out.replace(dest)
        return True, run.stderr, False

    def _compile_cc_uncached(
        self, cc_bin: str, args: list[str], cwd: Path, dest_obj: Path,
    ) -> tuple[bool, str, list[list[str]]]:
        """Compile C source/binary with `-MMD -MF` and collect repo dependencies."""
        dest_obj.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dest_obj.parent) as td:
            td_path = Path(td)
            tmp_out = td_path / dest_obj.name
            tmp_dep = td_path / "out.d"
            cmd = [cc_bin, *[str(a) for a in args], "-MMD", "-MF", str(tmp_dep), "-o", str(tmp_out)]
            run = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
            if run.returncode != 0:
                return False, run.stderr, []
            deps: list[list[str]] = []
            seen: set[str] = set()
            if tmp_dep.exists():
                dep_paths, _ = parse_depfile(tmp_dep.read_text())
                for dp in dep_paths:
                    if dp.startswith(SYSTEM_INCLUDE_PREFIXES):
                        continue
                    p = Path(dp) if Path(dp).is_absolute() else (cwd / dp)
                    np = norm_path(p)
                    if np not in seen and p.is_file():
                        seen.add(np)
                        deps.append([np, file_sha256(p)])
            if tmp_out.exists():
                tmp_out.replace(dest_obj)
            return True, run.stderr, deps

    def compile_cc(
        self,
        cc_bin: str,
        args: list[str],
        dest: Path,
        cwd: Path = REPO,
        mode: int = 0o755,
        log_path: Path | None = None,
    ) -> tuple[bool, str, bool]:
        """Compile C binary or object using CAS + `-MMD -MF` header tracking."""
        clean_args: list[str] = []
        cli_inputs: list[tuple[str, str]] = []
        i = 0
        while i < len(args):
            a = str(args[i])
            if a == "-o" and i + 1 < len(args):
                i += 2
                continue
            clean_args.append(normalize_text_paths(a))
            if a in ("-I", "-isystem", "-L", "-l") and i + 1 < len(args):
                clean_args.append(normalize_text_paths(str(args[i + 1])))
                i += 2
                continue
            if not a.startswith("-"):
                p = Path(cwd, a) if not Path(a).is_absolute() else Path(a)
                if p.is_file():
                    cli_inputs.append((norm_path(p), file_sha256(p)))
            i += 1
        cc_env = self._toolchain_env_snapshot(os.environ)
        primary = {
            "kind": "cc",
            "id": self.cc_identity(cc_bin),
            "cwd": norm_path(cwd),
            "args": clean_args,
            "inputs": sorted(cli_inputs),
            "env": cc_env,
            "suffix": dest.suffix,
        }
        key = hashlib.sha256(json.dumps(primary, sort_keys=True).encode()).hexdigest()
        manifest_path = self.manifests / f"cc-{key}.json"
        hit = self._deliver_hit(manifest_path, os.environ, dest, mode, log_path=log_path)
        if hit is not None:
            return hit[0], hit[1], True

        self._record_stat(hit=False)
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dest.parent) as td:
            tmp_out = Path(td) / dest.name
            ok, stderr, deps = self._compile_cc_uncached(cc_bin, [str(a) for a in args], cwd, tmp_out)
            if log_path is not None:
                write_if_changed(log_path, stderr.encode("utf-8", errors="replace"))
            if not ok:
                return False, stderr, False
            if not self.disabled and tmp_out.exists():
                blob_sha = self._store_blob(tmp_out)
                manifest_data = {"blob": blob_sha, "deps": deps, "env_deps": cc_env, "stderr": stderr}
                self._atomic_write_bytes(
                    manifest_path,
                    json.dumps(manifest_data, separators=(",", ":")).encode("utf-8"),
                    0o644,
                )
            if tmp_out.exists():
                os.chmod(tmp_out, mode)
                tmp_out.replace(dest)
        return True, stderr, False

    def archive_c(
        self,
        cc_bin: str,
        items: list[tuple[Path, list[str]]],
        dest: Path,
        cwd: Path = REPO,
        max_workers: int = 16,
    ) -> tuple[bool, str, bool]:
        """Compile C sources in parallel with `-MMD` and archive into a cached staticlib."""
        normalized_items = [
            (norm_path(src), file_sha256(src), [normalize_text_paths(str(f)) for f in flags])
            for src, flags in items
        ]
        ar_env = self._toolchain_env_snapshot(os.environ)
        primary = {
            "kind": "ar",
            "id": self.cc_identity(cc_bin),
            "items": sorted(normalized_items),
            "env": ar_env,
        }
        key = hashlib.sha256(json.dumps(primary, sort_keys=True).encode()).hexdigest()
        manifest_path = self.manifests / f"ar-{key}.json"
        hit = self._deliver_hit(manifest_path, os.environ, dest, 0o644)
        if hit is not None:
            return hit[0], hit[1], True

        self._record_stat(hit=False)
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dest.parent) as td:
            td_path = Path(td)
            indexed = [(idx, src, flags, td_path / f"{idx:04d}-{src.stem}.o")
                       for idx, (src, flags) in enumerate(items)]

            def build_one(job: tuple[int, Path, list[str], Path]) -> tuple[bool, str, list[list[str]], Path]:
                _, src, flags, obj = job
                ok, err, deps = self._compile_cc_uncached(
                    cc_bin, [*flags, "-c", str(src)], cwd, obj,
                )
                return ok, err, deps, obj

            if len(indexed) > 1 and max_workers > 1:
                with ThreadPoolExecutor(min(len(indexed), max_workers)) as pool:
                    results = list(pool.map(build_one, indexed))
            else:
                results = [build_one(j) for j in indexed]

            errors = [err for ok, err, _, _ in results if not ok]
            if errors:
                return False, "\n".join(errors), False

            all_deps: dict[str, str] = {}
            objs: list[str] = []
            for _, _, deps, obj in results:
                os.utime(obj, (0, 0))
                objs.append(str(obj))
                for np, sha in deps:
                    all_deps[np] = sha
            tmp_ar = td_path / dest.name
            ar_flags = "rcs" if HOST_SYSTEM == "Darwin" else "rcsD"
            ar_cmd = ["ar", ar_flags, str(tmp_ar), *sorted(objs)]
            ar_run = subprocess.run(
                ar_cmd, cwd=cwd, env=dict(os.environ, ZERO_AR_DATE="1"),
                capture_output=True, text=True,
            )
            if ar_run.returncode != 0:
                return False, ar_run.stdout + ar_run.stderr, False

            if not self.disabled and tmp_ar.exists():
                blob_sha = self._store_blob(tmp_ar)
                manifest_data = {
                    "blob": blob_sha,
                    "deps": sorted([k, v] for k, v in all_deps.items()),
                    "env_deps": ar_env,
                    "stderr": "",
                }
                self._atomic_write_bytes(
                    manifest_path,
                    json.dumps(manifest_data, separators=(",", ":")).encode("utf-8"),
                    0o644,
                )
            os.chmod(tmp_ar, 0o644)
            tmp_ar.replace(dest)
        return True, "", False

    def compile_swift(
        self, srcs: list[Path], dest: Path, flags: list[str] | None = None,
        swiftc_bin: str = "swiftc",
    ) -> tuple[bool, str, bool]:
        """Compile a Swift host test executable via CAS keyed on sources, flags, and SDK."""
        flags = list(flags or [])
        src_entries = [[norm_path(s), file_sha256(s)] for s in srcs]
        clean_flags: list[str] = []
        i = 0
        while i < len(flags):
            f = str(flags[i])
            clean_flags.append(normalize_text_paths(f))
            if f in ("-I", "-F", "-import-objc-header") and i + 1 < len(flags):
                val = str(flags[i + 1])
                p = Path(val) if Path(val).is_absolute() else (REPO / val)
                clean_flags.append(normalize_text_paths(val))
                if f == "-import-objc-header" and p.is_file():
                    src_entries.append([norm_path(p), file_sha256(p)])
                i += 2
                continue
            i += 1
        sw_env = self._toolchain_env_snapshot(os.environ)
        primary = {
            "kind": "swiftc",
            "id": self.swiftc_identity(swiftc_bin),
            "flags": clean_flags,
            "srcs": sorted(src_entries),
            "env": sw_env,
        }
        key = hashlib.sha256(json.dumps(primary, sort_keys=True).encode()).hexdigest()
        manifest_path = self.manifests / f"swift-{key}.json"
        hit = self._deliver_hit(manifest_path, os.environ, dest, 0o755)
        if hit is not None:
            return hit[0], hit[1], True

        self._record_stat(hit=False)
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dest.parent) as td:
            tmp_out = Path(td) / dest.name
            cmd = [swiftc_bin, *flags, *[str(s) for s in srcs], "-o", str(tmp_out)]
            run = subprocess.run(cmd, cwd=REPO, capture_output=True, text=True)
            if run.returncode != 0:
                return False, run.stdout + run.stderr, False
            if not self.disabled and tmp_out.exists():
                blob_sha = self._store_blob(tmp_out)
                manifest_data = {"blob": blob_sha, "deps": src_entries, "env_deps": sw_env, "stderr": run.stderr}
                self._atomic_write_bytes(
                    manifest_path,
                    json.dumps(manifest_data, separators=(",", ":")).encode("utf-8"),
                    0o644,
                )
            os.chmod(tmp_out, 0o755)
            tmp_out.replace(dest)
        return True, run.stderr, False


def ensure_bearssl() -> Path:
    """Ensure `build/sel4/bearssl-0.6/src` is unpacked safely under lock."""
    dest = REPO / "build/sel4/bearssl-0.6"
    if (dest / "src").is_dir():
        return dest
    sel4_build_dir = REPO / "kernel/sel4"
    if str(sel4_build_dir) not in sys.path:
        sys.path.insert(0, str(sel4_build_dir))
    import build as sel4_build  # noqa: E402
    sel4_build.source(sel4_build.BEARSSL, dest)
    if not (dest / "src").is_dir():
        raise RuntimeError(f"BearSSL sources missing at {dest}")
    return dest


def bearssl_pkg_items(src: Path) -> list[tuple[Path, list[str]]]:
    """Source/flag list matching system/package-manager/verify_crypto.c."""
    flags = ["-O2", "-I", str(src / "inc"), "-I", str(src / "src")]
    files: list[Path] = []
    files.extend(sorted((src / "src/int").glob("i31_*.c")))
    files.append(src / "src/int/i32_div32.c")
    files.extend(sorted((src / "src/codec").glob("*.c")))
    files.append(src / "src/hash/sha2small.c")
    files.extend([
        src / "src/ec/ecdsa_i31_vrfy_raw.c",
        src / "src/ec/ecdsa_i31_bits.c",
        src / "src/ec/ec_p256_m31.c",
    ])
    files.extend(sorted((src / "src/ec").glob("ec_secp*.c")))
    files.append(REPO / "system/package-manager/verify_crypto.c")
    return [(f, flags) for f in files]


def bearssl_pairing_items(src: Path) -> list[tuple[Path, list[str]]]:
    """Source/flag list matching tools/shield-trainer/test_pairing.sh."""
    flags = ["-O2", "-I", str(src / "inc"), "-I", str(src / "src")]
    files: list[Path] = []
    files.extend(sorted((src / "src/int").glob("i31_*.c")))
    files.append(src / "src/int/i32_div32.c")
    files.extend(sorted((src / "src/codec").glob("*.c")))
    files.extend([
        src / "src/hash/sha2small.c",
        src / "src/ec/ecdsa_i31_vrfy_asn1.c",
        src / "src/ec/ecdsa_i31_vrfy_raw.c",
        src / "src/ec/ecdsa_i31_bits.c",
        src / "src/ec/ecdsa_atr.c",
        src / "src/ec/ec_prime_i31.c",
    ])
    files.extend(sorted((src / "src/ec").glob("ec_secp*.c")))
    files.append(REPO / "services/sentinel/crypto.c")
    return [(f, flags) for f in files]


def bearssl_wifitls_items(src: Path) -> list[tuple[Path, list[str]]]:
    """Source/flag list matching tests/integration/run.sh libwifitls.a."""
    bear_flags = ["-O2", "-I", str(src / "inc"), "-I", str(src / "src")]
    adapter_flags = ["-O2", "-Wall", "-Wextra", "-I", str(src / "inc")]
    files = [f for f in sorted((src / "src").glob("*/*.c")) if f.is_file()]
    files += [f for f in sorted((src / "src").glob("*.c")) if f.is_file()]
    items = [(f, bear_flags) for f in files]
    items.append((REPO / "targets/moto-g-pure/eap_tls_bearssl.c", adapter_flags))
    items.append((REPO / "tests/integration/radio/eap_server.c", adapter_flags))
    return items


def ensure_wifi_pki(pki: Path) -> None:
    """Create 30-day test PKI once per week for Wi-Fi integration tests."""
    done = pki / "done"
    if done.exists() and (time.time() - done.stat().st_mtime) < 7 * 86400:
        required = ("ca.der", "other-ca.der", "server.der", "server.key.der",
                    "client.der", "client.key.der", "stranger.der", "stranger.key.der")
        if all((pki / f).is_file() and (pki / f).stat().st_size > 0 for f in required):
            return
    pki.parent.mkdir(parents=True, exist_ok=True)
    tmp = Path(tempfile.mkdtemp(dir=pki.parent))
    try:
        def ossl(*args: str) -> None:
            subprocess.run(["openssl", *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        (tmp / "ca.cnf").write_text(
            "[req]\ndistinguished_name=dn\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\n"
            "keyUsage=critical,keyCertSign,cRLSign\n"
        )
        for ca in ("ca", "other-ca"):
            ossl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(tmp / f"{ca}.key"))
            ossl("req", "-x509", "-sha256", "-new", "-key", str(tmp / f"{ca}.key"),
                 "-subj", f"/CN=Violet test {ca}", "-days", "30",
                 "-config", str(tmp / "ca.cnf"), "-extensions", "ca", "-out", str(tmp / f"{ca}.pem"))
            ossl("x509", "-in", str(tmp / f"{ca}.pem"), "-outform", "DER", "-out", str(tmp / f"{ca}.der"))

        def leaf(name: str, ca: str, ext: str) -> None:
            ossl("req", "-new", "-key", str(tmp / f"{name}.key"), "-subj", f"/CN={name}", "-out", str(tmp / f"{name}.csr"))
            (tmp / f"{name}.ext").write_text(ext + "\n")
            ossl("x509", "-req", "-sha256", "-in", str(tmp / f"{name}.csr"),
                 "-CA", str(tmp / f"{ca}.pem"), "-CAkey", str(tmp / f"{ca}.key"),
                 "-CAcreateserial", "-days", "30", "-extfile", str(tmp / f"{name}.ext"),
                 "-out", str(tmp / f"{name}.pem"))
            ossl("x509", "-in", str(tmp / f"{name}.pem"), "-outform", "DER", "-out", str(tmp / f"{name}.der"))

        ossl("genrsa", "-out", str(tmp / "server.key"), "2048")
        ossl("rsa", "-in", str(tmp / "server.key"), "-outform", "DER", "-out", str(tmp / "server.key.der"))
        leaf("server", "ca", "subjectAltName=DNS:radius.violet.test\nextendedKeyUsage=serverAuth")
        for c in ("client", "stranger"):
            ossl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(tmp / f"{c}.key"))
            ossl("ec", "-in", str(tmp / f"{c}.key"), "-outform", "DER", "-out", str(tmp / f"{c}.key.der"))
        leaf("client", "ca", "extendedKeyUsage=clientAuth")
        leaf("stranger", "other-ca", "extendedKeyUsage=clientAuth")
        (tmp / "done").touch()
        if pki.exists():
            shutil.rmtree(pki, ignore_errors=True)
        tmp.replace(pki)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def integration_prep(out: Path, cas: CompileCAS, cc_bin: str, jobs: int) -> None:
    """Prepare BearSSL libraries, fixtures, and Wi-Fi PKI for integration tests."""
    out.mkdir(parents=True, exist_ok=True)
    src = ensure_bearssl()
    tasks = {
        "libpackagecrypto.a": bearssl_pkg_items(src),
        "libwifitls.a": bearssl_wifitls_items(src),
        "libbtcrypto.a": [(REPO / "services/bluetooth/crypto.c", ["-O2", "-Wall", "-Wextra", "-I", str(src / "inc")])],
        "libwatchdoggate.a": [(REPO / "tests/integration/kernel/watchdog_gate.c", ["-O2", "-Wall", "-Wextra", "-I", str(REPO / "platform/sel4/include")])],
        "libfogonausb.a": [(REPO / "tests/integration/kernel/fogona_usb.c", ["-O2", "-Wall", "-Wextra", "-I", str(REPO / "targets/moto-g-play-2024")])],
    }

    def run_archive(name: str, items: list[tuple[Path, list[str]]]) -> None:
        ok, err, _ = cas.archive_c(cc_bin, items, out / name, max_workers=max(2, jobs // 4))
        if not ok:
            raise RuntimeError(f"integration-prep {name} failed:\n{err}")

    def gen_fixtures() -> None:
        fx = out / "fixtures"
        shutil.rmtree(fx, ignore_errors=True)
        subprocess.run([sys.executable, str(REPO / "tools/test_ota_bundle.py"), "--fixtures", str(fx)], check=True)

    with ThreadPoolExecutor(min(7, jobs)) as pool:
        futs = [pool.submit(run_archive, n, items) for n, items in tasks.items()]
        futs.append(pool.submit(ensure_wifi_pki, out / "pki"))
        futs.append(pool.submit(gen_fixtures))
        for f in futs:
            f.result()


def run_cmd(cmd: list[str], cwd: Path = REPO, env: dict[str, str] | None = None) -> tuple[bool, str]:
    """Execute a command capturing combined output."""
    merged_env = dict(os.environ)
    if env:
        merged_env.update(env)
    run = subprocess.run(cmd, cwd=cwd, env=merged_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    return run.returncode == 0, run.stdout


class DAGRunner:
    """Priority-ordered parallel DAG executor."""

    def __init__(self, jobs: int) -> None:
        self.jobs = max(1, jobs)
        self.nodes: dict[str, tuple[int, list[str], object]] = {}
        self.results: dict[str, tuple[bool, float, str]] = {}

    def add(self, name: str, fn: object, deps: list[str] | None = None, priority: int = 10) -> None:
        """Register node (`priority`: lower runs earlier)."""
        self.nodes[name] = (priority, list(deps or []), fn)

    def run(self) -> tuple[bool, list[tuple[str, float, str]]]:
        deps_left = {n: set(deps) for n, (_, deps, _) in self.nodes.items()}
        dependents: dict[str, list[str]] = {n: [] for n in self.nodes}
        for n, dset in deps_left.items():
            for d in dset:
                dependents[d].append(n)

        ready: list[tuple[int, str]] = []
        for n, dset in deps_left.items():
            if not dset:
                heapq.heappush(ready, (self.nodes[n][0], n))

        inflight: dict = {}
        failed = False
        timings: list[tuple[str, float, str]] = []

        def run_node(name: str) -> tuple[bool, float, str]:
            t0 = time.monotonic()
            try:
                res = self.nodes[name][2]()
                if isinstance(res, tuple) and len(res) == 2:
                    ok, out = res
                else:
                    ok, out = True, ""
            except Exception as exc:
                ok, out = False, f"{type(exc).__name__}: {exc}"
            return bool(ok), time.monotonic() - t0, out

        with ThreadPoolExecutor(max_workers=self.jobs) as pool:
            while ready or inflight:
                while ready and len(inflight) < self.jobs:
                    _, name = heapq.heappop(ready)
                    fut = pool.submit(run_node, name)
                    inflight[fut] = name
                if not inflight:
                    break
                done, _ = wait(inflight.keys(), return_when=FIRST_COMPLETED)
                for fut in done:
                    name = inflight.pop(fut)
                    ok, dur, out = fut.result()
                    self.results[name] = (ok, dur, out)
                    timings.append((name, dur, out))
                    if not ok:
                        failed = True
                        print(f"\nFAIL [{name}] ({dur:.2f}s):\n{out}", flush=True)
                    else:
                        for child in dependents[name]:
                            deps_left[child].discard(name)
                            if not deps_left[child]:
                                heapq.heappush(ready, (self.nodes[child][0], child))
        return not failed, timings


def add_rustc_test(
    dag: DAGRunner, cas: CompileCAS, rustc_bin: Path, cc_bin: str,
    name: str, src: Path, out_bin: Path, extra_flags: list[str] | None = None,
    run_args: list[str] | None = None, env_builder=None, deps: list[str] | None = None,
    priority: int = 20, compile_only: bool = False,
) -> None:
    """Register compile + run node(s) for a standalone rustc test."""
    flags = ["--edition=2021", "--test", "-O", *(extra_flags or [])]
    comp_name = f"compile:{name}"

    def do_compile() -> tuple[bool, str]:
        extra_env = env_builder() if env_builder else None
        ok, err, hit = cas.compile_rustc(
            rustc_bin, [*flags, str(src)], out_bin, cwd=REPO,
            extra_env=extra_env, cc_bin=cc_bin, mode=0o755,
        )
        return ok, err

    dag.add(comp_name, do_compile, deps=deps, priority=priority)
    if not compile_only:
        def do_run() -> tuple[bool, str]:
            if not dag.results[comp_name][0]:
                return False, "skipped due to compile failure"
            extra_env = env_builder() if env_builder else None
            return run_cmd([str(out_bin), *(run_args or [])], cwd=REPO, env=extra_env)

        dag.add(f"run:{name}", do_run, deps=[comp_name], priority=priority)


def add_cc_test(
    dag: DAGRunner, cas: CompileCAS, cc_bin: str,
    name: str, srcs: list[Path], out_bin: Path, flags: list[str],
    deps: list[str] | None = None, priority: int = 25,
) -> None:
    """Register compile + run nodes for a standalone C test."""
    comp_name = f"compile:{name}"

    def do_compile() -> tuple[bool, str]:
        ok, err, _ = cas.compile_cc(cc_bin, [*flags, *(str(s) for s in srcs)], out_bin, cwd=REPO)
        return ok, err

    dag.add(comp_name, do_compile, deps=deps, priority=priority)

    def do_run() -> tuple[bool, str]:
        if not dag.results[comp_name][0]:
            return False, "skipped due to compile failure"
        return run_cmd([str(out_bin)], cwd=REPO)

    dag.add(f"run:{name}", do_run, deps=[comp_name], priority=priority)


def add_swift_test(
    dag: DAGRunner, cas: CompileCAS, name: str, srcs: list[Path], out_bin: Path,
    priority: int = 15, flags: list[str] | None = None,
) -> None:
    """Register compile + run nodes for a Darwin Swift host test."""
    comp_name = f"compile:swift:{name}"

    def do_compile() -> tuple[bool, str]:
        ok, err, _ = cas.compile_swift(srcs, out_bin, flags=flags)
        return ok, err

    dag.add(comp_name, do_compile, priority=priority)

    def do_run() -> tuple[bool, str]:
        if not dag.results[comp_name][0]:
            return False, "skipped due to compile failure"
        return run_cmd([str(out_bin)], cwd=REPO)

    dag.add(f"run:swift:{name}", do_run, deps=[comp_name], priority=priority)


def discover_python_tests() -> list[tuple[str, str]]:
    """(task name, path) of every test_*.py git tracks or would add, less NOT_HOST_TESTS."""
    # git's list leaves out build/ and the other ignored trees without a second list of them here.
    listed = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "*.py"],
        cwd=REPO, capture_output=True, text=True,
    )
    if listed.returncode != 0:
        raise SystemExit(f"git ls-files failed, so the Python tests cannot be found: {listed.stderr.strip()}")
    paths = sorted(
        path for path in set(listed.stdout.split("\0"))
        if Path(path).name.startswith("test_") and not path.startswith(NOT_HOST_TESTS) and (REPO / path).is_file()
    )
    stems = [Path(path).stem for path in paths]
    # py:<file name>; two files of one name are told apart by their paths.
    return [(stem if stems.count(stem) == 1 else path[:-3], path) for stem, path in zip(stems, paths)]


RAN_TESTS = re.compile(r"^Ran (\d+) tests? in ", re.M)
ALL_SKIPPED: list[str] = []  # discovered files whose every test skipped itself; the summary line names them
# Each task's last run time, kept beside the compile cache: the Python tests that took longest start first.
DURATIONS = REPO / "build/tests/durations.json"


# unittest's own summary of all-skipped: "OK (skipped=N)" and nothing else in the brackets.
ONLY_SKIPS = re.compile(r"^OK \(skipped=(\d+)\)\s*$", re.M)
# A file written for unittest: a class on TestCase (the bases may span lines) or a test method.
UNITTEST_SOURCE = re.compile(r"^\s*class\s+\w+\s*\([^)]*TestCase\b|^\s+def test_\w+\(\s*self\b", re.M)


def python_test_guard(source: str, out: str) -> str | None:
    """Why a test file that exited 0 still ran no test, or None. Judged by what it printed."""
    ran = [int(n) for n in RAN_TESTS.findall(out)]
    if ran:  # unittest ran, however the file is written: it must have run a test, or skipped (setUpClass, setUpModule)
        if not any(ran) and not ONLY_SKIPS.search(out):
            return "ran unittest, which found no test to run"
    elif UNITTEST_SOURCE.search(source):
        return 'defines unittest tests but ran none: end it with `if __name__ == "__main__": unittest.main()`'
    elif not out.strip():
        return "printed nothing, so nothing shows that it ran a test: run the tests when the file runs as a script and print the result"
    return None


def all_skipped(out: str) -> bool:
    """Whether unittest reports that every test it ran was skipped (none ran, when a class or the module skipped)."""
    ran, skipped = RAN_TESTS.findall(out), ONLY_SKIPS.findall(out)
    return bool(ran and skipped) and int(ran[-1]) in (0, int(skipped[-1]))


def run_python_test(py: str, path: str) -> tuple[bool, str]:
    """Run one discovered test as `python3 <file>`; a pass that ran no test is a failure."""
    ok, out = run_cmd([py, path])
    why = python_test_guard((REPO / path).read_text(encoding="utf-8", errors="replace"), out) if ok else None
    if why:
        return False, f"{path} {why}\n{out}"
    if ok and all_skipped(out):
        ALL_SKIPPED.append(path)
    return ok, out


def last_durations() -> dict[str, float]:
    """The saved run times; a file that is missing, half-written or holds anything but seconds counts for nothing."""
    try:
        return {n: d for n, d in json.loads(DURATIONS.read_text()).items() if type(d) in (int, float) and 0 <= d < 1e6}
    except (OSError, ValueError, TypeError, AttributeError):
        return {}


def save_durations(results: dict[str, tuple[bool, float, str]]) -> None:
    """Merge this run's times over the saved ones. Written whole and renamed, so two runs cannot interleave; a failure to save fails no test."""
    tmp = DURATIONS.with_name(f"{DURATIONS.name}.{os.getpid()}.tmp")
    try:
        DURATIONS.parent.mkdir(parents=True, exist_ok=True)
        tmp.write_text(json.dumps({**last_durations(), **{n: round(d, 2) for n, (_, d, _) in results.items()}}, indent=0, sort_keys=True))
        os.replace(tmp, DURATIONS)
    except OSError as exc:
        tmp.unlink(missing_ok=True)
        print(f"test-unit: run times not saved ({exc})", file=sys.stderr)


def python_test_priority(name: str, path: str, took: dict[str, float]) -> int:
    """Longest first, by the last run (a file not yet timed: about a second per 10 KB), so a slow
    test starts at once and does not end the run: 1 for 9 s and over, the default 10 for under 1 s."""
    seconds = took.get(f"py:{name}", (REPO / path).stat().st_size / 10_000)
    return 10 - min(9, int(seconds))


def all_skipped_clause() -> str:
    """The summary line's count of the files that ran no test because every test skipped itself."""
    return f", {len(ALL_SKIPPED)} ran no test (all skipped: {', '.join(sorted(ALL_SKIPPED))})" if ALL_SKIPPED else ""


def build_dag(jobs: int, rustc_bin: Path, cargo_bin: Path, cc_bin: str, cas: CompileCAS) -> DAGRunner:
    """Assemble every unit/host test node from Makefile test-unit + companion Swift tests."""
    dag = DAGRunner(jobs)
    py = sys.executable

    # Generated Rust wrappers (written only if changed so mtimes/CAS stay steady).
    def write_generated_wrappers() -> tuple[bool, str]:
        write_if_changed(
            REPO / "build/tests/scale/cores_test.rs",
            b'#! [no_std]\nextern crate alloc;\nextern crate std;\n'
            b'#[path = "../../../runtime/open/cores.rs"]\nmod cores;\n'.replace(b"#! ", b"#!"),
        )
        write_if_changed(
            REPO / "build/tests/power-key/lock_test.rs",
            b'#! [no_std]\nextern crate alloc;\nextern crate std;\n'
            b'#[path = "../../../runtime/open/lock.rs"]\nmod lock;\n'.replace(b"#! ", b"#!"),
        )
        shield_mods = (
            'extern crate alloc;\n'
            '#[path = "../../../runtime/open/policy.rs"] mod policy;\n'
            '#[path = "../../../runtime/open/shield.rs"] mod shield;\n'
            '#[path = "../../../runtime/open/scorer_model.rs"] mod scorer_model;\n'
            '#[path = "../../../runtime/open/scorer.rs"] mod scorer;\n'
            '#[path = "../../../runtime/open/scorer_replay.rs"] mod scorer_replay;\n'
        )
        write_if_changed(
            REPO / "build/tests/shield/host_test.rs",
            f"#![no_std]\nextern crate std;\n{shield_mods}".encode(),
        )
        traces_mods = shield_mods.replace('"../../../', '"../../../../')
        write_if_changed(
            REPO / "build/tests/frontier/traces/traces_test.rs",
            (
                "#![no_std]\nextern crate std;\n"
                + traces_mods
                + '#[path = "../../../../tools/shield-trainer/test_traces.rs"] mod real_traces;\n'
            ).encode(),
        )
        return True, ""

    dag.add("prep:wrappers", write_generated_wrappers, priority=0)
    dag.add("prep:bearssl", lambda: (bool(ensure_bearssl()), ""), priority=0)

    # --- BearSSL shared static archives & integration PKI ---
    int_out = REPO / "build/tests/integration"
    pkg_archive = int_out / "libpackagecrypto.a"
    pairing_archive = REPO / "build/tests/frontier/pairing/libpairingcrypto.a"

    dag.add(
        "prep:libpackagecrypto",
        lambda: cas.archive_c(cc_bin, bearssl_pkg_items(ensure_bearssl()), pkg_archive, max_workers=max(4, jobs // 4))[:2],
        deps=["prep:bearssl"], priority=1,
    )
    dag.add(
        "prep:libpairingcrypto",
        lambda: cas.archive_c(cc_bin, bearssl_pairing_items(ensure_bearssl()), pairing_archive, max_workers=max(4, jobs // 4))[:2],
        deps=["prep:bearssl"], priority=2,
    )
    dag.add(
        "prep:libwifitls",
        lambda: cas.archive_c(cc_bin, bearssl_wifitls_items(ensure_bearssl()), int_out / "libwifitls.a", max_workers=max(4, jobs // 2))[:2],
        deps=["prep:bearssl"], priority=1,
    )
    dag.add(
        "prep:libbtcrypto",
        lambda: cas.archive_c(cc_bin, [(REPO / "services/bluetooth/crypto.c", ["-O2", "-Wall", "-Wextra", "-I", str(ensure_bearssl() / "inc")])], int_out / "libbtcrypto.a")[:2],
        deps=["prep:bearssl"], priority=3,
    )
    dag.add(
        "prep:libwatchdoggate",
        lambda: cas.archive_c(cc_bin, [(REPO / "tests/integration/kernel/watchdog_gate.c", ["-O2", "-Wall", "-Wextra", "-I", str(REPO / "platform/sel4/include")])], int_out / "libwatchdoggate.a")[:2],
        priority=3,
    )
    dag.add(
        "prep:libfogonausb",
        lambda: cas.archive_c(cc_bin, [(REPO / "tests/integration/kernel/fogona_usb.c", ["-O2", "-Wall", "-Wextra", "-I", str(REPO / "targets/moto-g-play-2024")])], int_out / "libfogonausb.a")[:2],
        priority=3,
    )
    def gen_wifi_pki(pki: Path) -> tuple[bool, str]:
        ensure_wifi_pki(pki)
        return True, ""

    dag.add("prep:wifi_pki", lambda: gen_wifi_pki(int_out / "pki"), priority=2)

    def make_fixtures(script: str, target_dir: Path) -> tuple[bool, str]:
        shutil.rmtree(target_dir, ignore_errors=True)
        return run_cmd([py, script, "--fixtures", str(target_dir)])

    dag.add("prep:fx:signing", lambda: make_fixtures("image/packages/test_package_format.py", REPO / "build/tests/signing/fixtures"), priority=2)
    dag.add("prep:fx:ota", lambda: make_fixtures("tools/test_ota_bundle.py", REPO / "build/tests/ota/fixtures"), priority=2)
    dag.add("prep:fx:bootchain", lambda: make_fixtures("tools/test_boot_manifest.py", REPO / "build/tests/bootchain/fixtures"), priority=2)
    dag.add("prep:fx:integration", lambda: make_fixtures("tools/test_ota_bundle.py", int_out / "fixtures"), priority=2)
    dag.add(
        "prep:fx:pairing",
        lambda: ((REPO / "build/tests/frontier/pairing").mkdir(parents=True, exist_ok=True),
                 run_cmd([py, "tools/shield-trainer/pairing.py", "fixtures", "build/tests/frontier/pairing/vectors.txt"]))[1],
        priority=3,
    )

    # --- Integration build + 4 KiB / 64 KiB parallel runs ---
    def compile_verify_rlib() -> tuple[bool, str]:
        env = {"VIOLET_SYSTEM_VERSION": "4", "VIOLET_PACKAGE_KEYS_RS": str((int_out / "fixtures/package_keys.rs").resolve())}
        ok, err, _ = cas.compile_rustc(
            rustc_bin,
            ["--edition=2021", "-O", "--crate-type=rlib", "--crate-name", "violet_verify",
             "system/package-manager/verify.rs", "-L", str(pkg_archive.parent), "-l", "static=packagecrypto"],
            int_out / "libviolet_verify.rlib", cwd=REPO, extra_env=env, cc_bin=cc_bin, mode=0o644,
        )
        return ok, err

    dag.add("compile:libviolet_verify", compile_verify_rlib, deps=["prep:libpackagecrypto", "prep:fx:integration"], priority=1)

    for tag, extra in (("integration", []), ("integration-page64", ["--cfg", "page64", "--cfg", "loop_meter"])):
        cname = f"compile:{tag}"
        bin_path = int_out / tag

        def make_comp(ep: list[str], outp: Path):
            def _fn() -> tuple[bool, str]:
                env = {"VIOLET_PACKAGE_KEYS_RS": str((int_out / "fixtures/package_keys.rs").resolve())}
                ok, err, _ = cas.compile_rustc(
                    rustc_bin,
                    ["--edition=2021", "--test", "-O", *ep, "tests/integration/main.rs",
                     "-L", str(int_out),
                     "-l", "static=packagecrypto", "-l", "static=btcrypto", "-l", "static=wifitls",
                     "-l", "static=watchdoggate", "-l", "static=fogonausb",
                     "--extern", f"violet_verify={int_out / 'libviolet_verify.rlib'}"],
                    outp, cwd=REPO, extra_env=env, cc_bin=cc_bin, mode=0o755,
                )
                return ok, err
            return _fn

        dag.add(
            cname,
            make_comp(extra, bin_path),
            deps=["compile:libviolet_verify", "prep:libwifitls", "prep:libbtcrypto", "prep:libwatchdoggate", "prep:libfogonausb"],
            priority=1,
        )
        dag.add(
            f"run:{tag}",
            lambda outp=bin_path, cn=cname: (False, "compile failed") if not dag.results[cn][0] else run_cmd(
                [str(outp)], env={"OTA_FIXTURES": str(int_out / "fixtures"), "WIFI_PKI": str(int_out / "pki")}
            ),
            deps=[cname, "prep:wifi_pki"],
            priority=1,
        )

    # --- BearSSL downstream host tests ---
    add_rustc_test(
        dag, cas, rustc_bin, cc_bin, "verify_test", REPO / "system/package-manager/verify.rs",
        REPO / "build/tests/signing/verify_test",
        extra_flags=["-L", str(pkg_archive.parent), "-l", "static=packagecrypto"],
        env_builder=lambda: {
            "VIOLET_PACKAGE_KEYS_RS": str((REPO / "build/tests/signing/fixtures/package_keys.rs").resolve()),
            "VPK_FIXTURES": str(REPO / "build/tests/signing/fixtures"),
        },
        deps=["prep:libpackagecrypto", "prep:fx:signing"], priority=5,
    )
    add_rustc_test(
        dag, cas, rustc_bin, cc_bin, "ota_manifest_test", REPO / "system/package-manager/test_ota.rs",
        REPO / "build/tests/ota/manifest_test",
        extra_flags=["-L", str(pkg_archive.parent), "-l", "static=packagecrypto"],
        env_builder=lambda: {
            "VIOLET_PACKAGE_KEYS_RS": str((REPO / "build/tests/ota/fixtures/package_keys.rs").resolve()),
            "OTA_FIXTURES": str(REPO / "build/tests/ota/fixtures"),
        },
        deps=["prep:libpackagecrypto", "prep:fx:ota"], priority=5,
    )
    add_rustc_test(
        dag, cas, rustc_bin, cc_bin, "boot_verified_test", REPO / "boot/loader/test_verified.rs",
        REPO / "build/tests/bootchain/verified_test",
        extra_flags=["-L", str(pkg_archive.parent), "-l", "static=packagecrypto"],
        env_builder=lambda: {
            "VIOLET_PACKAGE_KEYS_RS": str((REPO / "build/tests/bootchain/fixtures/package_keys.rs").resolve()),
            "BOOT_FIXTURES": str(REPO / "build/tests/bootchain/fixtures"),
        },
        deps=["prep:libpackagecrypto", "prep:fx:bootchain"], priority=5,
    )
    add_rustc_test(
        dag, cas, rustc_bin, cc_bin, "pairing_test", REPO / "tools/shield-trainer/test_pairing.rs",
        REPO / "build/tests/frontier/pairing/pairing_test",
        extra_flags=["-L", str(pairing_archive.parent), "-l", "static=pairingcrypto"],
        env_builder=lambda: {"VSP1_FIXTURES": str(REPO / "build/tests/frontier/pairing/vectors.txt")},
        deps=["prep:libpairingcrypto", "prep:fx:pairing"], priority=5,
    )

    # --- Long-tail / high-priority tests started immediately at t=0 ---
    add_rustc_test(
        dag, cas, rustc_bin, cc_bin, "storage_host", REPO / "services/storage/tests/host.rs",
        REPO / "build/tests/storage/host", extra_flags=["--cfg", "fogona_migration"], priority=1,
    )
    add_rustc_test(
        dag, cas, rustc_bin, cc_bin, "crypt_host", REPO / "services/storage/crypt/tests/host.rs",
        REPO / "build/tests/crypt/host", priority=4,
    )

    def cargo_build_tests(extra_args: list[str]) -> tuple[bool, list[tuple[str, str]], str]:
        p = subprocess.run(
            [str(cargo_bin), "test", "--profile", "host-test", "--locked", *extra_args,
             "--target-dir", "../build/host-tests", "--no-run", "--message-format=json"],
            cwd=REPO / "apps", env=dict(os.environ, RUSTC=os.path.abspath(rustc_bin)),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        if p.returncode != 0:
            return False, [], p.stdout + p.stderr
        exes: list[tuple[str, str]] = []
        for line in p.stdout.splitlines():
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("reason") == "compiler-artifact" and msg.get("profile", {}).get("test") and msg.get("executable"):
                exes.append((msg["target"]["name"], msg["executable"]))
        return bool(exes), exes, p.stderr

    apps_exes: list[tuple[str, str]] = []
    violet_nofeat_exes: list[tuple[str, str]] = []
    deferred_agent_exes: list[tuple[str, str]] = []

    def cargo_apps_build() -> tuple[bool, str]:
        ok, exes, err = cargo_build_tests(["--lib", "--bins", "-p", "violet", "-p", "home", "-p", "settings", "-p", "bitchat", "-p", "agent", "-p", "missions"])
        for name, exe in exes:
            if name == "agent":
                deferred_agent_exes.append((name, exe))
            else:
                apps_exes.append((name, exe))
        return bool(apps_exes) and ok, err

    def _run_app_crate(item: tuple[str, str]) -> tuple[str, bool, str]:
        name, exe = item
        # Keep `violet` single-threaded so tests using process-global frame::time() never race.
        threads = "1" if name == "violet" else "4"
        return name, *run_cmd([exe], cwd=REPO / "apps", env={"RUST_TEST_THREADS": threads})

    def cargo_apps_run_all() -> tuple[bool, str]:
        if not dag.results["cargo:apps:build"][0]:
            return False, "skipped due to cargo build failure"
        with ThreadPoolExecutor(max(1, len(apps_exes))) as pool:
            outcomes = list(pool.map(_run_app_crate, apps_exes))
        errs = [f"[{n}]\n{out}" for n, ok, out in outcomes if not ok]
        return not errs, "\n".join(errs)

    def cargo_violet_nofeat_build() -> tuple[bool, str]:
        ok, exes, err = cargo_build_tests(["--no-default-features", "--lib", "-p", "violet"])
        violet_nofeat_exes.extend(exes)
        return ok, err

    dag.add("cargo:apps:build", cargo_apps_build, priority=0)
    dag.add("cargo:apps:run", cargo_apps_run_all, deps=["cargo:apps:build"], priority=0)
    dag.add("cargo:apps:violet_nofeat_build", cargo_violet_nofeat_build, deps=["cargo:apps:build"], priority=2)
    dag.add(
        "cargo:apps:violet_nofeat_run",
        lambda: (False, "build failed") if not dag.results["cargo:apps:violet_nofeat_build"][0] else run_cmd(
            [violet_nofeat_exes[0][1]], cwd=REPO / "apps", env={"RUST_TEST_THREADS": "1"}
        ),
        deps=["cargo:apps:violet_nofeat_build"], priority=2,
    )
    dag.deferred_agent_exes = deferred_agent_exes

    # Other Cargo packages (`runtime/verify` and `tests/formal`).
    # Use abspath (not resolve) so a rustup proxy symlink named `rustc` keeps its basename.
    rustc_abs = Path(os.path.abspath(rustc_bin))
    rust_bin_dir = str(rustc_abs.parent)
    cargo_env = {
        "RUSTC": str(rustc_abs),
        "PATH": f"{rust_bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
    }
    rustdoc_bin = rustc_abs.with_name("rustdoc")
    if rustdoc_bin.exists():
        cargo_env["RUSTDOC"] = str(rustdoc_bin)
    dag.add(
        "cargo:runtime_verify",
        lambda: run_cmd([
            str(cargo_bin), "test", "--locked", "--manifest-path", "runtime/verify/Cargo.toml",
            "--target-dir", "build/tests/runtime-verify",
        ], env=cargo_env),
        priority=4,
    )
    dag.add(
        "cargo:formal",
        lambda: run_cmd([
            str(cargo_bin), "test", "--release", "--tests", "--manifest-path", "tests/formal/Cargo.toml",
            "--target-dir", "build/tests/formal",
        ], env=cargo_env),
        priority=4,
    )

    # AArch64 service cross-compilation & size checks.
    dag.add(
        "py:check_aarch64",
        lambda: run_cmd([py, "services/check_aarch64.py", "--if-available"], env={"HOST_RUSTC": os.path.abspath(rustc_bin)}),
        priority=2,
    )

    # Capability formal verifier & live mutation tests.
    dag.add("py:cap_verify_full", lambda: run_cmd([py, "-m", "tools.cap_verify", "--profile", "full"]), priority=3)

    # Open Runtime dual-target rmeta typecheck from runtime/arch/test_host.sh (if targets installed).
    def open_typecheck_prep() -> tuple[bool, str]:
        sysroot = subprocess.run([str(rustc_bin), "--print", "sysroot"], capture_output=True, text=True).stdout.strip()
        if not ((Path(sysroot) / "lib/rustlib/aarch64-unknown-none").is_dir() and (Path(sysroot) / "lib/rustlib/armv7a-none-eabi").is_dir()):
            return True, ""
        open_dir = REPO / "build/tests/aarch64/open-typecheck"
        write_if_changed(open_dir / "glyphs.rs", b'const ALPHABET:&[u8]=b"";\nconst GLYPHS:&[[u8;5]]=&[];\n')
        write_if_changed(open_dir / "companion_key.rs", b"pub const COMPANION_KEY: [u8; 65] = [4; 65];\n")
        write_if_changed(
            open_dir / "open.rs",
            (
                "#![no_std]\n#![allow(dead_code)]\nextern crate alloc;\n"
                "#[path=\"../../../../runtime/protocol.rs\"] mod protocol;\n"
                "#[path=\"../../../../runtime/open/mod.rs\"] mod process;\n"
                "#[path=\"companion_key.rs\"] mod companion_key;\n"
                "#[panic_handler] fn panic(_: &core::panic::PanicInfo)->!{loop{}}\n"
                "#[no_mangle] pub extern \"C\" fn component_main(identity:u32){let _=identity;process::run()}\n"
            ).encode(),
        )
        with ThreadPoolExecutor(3) as pool:
            res = list(pool.map(
                lambda spec: cas.compile_rustc(
                    rustc_bin,
                    ["--edition=2021", "--crate-type=lib", "--emit=metadata", f"--target={spec[0]}", "-Cpanic=abort", *spec[1], str(open_dir / "open.rs")],
                    open_dir / f"open-{spec[0]}{spec[2]}.rmeta", cwd=REPO,
                    extra_env={"VIOLET_GLYPHS_RS": str((open_dir / "glyphs.rs").resolve())},
                    cc_bin=cc_bin, mode=0o644,
                ),
                [("armv7a-none-eabi", [], ""), ("aarch64-unknown-none", [], ""), ("aarch64-unknown-none", ["--cfg", "qemu_board"], "-qemu")],
            ))
        errs = [err for ok, err, _ in res if not ok]
        return not errs, "\n".join(errs)

    dag.add("compile:open_typecheck", open_typecheck_prep, priority=8)

    # --- All remaining standalone Rust unit tests ---
    standalone_rust: list[tuple[str, str, str, list[str], list[str], list[str] | None, int]] = [
        ("fogona_radio", "targets/moto-g-play-2024/wlan/service_host.rs", "build/tests/fogona-radio", [], [], None, 10),
        ("mic", "services/audio/mic.rs", "build/tests/mic", [], [], None, 15),
        ("protect", "services/audio/protect.rs", "build/tests/protect", [], [], None, 15),
        ("vaud", "targets/qemu/vaud.rs", "build/tests/vaud", [], [], None, 15),
        ("audio_host", "runtime/open/tests/audio_host.rs", "build/tests/audio_host", [], [], None, 15),
        ("power_policy", "services/power/policy.rs", "build/tests/power_policy", [], [], None, 15),
        ("power_motor", "services/power/motor.rs", "build/tests/power_motor", [], [], None, 15),
        ("haptic_host", "runtime/open/haptic.rs", "build/tests/haptic_host", [], [], None, 15),
        ("motion_draw", "runtime/open/motion_draw.rs", "build/tests/motion_draw", [], [], None, 15),
        ("intf_beam", "targets/moto-g-play-2024/test_intf_beam.rs", "build/tests/intf_beam", [], [], None, 15),
        ("powerctl_host", "runtime/open/tests/powerctl_host.rs", "build/tests/powerctl_host", ["-A", "dead_code"], [], None, 15),
        ("resume_host", "runtime/open/tests/resume_host.rs", "build/tests/resume_host", ["-A", "dead_code"], [], None, 15),
        ("power_tables", "targets/moto-g-pure/test_power_tables.rs", "build/tests/power2/power_tables_test", [], [], None, 15),
        ("cpufreq", "targets/moto-g-pure/test_cpufreq.rs", "build/tests/power2/cpufreq_test", [], [], None, 15),
        ("charger", "targets/moto-g-pure/test_charger.rs", "build/tests/power2/charger_test", [], [], None, 15),
        ("accel_fogona", "targets/moto-g-play-2024/test_accel.rs", "build/tests/power2/accel_fogona_test", [], [], None, 15),
        ("memprot", "runtime/open/tests/memprot_host.rs", "build/tests/memprot/host", [], [], None, 12),
        ("paging4", "runtime/open/tests/paging_host.rs", "build/tests/scale/paging4", [], [], None, 10),
        ("paging64", "runtime/open/tests/paging_host.rs", "build/tests/scale/paging64", ["--cfg", "page64"], [], None, 10),
        ("cores", "build/tests/scale/cores_test.rs", "build/tests/scale/cores", [], [], ["prep:wrappers"], 15),
        ("iov", "runtime/open/tests/iov_host.rs", "build/tests/scale/iov", [], [], None, 15),
        ("memres", "runtime/open/tests/memres_host.rs", "build/tests/memprot/memres_host", [], [], None, 15),
        ("tcb_host", "runtime/open/tests/tcb_host.rs", "build/tests/tcbsplit/tcb_host", [], [], None, 12),
        ("broker_host", "runtime/open/tests/broker_host.rs", "build/tests/tcbsplit/broker_host", ["-A", "non_upper_case_globals"], [], None, 12),
        ("abi_host", "runtime/open/tests/abi_host.rs", "build/tests/abi/host", [], [], None, 15),
        ("wifi_pmf", "targets/moto-g-pure/test_pmf.rs", "build/tests/wifi-pmf", [], [], None, 15),
        ("hci_host", "runtime/open/tests/hci_host.rs", "build/tests/bt-wifi/hci_host", [], [], None, 15),
        ("sae", "targets/moto-g-pure/test_sae.rs", "build/tests/bt-wifi/sae", [], [], None, 15),
        ("appstore_reconcile", "runtime/open/tests/appstore_reconcile_host.rs", "build/tests/appstore_reconcile", [], [], None, 15),
        ("sysui_host", "runtime/open/tests/sysui_host.rs", "build/tests/trustedui/sysui_host", [], [], None, 15),
        ("display_host", "system/compositor/tests/host.rs", "build/tests/display/host", [], [], None, 10),
        ("display_band", "system/compositor/tests/host.rs", "build/tests/display/host-phone-band", ["--cfg", "band_over_app"], [], None, 10),
        ("power_key_lock", "build/tests/power-key/lock_test.rs", "build/tests/power-key/lock", ["-A", "dead_code"], [], ["prep:wrappers"], 15),
        ("shield_host", "build/tests/shield/host_test.rs", "build/tests/shield/host_test", ["-A", "dead_code"], [], ["prep:wrappers"], 10),
        ("shield_traces", "build/tests/frontier/traces/traces_test.rs", "build/tests/frontier/traces/traces_test", ["-A", "dead_code"], ["real_traces"], ["prep:wrappers"], 10),
        ("slot_test", "targets/moto-g-pure/test_slot.rs", "build/tests/ota/slot_test", [], [], None, 15),
        ("slotwrite_test", "services/storage/tests/slotwrite_host.rs", "build/tests/ota/slotwrite_test", [], [], None, 15),
        ("ota_staging", "runtime/open/tests/ota_staging_host.rs", "build/tests/ota/staging_test", [], [], None, 15),
        ("eap", "targets/moto-g-pure/test_eap.rs", "build/tests/frontier/eap/eap", [], [], None, 12),
        ("arch_host", "runtime/arch/tests/host.rs", "build/tests/aarch64/arch_host", ["-A", "dead_code"], ["-q"], None, 15),
        ("qemu64_host", "targets/qemu64/tests/host.rs", "build/tests/aarch64/qemu64_host", ["-A", "dead_code"], ["-q"], None, 15),
        ("policy_host", "runtime/open/tests/policy_host.rs", "build/tests/policy/host", [], [], None, 10),
        ("hotswap_host", "runtime/open/tests/hotswap_host.rs", "build/tests/hotswap/hotswap_host", [], [], None, 10),
        ("overlay_host", "runtime/open/tests/overlay_host.rs", "build/tests/overlay/overlay_host", [], [], None, 10),
        ("twin_host", "runtime/open/tests/twin_host.rs", "build/tests/twin/twin_host", [], [], None, 10),
        ("sentinel_host", "system/sentinel/tests/sentinel_host.rs", "build/tests/sentinel/sentinel_host", ["-A", "dead_code"], [], None, 12),
    ]
    for name, src, outp, flags, rargs, d, prio in standalone_rust:
        add_rustc_test(
            dag, cas, rustc_bin, cc_bin, name, REPO / src, REPO / outp,
            extra_flags=flags, run_args=rargs, deps=d, priority=prio,
        )
    # test_history uses `--edition=2021 --test` (exact match to Makefile:349).
    dag.add(
        "compile:test_history",
        lambda: cas.compile_rustc(
            rustc_bin, ["--edition=2021", "--test", "targets/moto-g-pure/test_history.rs"],
            REPO / "build/tests/test-history", cwd=REPO, cc_bin=cc_bin,
        )[:2],
        priority=15,
    )
    dag.add(
        "run:test_history",
        lambda: (False, "compile failed") if not dag.results["compile:test_history"][0] else run_cmd([str(REPO / "build/tests/test-history")]),
        deps=["compile:test_history"], priority=15,
    )

    # --- All standalone C unit tests ---
    wlan_c_flags = ["-std=c11", "-Wall", "-Wextra", "-O2"]
    sys_c_flags = ["-std=gnu11", "-O1", "-Wall", "-Wextra"]
    sock_flags = ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-Wno-unused-parameter", "-I", "targets/moto-g-pure/ip/test"]
    c_tests: list[tuple[str, list[str], str, list[str]]] = [
        ("fogona_scan_timing", ["targets/moto-g-play-2024/wlan/test_scan_timing.c"], "build/tests/fogona-scan-timing", wlan_c_flags),
        ("fogona_scan_request", ["targets/moto-g-play-2024/wlan/test_scan_request.c"], "build/tests/fogona-scan-request", wlan_c_flags),
        ("fogona_htt_tx", ["targets/moto-g-play-2024/wlan/test_htt_tx.c"], "build/tests/fogona-htt-tx", wlan_c_flags),
        ("fogona_htt_rx", ["targets/moto-g-play-2024/wlan/test_htt_rx.c"], "build/tests/fogona-htt-rx", wlan_c_flags),
        ("fogona_gtk_witness", ["targets/moto-g-play-2024/wlan/test_gtk_witness.c"], "build/tests/fogona-gtk-witness", wlan_c_flags),
        ("fogona_ce_rx", ["targets/moto-g-play-2024/wlan/test_ce_rx.c"], "build/tests/fogona-ce-rx", wlan_c_flags),
        ("fogona_smem_mmi_info", ["targets/moto-g-play-2024/wlan/test_smem_mmi_info.c"], "build/tests/fogona-smem-mmi-info", [*wlan_c_flags, "-Werror"]),
        (
            "fogona_ipa_qmap",
            [
                "targets/moto-g-play-2024/wlan/test_ipa_qmap.c",
                "targets/moto-g-play-2024/wlan/qmap.c",
                "targets/moto-g-play-2024/wlan/ipa_gsi.c",
                "targets/moto-g-play-2024/wlan/qmi_cellular.c",
            ],
            "build/tests/fogona-ipa-qmap",
            ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2", "-DFG_HOST_TEST=1", "-I", "targets/moto-g-play-2024/wlan"],
        ),
        (
            "fogona_cellular_qmi",
            [
                "targets/moto-g-play-2024/wlan/test_cellular_qmi.c",
                "targets/moto-g-play-2024/wlan/qmi_cellular.c",
                "targets/moto-g-play-2024/wlan/firmware_services.c",
                "targets/moto-g-play-2024/wlan/modem_smem.c",
                "targets/moto-g-play-2024/wlan/radio_platform.c",
            ],
            "build/tests/fogona-cellular-qmi",
            ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2", "-DFG_HOST_TEST=1", "-I", "targets/moto-g-play-2024/wlan"],
        ),
        ("sockets_c", ["targets/moto-g-pure/ip/test/test_sockets.c"], "build/tests/netcaps/sockets_c", sock_flags),
        ("sockets_c_wide", ["targets/moto-g-pure/ip/test/test_sockets.c"], "build/tests/netcaps/sockets_c_wide", ["-DVIOLET_WIDE_SOCKETS", *sock_flags]),
        ("sockets_c_fogona", ["targets/moto-g-pure/ip/test/test_sockets.c"], "build/tests/netcaps/sockets_c_fogona", ["-DVIOLET_WIDE_SOCKETS", "-DVIOLET_FOGONA_WIDE_SOCKETS", *sock_flags]),
        ("timekeeper_test", ["system/supervisor/tests/timekeeper_test.c"], "build/tests/power2/timekeeper_test", [*sys_c_flags, "-I", "platform/sel4/include"]),
        ("suspend_test", ["system/supervisor/tests/suspend_test.c"], "build/tests/power2/suspend_test", [*sys_c_flags, "-Werror"]),
        ("memory_test", ["system/supervisor/tests/memory_test.c"], "build/tests/aarch64-supervisor/memory_test", [*sys_c_flags, "-I", "system/supervisor/tests/model", "-I", "platform/sel4/include"]),
        ("service_core", ["system/supervisor/tests/service_core_test.c"], "build/tests/aarch64-supervisor/service_core_test", sys_c_flags),
        ("service_core_fogona", ["system/supervisor/tests/service_core_test.c"], "build/tests/aarch64-supervisor/service_core_fogona_test", [*sys_c_flags, "-DVIOLET_FOGONA"]),
        ("ssc_wire", ["targets/moto-g-play-2024/ssc_wire.c", "targets/moto-g-play-2024/test_ssc_wire.c"], "build/tests/power2/ssc_wire_test", [*sys_c_flags, "-Werror"]),
        ("fastrpc_vfs", ["targets/moto-g-play-2024/fastrpc_vfs.c", "targets/moto-g-play-2024/test_fastrpc_vfs.c"], "build/tests/power2/fastrpc_vfs_test", [*sys_c_flags, "-Werror"]),
        ("gpu_pm4", ["targets/moto-g-play-2024/test_gpu_pm4.c"], "build/tests/power2/gpu_pm4_test", [*sys_c_flags, "-Werror"]),
        ("open_recover", ["system/supervisor/test_open_recover.c"], "build/tests/tcbsplit/open_recover", sys_c_flags),
        ("ellis_smc", ["targets/moto-g-pure/test_ellis_smc.c", "targets/moto-g-pure/test_ellis_reference.c"], "build/tests/bootchain/ellis-smc", [*sys_c_flags, "-Werror"]),
        ("ellis_park", ["targets/moto-g-pure/test_ellis_park.c"], "build/tests/bootchain/ellis-park", [*sys_c_flags, "-Werror", "-pthread"]),
        ("radio_memory", ["targets/moto-g-pure/test_radio_memory.c"], "build/tests/bootchain/radio-memory", ["-std=c11", "-Wall", "-Wextra", "-Werror"]),
        ("fogona_mmu", ["targets/moto-g-play-2024/test_fg_mmu.c"], "build/tests/bootchain/fogona-mmu", ["-std=c11", "-Wall", "-Wextra", "-Werror"]),
    ]
    for name, srcs, outp, flags in c_tests:
        add_cc_test(dag, cas, cc_bin, name, [REPO / s for s in srcs], REPO / outp, flags)
    bearssl_dir = REPO / "build/sel4/bearssl-0.6"
    add_cc_test(
        dag, cas, cc_bin, "fogona_ufs_fw",
        [
            REPO / "targets/moto-g-play-2024/test_ufs_fw.c",
            REPO / "targets/moto-g-play-2024/loader/ufs_fw.c",
            REPO / "targets/moto-g-play-2024/loader/lz4.c",
            bearssl_dir / "src/hash/sha2small.c",
            bearssl_dir / "src/codec/dec32be.c",
            bearssl_dir / "src/codec/enc32be.c",
        ],
        REPO / "build/tests/fogona-ufs-fw",
        [
            "-std=c11", "-Wall", "-Wextra", "-Werror", "-O2",
            "-DFG_HOST_TEST=1",
            "-DBR_USE_UNIX_TIME=0", "-DBR_USE_URANDOM=0", "-DBR_USE_GETENTROPY=0",
            "-I", str(REPO / "targets/moto-g-play-2024"),
            "-I", str(bearssl_dir / "inc"),
            "-I", str(bearssl_dir / "src"),
        ],
        deps=["prep:bearssl"], priority=12,
    )

    # --- Python tests: every test_*.py, found by name ---
    took = last_durations()
    for name, path in discover_python_tests():
        dag.add(f"py:{name}", lambda path=path: run_python_test(py, path), priority=python_test_priority(name, path, took))
    # Checks that are a mode of a tool, not a test file.
    python_checks: list[tuple[str, list[str]]] = [
        ("pairing_selftest", ["tools/shield-trainer/pairing.py", "selftest"]),
        ("gen_linux_check", ["runtime/arch/gen_linux.py", "--check"]),
        ("board_check", ["targets/board/board.py", "check"]),
    ]
    for name, argv in python_checks:
        dag.add(f"py:{name}", lambda av=argv: run_cmd([py, *av]))
    return dag


def register_swift_tests(dag: DAGRunner, cas: CompileCAS) -> None:
    """Register all verified Darwin Swift host tests."""
    if HOST_SYSTEM != "Darwin" or not shutil.which("swiftc"):
        return
    va = REPO / "companion/mac/VioletAgent"
    ts = REPO / "companion/mac/Tests"
    ios_socks = REPO / "companion/ios/App/Socks5Server.swift"
    swift_specs: list[tuple[str, list[Path], Path, int]] = [
        # Existing 11 from Makefile + shield_host.sh:
        ("ShieldRelayEvidence", [va / "Shield/ShieldWindows.swift", ts / "ShieldRelayEvidence.swift"], REPO / "build/tests/companion-shield/ShieldRelayEvidence", 12),
        ("ShieldTier0", [va / "Shield/ShieldWindows.swift", ts / "ShieldTier0.swift"], REPO / "build/tests/companion-shield/ShieldTier0", 12),
        ("ShieldMultiDeviceHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "Shield/ShieldWindows.swift", va / "Shield/ShieldChecker.swift", va / "Shield/ShieldSigner.swift", ios_socks, ts / "ShieldMultiDeviceHost.swift"], REPO / "build/tests/companion-shield/ShieldMultiDeviceHost", 8),
        ("MultiPhoneStoreHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", ts / "MultiPhoneStoreHost.swift"], REPO / "build/tests/companion-store/host", 10),
        ("YourAppsCatalogHost", [va / "PhoneApps.swift", va / "YourAppsCatalog.swift", ts / "YourAppsCatalogHost.swift"], REPO / "build/tests/companion-store/your-apps", 10),
        ("MultiPhoneRoutingHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneLink.swift", va / "Direct.swift", va / "Relay.swift", ts / "MultiPhoneRoutingHost.swift"], REPO / "build/tests/companion-store/routing", 8),
        ("PairingCameraHost", [va / "Secure.swift", va / "PairingCamera.swift", ts / "PairingCameraHost.swift"], REPO / "build/tests/companion-pairing-camera/host", 8),
        ("PairingRecoveryHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneLink.swift", va / "Direct.swift", va / "Relay.swift", ts / "PairingRecoveryHost.swift"], REPO / "build/tests/companion-store/pairing-recovery", 8),
        ("PairingStoreRecoveryHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", ts / "PairingStoreRecoveryHost.swift"], REPO / "build/tests/companion-store/store-recovery", 8),
        ("MissionBuildsHost", [va / "MissionBuilds.swift", ts / "MissionBuildsHost.swift"], REPO / "build/tests/companion-store/mission-builds", 10),
        ("PublisherHost", [va / "AgentIsolation.swift", va / "HostJobQueue.swift", va / "Publisher.swift", ts / "PublisherHost.swift"], REPO / "build/tests/companion-publisher/host", 10),
        ("AppModelHost", [va / "AppModel.swift", va / "AppModelCodex.swift", va / "Codex.swift", va / "CodexLogin.swift", ts / "AppModelHost.swift", ts / "AppModelCodexHost.swift"], REPO / "build/tests/companion-app-model/host", 8),
        ("LocalModelsStatusHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", ts / "LocalModelsStatusHost.swift"], REPO / "build/tests/companion-local-models/host", 10),
        ("OnboardingHost", [va / "AgentIsolation.swift", va / "ModelInstaller.swift", va / "LocalModelsStatus.swift", va / "Onboarding.swift", ts / "OnboardingHost.swift"], REPO / "build/tests/companion-onboarding/host", 10),
        ("MacTypedAudioHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelSelection.swift", va / "VoiceBackend.swift", va / "BroAgent.swift", ts / "MacTypedAudioHost.swift"], REPO / "build/tests/companion-mac-typed-audio/host", 8),
        ("BroGatingHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelSelection.swift", va / "VoiceBackend.swift", va / "BroAgent.swift", ts / "BroGatingHost.swift"], REPO / "build/tests/companion-bro-gating/host", 8),
        ("BroTaskModelHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelSelection.swift", va / "VoiceBackend.swift", va / "BroAgent.swift", ts / "BroTaskModelHost.swift"], REPO / "build/tests/companion-bro-gating/task-models", 8),
        ("VoiceModelContractHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelSelection.swift", va / "VoiceBackend.swift", va / "BroAgent.swift", va / "VoiceAgent.swift", va / "CodexLogin.swift", va / "AntigravityLogin.swift", ts / "VoiceModelContractHost.swift"], REPO / "build/tests/companion-bro-gating/voice-model-contract", 2),
        ("AntigravityHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelSelection.swift", va / "ChatSendRouter.swift", va / "CodexLogin.swift", va / "AntigravityLogin.swift", va / "Antigravity.swift", ts / "AntigravityHost.swift"], REPO / "build/tests/companion-app-model/antigravity", 6),
        ("ModelSelectionHost", [va / "AgentIsolation.swift", va / "ModelSelection.swift", va / "AppModel.swift", va / "AppModelCodex.swift", va / "Codex.swift", va / "CodexLogin.swift", ts / "ModelSelectionHost.swift"], REPO / "build/tests/companion-app-model/model-selection", 8),
        # 9 newly wired pure-Foundation standalone host tests:
        ("BundledEmulatorHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", va / "BuyViolet.swift", va / "Direct.swift", va / "Relay.swift", va / "PhoneLink.swift", va / "LocalRelayServer.swift", va / "EmulatorNetRelay.swift", va / "EmulatorCPIO.swift", va / "EmulatorOSStore.swift", va / "EmulatorShmRing.swift", va / "BundledEmulator.swift", va / "EmulatorQMP.swift", va / "EmulatorSnapshot.swift", ts / "BundledEmulatorHost.swift"], REPO / "build/tests/companion-emulator/bundled", 1),
        ("EmulatorControlHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", va / "BuyViolet.swift", va / "Direct.swift", va / "Relay.swift", va / "PhoneLink.swift", va / "LocalRelayServer.swift", va / "EmulatorNetRelay.swift", va / "EmulatorCPIO.swift", va / "EmulatorOSStore.swift", va / "EmulatorShmRing.swift", va / "BundledEmulator.swift", va / "EmulatorProcessGuard.swift", va / "EmulatorQMP.swift", va / "EmulatorRAMInspector.swift", ts / "EmulatorControlHost.swift"], REPO / "build/tests/companion-emulator/control", 0),
        ("CapabilityRuntimeHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", va / "BuyViolet.swift", va / "Direct.swift", va / "Relay.swift", va / "PhoneLink.swift", va / "LocalRelayServer.swift", va / "EmulatorNetRelay.swift", va / "EmulatorCPIO.swift", va / "EmulatorOSStore.swift", va / "EmulatorShmRing.swift", va / "BundledEmulator.swift", va / "EmulatorProcessGuard.swift", va / "EmulatorQMP.swift", va / "EmulatorRAMInspector.swift", va / "CapabilityCatalog.swift", va / "CapabilityRuntime.swift", va / "EmulatorControlServer.swift", ts / "CapabilityRuntimeHost.swift"], REPO / "build/tests/companion-emulator/capability-runtime", 0),
        ("OwnerOSBundleHost", [va / "OwnerOSBundle.swift", ts / "OwnerOSBundleHost.swift"], REPO / "build/tests/companion-promotion/owner-bundle", 12),
        ("OwnerOSInstallHost", [va / "AgentIsolation.swift", va / "HermeticToolchain.swift", va / "PromotionService.swift", va / "OwnerOSBuild.swift", va / "OwnerOSBundle.swift", va / "OwnerOSTransfer.swift", va / "OwnerOSInstaller.swift", ts / "OwnerOSInstallHost.swift"], REPO / "build/tests/companion-promotion/owner-install", 18),
        ("PromotionServiceHost", [va / "PromotionService.swift", ts / "PromotionServiceHost.swift"], REPO / "build/tests/companion-promotion/host", 8),
        ("PhoneTwinSyncHost", [va / "AgentIsolation.swift", va / "EmulatorCPIO.swift", va / "EmulatorShmRing.swift", va / "BundledEmulator.swift", va / "EmulatorOSStore.swift", va / "CapabilityCatalog.swift", va / "CapabilityRuntime.swift", va / "EmulatorControlServer.swift", va / "PromotionService.swift", va / "PhoneTwinSync.swift", ts / "PhoneTwinSyncHost.swift"], REPO / "build/tests/companion-twin/host", 4),
        ("DeviceCoexistenceHost", [va / "AgentIsolation.swift", va / "UnifiedChatStore.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", va / "YourAppsCatalog.swift", va / "BuyViolet.swift", va / "DeviceCoexistence.swift", ts / "DeviceCoexistenceHost.swift"], REPO / "build/tests/companion-store/coexistence", 8),
        ("UnifiedChatHost", [va / "AgentIsolation.swift", va / "UnifiedChatStore.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", va / "YourAppsCatalog.swift", va / "BuyViolet.swift", va / "DeviceCoexistence.swift", va / "CapabilityCatalog.swift", va / "EmulatorPolicy.swift", va / "HermeticToolchain.swift", ts / "UnifiedChatHost.swift"], REPO / "build/tests/companion-store/unified-chat", 6),
        ("ModelResourceUsageHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelInstaller.swift", va / "ModelResourceUsage.swift", ts / "ModelResourceUsageHost.swift"], REPO / "build/tests/companion-local-models/resource-usage", 8),
        ("LocalModelStartupHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelInstaller.swift", va / "LocalModelStartup.swift", ts / "LocalModelStartupHost.swift"], REPO / "build/tests/companion-local-models/startup", 5),
        ("ModelInstallerHost", [va / "AgentIsolation.swift", va / "LocalModelsStatus.swift", va / "ModelInstaller.swift", ts / "ModelInstallerHost.swift"], REPO / "build/tests/companion-local-models/installer", 10),
        ("BuyVioletHost", [va / "AgentIsolation.swift", va / "Secure.swift", va / "Store.swift", va / "PhoneApps.swift", va / "BuyViolet.swift", ts / "BuyVioletHost.swift"], REPO / "build/tests/companion-store/buy-violet", 10),
        ("CodexLoginHost", [va / "CodexLogin.swift", ts / "CodexLoginHost.swift"], REPO / "build/tests/companion-app-model/codex-login", 0),
        ("AppManifestTest", [va / "AppManifest.swift", ts / "AppManifestTest.swift"], REPO / "build/tests/companion-store/app-manifest", 12),
        ("WhatsNewHost", [va / "WhatsNew.swift", va / "WhatsNewController.swift", ts / "WhatsNewHost.swift"], REPO / "build/tests/companion-store/whats-new", 12),
        ("AppUpdaterHost", [va / "UpdaterPolicy.swift", ts / "AppUpdaterHost.swift"], REPO / "build/tests/companion-store/app-updater", 12),
        ("MacChatHost", [*(va / f"{n}.swift" for n in (
            "AgentIsolation", "ModelSelection", "AppModel", "AppModelCodex", "Codex", "CodexLogin", "AntigravityLogin", "Antigravity", "ChatSendRouter", "UnifiedChatStore",
            "Secure", "Store", "PhoneApps", "YourAppsCatalog", "BuyViolet", "DeviceCoexistence", "HostJobQueue", "MacChat", "VoiceChat")),
            ts / "MacChatStubs.swift", ts / "MacChatHost.swift"], REPO / "build/tests/companion-app-model/mac-chat", 8),
        ("ChatSendRouterHost", [va / "ChatSendRouter.swift", ts / "ChatSendRouterHost.swift"], REPO / "build/tests/companion-store/chat-send-router", 12),
        ("HandsetTextQueueAdversarialHost", [va / "ChatSendRouter.swift", ts / "HandsetTextQueueAdversarialHost.swift"], REPO / "build/tests/companion-store/handset-text-queue", 12),
        ("ChatModelSelectionAdversarialHost", [va / "ChatSendRouter.swift", ts / "ChatModelSelectionAdversarialHost.swift"], REPO / "build/tests/companion-store/chat-model-selection", 12),
    ]
    if (va / "HermeticToolchain.swift").is_file() and (ts / "HermeticToolchainHost.swift").is_file():
        swift_specs.append(("HermeticToolchainHost", [va / "HermeticToolchain.swift", ts / "HermeticToolchainHost.swift"], REPO / "build/tests/companion-hermetic/host", 8))
    for sname, srcs, out_bin, prio in swift_specs:
        add_swift_test(dag, cas, sname, srcs, out_bin, priority=prio)
    add_swift_test(
        dag, cas, "EmulatorFramebufferHost",
        [va / "EmulatorFramebuffer.swift", ts / "EmulatorFramebufferHost.swift"],
        REPO / "build/tests/companion-emulator/framebuffer",
        priority=1,
        flags=["-import-objc-header", str(va / "FrameAtomics.h")],
    )
    add_swift_test(
        dag, cas, "FrameDoorbellHost",
        [va / "FrameDoorbell.swift", ts / "FrameDoorbellHost.swift"],
        REPO / "build/tests/companion-emulator/frame-doorbell",
        priority=1,
        flags=["-import-objc-header", str(va / "FrameAtomics.h")],
    )
    add_swift_test(
        dag, cas, "EmulatorAudioHost",
        [va / "EmulatorAudioEngine.swift", va / "FrameDoorbell.swift", ts / "EmulatorAudioHost.swift"],
        REPO / "build/tests/companion-emulator/audio",
        priority=1,
        flags=["-import-objc-header", str(va / "FrameAtomics.h")],
    )


def main() -> None:
    parser = argparse.ArgumentParser(description="VioletOS parallel DAG host unit test runner")
    parser.add_argument("--jobs", type=int, default=int(os.environ.get("VIOLET_UNIT_JOBS", min(16, os.cpu_count() or 4))))
    parser.add_argument("--rustc", default=None)
    parser.add_argument("--cargo", default=None)
    parser.add_argument("--cc", default=None)
    parser.add_argument("--swift-only", action="store_true", help="Run only Darwin Swift host tests")
    parser.add_argument("--integration-prep", type=Path, default=None, help="Prepare integration BearSSL/PKI/fixtures in OUT")
    parser.add_argument("--cas-rustc", type=Path, default=None, metavar="DEST", help="Compile with CAS into DEST (args after --)")
    parser.add_argument("rest", nargs=argparse.REMAINDER)
    options = parser.parse_args()

    cc_bin = resolve_cc(options.cc)
    cas = CompileCAS()

    if options.integration_prep is not None:
        integration_prep(options.integration_prep, cas, cc_bin, options.jobs)
        return

    if options.cas_rustc is not None:
        rustc_bin = resolve_rustc(options.rustc)
        rargs = list(options.rest)
        if rargs and rargs[0] == "--":
            rargs = rargs[1:]
        if not rargs:
            raise SystemExit("--cas-rustc DEST requires rustc args after --")
        dest = options.cas_rustc
        mode = 0o644 if dest.suffix in (".a", ".rlib", ".rmeta") else 0o755
        ok, err, _ = cas.compile_rustc(rustc_bin, rargs, dest, cwd=REPO, cc_bin=cc_bin, mode=mode)
        if err:
            sys.stderr.write(err)
        raise SystemExit(0 if ok else 1)

    t0 = time.monotonic()
    if options.swift_only:
        dag = DAGRunner(options.jobs)
        register_swift_tests(dag, cas)
    else:
        rustc_bin = resolve_rustc(options.rustc)
        cargo_bin = resolve_cargo(rustc_bin, options.cargo)
        dag = build_dag(options.jobs, rustc_bin, cargo_bin, cc_bin, cas)
        register_swift_tests(dag, cas)
    ok, timings = dag.run()
    # Run microbenchmark-sensitive `agent` test binary sequentially after the parallel DAG
    # so `faceplate` frame timing checks aren't perturbed by concurrent compilers/tests.
    for name, exe in getattr(dag, "deferred_agent_exes", []):
        node_name = f"cargo:apps:run:{name}"
        t_a = time.monotonic()
        a_ok, a_out = run_cmd([exe], cwd=REPO / "apps")
        a_dur = time.monotonic() - t_a
        dag.results[node_name] = (a_ok, a_dur, a_out)
        timings.append((node_name, a_dur, a_out))
        if not a_ok:
            ok = False
            print(f"\nFAIL [{node_name}] ({a_dur:.2f}s):\n{a_out}", flush=True)
    wall = time.monotonic() - t0
    save_durations(dag.results)
    passed = sum(1 for _, (node_ok, _, _) in dag.results.items() if node_ok)
    failed = len(dag.results) - passed
    top = sorted(timings, key=lambda x: x[1], reverse=True)[:6]
    top_str = ", ".join(f"{n}={d:.2f}s" for n, d, _ in top)
    print(
        f"test-unit: {passed} passed, {failed} failed{all_skipped_clause()} in {wall:.2f}s "
        f"(jobs={options.jobs}, cas hits={cas.hits}, misses={cas.misses}; slowest: {top_str})"
    )
    if not ok:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
