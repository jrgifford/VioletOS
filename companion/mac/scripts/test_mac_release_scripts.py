#!/usr/bin/env python3
"""Unit tests for scan_macos_bundle.py, shield_models.py caching, and assemble_release_app.py xcodegen stamping."""
from __future__ import annotations

import hashlib
import json
import os
import plistlib
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import types
import unittest
import zipfile
from pathlib import Path
from unittest import mock

SCRIPTS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS_DIR))

import assemble_release_app as ara  # noqa: E402
import bundle_emulator as be  # noqa: E402
import bundle_runtime as br  # noqa: E402
import mac_build_utils as mbu  # noqa: E402
import scan_macos_bundle as smb  # noqa: E402
import shield_models as sm  # noqa: E402
import sign_and_notarize_macos as snm  # noqa: E402

REPO_ROOT = SCRIPTS_DIR.parents[2]
sys.path.insert(0, str(REPO_ROOT / "tools"))
import release_pipeline  # noqa: E402


def _make_thin_arm64_binary(dst: Path) -> None:
    """Compile a minimal thin arm64 Mach-O executable with zero /Users paths."""
    if sys.platform != "darwin":
        raise unittest.SkipTest("needs the macOS toolchain to build a Mach-O")
    subprocess.run(
        ["/usr/bin/cc", "-arch", "arm64", "-x", "c", "-", "-o", str(dst)],
        input=b"int main(void) { return 0; }\n",
        check=True,
        capture_output=True,
    )


def _make_minimal_app(root: Path, *, binary_src: Path | None = None) -> Path:
    app = root / "Violet Agent.app"
    macos = app / "Contents" / "MacOS"
    res = app / "Contents" / "Resources"
    macos.mkdir(parents=True)
    res.mkdir(parents=True)
    if binary_src is None:
        _make_thin_arm64_binary(macos / "VioletAgent")
    else:
        shutil.copyfile(binary_src, macos / "VioletAgent")
        (macos / "VioletAgent").chmod(0o755)
    info = {
        "CFBundleIdentifier": "com.immortal.violet.agent",
        "CFBundleExecutable": "VioletAgent",
        "CFBundleShortVersionString": "1.3.0",
        "CFBundleVersion": "8",
        "LSMinimumSystemVersion": "15.0",
    }
    (app / "Contents" / "Info.plist").write_bytes(plistlib.dumps(info))
    (app / "Contents" / "Helpers").mkdir()
    _make_thin_arm64_binary(app / "Contents" / "Helpers" / "node")  # the scan requires the bundled Node
    return app


class ScanMacosBundleTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "darwin", "compares with lipo and otool on macOS binaries")
    def test_macho_parity_universal_and_thin(self) -> None:
        for cand in (Path("/usr/bin/true"), Path("/usr/bin/python3")):
            if not cand.is_file():
                continue
            got = mbu.inspect_macho(cand)
            self.assertIsNotNone(got, f"Expected Mach-O parse for {cand}")
            # macOS's own lipo and otool: another toolchain's earlier on PATH (an older cctools
            # otool lists every architecture of a universal file, not the host's) is not the reference.
            lipo, otool = (f"/usr/bin/{tool}" if Path(f"/usr/bin/{tool}").is_file() else tool for tool in ("lipo", "otool"))
            archs = subprocess.check_output([lipo, "-archs", str(cand)], text=True).split()
            self.assertEqual(got["archs"], archs)
            otool_l = subprocess.check_output([otool, "-L", str(cand)], text=True).splitlines()[1:]
            libs = [line.strip().split(" (")[0] for line in otool_l if line.strip()]
            self.assertEqual(got["libs"], libs)

    def test_catches_developer_plist_user_paths_and_allows_windows_and_ci_runner(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            app = _make_minimal_app(tmp)

            rep = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertTrue(rep["passed"], f"Clean minimal bundle failed: {rep['problems']}")

            # Windows path docstring (e.g. C:/Users/Barney) must not false-positive
            (app / "Contents" / "Resources" / "win.txt").write_text("C:/Users/Barney/example\n", encoding="utf-8")
            rep_win = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertTrue(rep_win["passed"], f"Windows path false-positived: {rep_win['problems']}")

            # POSIX /Users/<name> leak in non-CLI resource fails
            leak = app / "Contents" / "Resources" / "leak.txt"
            leak.write_text("built at /Users/alice/repo/src/main.swift\n", encoding="utf-8")
            # Forbidden VioletRepoPath in Info.plist fails
            info_p = app / "Contents" / "Info.plist"
            info = plistlib.loads(info_p.read_bytes())
            info["VioletRepoPath"] = "/Users/alice/VioletOS"
            info_p.write_bytes(plistlib.dumps(info))

            rep_bad = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertFalse(rep_bad["passed"])
            joined = "\n".join(rep_bad["problems"])
            self.assertIn("VioletRepoPath", joined)
            self.assertIn("/Users/alice", joined)

            # Nested archive containing Mach-O is caught
            leak.unlink()
            del info["VioletRepoPath"]
            info_p.write_bytes(plistlib.dumps(info))
            zpath = app / "Contents" / "Resources" / "nested.zip"
            with zipfile.ZipFile(zpath, "w") as zf:
                zf.write("/usr/bin/true", arcname="bin/true")
            rep_arc = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertFalse(rep_arc["passed"])
            self.assertTrue(any("Archive inside bundle contains Mach-O" in p for p in rep_arc["problems"]))

    def test_guest_image_user_path_flag_and_emulator_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            app = _make_minimal_app(Path(td))
            helpers = app / "Contents" / "Helpers" / "emulator"
            emu_res = app / "Contents" / "Resources" / "Emulator"
            img_dir = emu_res / "image"
            lic_dir = emu_res / "LICENSES"
            helpers.mkdir(parents=True)
            img_dir.mkdir(parents=True)
            (lic_dir / "qemu").mkdir(parents=True)

            _make_thin_arm64_binary(helpers / "qemu-system-aarch64")
            (img_dir / "qemu64.json").write_text(json.dumps({"board": "qemu64", "image": "qemu64.bin"}), encoding="utf-8")
            (img_dir / "qemu64.bin").write_bytes(b"kernel-with-/Users/builder/path")
            (img_dir / "initfs.cpio").write_bytes(b"initfs-data")
            (lic_dir / "THIRD_PARTY_EMULATOR_NOTICES.txt").write_text("QEMU GPLv2\n", encoding="utf-8")
            (lic_dir / "qemu" / "COPYING").write_text("GPLv2\n", encoding="utf-8")
            (lic_dir / "qemu" / "LICENSE").write_text("QEMU License\n", encoding="utf-8")
            manifest = be._compute_manifest(app, qemu_version="11.1.4", image_version="1.3.0")
            (emu_res / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

            # Strict release mode fails on guest image /Users path
            rep_strict = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
                allow_guest_image_paths=False,
            )
            self.assertFalse(rep_strict["passed"])
            self.assertTrue(any("/Users/builder" in p for p in rep_strict["problems"]))

            # Allowing guest image paths passes with warning while verifying manifest digests
            rep_warn = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
                allow_guest_image_paths=True,
            )
            self.assertTrue(rep_warn["passed"], rep_warn["problems"])
            self.assertTrue(any("/Users/builder" in w for w in rep_warn["warnings"]))

            # Tamper initfs.cpio and delete license -> caught
            (img_dir / "initfs.cpio").write_bytes(b"tampered-initfs")
            (lic_dir / "qemu" / "COPYING").unlink()
            rep_tampered = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
                allow_guest_image_paths=True,
            )
            self.assertFalse(rep_tampered["passed"])
            joined = "\n".join(rep_tampered["problems"])
            self.assertIn("Emulator manifest SHA-256 mismatch for initfs", joined)
            self.assertIn("Missing Emulator license file: qemu/COPYING", joined)

    def test_verify_signed_catches_missing_entitlements_and_get_task_allow(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            app = _make_minimal_app(Path(td))
            fake_cs = {
                "identifier": "com.immortal.violet.agent",
                "format": "Mach-O thin (arm64)",
                "flags": "CodeDirectory flags=0x10000(runtime)",
                "runtime": True,
                "adhoc": False,
                "authorities": ["Developer ID Application: Test (3UGCLFLDJ6)"],
                "team_id": "3UGCLFLDJ6",
                "timestamp": "Dec 9, 2026",
            }
            bad_ents = {"com.apple.security.get-task-allow": True, "com.apple.security.device.camera": True}

            def fake_inspect(_path: Path):
                return True, "", fake_cs, bad_ents

            ok_sub = subprocess.CompletedProcess([], 0, stdout="", stderr="")
            with mock.patch.object(smb, "inspect_codesign_and_entitlements", side_effect=fake_inspect), \
                 mock.patch.object(smb, "run_cmd", return_value=ok_sub):
                rep = smb.scan_bundle(
                    app,
                    expected_bundle_id="com.immortal.violet.agent",
                    expected_arch="arm64",
                    team_id="3UGCLFLDJ6",
                    verify_signed=True,
                    allow_resource_macho=False,
                    extra_forbidden_terms=[],
                )
            self.assertFalse(rep["passed"])
            joined = "\n".join(rep["problems"])
            self.assertIn("get-task-allow", joined)
            self.assertIn("com.apple.security.device.audio-input", joined)

    def test_third_party_cli_rejects_non_runner_user_and_nested_bundle_requires_dev_id(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            app = _make_minimal_app(tmp)
            helpers = app / "Contents" / "Helpers"
            cli = helpers / "codex-aarch64"
            _make_thin_arm64_binary(cli)
            # Append a non-runner developer path (/Users/someoneelse/) into CLI binary
            with cli.open("ab") as fh:
                fh.write(b"\x00/Users/someoneelse/codex-src\x00")
            # Nested framework bundle missing Developer ID Authority (even with matching team_id)
            fw = app / "Contents" / "Frameworks" / "Fake.framework"
            fw.mkdir(parents=True)

            app_res = app.resolve()
            cli_res = cli.resolve()
            fw_res = fw.resolve()

            def fake_inspect(path: Path):
                pres = path.resolve()
                is_bundle = pres == fw_res
                auths = ["Apple Development: Wrong"] if is_bundle else ["Developer ID Application: Test (3UGCLFLDJ6)"]
                ents = {}
                if pres == app_res:
                    ents = {"com.apple.security.device.audio-input": True, "com.apple.security.device.camera": True}
                elif pres == cli_res:
                    ents = {"com.apple.security.cs.allow-jit": True, "com.apple.security.cs.allow-unsigned-executable-memory": True}
                return True, "", {
                    "identifier": "x", "format": "Mach-O", "flags": "(runtime)",
                    "runtime": True, "adhoc": False, "authorities": auths,
                    "team_id": "3UGCLFLDJ6", "timestamp": "Dec 9, 2026",
                }, ents

            ok_sub = subprocess.CompletedProcess([], 0, stdout="", stderr="")
            with mock.patch.object(smb, "inspect_codesign_and_entitlements", side_effect=fake_inspect), \
                 mock.patch.object(smb, "run_cmd", return_value=ok_sub):
                rep = smb.scan_bundle(
                    app,
                    expected_bundle_id="com.immortal.violet.agent",
                    expected_arch="arm64",
                    team_id="3UGCLFLDJ6",
                    verify_signed=True,
                    allow_resource_macho=False,
                    extra_forbidden_terms=[],
                )
            self.assertFalse(rep["passed"])
            joined = "\n".join(rep["problems"])
            self.assertIn("/Users/someoneelse", joined)
            self.assertIn("Missing Developer ID Authority on nested bundle Contents/Frameworks/Fake.framework", joined)

    def test_fat64_macho_parsing_and_all_slice_dylib_check(self) -> None:
        def _build_thin_slice(cputype: int, cpusubtype: int, dylib: str) -> bytes:
            # LC_LOAD_DYLIB (0xC): cmd, cmdsize, str_offset(24), ts, curver, compatver + cstr padded to 8
            sbytes = dylib.encode("utf-8") + b"\x00"
            pad = (8 - ((24 + len(sbytes)) % 8)) % 8
            cmdsize = 24 + len(sbytes) + pad
            lc = struct.pack("<IIIIII", 0xC, cmdsize, 24, 2, 0x10000, 0x10000) + sbytes + (b"\x00" * pad)
            hdr = struct.pack("<IiiIIIII", 0xFEEDFACF, cputype, cpusubtype, 2, 1, len(lc), 0, 0)
            return hdr + lc

        s_arm64 = _build_thin_slice(0x0100000C, 0, "/usr/lib/libSystem.B.dylib")
        s_x64 = _build_thin_slice(0x01000007, 3, "/opt/homebrew/lib/bad.dylib")
        # Fat64 header (8B) + 2x struct fat_arch_64 (32B each -> total 72B header)
        off1 = 72
        off2 = off1 + len(s_arm64)
        fat_hdr = struct.pack(">II", 0xCAFEBABF, 2)
        e1 = struct.pack(">iiQQII", 0x0100000C, 0, off1, len(s_arm64), 3, 0)
        e2 = struct.pack(">iiQQII", 0x01000007, 3, off2, len(s_x64), 3, 0)
        with tempfile.TemporaryDirectory() as td:
            app = _make_minimal_app(Path(td))
            fat64_bin = app / "Contents" / "Helpers" / "universal64-tool"
            fat64_bin.write_bytes(fat_hdr + e1 + e2 + s_arm64 + s_x64)
            info = mbu.inspect_macho(fat64_bin)
            self.assertIsNotNone(info)
            self.assertEqual(info["archs"], ["arm64", "x86_64"])
            self.assertIn("/opt/homebrew/lib/bad.dylib", info["all_libs"])
            rep = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertFalse(rep["passed"])
            self.assertTrue(any("/opt/homebrew/lib/bad.dylib" in p for p in rep["problems"]))


class ShieldCacheInvalidationTests(unittest.TestCase):
    def test_compile_cache_invalidates_on_weight_or_env_change_and_leaves_no_dotfiles(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            stage = tmp / "build" / "shield"
            resources = tmp / "App.app" / "Contents" / "Resources"
            for rel in sm.REQUIRED_STAGED_FILES:
                p = stage / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(b"pkg:" + rel.encode("utf-8"))
            (stage / "ShieldFixtures.json").write_text("[]\n", encoding="utf-8")

            compile_calls: list[str] = []

            def fake_run(cmd, **kwargs):
                if len(cmd) >= 4 and cmd[:3] == ["xcrun", "coremlc", "compile"]:
                    pkg = Path(cmd[3])
                    out_dir = Path(cmd[4])
                    model_name = pkg.stem
                    compile_calls.append(model_name)
                    mc = out_dir / f"{model_name}.mlmodelc"
                    mc.mkdir(parents=True, exist_ok=True)
                    (mc / "coremldata.bin").write_bytes(b"compiled:" + model_name.encode("utf-8"))
                    return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")
                if cmd and cmd[0] == "/usr/bin/xattr":
                    return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")
                raise AssertionError(f"Unexpected subprocess command: {cmd}")

            with mock.patch.object(sm.subprocess, "run", side_effect=fake_run), \
                 mock.patch.object(sm, "_coremlc_env_key", return_value="coremlc-16.0|15.2"):
                self.assertEqual(sm.bundle_assets(stage_dir=stage, resources_dir=resources), 0)
                self.assertEqual(sorted(compile_calls), ["VioletShieldEmbedder", "VioletShieldHead"])
                self.assertEqual(sm.verify_resources(resources), 0)
                # Verify no hidden stamp dotfiles inside Resources/
                dotfiles = [p for p in resources.rglob(".*") if p.is_file()]
                self.assertEqual(dotfiles, [], f"Unexpected dotfiles in Resources/: {dotfiles}")

                # 2nd run: zero recompiles
                compile_calls.clear()
                self.assertEqual(sm.bundle_assets(stage_dir=stage, resources_dir=resources), 0)
                self.assertEqual(compile_calls, [])

                # Mutating model weight invalidates compile stamp
                (stage / "VioletShieldHead.mlpackage/Data/com.apple.CoreML/weights/weight.bin").write_bytes(b"v2-weights")
                compile_calls.clear()
                self.assertEqual(sm.bundle_assets(stage_dir=stage, resources_dir=resources), 0)
                self.assertEqual(sorted(compile_calls), ["VioletShieldEmbedder", "VioletShieldHead"])

            # Mutating coremlc/SDK env key invalidates compile stamp
            with mock.patch.object(sm.subprocess, "run", side_effect=fake_run), \
                 mock.patch.object(sm, "_coremlc_env_key", return_value="coremlc-16.1|15.4"):
                compile_calls.clear()
                self.assertEqual(sm.bundle_assets(stage_dir=stage, resources_dir=resources), 0)
                self.assertEqual(sorted(compile_calls), ["VioletShieldEmbedder", "VioletShieldHead"])

    def test_stage_assets_respects_override_and_lockfile_upgrade(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            stage = tmp / "stage"
            cache = tmp / "cache"
            lock_path = tmp / "lock.json"

            def _populate_rev(rev: str, marker: bytes) -> None:
                files = []
                for rel in list(sm.REQUIRED_STAGED_FILES) + ["ShieldFixtures.json"]:
                    p = cache / rev / rel
                    p.parent.mkdir(parents=True, exist_ok=True)
                    data = marker + rel.encode("utf-8")
                    p.write_bytes(data)
                    files.append({
                        "remote": rel,
                        "local": rel,
                        "size": len(data),
                        "sha256": hashlib.sha256(data).hexdigest(),
                    })
                lock_path.write_text(json.dumps({
                    "repo": "x/y",
                    "revision": rev,
                    "url_template": "https://example.invalid/{repo}/{revision}/{remote}",
                    "files": files,
                }), encoding="utf-8")

            _populate_rev("rev1", b"v1:")
            self.assertTrue(sm.stage_assets(stage, cache_root=cache, allow_fetch=False, lock_path=lock_path))
            self.assertTrue((stage / "ShieldTokenizer/tokenizer.json").read_bytes().startswith(b"v1:"))

            # Upgrading lockfile to rev2 must refresh lock-stamped stage_dir
            _populate_rev("rev2", b"v2:")
            self.assertTrue(sm.stage_assets(stage, cache_root=cache, allow_fetch=False, lock_path=lock_path))
            self.assertTrue((stage / "ShieldTokenizer/tokenizer.json").read_bytes().startswith(b"v2:"))

            # VIOLET_SHIELD_ASSETS override takes precedence over existing staged files
            override = tmp / "override"
            for rel in sm.REQUIRED_STAGED_FILES:
                p = override / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(b"ovr:" + rel.encode("utf-8"))
            with mock.patch.dict(os.environ, {"VIOLET_SHIELD_ASSETS": str(override)}):
                self.assertTrue(sm.stage_assets(stage, cache_root=cache, allow_fetch=False, lock_path=lock_path))
            self.assertTrue((stage / "ShieldTokenizer/tokenizer.json").read_bytes().startswith(b"ovr:"))


class XcodegenStampTests(unittest.TestCase):
    def test_stamp_skips_when_unchanged_invalidates_on_file_or_yml_change_and_syncs_resolved(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            mac_dir = root / "companion" / "mac"
            src_dir = mac_dir / "VioletAgent"
            ios_dir = root / "companion" / "ios" / "App"
            scripts_dir = mac_dir / "scripts"
            src_dir.mkdir(parents=True)
            ios_dir.mkdir(parents=True)
            scripts_dir.mkdir(parents=True)

            (mac_dir / "project.yml").write_text("name: VioletAgent\n", encoding="utf-8")
            (src_dir / "App.swift").write_text("struct App {}\n", encoding="utf-8")
            (ios_dir / "Socks5Server.swift").write_text("struct Socks5 {}\n", encoding="utf-8")
            (scripts_dir / "publishing_account.py").write_text("ACCOUNT = 'x'\n", encoding="utf-8")
            (mac_dir / "Package.resolved").write_text('{"version": 3, "pins": []}\n', encoding="utf-8")

            calls_log = root / "xcodegen_calls.txt"
            fake_xg = root / "fake-xcodegen"
            fake_xg.write_text(
                f"""#!/usr/bin/env python3
import sys
from pathlib import Path
if sys.argv[1:] == ["--version"]:
    print("Version 2.42.0")
    raise SystemExit(0)
Path({str(calls_log)!r}).open("a").write("generate\\n")
pbx = Path.cwd() / "VioletAgent.xcodeproj" / "project.pbxproj"
pbx.parent.mkdir(parents=True, exist_ok=True)
pbx.write_text("// fake pbxproj\\n")
""",
                encoding="utf-8",
            )
            fake_xg.chmod(fake_xg.stat().st_mode | stat.S_IXUSR)

            # 1st run generates project + copies Package.resolved
            self.assertTrue(ara.ensure_xcodeproj(mac_dir, fake_xg))
            resolved_dst = mac_dir / "VioletAgent.xcodeproj" / "project.xcworkspace" / "xcshareddata" / "swiftpm" / "Package.resolved"
            self.assertEqual(resolved_dst.read_text(encoding="utf-8"), '{"version": 3, "pins": []}\n')
            self.assertEqual(len(calls_log.read_text().splitlines()), 1)

            # 2nd run skips xcodegen
            self.assertFalse(ara.ensure_xcodeproj(mac_dir, fake_xg))
            self.assertEqual(len(calls_log.read_text().splitlines()), 1)

            # Updating Package.resolved syncs without forcing xcodegen
            (mac_dir / "Package.resolved").write_text('{"version": 3, "pins": ["v2"]}\n', encoding="utf-8")
            self.assertFalse(ara.ensure_xcodeproj(mac_dir, fake_xg))
            self.assertEqual(resolved_dst.read_text(encoding="utf-8"), '{"version": 3, "pins": ["v2"]}\n')
            self.assertEqual(len(calls_log.read_text().splitlines()), 1)

            # Adding a new Swift source file invalidates stamp
            extra = src_dir / "ExtraFeature.swift"
            extra.write_text("struct Extra {}\n", encoding="utf-8")
            self.assertTrue(ara.ensure_xcodeproj(mac_dir, fake_xg))
            self.assertEqual(len(calls_log.read_text().splitlines()), 2)

            # Deleting that file invalidates stamp
            extra.unlink()
            self.assertTrue(ara.ensure_xcodeproj(mac_dir, fake_xg))
            self.assertEqual(len(calls_log.read_text().splitlines()), 3)

            # Editing project.yml invalidates stamp
            (mac_dir / "project.yml").write_text("name: VioletAgent\noptions: {}\n", encoding="utf-8")
            self.assertTrue(ara.ensure_xcodeproj(mac_dir, fake_xg))
            self.assertEqual(len(calls_log.read_text().splitlines()), 4)


class SignInsideOutAndPipelineTests(unittest.TestCase):
    def test_sign_bundle_inside_out_strict_sparkle_order_and_no_duplicates(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            app = _make_minimal_app(root)
            helpers = app / "Contents" / "Helpers"
            emu = helpers / "emulator"
            fw_ver = app / "Contents" / "Frameworks" / "Sparkle.framework" / "Versions" / "B"
            updater_macos = fw_ver / "Updater.app" / "Contents" / "MacOS"
            resources = app / "Contents" / "Resources"
            emu.mkdir(parents=True)
            updater_macos.mkdir(parents=True)

            _make_thin_arm64_binary(helpers / "codex-aarch64")
            _make_thin_arm64_binary(helpers / "node")
            _make_thin_arm64_binary(emu / "qemu-system-aarch64")
            _make_thin_arm64_binary(fw_ver / "Autoupdate")
            _make_thin_arm64_binary(fw_ver / "Sparkle")
            _make_thin_arm64_binary(updater_macos / "Updater")

            (resources / "Emulator" / "image").mkdir(parents=True)
            (resources / "Emulator" / "image" / "qemu64.json").write_text('{"image":"qemu64.bin"}', encoding="utf-8")
            (resources / "Emulator" / "image" / "qemu64.bin").write_bytes(b"kern")
            (resources / "Emulator" / "image" / "initfs.cpio").write_bytes(b"init")
            manifest = be._compute_manifest(app, qemu_version="11.1.4", image_version="1.3.0")
            (resources / "Emulator" / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

            ent = root / "app.entitlements"
            codex_ent = root / "codex.entitlements"
            ent.write_text("<plist><dict/></plist>\n", encoding="utf-8")
            codex_ent.write_text("<plist><dict/></plist>\n", encoding="utf-8")

            recorded: list[tuple[str, list[str]]] = []

            class FakeRunner:
                def run(self, name, cmd, **kwargs):
                    recorded.append((name, [str(c) for c in cmd]))
                    return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            res = snm.sign_bundle_inside_out(FakeRunner(), app, "DEVID", ent, codex_ent)
            names = [n for n, _ in recorded]
            self.assertEqual(names[0], "strip-main-exec")
            self.assertEqual(names[1], "xattr-clear")
            self.assertEqual(names[-1], "sign-app")
            # Sparkle steps run strictly in bottom-up order with zero --deep flags
            sparkle_steps = [n for n in names if n.startswith("sign-sparkle-")]
            self.assertEqual(
                sparkle_steps,
                [
                    "sign-sparkle-autoupdate",
                    "sign-sparkle-updater-exec",
                    "sign-sparkle-updater",
                    "sign-sparkle-framework",
                ],
            )
            for _step, cmd in recorded:
                if cmd and cmd[0] == "codesign":
                    self.assertNotIn("--deep", cmd)
            # Ensure Sparkle/Versions/B/Sparkle is not double-signed in leaf_machos
            self.assertEqual(res["nested_machos_signed"].count("Contents/Frameworks/Sparkle.framework/Versions/B/Sparkle"), 0)
            self.assertEqual(res["nested_machos_signed"].count("Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate"), 1)
            # Verify codex & qemu got their specific entitlements
            codex_cmds = [c for n, c in recorded if n == "sign-machos" and str(helpers / "codex-aarch64") in c]
            qemu_cmds = [c for n, c in recorded if n == "sign-machos" and str(emu / "qemu-system-aarch64") in c]
            self.assertEqual(len(codex_cmds), 1)
            self.assertIn(str(codex_ent), codex_cmds[0])
            self.assertEqual(len(qemu_cmds), 1)
            self.assertIn(str(be.QEMU_ENTITLEMENTS_PATH), qemu_cmds[0])
            # The bundled Node is signed once, with hardened runtime, a timestamp and the JIT entitlements
            node_cmds = [c for n, c in recorded if n == "sign-machos" and str(helpers / "node") in c]
            self.assertEqual(len(node_cmds), 1)
            for part in ("--options", "runtime", "--timestamp", str(codex_ent)):
                self.assertIn(part, node_cmds[0])
            # ...and those are the two Codex gets, nothing wider
            self.assertEqual(snm.CODEX_ENTITLEMENTS_PLIST.count("com.apple.security.cs."), 2)
            smoked = [s["binary"] for s in snm.smoke_test_helpers(FakeRunner(), app)]
            self.assertIn("Contents/Helpers/node", smoked)
            # ...by running a loop, so a Node that cannot JIT under the hardened runtime fails the release
            self.assertIn(("smoke-node", [str(helpers / "node"), "-e", snm.NODE_SMOKE_SCRIPT]), recorded)

    def test_bundled_node_needs_jit_entitlements_and_only_its_own_build_path(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            app = _make_minimal_app(Path(td))
            node = app / "Contents" / "Helpers" / "node"
            with node.open("ab") as fh:
                fh.write(b"\x00/Users/admin/build/ws/out/Release\x00")
            app_res, node_res = app.resolve(), node.resolve()
            jit = {"com.apple.security.cs.allow-jit": True, "com.apple.security.cs.allow-unsigned-executable-memory": True}
            node_ents: dict = {}

            def fake_inspect(path: Path):
                pres = path.resolve()
                ents = {}
                if pres == app_res:
                    ents = {"com.apple.security.device.audio-input": True, "com.apple.security.device.camera": True}
                elif pres == node_res:
                    ents = node_ents
                return True, "", {
                    "identifier": "x", "format": "Mach-O", "flags": "(runtime)",
                    "runtime": True, "adhoc": False, "authorities": ["Developer ID Application: Test (3UGCLFLDJ6)"],
                    "team_id": "3UGCLFLDJ6", "timestamp": "Dec 9, 2026",
                }, ents

            def scan() -> list[str]:
                ok_sub = subprocess.CompletedProcess([], 0, stdout="", stderr="")
                with mock.patch.object(smb, "inspect_codesign_and_entitlements", side_effect=fake_inspect), \
                     mock.patch.object(smb, "run_cmd", return_value=ok_sub):
                    return smb.scan_bundle(
                        app,
                        expected_bundle_id="com.immortal.violet.agent",
                        expected_arch="arm64",
                        team_id="3UGCLFLDJ6",
                        verify_signed=True,
                        allow_resource_macho=False,
                        extra_forbidden_terms=[],
                    )["problems"]

            for ent in jit:
                self.assertIn(f"Missing required entitlement {ent} on Contents/Helpers/node", scan())
            # A bundle with no Node, or with something else under its name, does not pass the scan
            absent = "Bundled Node missing or not a Mach-O binary: Contents/Helpers/node"
            real = node.read_bytes()
            for stand_in in (None, b"#!/bin/sh\n"):
                node.unlink()
                if stand_in:
                    node.write_bytes(stand_in)
                self.assertIn(absent, scan())
                node.unlink(missing_ok=True)
                node.write_bytes(real)
                node.chmod(0o755)
            self.assertNotIn(absent, scan())
            node_ents.update(jit)
            self.assertEqual([p for p in scan() if "Helpers/node" in p], [])
            with node.open("ab") as fh:
                fh.write(b"\x00/Users/someoneelse/node-src\x00")
            self.assertEqual([p for p in scan() if "Helpers/node" in p],
                             ["Developer path '/Users/someoneelse' found in Contents/Helpers/node"])

    def test_release_pipeline_separates_external_waits_and_guards_live_actions(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            steps_json = Path(td) / "steps.json"
            steps_json.write_text(
                json.dumps([
                    {"step": "copy-app", "returncode": 0, "seconds": 0.25},
                    {"step": "sign-machos", "returncode": 0, "seconds": 4.5},
                    {"step": "notary-app", "returncode": 0, "seconds": 41.0},
                    {"step": "notary-app-log", "returncode": 0, "seconds": 0.4},
                    {"step": "create-dmg", "returncode": 0, "seconds": 5.8},
                    {"step": "notary-dmg", "returncode": 0, "seconds": 51.1},
                ]),
                encoding="utf-8",
            )
            steps, ext_s = release_pipeline._read_external_notary_seconds(steps_json)
            self.assertEqual(len(steps), 6)
            self.assertAlmostEqual(ext_s, 92.5)
            # Also verify live safety guards refuse execution without explicit confirmation flags
            with self.assertRaises(SystemExit) as ctx_notary:
                release_pipeline.main(["--notarize", "--no-cpu-lock"])
            self.assertIn("--confirm-notarize", str(ctx_notary.exception))
            with self.assertRaises(SystemExit) as ctx_r2:
                release_pipeline.main(["--publish-live", "--no-cpu-lock"])
            self.assertIn("--confirm-live-r2", str(ctx_r2.exception))

    def test_sign_bundle_inside_out_rustc_entitlements_symlinks_and_smoke(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            app = _make_minimal_app(root)
            tc_helpers = app / "Contents" / "Helpers" / "toolchain"
            tc_res = app / "Contents" / "Resources" / "toolchain"
            (tc_helpers / "bin").mkdir(parents=True)
            (tc_helpers / "lib" / "python3_12" / "lib-dynload").mkdir(parents=True)
            (tc_res / "bin").mkdir(parents=True)
            (tc_res / "lib" / "python3.12").mkdir(parents=True)

            rustc = tc_helpers / "bin" / "rustc"
            cargo = tc_helpers / "bin" / "cargo"
            clang19 = tc_helpers / "bin" / "clang-19"
            py_so = tc_helpers / "lib" / "python3_12" / "lib-dynload" / "mod.cpython-312-darwin.so"
            _make_thin_arm64_binary(rustc)
            _make_thin_arm64_binary(tc_helpers / "bin/python-speech")
            _make_thin_arm64_binary(tc_helpers / "bin/python3.12")
            _make_thin_arm64_binary(cargo)
            _make_thin_arm64_binary(clang19)
            _make_thin_arm64_binary(py_so)

            # Symlinks in split layout + bin/clang -> clang-19 symlink
            (tc_helpers / "bin" / "clang").symlink_to("clang-19")
            (tc_helpers / "lib" / "python3.12").symlink_to("../../../Resources/toolchain/lib/python3.12")
            (tc_res / "bin" / "rustc").symlink_to("../../../Helpers/toolchain/bin/rustc")
            (tc_res / "lib" / "python3.12" / "ntpath.py").write_text("# C:/Users/Barney\n", encoding="utf-8")

            parsed_rustc_ent = plistlib.loads(snm.RUSTC_ENTITLEMENTS_PLIST.encode("utf-8"))
            self.assertEqual(parsed_rustc_ent, {"com.apple.security.cs.disable-library-validation": True})

            ent = root / "app.entitlements"
            codex_ent = root / "codex.entitlements"
            rustc_ent = root / "rustc.entitlements"
            ent.write_text("<plist><dict/></plist>\n", encoding="utf-8")
            codex_ent.write_text(snm.CODEX_ENTITLEMENTS_PLIST, encoding="utf-8")
            rustc_ent.write_text(snm.RUSTC_ENTITLEMENTS_PLIST, encoding="utf-8")

            recorded: list[tuple[str, list[str]]] = []

            class FakeRunner:
                def run(self, name, cmd, **kwargs):
                    recorded.append((name, [str(c) for c in cmd]))
                    if name.startswith("smoke-"):
                        return subprocess.CompletedProcess(cmd, 0, stdout=f"{Path(cmd[0]).name} 1.91.1\n", stderr="")
                    return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            res = snm.sign_bundle_inside_out(
                FakeRunner(),
                app,
                "DEVID",
                ent,
                codex_ent,
                rustc_entitlements=rustc_ent,
            )
            signed_paths = [c[-1] for n, c in recorded if n == "sign-machos"]
            self.assertEqual(len(signed_paths), len(set(signed_paths)))
            self.assertNotIn(str(tc_helpers / "bin" / "clang"), signed_paths)
            self.assertNotIn(str(tc_res / "bin" / "rustc"), signed_paths)
            # Deepest-first: python3_12/lib-dynload/*.so signed before bin/rustc
            self.assertLess(signed_paths.index(str(py_so)), signed_paths.index(str(rustc)))

            rustc_cmds = [c for n, c in recorded if n == "sign-machos" and c[-1] == str(rustc)]
            self.assertEqual(len(rustc_cmds), 1)
            self.assertIn("--entitlements", rustc_cmds[0])
            self.assertIn(str(rustc_ent), rustc_cmds[0])
            self.assertIn("Contents/Helpers/toolchain/bin/rustc", res["nested_machos_signed"])

            commands = {Path(c[-1]).name: c for n, c in recorded if n == "sign-machos"}
            self.assertIn(str(rustc_ent), commands["python-speech"])
            self.assertNotIn("--entitlements", commands["python3.12"])
            # Verify smoke_test_helpers runs rustc, cargo, and symlinked clang
            recorded.clear()
            smoke = snm.smoke_test_helpers(FakeRunner(), app)
            smoke_bins = [item["binary"] for item in smoke]
            self.assertEqual(
                sorted(smoke_bins),
                [
                    "Contents/Helpers/node",
                    "Contents/Helpers/toolchain/bin/cargo",
                    "Contents/Helpers/toolchain/bin/clang",
                    "Contents/Helpers/toolchain/bin/rustc",
                ],
            )


class SplitToolchainScannerTests(unittest.TestCase):
    def _build_split_toolchain_app(self, root: Path) -> Path:
        app = _make_minimal_app(root)
        tc_helpers = app / "Contents" / "Helpers" / "toolchain"
        tc_res = app / "Contents" / "Resources" / "toolchain"
        (tc_helpers / "bin").mkdir(parents=True)
        (tc_helpers / "lib" / "python3_12" / "lib-dynload").mkdir(parents=True)
        (tc_res / "bin").mkdir(parents=True)
        (tc_res / "lib" / "python3.12").mkdir(parents=True)
        (tc_res / "lib" / "rustlib" / "aarch64-unknown-linux-musl" / "lib").mkdir(parents=True)

        rustc = tc_helpers / "bin" / "rustc"
        _make_thin_arm64_binary(rustc)
        with rustc.open("ab") as fh:
            fh.write(b"\x00/Users/runner/work/rust/rustc\x00")
        _make_thin_arm64_binary(tc_helpers / "lib" / "python3_12" / "lib-dynload" / "zlib.so")

        (tc_res / "lib" / "rustlib" / "aarch64-unknown-linux-musl" / "lib" / "libstd.rlib").write_bytes(
            b"!<arch>\n/Users/runner/.cargo/registry/src/std.rs\n"
        )
        (tc_res / "lib" / "python3.12" / "ntpath.py").write_text(
            'def _doc():\n    return "/Users/Barney"\n',
            encoding="utf-8",
        )
        # Symlinks across Helpers <-> Resources (including symlinked dir)
        (tc_helpers / "lib" / "python3.12").symlink_to("../../../Resources/toolchain/lib/python3.12")
        (tc_res / "bin" / "rustc").symlink_to("../../../Helpers/toolchain/bin/rustc")
        return app

    def test_toolchain_user_path_allowlist_and_no_double_count_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            app = self._build_split_toolchain_app(root)

            rep = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertTrue(rep["passed"], rep["problems"])
            # Real files: Info.plist, VioletAgent, node, rustc, zlib.so, libstd.rlib, ntpath.py = 7 (symlinks & symlinked dirs ignored)
            self.assertEqual(rep["file_count"], 7)
            self.assertEqual(rep["macho_count"], 4)

            # /Users/Barney in any file other than ntpath.py must fail
            other_py = app / "Contents" / "Resources" / "toolchain" / "lib" / "python3.12" / "other.py"
            other_py.write_text('x = "/Users/Barney/leak"\n', encoding="utf-8")
            rep_barney = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
            )
            self.assertFalse(rep_barney["passed"])
            self.assertTrue(any("/Users/Barney" in p and "other.py" in p for p in rep_barney["problems"]))
            other_py.unlink()

            # Developer /Users/<name> leak in either Helpers or Resources fails even with allow_guest_image_paths
            leak = app / "Contents" / "Resources" / "toolchain" / "lib" / "leak.txt"
            leak.write_text("/Users/bigdaddy/local/path\n", encoding="utf-8")
            rep_dev = smb.scan_bundle(
                app,
                expected_bundle_id="com.immortal.violet.agent",
                expected_arch="arm64",
                team_id="3UGCLFLDJ6",
                verify_signed=False,
                allow_resource_macho=False,
                extra_forbidden_terms=[],
                allow_guest_image_paths=True,
            )
            self.assertFalse(rep_dev["passed"])
            self.assertTrue(any("/Users/bigdaddy" in p for p in rep_dev["problems"]))

    def test_verify_signed_checks_rustc_disable_library_validation_and_no_get_task_allow(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            app = self._build_split_toolchain_app(Path(td))
            app_res = app.resolve()
            rustc_res = (app / "Contents" / "Helpers" / "toolchain" / "bin" / "rustc").resolve()
            ok_sub = subprocess.CompletedProcess([], 0, stdout="", stderr="")
            base_cs = {
                "identifier": "com.immortal.violet.agent",
                "format": "Mach-O thin (arm64)",
                "flags": "CodeDirectory flags=0x10000(runtime)",
                "runtime": True,
                "adhoc": False,
                "authorities": ["Developer ID Application: Test (3UGCLFLDJ6)"],
                "team_id": "3UGCLFLDJ6",
                "timestamp": "Dec 10, 2026",
            }

            def _run_with_rustc_ents(rustc_ents: dict) -> dict:
                def fake_inspect(path: Path):
                    pres = path.resolve()
                    if pres == app_res:
                        ents = {"com.apple.security.device.audio-input": True, "com.apple.security.device.camera": True}
                    elif pres == rustc_res:
                        ents = rustc_ents
                    elif pres.name == "node":
                        ents = {"com.apple.security.cs.allow-jit": True, "com.apple.security.cs.allow-unsigned-executable-memory": True}
                    else:
                        ents = {}
                    return True, "", base_cs, ents

                with mock.patch.object(smb, "inspect_codesign_and_entitlements", side_effect=fake_inspect), \
                     mock.patch.object(smb, "run_cmd", return_value=ok_sub):
                    return smb.scan_bundle(
                        app,
                        expected_bundle_id="com.immortal.violet.agent",
                        expected_arch="arm64",
                        team_id="3UGCLFLDJ6",
                        verify_signed=True,
                        allow_resource_macho=False,
                        extra_forbidden_terms=[],
                    )

            rep_missing = _run_with_rustc_ents({})
            self.assertFalse(rep_missing["passed"])
            self.assertIn("com.apple.security.cs.disable-library-validation", "\n".join(rep_missing["problems"]))

            rep_gta = _run_with_rustc_ents({
                "com.apple.security.cs.disable-library-validation": True,
                "com.apple.security.get-task-allow": True,
            })
            self.assertFalse(rep_gta["passed"])
            self.assertIn("get-task-allow", "\n".join(rep_gta["problems"]))

            rep_ok = _run_with_rustc_ents({"com.apple.security.cs.disable-library-validation": True})
            self.assertTrue(rep_ok["passed"], rep_ok["problems"])


class BundleRuntimeTests(unittest.TestCase):
    def _make_fake_repo(self, root: Path, *, include_violet_toolchain: bool = False) -> None:
        for script_name in br.COMPANION_SCRIPTS:
            p = root / "companion" / "mac" / "scripts" / script_name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(f"# {script_name}\n", encoding="utf-8")
        for rel, _skip in br.REQUIRED_TREES:
            p = root / rel / "src.txt"
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(f"asset {rel}\n", encoding="utf-8")
        for rel in br.REQUIRED_FILES:
            p = root / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(f"# {rel}\n", encoding="utf-8")
        if include_violet_toolchain:
            p = root / "tools" / "violet_toolchain.py"
            p.write_text("# optional toolchain resolver\n", encoding="utf-8")
        # Forbidden artifacts that must be filtered out
        (root / "apps" / "open" / "ladybird" / "build").mkdir(parents=True, exist_ok=True)
        (root / "apps" / "open" / "ladybird" / "build" / "huge.o").write_bytes(b"obj")
        (root / "apps" / "open" / "home" / "target").mkdir(parents=True, exist_ok=True)
        (root / "apps" / "open" / "home" / "target" / "bin").write_bytes(b"elf")
        (root / "apps" / "lib" / "violet" / "tests").mkdir(parents=True, exist_ok=True)
        (root / "apps" / "lib" / "violet" / "tests" / "unit.rs").write_text("test\n", encoding="utf-8")
        (root / "tools" / "agent-example" / "node_modules").mkdir(parents=True, exist_ok=True)
        (root / "tools" / "agent-example" / "node_modules" / "x.js").write_text("x\n", encoding="utf-8")
        (root / "tools" / "agent-example" / "__pycache__").mkdir(parents=True, exist_ok=True)
        (root / "tools" / "agent-example" / "__pycache__" / "a.pyc").write_bytes(b"pyc")
        (root / "tools" / "agent-example" / "test_app.py").write_text("assert True\n", encoding="utf-8")
        (root / "tools" / "agent-example" / "app_test.py").write_text("assert True\n", encoding="utf-8")
        (root / "tools" / "agent-example" / "secret.pem").write_text("pem\n", encoding="utf-8")
        (root / "tools" / "agent-example" / "secret.key").write_text("key\n", encoding="utf-8")
        (root / "tools" / "agent-example" / "cache.pyc").write_bytes(b"pyc")
        (root / "tools" / "agent-example" / "cache.pyo").write_bytes(b"pyo")

    def test_bundle_runtime_copies_new_assets_skips_forbidden_and_rejects_user_leaks(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            repo = tmp / "repo"
            res = tmp / "Resources"
            self._make_fake_repo(repo, include_violet_toolchain=False)

            rep = br.bundle_runtime(repo, res)
            self.assertTrue(rep["passed"])
            rt = res / "violet-runtime"
            self.assertFalse((rt / "tools" / "violet_toolchain.py").exists())
            self.assertTrue((rt / "apps" / "Cargo.toml").is_file())
            self.assertTrue((rt / "apps" / "Cargo.lock").is_file())
            self.assertTrue((rt / "apps" / "lib" / "violet" / "src.txt").is_file())
            self.assertTrue((rt / "apps" / "lib" / "atlas" / "src.txt").is_file())
            self.assertTrue((rt / "apps" / "open" / "src.txt").is_file())
            self.assertTrue((rt / "apps" / "shield-demo" / "src.txt").is_file())
            self.assertTrue((rt / "targets" / "qemu" / "open-test-apps" / "sounds" / "src.txt").is_file())
            self.assertTrue((rt / "tools" / "agent-example" / "src.txt").is_file())
            self.assertTrue((rt / "tools" / "build_python.py").is_file())
            self.assertTrue((rt / "tools" / "build_python_package.py").is_file())
            self.assertTrue((rt / "image" / "packages" / "violet_arch.py").is_file())
            self.assertTrue((rt / "targets" / "board" / "board.py").is_file())

            # Filtered paths must not exist
            for forbidden in (
                rt / "apps" / "open" / "ladybird" / "build",
                rt / "apps" / "open" / "home" / "target",
                rt / "apps" / "lib" / "violet" / "tests",
                rt / "tools" / "agent-example" / "node_modules",
                rt / "tools" / "agent-example" / "__pycache__",
                rt / "tools" / "agent-example" / "test_app.py",
                rt / "tools" / "agent-example" / "app_test.py",
                rt / "tools" / "agent-example" / "secret.pem",
                rt / "tools" / "agent-example" / "secret.key",
                rt / "tools" / "agent-example" / "cache.pyc",
                rt / "tools" / "agent-example" / "cache.pyo",
            ):
                self.assertFalse(forbidden.exists(), f"Should have skipped {forbidden}")

            # Optional tools/violet_toolchain.py is copied when present
            self._make_fake_repo(repo, include_violet_toolchain=True)
            br.bundle_runtime(repo, res)
            self.assertTrue((rt / "tools" / "violet_toolchain.py").is_file())

            # Leaked /Users/<name> fails audit
            (repo / "apps" / "open" / "leak.rs").write_text('const P: &str = "/Users/alice/dev";\n', encoding="utf-8")
            with self.assertRaises(SystemExit) as ctx:
                br.bundle_runtime(repo, res)
            self.assertIn("/Users/alice", str(ctx.exception))

    def test_bundle_runtime_writes_deterministic_manifest_and_tracks_changes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            repo = tmp / "repo"
            res = tmp / "Resources"
            self._make_fake_repo(repo, include_violet_toolchain=True)
            glide = repo / "apps" / "open" / "home" / "src" / "glide.rs"
            glide.parent.mkdir(parents=True, exist_ok=True)
            glide.write_text("pub fn v1() {}\n", encoding="utf-8")
            obsolete = repo / "apps" / "open" / "home" / "src" / "obsolete.rs"
            obsolete.write_text("pub fn old() {}\n", encoding="utf-8")

            rep1 = br.bundle_runtime(repo, res)
            rt = res / "violet-runtime"
            manifest_path = rt / br.RUNTIME_MANIFEST_NAME
            self.assertTrue(manifest_path.is_file())
            self.assertEqual(manifest_path.stat().st_mode & 0o777, 0o644)
            manifest1 = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(manifest1["schema_version"], 1)
            self.assertEqual(manifest1["runtime_sha256"], rep1["runtime_sha256"])
            self.assertNotIn(br.RUNTIME_MANIFEST_NAME, manifest1["files"])
            self.assertIn("apps/open/home/src/glide.rs", manifest1["files"])
            self.assertIn("apps/open/home/src/obsolete.rs", manifest1["files"])

            # Every recorded digest matches actual file SHA-256 and recomputes canonical runtime_sha256
            expected_digest = hashlib.sha256()
            for rel in sorted(manifest1["files"]):
                file_path = rt / rel
                self.assertTrue(file_path.is_file(), f"Missing manifest file {rel}")
                actual_sha = mbu.sha256_file(file_path)
                self.assertEqual(manifest1["files"][rel], actual_sha)
                expected_digest.update(f"F:{rel}:{actual_sha}\n".encode("utf-8"))
            self.assertEqual(manifest1["runtime_sha256"], expected_digest.hexdigest())

            # Updating, adding, and deleting files in home/src updates manifest deterministically
            glide.write_text("pub fn top_chrome_rects() {}\n", encoding="utf-8")
            obsolete.unlink()
            (repo / "apps" / "open" / "home" / "src" / "fresh.rs").write_text("pub fn fresh() {}\n", encoding="utf-8")

            rep2 = br.bundle_runtime(repo, res)
            manifest2 = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertNotEqual(manifest2["runtime_sha256"], manifest1["runtime_sha256"])
            self.assertEqual(manifest2["runtime_sha256"], rep2["runtime_sha256"])
            self.assertNotIn("apps/open/home/src/obsolete.rs", manifest2["files"])
            self.assertIn("apps/open/home/src/fresh.rs", manifest2["files"])
            self.assertNotEqual(manifest2["files"]["apps/open/home/src/glide.rs"], manifest1["files"]["apps/open/home/src/glide.rs"])

            # Bundle scanner must permit .violet-runtime-manifest.json
            self.assertNotIn(br.RUNTIME_MANIFEST_NAME, smb.FORBIDDEN_FILENAMES)
            self.assertFalse(br.RUNTIME_MANIFEST_NAME.lower().endswith(smb.FORBIDDEN_SUFFIXES))
            self.assertIsNone(smb.FORBIDDEN_TEST_RE.search(f"Contents/Resources/violet-runtime/{br.RUNTIME_MANIFEST_NAME}"))

    def test_bundle_runtime_against_live_repo_stays_clean_and_small(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            res = Path(td) / "Resources"
            rep = br.bundle_runtime(REPO_ROOT, res)
            self.assertTrue(rep["passed"], rep["problems"])
            self.assertLess(rep["total_bytes"], 40 << 20)
            rt = res / "violet-runtime"
            manifest = json.loads((rt / br.RUNTIME_MANIFEST_NAME).read_text(encoding="utf-8"))
            self.assertEqual(manifest["schema_version"], 1)
            self.assertEqual(manifest["runtime_sha256"], rep["runtime_sha256"])
            self.assertIn("apps/open/home/src/main.rs", manifest["files"])
            self.assertIn("apps/open/home/src/glide.rs", manifest["files"])
            self.assertTrue((rt / "apps" / "Cargo.toml").is_file())
            self.assertTrue((rt / "apps" / "open" / "home" / "src" / "main.rs").is_file())
            self.assertTrue((rt / "apps" / "lib" / "violet" / "Cargo.toml").is_file())
            self.assertTrue((rt / "tools" / "build_python_package.py").is_file())


class AssembleReleaseAppToolchainTests(unittest.TestCase):
    def _run_assemble_with_mocks(
        self,
        tmp: Path,
        *,
        toolchain_cache: Path | None,
        bundle_toolchain_flag: bool,
        fake_tc_mod,
        sign_identity: str = "-",
        skip_codesign: bool = False,
    ) -> tuple[list[list[str]], list[tuple[str, list[str]]]]:
        built_app = _make_minimal_app(tmp / "built")
        out_app = tmp / "out" / "Violet Agent.app"
        repo_root = tmp / "repo"
        repo_root.mkdir()
        build_plist = built_app / "Contents" / "Info.plist"
        info = plistlib.loads(build_plist.read_bytes())
        info["VioletRepoPath"] = str(repo_root)
        build_plist.write_bytes(plistlib.dumps(info))
        sparkle_stage = tmp / "sparkle"
        sparkle_stage.mkdir()
        cli_archives = tmp / "cli"
        cli_archives.mkdir()
        shield_stage = tmp / "shield"
        shield_stage.mkdir()
        ent = tmp / "VioletAgent.entitlements"
        ent.write_text("<plist><dict/></plist>\n", encoding="utf-8")

        recorded_subprocs: list[list[str]] = []
        recorded_snm: list[tuple[str, list[str]]] = []

        def fake_subproc(cmd, **kwargs):
            s_cmd = [str(c) for c in cmd]
            recorded_subprocs.append(s_cmd)
            return subprocess.CompletedProcess(s_cmd, 0, stdout="", stderr="")

        def fake_sign_inside_out(runner, app, identity, app_ent, codex_ent, rustc_entitlements=None):
            recorded_snm.append(("sign_bundle_inside_out", [str(app), str(identity), str(rustc_entitlements)]))
            return {"nested_machos_signed": [], "nested_bundles_signed": []}

        with mock.patch.object(ara, "bundle_toolchain", fake_tc_mod), \
             mock.patch.object(ara.companion_accounts, "bundle"), \
             mock.patch.object(ara.shield_models, "bundle_assets", return_value=0), \
             mock.patch.object(ara.bundle_runtime, "bundle_runtime"), \
             mock.patch.object(ara.sparkle_framework, "cmd_embed", return_value=0), \
             mock.patch.object(ara.sparkle_framework, "validate_app_bundle", return_value=[]), \
             mock.patch.object(ara.mac_whats_new, "prepare"), \
             mock.patch.object(ara.snm, "sign_bundle_inside_out", side_effect=fake_sign_inside_out), \
             mock.patch.object(ara.subprocess, "run", side_effect=fake_subproc):
            ara.assemble_app(
                built_app=built_app,
                out_app=out_app,
                repo_root=repo_root,
                sparkle_stage=sparkle_stage,
                public_ed_key="test-key",
                cli_archives=cli_archives,
                shield_stage=shield_stage,
                emulator_cache=None,
                emulator_image_dir=None,
                bundle_emulator_flag=False,
                toolchain_cache=toolchain_cache,
                bundle_toolchain_flag=bundle_toolchain_flag,
                sign_identity=sign_identity,
                skip_codesign=skip_codesign,
                entitlements=ent,
            )
        assembled_plist = out_app / "Contents" / "Info.plist"
        self.assertNotIn("VioletRepoPath", plistlib.loads(assembled_plist.read_bytes()))
        return recorded_subprocs, recorded_snm

    def test_missing_toolchain_cache_raises_system_exit_and_no_toolchain_skips(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            calls: list[str] = []
            fake_tc = types.SimpleNamespace(
                APP_TOOLCHAIN_REL="Contents/Helpers/toolchain",
                bundle_into_app=lambda app, src: calls.append("bundle") or {},
                verify_toolchain=lambda root: calls.append("verify") or {"passed": True, "problems": [], "warnings": []},
            )
            with self.assertRaises(SystemExit) as ctx:
                self._run_assemble_with_mocks(
                    tmp / "missing",
                    toolchain_cache=tmp / "nonexistent-stage",
                    bundle_toolchain_flag=True,
                    fake_tc_mod=fake_tc,
                )
            self.assertIn("VIOLET_TOOLCHAIN_CACHE", str(ctx.exception))
            self.assertEqual(calls, [])

            # --no-toolchain skips both bundling and verification
            self._run_assemble_with_mocks(
                tmp / "disabled",
                toolchain_cache=None,
                bundle_toolchain_flag=False,
                fake_tc_mod=fake_tc,
            )
            self.assertEqual(calls, [])

    def test_assemble_bundles_signs_rustc_adhoc_deepest_first_and_verifies_toolchain(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            tc_cache = tmp / "staged-toolchain"
            tc_cache.mkdir()
            (tc_cache / "manifest.json").write_text('{"schema_version": 1}\n', encoding="utf-8")

            events: list[tuple[str, str]] = []
            rustc_ent_seen: list[dict] = []
            sample_macho = tmp / "sample_macho"
            _make_thin_arm64_binary(sample_macho)

            def fake_bundle_into_app(app: Path, src: Path) -> dict:
                events.append(("bundle", str(src)))
                tc_h = app / "Contents" / "Helpers" / "toolchain"
                tc_r = app / "Contents" / "Resources" / "toolchain"
                (tc_h / "bin").mkdir(parents=True)
                (tc_h / "lib" / "python3_12" / "lib-dynload").mkdir(parents=True)
                (tc_r / "bin").mkdir(parents=True)
                shutil.copyfile(sample_macho, tc_h / "bin" / "rustc")
                (tc_h / "bin" / "rustc").chmod(0o755)
                shutil.copyfile(sample_macho, tc_h / "lib" / "python3_12" / "lib-dynload" / "mod.so")
                (tc_h / "lib" / "python3_12" / "lib-dynload" / "mod.so").chmod(0o755)
                (tc_r / "bin" / "rustc").symlink_to("../../../Helpers/toolchain/bin/rustc")
                return {"machos": 2}

            def fake_verify_toolchain(root: Path, *, compile_smoke: bool = False) -> dict:
                events.append(("verify", str(root)))
                return {"passed": True, "problems": [], "warnings": []}

            fake_tc = types.SimpleNamespace(
                APP_TOOLCHAIN_REL="Contents/Helpers/toolchain",
                bundle_into_app=fake_bundle_into_app,
                verify_toolchain=fake_verify_toolchain,
            )

            built_app = _make_minimal_app(tmp / "built")
            out_app = tmp / "out" / "Violet Agent.app"
            repo_root = tmp / "repo"
            repo_root.mkdir()
            for d in ("sparkle", "cli", "shield"):
                (tmp / d).mkdir()
            ent = tmp / "VioletAgent.entitlements"
            ent.write_text("<plist><dict/></plist>\n", encoding="utf-8")

            signed_order: list[str] = []

            def fake_subproc(cmd, **kwargs):
                s_cmd = [str(c) for c in cmd]
                if s_cmd[:4] == ["codesign", "--force", "--sign", "-"]:
                    target = s_cmd[-1]
                    signed_order.append(target)
                    if "--entitlements" in s_cmd and target.endswith("Contents/Helpers/toolchain/bin/rustc"):
                        ep = Path(s_cmd[s_cmd.index("--entitlements") + 1])
                        rustc_ent_seen.append(plistlib.loads(ep.read_bytes()))
                return subprocess.CompletedProcess(s_cmd, 0, stdout="", stderr="")

            with mock.patch.object(ara, "bundle_toolchain", fake_tc), \
                 mock.patch.object(ara.companion_accounts, "bundle"), \
                 mock.patch.object(ara.shield_models, "bundle_assets", return_value=0), \
                 mock.patch.object(ara.bundle_runtime, "bundle_runtime"), \
                 mock.patch.object(ara.sparkle_framework, "cmd_embed", return_value=0), \
                 mock.patch.object(ara.sparkle_framework, "validate_app_bundle", return_value=[]), \
             mock.patch.object(ara.mac_whats_new, "prepare"), \
                 mock.patch.object(ara.subprocess, "run", side_effect=fake_subproc):
                ara.assemble_app(
                    built_app=built_app,
                    out_app=out_app,
                    repo_root=repo_root,
                    sparkle_stage=tmp / "sparkle",
                    public_ed_key="test-key",
                    cli_archives=tmp / "cli",
                    shield_stage=tmp / "shield",
                    emulator_cache=None,
                    emulator_image_dir=None,
                    bundle_emulator_flag=False,
                    toolchain_cache=tc_cache,
                    bundle_toolchain_flag=True,
                    sign_identity="-",
                    skip_codesign=False,
                    entitlements=ent,
                )

            self.assertEqual([e[0] for e in events], ["bundle", "verify"])
            self.assertEqual(events[1][1], str(out_app.resolve() / "Contents" / "Helpers" / "toolchain"))
            self.assertEqual(rustc_ent_seen, [{"com.apple.security.cs.disable-library-validation": True}])
            deep_so = str((out_app / "Contents" / "Helpers" / "toolchain" / "lib" / "python3_12" / "lib-dynload" / "mod.so").resolve())
            rustc_bin = str((out_app / "Contents" / "Helpers" / "toolchain" / "bin" / "rustc").resolve())
            self.assertLess(signed_order.index(deep_so), signed_order.index(rustc_bin))
            # Symlinked rustc in Resources must not be signed
            self.assertNotIn(str((out_app / "Contents" / "Resources" / "toolchain" / "bin" / "rustc")), signed_order)

            # Failing verify_toolchain fails assemble_app
            fake_tc_bad = types.SimpleNamespace(
                APP_TOOLCHAIN_REL="Contents/Helpers/toolchain",
                bundle_into_app=fake_bundle_into_app,
                verify_toolchain=lambda root: {"passed": False, "problems": ["missing lld"], "warnings": []},
            )
            with self.assertRaises(SystemExit) as ctx_bad:
                self._run_assemble_with_mocks(
                    tmp / "badverify",
                    toolchain_cache=tc_cache,
                    bundle_toolchain_flag=True,
                    fake_tc_mod=fake_tc_bad,
                    skip_codesign=True,
                )
            self.assertIn("missing lld", str(ctx_bad.exception))


class BuildShellScriptsTests(unittest.TestCase):
    def test_preview_and_release_shell_scripts_syntax_and_toolchain_wiring(self) -> None:
        for script_name in ("build_dev_preview_app.sh", "build_release_app.sh"):
            script = SCRIPTS_DIR / script_name
            r = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f"bash -n failed for {script_name}: {r.stderr}")
            text = script.read_text(encoding="utf-8")
            self.assertIn("VIOLET_BUNDLE_TOOLCHAIN", text)
            self.assertIn("VIOLET_TOOLCHAIN_CACHE", text)
            self.assertIn("build/toolchain/staged", text)
            self.assertIn("--toolchain-cache", text)
            self.assertIn("--no-toolchain", text)
        preview_text = (SCRIPTS_DIR / "build_dev_preview_app.sh").read_text(encoding="utf-8")
        self.assertIn("Toolchain total:", preview_text)
        self.assertIn("Contents/Helpers/toolchain", preview_text)
        self.assertIn("Contents/Resources/toolchain", preview_text)


if __name__ == "__main__":
    unittest.main()
