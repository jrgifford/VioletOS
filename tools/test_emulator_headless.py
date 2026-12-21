#!/usr/bin/env python3
"""Exercise the headless control socket against guest wire fixtures, without QEMU."""
import http.client
import json
import os
from pathlib import Path
import socket
import struct
from types import SimpleNamespace
import tempfile
import threading
import unittest
from unittest.mock import patch
import zlib

import emulator_headless as headless
import violet_emu


def json_request(sock, method, path, body=None):
    status, _, raw = violet_emu._ctl_request(sock, method, path, body, timeout=2)
    return status, json.loads(raw)


class HeadlessTests(unittest.TestCase):
    def test_control_socket_with_guest_fixture(self):
        # Addresses and values from the guest wire layout, not headless constants.
        frame = 0x39450000
        dirty = frame + 4_608_000
        guest_header = 0x09128000
        olog = 0x09220000
        with tempfile.TemporaryDirectory(prefix="v-", dir="/tmp") as tmp, \
                tempfile.TemporaryFile() as ram, tempfile.TemporaryFile() as input_pipe:
            path = Path(tmp)
            sock = path / "control.sock"
            ram.truncate(1024**3)
            def write(at, data):
                os.pwrite(ram.fileno(), data, at)

            # Two literal pixels (red, blue in BGRA byte order); remaining pixels are black.
            write(frame, bytes.fromhex("0000ff00 ff0000ff"))
            # OLOG wrapped three bytes into the ring: logical last line is "settings: ready".
            ring = b"dy\n" + b"x" * 4071 + b"\nsettings: rea"
            self.assertEqual(len(ring), 4088)
            write(olog, b"OLOG" + struct.pack("<I", 4091) + ring)
            guest = SimpleNamespace(pid=123, poll=lambda: None, stdin=input_pipe)
            with headless.ControlServer(str(sock), headless.ControlHandler) as server:
                server.session = headless.Session(path, ram.fileno(), guest)
                thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01})
                thread.start()
                try:
                    self.assertEqual(json_request(sock, "GET", "/v1/status")[1]["state"], "starting")
                    self.assertEqual(json_request(sock, "GET", "/v1/screenshot")[0], 409)
                    self.assertEqual(json_request(sock, "POST", "/v1/input/tap", {"x": 190, "y": 246})[0], 409)
                    self.assertEqual(input_pipe.tell(), 0)
                    # Dirty rectangle starts at row 11, but the frame sequence is 67.
                    write(dirty, struct.pack("<4sIII", b"DIRT", 11, 900, 67))
                    write(guest_header, b"VSHM\x01\0\0\0")
                    write(guest_header + 0x80, struct.pack("<II", 3, 256))  # writer in progress
                    write(guest_header + 0xa0, b"home\0")
                    write(guest_header + 0xc0, b"home\0")
                    _, status = json_request(sock, "GET", "/v1/status")
                    self.assertEqual(status["shm"], {})
                    write(guest_header + 0x80, struct.pack("<I", 4))
                    status = violet_emu.wait_for_app(sock, None, "home", 1)
                    self.assertEqual(status["frameSeq"], 67)
                    self.assertTrue(status["shm"]["homeReady"])
                    self.assertEqual(json_request(sock, "POST", "/v1/input/tap", {"x": 720, "y": 246})[0], 400)
                    self.assertEqual(json_request(sock, "POST", "/v1/input/tap", {"x": 190, "y": 246}),
                                     (200, {"ok": True}))
                    self.assertEqual(os.pread(input_pipe.fileno(), 20, 0), bytes.fromhex("09 0b 0f e6 01 01 00 00 00 00 00 00"))
                    code, headers, png = violet_emu._ctl_request(sock, "GET", "/v1/screenshot", timeout=2)
                    self.assertEqual((code, headers["content-type"]), (200, "image/png"))
                    self.assertEqual(png[:16], b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR")
                    self.assertEqual(struct.unpack_from(">II", png, 16), (720, 1600))
                    self.assertEqual(png[37:41], b"IDAT")
                    image = zlib.decompress(png[41:41 + struct.unpack_from(">I", png, 33)[0]])
                    self.assertEqual(image[:7], bytes.fromhex("00 ff0000 0000ff"))
                    self.assertEqual(len(image), 1600 * 2161)
                    _, log = json_request(sock, "GET", "/v1/logs?source=runtime&tail=1")
                    self.assertEqual(log["lines"], ["settings: ready"])
                    self.assertEqual(json_request(sock, "POST", "/v1/reboot", {})[0], 404)
                    # A client can send the POST headers before sending the body.
                    with socket.socket(socket.AF_UNIX) as conn:
                        conn.settimeout(0.15)
                        conn.connect(str(sock))
                        conn.sendall(b"POST /v1/stop HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n")
                        with self.assertRaises(TimeoutError):
                            conn.recv(1)
                        conn.settimeout(2)
                        conn.sendall(b"{}")
                        with http.client.HTTPResponse(conn) as response:
                            response.begin()
                            self.assertEqual(json.load(response)["state"], "stopping")
                    self.assertTrue(server.session.stopping)
                finally:
                    server.shutdown()
                    thread.join()

    def test_headless_machine_has_no_uplink_or_host_inbox(self):
        with tempfile.TemporaryDirectory() as tmp, \
                patch.object(headless.run, "boot_devices", return_value=(["qemu-system-aarch64"], [])), \
                patch.dict(os.environ, {"VIOLET_INBOX": f"{tmp}/not-an-inbox", "VIOLET_CORES": "12"}):
            path = Path(tmp)
            (path / "qemu64.json").write_text('{"cores": 4}')
            cmd = headless.run.machine(image=path, arch="aarch64", accel="tcg", isolated=True)
            self.assertEqual([cmd[i + 1] for i, arg in enumerate(cmd) if arg == "-netdev"],
                             ["hubport,id=wifi,hubid=0"])
            self.assertEqual(cmd[cmd.index("-smp") + 1], "4")

    def test_wait_for_foreground_ignores_locked_mac_status(self):
        locked = {"running": True, "shm": {"fgApp": "settings", "mode": "lock"}}
        open_app = {"running": True, "shm": {"fgApp": "settings", "mode": "app"}}
        with patch.object(violet_emu, "_ctl_json", side_effect=[locked, open_app]) as status:
            self.assertEqual(violet_emu.wait_for_app(Path("/tmp/unused"), None, "settings", 1), open_app)
            self.assertEqual(status.call_count, 2)


if __name__ == "__main__":
    unittest.main()
