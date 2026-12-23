#!/usr/bin/env python3
"""Host unit tests for companion/mac/scripts/bundle_emulator.py and qemu_emulator.lock.json."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))

import bundle_emulator as be
import mac_build_utils as mbu


class BundleEmulatorTests(unittest.TestCase):
    def test_macho_parser_rejects_non_macho_and_matches_otool(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_class = Path(tmp) / "Fake.class"
            # Java .class magic shares 0xCAFEBABE with FAT Mach-O
            fake_class.write_bytes(b"\xca\xfe\xba\xbe\x00\x00\x00\x3d" + b"\x00" * 64)
            self.assertIsNone(mbu.inspect_macho(fake_class))
        sys_bin = Path("/usr/bin/true")
        if sys.platform == "darwin" and sys_bin.is_file():
            import re, subprocess
            got = mbu.inspect_macho(sys_bin)
            self.assertIsNotNone(got)
            # macOS's own lipo and otool: another toolchain's earlier on PATH (an older cctools
            # otool lists every architecture of a universal file, not the host's) is not the reference.
            lipo, otool = (f"/usr/bin/{tool}" if Path(f"/usr/bin/{tool}").is_file() else tool for tool in ("lipo", "otool"))
            archs = subprocess.check_output([lipo, "-archs", str(sys_bin)], text=True).split()
            self.assertEqual(got["archs"], archs)
            otool_l = subprocess.check_output([otool, "-L", str(sys_bin)], text=True).splitlines()[1:]
            libs = [l.strip().split(" (")[0] for l in otool_l if l.strip()]
            self.assertEqual(got["libs"], libs)
    def test_lockfile_structure_and_pins(self) -> None:
        lock = be.load_lockfile()
        self.assertEqual(lock["schema_version"], 1)
        self.assertEqual(lock["host_arch"], "arm64")
        self.assertEqual(lock["min_macos"], "15.0")
        self.assertEqual(lock["qemu_formula"], "qemu")
        bottles = lock["bottles"]
        self.assertIn("qemu", bottles)
        self.assertGreaterEqual(len(bottles), 20)
        for name, info in bottles.items():
            self.assertEqual(len(info["sha256"]), 64, f"invalid sha256 for {name}")
            self.assertTrue(info["url"].startswith("https://ghcr.io/"), f"unexpected url for {name}")
            self.assertIn(info["bottle_tag"], ("arm64_sequoia", "all"))
            self.assertTrue(info["license"], f"missing license for {name}")

    def test_entitlements_plist_has_jit_and_hypervisor(self) -> None:
        import plistlib

        data = plistlib.loads(be.QEMU_ENTITLEMENTS_PATH.read_bytes())
        self.assertTrue(data.get("com.apple.security.cs.allow-jit"))
        self.assertTrue(data.get("com.apple.security.cs.allow-unsigned-executable-memory"))
        self.assertTrue(data.get("com.apple.security.hypervisor"))

    def test_manifest_and_refresh(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "Test.app"
            helpers = app / "Contents" / "Helpers" / "emulator"
            image_dir = app / "Contents" / "Resources" / "Emulator" / "image"
            helpers.mkdir(parents=True)
            image_dir.mkdir(parents=True)

            qemu_bin = helpers / "qemu-system-aarch64"
            qemu_bin.write_bytes(b"fake-qemu-v1")
            (image_dir / "qemu64.json").write_text(
                json.dumps({"board": "qemu64", "image": "qemu64.bin", "cores": 4}),
                encoding="utf-8",
            )
            (image_dir / "qemu64.bin").write_bytes(b"fake-kernel")
            (image_dir / "initfs.cpio").write_bytes(b"fake-initfs")

            manifest = be._compute_manifest(app, qemu_version="11.1.4", image_version="v1-abc")
            manifest_path = app / "Contents" / "Resources" / "Emulator" / "manifest.json"
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")

            self.assertEqual(manifest["schemaVersion"], 1)
            self.assertEqual(manifest["qemuBinary"], "../../Helpers/emulator/qemu-system-aarch64")
            self.assertEqual(manifest["sha256"]["qemuBinary"], be.sha256_file(qemu_bin))

            # Simulate re-signing changing the binary bytes and refreshing manifest
            qemu_bin.write_bytes(b"fake-qemu-v2-signed")
            be.refresh_manifest(app)
            refreshed = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(refreshed["sha256"]["qemuBinary"], be.sha256_file(qemu_bin))


if __name__ == "__main__":
    unittest.main()
