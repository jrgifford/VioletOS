"""Shared content-addressed build cache, APFS cloning, and path-prefix helpers."""
from contextlib import contextmanager
import fcntl
from functools import lru_cache
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import threading


def _in_app_bundle(path) -> bool:
    return ".app/Contents/" in os.path.abspath(str(path))


def _can_write_dir(path) -> bool:
    p = Path(path)
    while not p.exists():
        if p.parent == p:
            return False
        p = p.parent
    return p.is_dir() and os.access(str(p), os.W_OK | os.X_OK)


def cas_dir(repo, *parts):
    explicit = os.environ.get("VIOLET_CAS_DIR")
    if explicit:
        path = Path(explicit).joinpath(*parts)
        try:
            path.mkdir(parents=True, exist_ok=True)
        except OSError:
            pass
        return path
    repo_base = Path(repo) / "build/cas"
    if not _in_app_bundle(repo) and _can_write_dir(repo_base):
        path = repo_base.joinpath(*parts)
        try:
            path.mkdir(parents=True, exist_ok=True)
            if os.access(str(path), os.W_OK | os.X_OK):
                return path
        except OSError:
            pass
    fallback = Path(tempfile.gettempdir()) / f"violet-cas-{os.getuid()}"
    path = fallback.joinpath(*parts)
    try:
        path.mkdir(parents=True, exist_ok=True)
    except OSError:
        pass
    return path


def cas_writable(path) -> bool:
    p = Path(path)
    return p.is_dir() and not _in_app_bundle(p) and os.access(str(p), os.W_OK | os.X_OK)


@contextmanager
def cas_lock(lock_path):
    lock_path = Path(lock_path)
    try:
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        handle = lock_path.open("a+")
    except OSError:
        yield
        return
    with handle:
        fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as stream:
        while chunk := stream.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def apfs_clone_file(src, dst):
    """Clone `src` to `dst` atomically, using APFS copy-on-write on macOS when available."""
    src, dst = Path(src), Path(dst)
    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_name(f".{dst.name}.{os.getpid()}.{threading.get_ident()}.tmp")
    try:
        if os.uname().sysname == "Darwin":
            rc = subprocess.run(["cp", "-c", str(src), str(tmp)], stderr=subprocess.DEVNULL).returncode
            if rc != 0:
                shutil.copy2(src, tmp)
        else:
            shutil.copy2(src, tmp)
        os.replace(tmp, dst)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def apfs_clone_tree(src, dst):
    """Replace `dst` directory with a CoW clone of `src`."""
    src, dst = Path(src), Path(dst)
    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_name(f".{dst.name}.{os.getpid()}.{threading.get_ident()}.tmp")
    if tmp.exists():
        shutil.rmtree(tmp)
    try:
        if os.uname().sysname == "Darwin":
            # /bin/cp: a GNU cp first on PATH does not know -c, and every clone would become a full copy.
            rc = subprocess.run(["/bin/cp", "-Rc", str(src), str(tmp)], stderr=subprocess.DEVNULL).returncode
            if rc != 0:
                if tmp.exists():
                    shutil.rmtree(tmp)
                shutil.copytree(src, tmp, symlinks=True)
        else:
            shutil.copytree(src, tmp, symlinks=True)
        if dst.exists():
            shutil.rmtree(dst)
        os.replace(tmp, dst)
    except BaseException:
        if tmp.exists():
            shutil.rmtree(tmp, ignore_errors=True)
        raise


@lru_cache(maxsize=64)
def tool_version(exe, arg="-vV"):
    exe = str(exe)
    p = subprocess.run([exe, arg], capture_output=True, text=True)
    return (p.stdout + "\n" + p.stderr).strip()


@lru_cache(maxsize=64)
def rust_sysroot(rustc):
    return subprocess.run([str(rustc), "--print", "sysroot"], capture_output=True, text=True, check=True).stdout.strip()


def prefix_mappings(repo, out=None, cargo_home=None, sysroot=None):
    """Ordered (abs_prefix, canonical_alias) pairs; shortest-first so rustc/clang pick longest alias."""
    pairs = []
    seen = set()

    def add(p, alias):
        if not p:
            return
        for variant in (str(p), str(Path(p).resolve())):
            if variant and variant not in seen:
                seen.add(variant)
                pairs.append((variant, alias))

    add(repo, "/violet")
    if out:
        add(out, "/violet-out")
    if cargo_home:
        add(cargo_home, "/violet-cargo")
    if sysroot:
        add(sysroot, "/violet-rust")
    # Sort shortest-first (outermost prefix first -> most specific suffix wins in both rustc & clang).
    pairs.sort(key=lambda item: (len(item[0]), item[0]))
    return pairs


def rust_remap_flags(repo, out=None, cargo_home=None, sysroot=None):
    return [f"--remap-path-prefix={src}={dst}" for src, dst in prefix_mappings(repo, out, cargo_home, sysroot)]


def c_remap_flags(repo, out=None, extra=None, cargo_home=None):
    pairs = list(prefix_mappings(repo, out, cargo_home=cargo_home))
    if extra:
        seen = {src for src, _ in pairs}
        for p, alias in extra:
            if not p:
                continue
            for variant in (str(p), str(Path(p).resolve())):
                if variant and variant not in seen:
                    seen.add(variant)
                    pairs.append((variant, alias))
        pairs.sort(key=lambda item: (len(item[0]), item[0]))
    return [
        f"-ffile-prefix-map={src}={dst}"
        for src, dst in pairs
        if not any(ch.isspace() for ch in src)
    ]


def rel_module_path(path, base_dir, repo):
    """Repo-relative module path when `path` and `base_dir` share `repo` (eliminates absolute path leaks)."""
    p = Path(path).resolve()
    b = Path(base_dir).resolve()
    r = Path(repo).resolve()
    if p.is_relative_to(r) and b.is_relative_to(r):
        return os.path.relpath(p, b)
    return str(p)


def parse_dep_info(dep_path):
    """Parse Makefile-format .d dep-info emitted by rustc/clang into sorted dependency file paths."""
    text = Path(dep_path).read_text()
    # Join line continuations
    text = text.replace("\\\n", " ")
    deps = set()
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        # Find unescaped ':' separating target from dependencies
        idx = -1
        i = 0
        while i < len(line):
            ch = line[i]
            if ch == "\\" and i + 1 < len(line):
                i += 2
                continue
            if ch == ":":
                idx = i
                break
            i += 1
        if idx < 0:
            continue
        rhs = line[idx + 1:].strip()
        if not rhs:
            continue
        tokens = re.findall(r'(?:\\.|[^\s\\])+', rhs)
        for tok in tokens:
            unesc = re.sub(r'\\(.)', r'\1', tok)
            if unesc:
                deps.add(unesc)
    return sorted(deps)


def encode_closure(paths, repo, out=None):
    """Snapshot sorted [(tag_path, sha256)] for all dependency files."""
    r = Path(repo).resolve()
    o = Path(out).resolve() if out else None
    records = []
    seen = set()
    for raw in paths:
        p = Path(raw).resolve()
        if p in seen:
            continue
        seen.add(p)
        if not p.is_file():
            return None
        if o and p.is_relative_to(o):
            tag = "out:" + str(p.relative_to(o))
        elif p.is_relative_to(r):
            tag = "repo:" + str(p.relative_to(r))
        else:
            tag = "abs:" + str(p)
        records.append([tag, sha256_file(p)])
    records.sort(key=lambda x: x[0])
    return records


def verify_closure(records, repo, out=None):
    """Verify every recorded dependency file still exists and matches its SHA-256."""
    r = Path(repo).resolve()
    o = Path(out).resolve() if out else None
    for tag, expected in records:
        kind, _, rel = tag.partition(":")
        if kind == "repo":
            p = r / rel
        elif kind == "out":
            if not o:
                return False
            p = o / rel
        elif kind == "abs":
            p = Path(rel)
        else:
            return False
        if not p.is_file() or sha256_file(p) != expected:
            return False
    return True
