#!/usr/bin/env python3
"""Build, run and control the VioletOS emulator.

Commands:
    python3 tools/violet_emu.py build-app <name> [--arch aarch64] [--workspace DIR]
    python3 tools/violet_emu.py build-os [--out build/sel4/qemu-aarch64] [--initfs-only] [--skip LIST] [--skip-setup]
    python3 tools/violet_emu.py headless [--image DIR]
    python3 tools/violet_emu.py ctl [--socket PATH | --support-dir DIR | --profile NAME] <subcommand> ...
"""
from __future__ import annotations

import argparse
import base64
import glob
import http.client
import json
import math
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import time
import urllib.parse

ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = ROOT / "tools"
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))
import violet_toolchain as tc

OK_X20_HOST_TOOLS = tc.OK_X20_HOST_TOOLS
DEFAULT_NDK = tc.ndk_root()
DEFAULT_UV_PYTHON_GLOB = str(Path.home() / ".local/share/uv/python/cpython-3.1*/bin/python3*")


def _effective_root(args: argparse.Namespace | None = None) -> Path:
    raw = getattr(args, "root", None) if args is not None else None
    return Path(raw).expanduser().resolve() if raw else ROOT


def _bind_module_root(mod, root: Path) -> None:
    if getattr(mod, "ROOT", None) == root:
        return
    mod.ROOT = root
    if hasattr(mod, "ARCHES"):
        mod.ARCHES["aarch32"]["seal"] = root / "build/open-toolchain/relro-seal.o"
        mod.ARCHES["aarch64"]["seal"] = root / "build/open-toolchain/aarch64/relro-seal.o"
    if hasattr(mod, "DEFAULT"):
        mod.DEFAULT = root / "build/agent-workspace"
    if hasattr(mod, "TEMPLATE"):
        mod.TEMPLATE = root / "tools/agent-workspace"
    if hasattr(mod, "WORK"):
        work = root / "build/open-toolchain"
        mod.WORK = work
        mod.SYSROOT = work / "sysroot"
        mod.PYROOT = work / "python-root"
        if hasattr(mod, "TARGETS") and "aarch32" in mod.TARGETS and "aarch64" in mod.TARGETS:
            mod.TARGETS["aarch32"] = mod.Target("aarch32", mod.FLAGS, "arm-linux-musleabihf", "arm-android", work)
            mod.TARGETS["aarch64"] = mod.Target("aarch64", mod.TARGETS["aarch64"].flags, "aarch64-linux-musl", "aarch64-android", work / "aarch64")


def _checkout_roots(repo: Path = ROOT) -> list[Path]:
    """Return current checkout followed by main git worktree root, if distinct."""
    return tc.checkout_roots(repo)


def _find_python_310_plus(repo: Path = ROOT) -> Path | None:
    return tc.find_python_310_plus(repo=repo)


def _find_rustc_for_target(target: str, repo: Path = ROOT) -> Path | None:
    rustc = tc.find_rustc(target, repo=repo)
    if rustc is None:
        return None
    if tc.find_cargo(rustc, repo=repo) is not None:
        return rustc
    return None


def _configured_build_env(rust_target: str | None = None, repo: Path = ROOT) -> dict[str, str]:
    arch = "aarch32" if rust_target and "armv7" in rust_target else "aarch64"
    env = tc.apply_build_env(os.environ, arch=arch, rust_target=rust_target, repo=repo)
    path_parts = [p for p in env.get("PATH", "").split(os.pathsep) if p]
    extra_bins: list[Path] = []
    ndk = Path(env.get("ANDROID_NDK_HOME", DEFAULT_NDK))
    if ndk.is_dir():
        env.setdefault("ANDROID_NDK_HOME", str(ndk))
    for p in sorted((Path.home() / "Library/Android/sdk/cmake").glob("*/bin"), reverse=True):
        extra_bins.append(p)
    local_bin = Path.home() / ".local/bin"
    if local_bin.is_dir():
        extra_bins.append(local_bin)
    if (OK_X20_HOST_TOOLS / "bin").is_dir():
        extra_bins.append(OK_X20_HOST_TOOLS / "bin")
    # Reuse the fullest build/cargo-home crate cache across checkouts when
    # CARGO_HOME was not already set by the hermetic toolchain or caller.
    if "CARGO_HOME" not in env:
        cargo_candidates = [root / "build/cargo-home" for root in _checkout_roots()]
        best_ch: Path | None = None
        best_count = -1
        for ch in cargo_candidates:
            if not ch.is_dir():
                continue
            cache_dir = ch / "registry/cache"
            crate_count = sum(1 for _ in cache_dir.rglob("*.crate")) if cache_dir.is_dir() else 0
            if crate_count > best_count:
                best_ch = ch
                best_count = crate_count
        if best_ch is not None:
            env["CARGO_HOME"] = str(best_ch)

    for bin_dir in extra_bins:
        s = str(bin_dir)
        if bin_dir.is_dir() and s not in path_parts:
            path_parts.append(s)
    env["PATH"] = os.pathsep.join(path_parts)
    return env


def _run_build_app_in_subproc_if_env_needed(args: argparse.Namespace) -> int:
    start = time.monotonic()
    arch = args.arch or "aarch64"
    root = _effective_root(args)
    if str(root / "tools") not in sys.path and (root / "tools").is_dir():
        sys.path.insert(0, str(root / "tools"))

    if args.workspace:
        import agent_build
        import build_initfs

        _bind_module_root(build_initfs, root)
        _bind_module_root(agent_build, root)
        env = _configured_build_env(build_initfs.ARCHES[arch]["target"], repo=root)
        agent_script = (root / "tools/agent_build.py") if (root / "tools/agent_build.py").is_file() else (TOOLS_DIR / "agent_build.py")
        cmd = [
            sys.executable,
            str(agent_script),
            "build",
            args.name,
            str(Path(args.workspace).resolve()),
        ]
        env["VIOLET_ARCH"] = arch
        proc = subprocess.run(cmd, cwd=root, env=env)
        return proc.returncode

    builtin_dir = root / "apps/open" / args.name
    if not builtin_dir.is_dir():
        # Fallback: default agent workspace if requested app exists there.
        import agent_build

        _bind_module_root(agent_build, root)
        ws_default = agent_build.DEFAULT
        if (ws_default / "apps" / args.name).is_dir() or (ws_default / "python" / args.name).is_dir():
            args.workspace = str(ws_default)
            return _run_build_app_in_subproc_if_env_needed(args)
        raise SystemExit(f"App {args.name!r} not found under {root / 'apps/open'} (and no --workspace provided)")

    import build_initfs
    import elf_check

    _bind_module_root(build_initfs, root)
    arch = build_initfs.arch_of(arch)
    target = build_initfs.ARCHES[arch]["target"]
    env_bootstrap = _configured_build_env(target, repo=root)
    os.environ.update(env_bootstrap)

    work = root / "build" / ("sel4/qemu-aarch64/initfs-build" if arch == "aarch64" else "sel4/qemu/initfs-build")
    work.mkdir(parents=True, exist_ok=True)
    allow_fixed = elf_check.fixed_allowed()

    if (builtin_dir / "Cargo.toml").exists():
        if build_initfs.pie():
            build_initfs.relro_seal(arch=arch)
        cargo, cenv = build_initfs.cargo_build_env(arch)
        if args.cargo_target_dir:
            cenv["CARGO_TARGET_DIR"] = str(Path(args.cargo_target_dir).resolve())
        pkg = build_initfs.cargo_package(builtin_dir)
        profile = getattr(args, "profile", None)
        if not profile:
            if cenv.get("VIOLET_RELEASE") == "1" or cenv.get("VIOLET_RELEASE_PARITY") == "1":
                profile = "release"
            else:
                cargo_toml = root / "apps/Cargo.toml"
                has_emu_fast = cargo_toml.is_file() and "[profile.emu-fast]" in cargo_toml.read_text(encoding="utf-8", errors="ignore")
                profile = "emu-fast" if has_emu_fast else "release"
        profile_args = ["--release"] if profile == "release" else ["--profile", profile]
        cmd = [
            str(cargo),
            "build",
            *profile_args,
            "--target",
            target,
            "--features",
            "violet/image-fonts",
            "-p",
            pkg,
        ]
        if args.offline:
            cmd.append("--offline")
        proc = subprocess.run(cmd, cwd=root / "apps", env=cenv)
        if proc.returncode != 0:
            seconds = round(time.monotonic() - start, 2)
            print(json.dumps({"ok": False, "name": args.name, "package": pkg, "arch": arch, "profile": profile, "seconds": seconds}))
            return proc.returncode
        target_root = Path(cenv["CARGO_TARGET_DIR"])
        out_bin = target_root / target / profile / pkg
        data = out_bin.read_bytes()
        elf_check.check({f"apps/{args.name}": data}, fixed_ok=set(), allow_fixed=allow_fixed, arch=arch)
        seconds = round(time.monotonic() - start, 2)
        print(
            json.dumps(
                {
                    "ok": True,
                    "kind": "builtin",
                    "name": args.name,
                    "package": pkg,
                    "arch": arch,
                    "profile": profile,
                    "path": str(out_bin),
                    "bytes": len(data),
                    "seconds": seconds,
                }
            )
        )
        return 0

    if (builtin_dir / "main.rs").exists():
        out_bin = work / args.name
        build_initfs.build_rust(builtin_dir / "main.rs", out_bin, arch)
    elif (builtin_dir / "main.c").exists():
        out_bin = work / args.name
        fn = build_initfs.build_c_dynamic if (builtin_dir / "dynamic").exists() else build_initfs.build_c
        fn(builtin_dir, out_bin, arch)
    elif (builtin_dir / "main.go").exists():
        out_bin = work / args.name
        build_initfs.build_go(builtin_dir, out_bin, arch)
    else:
        raise SystemExit(f"Unsupported app layout for single-binary build: {builtin_dir}")

    data = out_bin.read_bytes()
    fixed_ok = {f"apps/{args.name}"} if elf_check.fixed_test_program(root, builtin_dir) else set()
    elf_check.check({f"apps/{args.name}": data}, fixed_ok=fixed_ok, allow_fixed=allow_fixed, arch=arch)
    seconds = round(time.monotonic() - start, 2)
    print(
        json.dumps(
            {
                "ok": True,
                "kind": "builtin",
                "name": args.name,
                "arch": arch,
                "path": str(out_bin),
                "bytes": len(data),
                "seconds": seconds,
            }
        )
    )
    return 0


def cmd_build_os(args: argparse.Namespace) -> int:
    start = time.monotonic()
    root = _effective_root(args)
    py = _find_python_310_plus(repo=root)
    if py is None:
        raise SystemExit("Python >= 3.10 is required to build the QEMU OS image (tools/requirements-sel4.txt)")

    env = _configured_build_env("aarch64-unknown-linux-musl", repo=root)
    # Also ensure bare-metal aarch64-unknown-none toolchain is resolvable if separate.
    rustc_none = _find_rustc_for_target("aarch64-unknown-none", repo=root)
    if rustc_none is not None:
        env["RUSTC"] = str(rustc_none)
        env["VIOLET_HOST_RUSTC"] = str(rustc_none)
        p_parts = [p for p in env["PATH"].split(os.pathsep) if p]
        if str(rustc_none.parent) not in p_parts:
            env["PATH"] = f"{rustc_none.parent}{os.pathsep}{env['PATH']}"

    if args.initfs_only:
        out_dir = Path(args.out).resolve() if args.out else (root / "build/sel4/qemu-aarch64")
        out_dir.mkdir(parents=True, exist_ok=True)
        out_cpio = out_dir / "initfs.cpio"
        initfs_py = (root / "tools/build_initfs.py") if (root / "tools/build_initfs.py").is_file() else (TOOLS_DIR / "build_initfs.py")
        cmd = [str(py), str(initfs_py), str(out_cpio), "--arch", "aarch64"]
        if args.skip:
            env["VIOLET_OPEN_SKIP"] = args.skip
        proc = subprocess.run(cmd, cwd=root, env=env)
        seconds = round(time.monotonic() - start, 2)
        if proc.returncode != 0:
            print(json.dumps({"ok": False, "initfs": str(out_cpio), "seconds": seconds}))
            return proc.returncode
        print(
            json.dumps(
                {
                    "ok": True,
                    "mode": "initfs-only",
                    "initfs": str(out_cpio),
                    "bytes": out_cpio.stat().st_size,
                    "seconds": seconds,
                }
            )
        )
        return 0

    if not args.skip_setup:
        musl64 = root / "build/open-toolchain/aarch64/sysroot/lib/libc.a"
        venv_deps = root / "build/sel4/venv/.deps"
        if not venv_deps.is_file() or not musl64.is_file():
            targets = ["setup"] + ([] if musl64.is_file() else [str(musl64.relative_to(root))])
            subprocess.run(["make", f"PYTHON={py}", *targets], cwd=root, env=env, check=True)

    out_dir = Path(args.out).resolve() if args.out else (root / "build/sel4/qemu-aarch64")
    venv_py = root / "build/sel4/venv/bin/python3"
    runner_py = venv_py if venv_py.is_file() else py
    cmd = [str(runner_py), str(root / "targets/qemu64/stack.py"), "--out", str(out_dir)]
    if args.skip:
        env["VIOLET_OPEN_SKIP"] = args.skip
    proc = subprocess.run(cmd, cwd=root, env=env)
    seconds = round(time.monotonic() - start, 2)
    if proc.returncode != 0:
        print(json.dumps({"ok": False, "out": str(out_dir), "seconds": seconds}))
        return proc.returncode

    info = {
        "ok": True,
        "out": str(out_dir),
        "image": str(out_dir / "qemu64.bin"),
        "plan": str(out_dir / "qemu64.json"),
        "initfs": str(out_dir / "initfs.cpio"),
        "seconds": seconds,
    }
    print(json.dumps(info))
    return 0


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, socket_path: str, timeout: float = 60.0):
        super().__init__("localhost", timeout=timeout)
        self.socket_path = socket_path

    def connect(self) -> None:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        sock.connect(self.socket_path)
        self.sock = sock


def _resolve_support_dir(args: argparse.Namespace) -> Path:
    if getattr(args, "support_dir", None):
        return Path(args.support_dir).expanduser().resolve()
    env_sup = os.environ.get("VIOLET_AGENT_SUPPORT_DIR")
    if env_sup:
        return Path(env_sup).expanduser().resolve()
    profile = getattr(args, "profile", None)
    if profile is None:
        profile = os.environ.get("VIOLET_AGENT_PROFILE", "")
    app_support = Path.home() / "Library/Application Support"
    folder = f"Violet Agent {profile}" if profile else "Violet Agent"
    return app_support / folder


def _is_pid_alive(pid: object) -> bool:
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def _read_live_control_meta(ctl_json: Path) -> dict | None:
    if not ctl_json.is_file():
        return None
    try:
        meta = json.loads(ctl_json.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(meta, dict):
        return None
    if not _is_pid_alive(meta.get("pid")):
        return None
    return meta


def _resolve_control_target(args: argparse.Namespace) -> tuple[Path, str | None]:
    explicit_token = getattr(args, "token", None) or os.environ.get("VIOLET_CONTROL_TOKEN") or None
    if getattr(args, "socket", None):
        sock_path = Path(args.socket).expanduser().resolve()
        sibling_json = sock_path.parent / "control.json"
        meta = _read_live_control_meta(sibling_json)
        if meta is None:
            # Socket may have been relocated to /tmp/va-... by shortSocketURL; check support_dir/emulator/control.json.
            support_meta = _read_live_control_meta(_resolve_support_dir(args) / "emulator/control.json")
            if support_meta is not None:
                recorded_sock = support_meta.get("socketPath")
                if recorded_sock and Path(recorded_sock).expanduser().resolve() == sock_path:
                    meta = support_meta
        token = explicit_token or (meta.get("authToken") if isinstance(meta, dict) else None)
        return sock_path, token

    support_dir = _resolve_support_dir(args)
    ctl_json = support_dir / "emulator/control.json"
    if ctl_json.is_file():
        try:
            raw_meta = json.loads(ctl_json.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            raise SystemExit(f"Invalid control manifest {ctl_json}: {exc}") from exc
        if not isinstance(raw_meta, dict) or not _is_pid_alive(raw_meta.get("pid")):
            pid_val = raw_meta.get("pid") if isinstance(raw_meta, dict) else None
            raise SystemExit(
                f"Stale control manifest ({ctl_json}; dead pid {pid_val!r}). "
                "Start Violet Agent or pass --socket."
            )
        sock_path_str = raw_meta.get("socketPath")
        sock_path = Path(sock_path_str) if sock_path_str else (support_dir / "emulator/control.sock")
        token = explicit_token or raw_meta.get("authToken")
        return sock_path, token

    fallback = support_dir / "emulator/control.sock"
    if fallback.exists():
        return fallback, explicit_token
    raise SystemExit(
        f"Emulator control socket not found ({ctl_json} missing). "
        "Start Violet Agent or pass --support-dir / --profile / --socket."
    )


def _resolve_control_socket(args: argparse.Namespace) -> Path:
    sock_path, _ = _resolve_control_target(args)
    return sock_path


def _ctl_request(
    sock_path: Path,
    method: str,
    path: str,
    body_obj: dict | None = None,
    *,
    timeout: float = 120.0,
    auth_token: str | None = None,
) -> tuple[int, dict[str, str], bytes]:
    conn = UnixHTTPConnection(str(sock_path), timeout=timeout)
    headers: dict[str, str] = {"Host": "localhost"}
    if auth_token:
        headers["Authorization"] = f"Bearer {auth_token}"
    body_bytes: bytes | None = None
    if body_obj is not None:
        body_bytes = json.dumps(body_obj).encode("utf-8")
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(body_bytes))
    try:
        conn.request(method, path, body=body_bytes, headers=headers)
        resp = conn.getresponse()
        raw = resp.read()
        resp_headers = {k.lower(): v for k, v in resp.getheaders()}
        return resp.status, resp_headers, raw
    finally:
        conn.close()


def _ctl_json(
    sock_path: Path,
    method: str,
    path: str,
    body_obj: dict | None = None,
    *,
    timeout: float = 120.0,
    auth_token: str | None = None,
) -> dict:
    status, _, raw = _ctl_request(
        sock_path,
        method,
        path,
        body_obj,
        timeout=timeout,
        auth_token=auth_token,
    )
    text = raw.decode("utf-8", errors="replace")
    try:
        parsed = json.loads(text) if text.strip() else {}
    except ValueError:
        parsed = {"raw": text}
    if status >= 400:
        sys.stderr.write(json.dumps(parsed, indent=2) + "\n")
        raise SystemExit(1)
    return parsed


def wait_for_app(sock_path, auth_token, app, timeout):
    if not math.isfinite(timeout) or timeout <= 0:
        raise SystemExit("wait --timeout must be a positive finite number of seconds")
    deadline = time.monotonic() + timeout
    status = {}
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            status = _ctl_json(sock_path, "GET", "/v1/status", timeout=min(remaining, 2), auth_token=auth_token)
        except TimeoutError:
            continue
        shm = status.get("shm") or {}
        if (status.get("running") and shm.get("fgApp") == app
                and shm.get("mode") == ("home" if app == "home" else "app")
                and (status.get("backend") != "headless" or status.get("frameSeq") is not None)):
            return status
        time.sleep(min(0.1, max(0, deadline - time.monotonic())))
    raise SystemExit(f"timed out waiting for {app!r}; last status: {json.dumps(status)}")


def cmd_ctl(args: argparse.Namespace) -> int:
    sock_path, auth_token = _resolve_control_target(args)
    sub = args.ctl_cmd

    if sub == "capabilities":
        print(json.dumps(_ctl_json(sock_path, "GET", "/v1/capabilities", auth_token=auth_token), indent=2))
        return 0
    if sub == "status":
        print(json.dumps(_ctl_json(sock_path, "GET", "/v1/status", auth_token=auth_token), indent=2))
        return 0
    if sub == "wait":
        print(json.dumps(wait_for_app(sock_path, auth_token, args.app, args.timeout), indent=2))
        return 0
    if sub == "start":
        payload = {"accel": args.accel} if args.accel else {}
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/start", payload, auth_token=auth_token), indent=2))
        return 0
    if sub == "stop":
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/stop", {}, auth_token=auth_token), indent=2))
        return 0
    if sub == "reboot":
        payload = {"accel": args.accel} if args.accel else {}
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/reboot", payload, auth_token=auth_token), indent=2))
        return 0
    if sub == "hard-reset":
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/hard-reset", {}, auth_token=auth_token), indent=2))
        return 0
    if sub == "power-key":
        print(
            json.dumps(
                _ctl_json(
                    sock_path,
                    "POST",
                    "/v1/power",
                    {"action": "key", "holdMs": args.hold_ms},
                    auth_token=auth_token,
                ),
                indent=2,
            )
        )
        return 0
    if sub == "wake":
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/power", {"action": "wake"}, auth_token=auth_token), indent=2))
        return 0
    if sub == "battery":
        print(
            json.dumps(
                _ctl_json(
                    sock_path,
                    "POST",
                    "/v1/power",
                    {"action": "battery", "percent": args.percent},
                    auth_token=auth_token,
                ),
                indent=2,
            )
        )
        return 0
    if sub == "screenshot":
        query = urllib.parse.urlencode(
            {"format": "json" if args.json else "png", "source": args.source}
        )
        status, headers, raw = _ctl_request(sock_path, "GET", f"/v1/screenshot?{query}", auth_token=auth_token)
        if status >= 400:
            sys.stderr.write(raw.decode("utf-8", errors="replace") + "\n")
            return 1
        if args.json:
            obj = json.loads(raw.decode("utf-8"))
            if args.out:
                Path(args.out).write_bytes(base64.b64decode(obj["imageBase64"]))
            print(json.dumps(obj, indent=2))
        else:
            out_path = Path(args.out)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_bytes(raw)
            print(json.dumps({"ok": True, "path": str(out_path.resolve()), "bytes": len(raw)}))
        return 0
    if sub == "tap":
        payload = {"x": args.x, "y": args.y}
        if args.hold_ms is not None:
            payload["holdMs"] = args.hold_ms
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/input/tap", payload, auth_token=auth_token), indent=2))
        return 0
    if sub == "touch":
        payload = {"x": args.x, "y": args.y, "down": args.down == "down"}
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/input/touch", payload, auth_token=auth_token), indent=2))
        return 0
    if sub == "swipe":
        payload = {
            "x1": args.x1,
            "y1": args.y1,
            "x2": args.x2,
            "y2": args.y2,
            "durationMs": args.duration,
        }
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/input/swipe", payload, auth_token=auth_token), indent=2))
        return 0
    if sub == "home":
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/input/home", {}, auth_token=auth_token), indent=2))
        return 0
    if sub == "logs":
        query = urllib.parse.urlencode({"source": args.source, "tail": args.tail})
        res = _ctl_json(sock_path, "GET", f"/v1/logs?{query}", auth_token=auth_token)
        if args.json:
            print(json.dumps(res, indent=2))
        elif "text" in res:
            sys.stdout.write(res["text"])
            if res["text"] and not res["text"].endswith("\n"):
                sys.stdout.write("\n")
        elif "lines" in res:
            for line in res["lines"]:
                print(line)
        else:
            print(json.dumps(res, indent=2))
        return 0

    if sub == "os":
        os_sub = args.os_cmd
        if os_sub == "status":
            print(json.dumps(_ctl_json(sock_path, "GET", "/v1/os/status", auth_token=auth_token), indent=2))
            return 0
        if os_sub == "initfs-list":
            query = urllib.parse.urlencode({"base": args.base})
            print(json.dumps(_ctl_json(sock_path, "GET", f"/v1/os/initfs/list?{query}", auth_token=auth_token), indent=2))
            return 0
        if os_sub == "build-app":
            payload: dict[str, object] = {
                "name": args.name,
                "arch": args.arch,
                "offline": not args.no_offline,
                "patchInitfs": not args.no_patch,
                "reboot": not args.no_reboot,
            }
            if args.title:
                payload["title"] = args.title
            print(
                json.dumps(
                    _ctl_json(sock_path, "POST", "/v1/os/build-app", payload, timeout=300.0, auth_token=auth_token),
                    indent=2,
                )
            )
            return 0
        if os_sub == "patch-initfs":
            sets = []
            for spec in args.set or []:
                if "=" not in spec:
                    raise SystemExit(f"--set expects PATH=FILE, got {spec!r}")
                guest_path, host_file = spec.split("=", 1)
                gpath = guest_path.lstrip("/")
                hp = Path(host_file).expanduser().resolve()
                if not hp.is_file():
                    raise SystemExit(f"Source file not found: {hp}")
                with hp.open("rb") as fh:
                    head = fh.read(4)
                is_exec = not gpath.startswith("apps/.") and (
                    os.access(hp, os.X_OK) or (gpath.startswith("apps/") and head.startswith((b"\x7fELF", b"#!")))
                )
                mode = 0o100755 if is_exec else 0o100644
                sets.append({"path": gpath, "sourcePath": str(hp), "mode": mode})
            titles = {}
            for spec in args.title or []:
                if "=" not in spec:
                    raise SystemExit(f"--title expects APP=TITLE, got {spec!r}")
                k, v = spec.split("=", 1)
                titles[k] = v
            payload = {
                "base": args.base,
                "set": sets,
                "remove": [p.lstrip("/") for p in (args.remove or [])],
                "titles": titles,
                "reboot": not args.no_reboot,
            }
            print(
                json.dumps(
                    _ctl_json(sock_path, "POST", "/v1/os/initfs/patch", payload, timeout=300.0, auth_token=auth_token),
                    indent=2,
                )
            )
            return 0
        if os_sub == "apply":
            payload: dict[str, object] = {"reboot": not args.no_reboot}
            if args.initfs:
                payload["initfsPath"] = str(Path(args.initfs).expanduser().resolve())
            if args.image:
                payload["imagePath"] = str(Path(args.image).expanduser().resolve())
            if args.plan:
                payload["planPath"] = str(Path(args.plan).expanduser().resolve())
            if args.rollback_floor:
                payload["rollbackFloorPath"] = str(Path(args.rollback_floor).expanduser().resolve())
            if args.description:
                payload["description"] = args.description
            print(
                json.dumps(
                    _ctl_json(sock_path, "POST", "/v1/os/apply", payload, timeout=300.0, auth_token=auth_token),
                    indent=2,
                )
            )
            return 0
        if os_sub == "reset":
            print(
                json.dumps(
                    _ctl_json(
                        sock_path,
                        "POST",
                        "/v1/os/reset",
                        {"reboot": not args.no_reboot},
                        auth_token=auth_token,
                    ),
                    indent=2,
                )
            )
            return 0

    if sub == "disk" and args.disk_cmd == "reset":
        payload = {"confirm": True, "reboot": not args.no_reboot}
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/disk/reset", payload, auth_token=auth_token), indent=2))
        return 0

    if sub == "apps":
        apps_sub = args.apps_cmd
        if apps_sub == "list":
            print(json.dumps(_ctl_json(sock_path, "GET", "/v1/apps", auth_token=auth_token), indent=2))
            return 0
        if apps_sub == "build":
            payload = {"name": args.name}
            if args.title:
                payload["title"] = args.title
            if args.language:
                payload["language"] = args.language
            if args.workspace:
                payload["workspacePath"] = str(Path(args.workspace).expanduser().resolve())
            print(
                json.dumps(
                    _ctl_json(sock_path, "POST", "/v1/apps/build", payload, timeout=300.0, auth_token=auth_token),
                    indent=2,
                )
            )
            return 0
        if apps_sub == "install":
            fp = Path(args.file).expanduser().resolve()
            if not fp.is_file():
                raise SystemExit(f"App file not found: {fp}")
            payload = {
                "name": args.name,
                "title": args.title or args.name,
                "launch": args.launch,
            }
            if args.reboot:
                payload["reboot"] = True
            with fp.open("rb") as fh:
                magic = fh.read(8)
            if fp.suffix == ".vbdl" or magic == b"VBDL1\0\0\0":
                payload["bundlePath"] = str(fp)
            else:
                payload["binaryPath"] = str(fp)
                if args.manifest:
                    payload["manifestPath"] = str(Path(args.manifest).expanduser().resolve())
            print(json.dumps(_ctl_json(sock_path, "POST", "/v1/apps/install", payload, auth_token=auth_token), indent=2))
            return 0
        if apps_sub == "hotswap":
            fp = Path(args.file).expanduser().resolve()
            if not fp.is_file():
                raise SystemExit(f"App file not found: {fp}")
            payload = {
                "name": args.name,
                "binaryPath": str(fp),
                "launch": not args.no_launch,
                "persist": not args.no_persist,
            }
            if args.title:
                payload["title"] = args.title
            res = _ctl_json(sock_path, "POST", "/v1/apps/hotswap", payload, auth_token=auth_token)
            print(json.dumps(res, indent=2))
            return 0 if res.get("ok", False) else 1
        if apps_sub == "rollback":
            payload = {"toStock": not args.lkg}
            if args.name:
                payload["name"] = args.name
            res = _ctl_json(sock_path, "POST", "/v1/apps/rollback", payload, auth_token=auth_token)
            print(json.dumps(res, indent=2))
            return 0 if res.get("ok", False) else 1
        if apps_sub == "launch":
            print(
                json.dumps(
                    _ctl_json(sock_path, "POST", "/v1/apps/launch", {"name": args.name}, auth_token=auth_token),
                    indent=2,
                )
            )
            return 0
        if apps_sub == "uninstall":
            print(
                json.dumps(
                    _ctl_json(sock_path, "POST", "/v1/apps/uninstall", {"name": args.name}, auth_token=auth_token),
                    indent=2,
                )
            )
            return 0

    if sub == "data" and args.data_cmd == "push":
        fp = Path(args.file).expanduser().resolve()
        if not fp.is_file():
            raise SystemExit(f"Data file not found: {fp}")
        payload = {"relPath": args.rel.lstrip("/"), "sourcePath": str(fp)}
        print(json.dumps(_ctl_json(sock_path, "POST", "/v1/data/push", payload, auth_token=auth_token), indent=2))
        return 0

    if sub == "glass" and args.glass_cmd == "status":
        print(json.dumps(_ctl_json(sock_path, "GET", "/v1/glass/status", auth_token=auth_token), indent=2))
        return 0
    if sub == "accel":
        if args.retry_hvf:
            print(json.dumps(_ctl_json(sock_path, "POST", "/v1/accel", {"retryHVF": True}, auth_token=auth_token), indent=2))
            return 0
        if args.policy or args.clear_cache:
            payload: dict[str, object] = {}
            if args.policy:
                payload["policy"] = args.policy
            if args.clear_cache:
                payload["clearFallbackCache"] = True
            if args.reboot:
                payload["reboot"] = True
            print(json.dumps(_ctl_json(sock_path, "POST", "/v1/accel", payload, auth_token=auth_token), indent=2))
            return 0
        status = _ctl_json(sock_path, "GET", "/v1/status", auth_token=auth_token)
        summary = {
            "ok": status.get("ok", True),
            "state": status.get("state"),
            "accel": status.get("accel"),
            "accelPolicy": status.get("accelPolicy"),
        }
        if "accelFallbackReason" in status:
            summary["accelFallbackReason"] = status["accelFallbackReason"]
        if "bootMetrics" in status:
            summary["bootMetrics"] = status["bootMetrics"]
        if "pollFPS" in status:
            summary["pollFPS"] = status["pollFPS"]
        print(json.dumps(summary, indent=2))
        return 0

    raise SystemExit(f"Unknown ctl subcommand: {sub}")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sp = p.add_subparsers(dest="command", required=True)

    p_app = sp.add_parser("build-app", help="Build a single built-in OS app or workspace app for QEMU")
    p_app.add_argument("name", help="App directory/name (e.g. home, settings, arcade, or workspace app)")
    p_app.add_argument("--arch", default="aarch64", choices=("aarch64", "aarch32"))
    p_app.add_argument("--workspace", help="Optional agent workspace directory (delegates to tools/agent_build.py)")
    p_app.add_argument("--cargo-target-dir", help="Override CARGO_TARGET_DIR for built-in app builds")
    p_app.add_argument("--root", help="Optional writable VioletOS workspace/checkout root override")
    p_app.add_argument("--profile", choices=("emu-fast", "release"), help="Cargo profile for built-in OS app builds (default: emu-fast unless VIOLET_RELEASE=1)")
    p_app.add_argument("--offline", action="store_true", help="Pass --offline to cargo build")

    p_os = sp.add_parser("build-os", help="Build full AArch64 QEMU OS (qemu64.bin, qemu64.json, initfs.cpio)")
    p_os.add_argument("--out", default=None, help="Output directory (default <root>/build/sel4/qemu-aarch64)")
    p_os.add_argument("--root", help="Optional writable VioletOS workspace/checkout root override")
    p_os.add_argument("--initfs-only", action="store_true", help="Only rebuild initfs.cpio")
    p_os.add_argument("--skip", default="", help="Comma-separated VIOLET_OPEN_SKIP list")
    p_os.add_argument("--skip-setup", action="store_true", help="Skip make setup / musl check")

    p_headless = sp.add_parser("headless", help="Boot AArch64 QEMU with a private control socket and no window")
    p_headless.add_argument("--image", type=Path, default=ROOT / "build/sel4/qemu-aarch64",
                            help="Image directory (default: build/sel4/qemu-aarch64)")

    p_ctl = sp.add_parser("ctl", help="Control a headless or Violet Agent emulator over its Unix socket")
    p_ctl.add_argument("--support-dir", help="Explicit Violet Agent support directory")
    p_ctl.add_argument("--profile", help="Violet Agent profile name (e.g. DevPreview, Dev)")
    p_ctl.add_argument("--socket", help="Explicit path to control.sock")
    p_ctl.add_argument("--token", help="Explicit Bearer control auth token (or set VIOLET_CONTROL_TOKEN)")

    csp = p_ctl.add_subparsers(dest="ctl_cmd", required=True)
    csp.add_parser("capabilities")
    csp.add_parser("status")
    c_wait = csp.add_parser("wait", help="Wait for the named foreground app (default: home)")
    c_wait.add_argument("--app", default="home")
    c_wait.add_argument("--timeout", type=float, default=90, help="Deadline in seconds (default: 90)")
    c_start = csp.add_parser("start")
    c_start.add_argument("--accel", choices=("auto", "hvf", "tcg"), help="Override emulator accelerator policy")
    csp.add_parser("stop")
    c_reboot = csp.add_parser("reboot")
    c_reboot.add_argument("--accel", choices=("auto", "hvf", "tcg"), help="Override emulator accelerator policy")
    csp.add_parser("hard-reset")

    c_pkey = csp.add_parser("power-key")
    c_pkey.add_argument("--hold-ms", type=int, default=120)
    csp.add_parser("wake")
    c_bat = csp.add_parser("battery")
    c_bat.add_argument("percent", type=int)

    c_shot = csp.add_parser("screenshot")
    c_shot.add_argument("out", nargs="?", help="Output PNG path")
    c_shot.add_argument("--source", default="ram", choices=("ram", "phonelink"))
    c_shot.add_argument("--json", action="store_true")

    c_tap = csp.add_parser("tap")
    c_tap.add_argument("x", type=int)
    c_tap.add_argument("y", type=int)
    c_tap.add_argument("--hold-ms", type=int, default=None)

    c_touch = csp.add_parser("touch")
    c_touch.add_argument("x", type=int)
    c_touch.add_argument("y", type=int)
    c_touch.add_argument("down", nargs="?", default="down", choices=("down", "up"))

    c_swipe = csp.add_parser("swipe")
    c_swipe.add_argument("x1", type=int)
    c_swipe.add_argument("y1", type=int)
    c_swipe.add_argument("x2", type=int)
    c_swipe.add_argument("y2", type=int)
    c_swipe.add_argument("--duration", type=int, default=350)

    csp.add_parser("home")

    c_logs = csp.add_parser("logs")
    c_logs.add_argument("source", choices=("serial", "runtime", "qemu", "host", "agent"))
    c_logs.add_argument("--tail", type=int, default=200)
    c_logs.add_argument("--json", action="store_true")

    c_os = csp.add_parser("os")
    os_sp = c_os.add_subparsers(dest="os_cmd", required=True)
    os_sp.add_parser("status")
    c_ilist = os_sp.add_parser("initfs-list")
    c_ilist.add_argument("--base", default="active", choices=("active", "stock"))
    c_obuild = os_sp.add_parser("build-app")
    c_obuild.add_argument("name")
    c_obuild.add_argument("--arch", default="aarch64", choices=("aarch64", "aarch32"))
    c_obuild.add_argument("--no-offline", action="store_true")
    c_obuild.add_argument("--no-patch", action="store_true")
    c_obuild.add_argument("--title")
    c_obuild.add_argument("--no-reboot", action="store_true")
    c_opatch = os_sp.add_parser("patch-initfs")
    c_opatch.add_argument("--base", default="active", choices=("active", "stock"))
    c_opatch.add_argument("--set", action="append", help="PATH=HOST_FILE (repeatable)")
    c_opatch.add_argument("--title", action="append", help="APP=TITLE for /apps/.home (repeatable)")
    c_opatch.add_argument("--remove", action="append", help="PATH to remove from initfs (repeatable)")
    c_opatch.add_argument("--no-reboot", action="store_true")
    c_oapply = os_sp.add_parser("apply")
    c_oapply.add_argument("--initfs")
    c_oapply.add_argument("--image")
    c_oapply.add_argument("--plan")
    c_oapply.add_argument("--rollback-floor")
    c_oapply.add_argument("--description")
    c_oapply.add_argument("--no-reboot", action="store_true")
    c_oreset = os_sp.add_parser("reset")
    c_oreset.add_argument("--no-reboot", action="store_true")

    c_disk = csp.add_parser("disk")
    disk_sp = c_disk.add_subparsers(dest="disk_cmd", required=True)
    c_dreset = disk_sp.add_parser("reset")
    c_dreset.add_argument("--no-reboot", action="store_true")

    c_apps = csp.add_parser("apps")
    apps_sp = c_apps.add_subparsers(dest="apps_cmd", required=True)
    apps_sp.add_parser("list")
    c_abuild = apps_sp.add_parser("build")
    c_abuild.add_argument("name")
    c_abuild.add_argument("--title")
    c_abuild.add_argument("--language", choices=("python", "rust"))
    c_abuild.add_argument("--workspace")
    c_ainst = apps_sp.add_parser("install")
    c_ainst.add_argument("name")
    c_ainst.add_argument("file")
    c_ainst.add_argument("--title")
    c_ainst.add_argument("--manifest")
    c_ainst.add_argument("--launch", action="store_true")
    c_ainst.add_argument("--reboot", action="store_true")
    c_ahot = apps_sp.add_parser("hotswap")
    c_ahot.add_argument("name")
    c_ahot.add_argument("file")
    c_ahot.add_argument("--title")
    c_ahot.add_argument("--no-launch", action="store_true")
    c_ahot.add_argument("--no-persist", action="store_true")
    c_aroll = apps_sp.add_parser("rollback")
    c_aroll.add_argument("--name")
    c_aroll.add_argument("--lkg", action="store_true")
    c_alaunch = apps_sp.add_parser("launch")
    c_alaunch.add_argument("name")
    c_auninst = apps_sp.add_parser("uninstall")
    c_auninst.add_argument("name")

    c_data = csp.add_parser("data")
    data_sp = c_data.add_subparsers(dest="data_cmd", required=True)
    c_dpush = data_sp.add_parser("push")
    c_dpush.add_argument("rel")
    c_dpush.add_argument("file")

    c_glass = csp.add_parser("glass")
    glass_sp = c_glass.add_subparsers(dest="glass_cmd", required=True)
    glass_sp.add_parser("status")

    c_accel = csp.add_parser("accel", help="Query or configure emulator accelerator policy (auto|hvf|tcg)")
    c_accel.add_argument("policy", nargs="?", choices=("auto", "hvf", "tcg"), help="Accelerator policy")
    c_accel.add_argument("--clear-cache", action="store_true", help="Clear persisted HVF fallback state")
    c_accel.add_argument("--reboot", action="store_true", help="Reboot emulator immediately to apply")
    c_accel.add_argument("--retry-hvf", action="store_true", help="Clear fallback state and retry booting with HVF")

    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command == "build-app":
        return _run_build_app_in_subproc_if_env_needed(args)
    if args.command == "build-os":
        return cmd_build_os(args)
    if args.command == "headless":
        import emulator_headless
        try:
            return emulator_headless.serve(args.image)
        except KeyboardInterrupt:
            return 130
        except OSError as exc:
            raise SystemExit(f"headless emulator: {exc}") from exc
    if args.command == "ctl":
        if args.ctl_cmd == "screenshot" and not args.json and not args.out:
            raise SystemExit("ctl screenshot requires OUT.png unless --json is passed")
        try:
            return cmd_ctl(args)
        except OSError as exc:
            raise SystemExit(f"emulator control: {exc}") from exc
    raise SystemExit(2)


if __name__ == "__main__":
    sys.exit(main())
