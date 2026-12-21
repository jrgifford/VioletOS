"""Standalone AArch64 QEMU session for the local violet_emu control CLI."""
from __future__ import annotations

import base64
from http.server import BaseHTTPRequestHandler
import json
import os
from pathlib import Path
import signal
import sys
from socketserver import UnixStreamServer
import struct
import subprocess
import tempfile
import time
from urllib.parse import parse_qs, urlsplit
import zlib

import run

WIDTH, HEIGHT = 720, 1600
RAM_BASE = 0x4000_0000
FRAME = 0x7945_0000 - RAM_BASE  # tools/emulator/viewer.c
FRAME_BYTES = WIDTH * HEIGHT * 4
DIRTY = FRAME + FRAME_BYTES
TELEM = 0x4912_8000 - RAM_BASE  # VSHM v1 G2H header, runtime/open/shm_ring.rs
OLOG = 0x4922_0000 - RAM_BASE  # runtime/open/mod.rs
LOG_LIMIT = 256 * 1024
ROUTES = {
    ("GET", "/v1/status"), ("GET", "/v1/capabilities"), ("GET", "/v1/screenshot"),
    ("GET", "/v1/logs"), ("POST", "/v1/input/tap"), ("POST", "/v1/stop"),
}


class RequestError(Exception):
    def __init__(self, status, message):
        super().__init__(message)
        self.status = status


def word(data, offset=0):
    return struct.unpack_from("<I", data, offset)[0]


def telemetry(read):
    for _ in range(4):
        seq = word(read(TELEM + 0x80, 4))
        if not seq or seq & 1:
            continue
        header = read(TELEM, 0xe0)
        if word(read(TELEM + 0x80, 4)) != seq:
            continue
        if header[:4] != b"VSHM" or word(header, 4) != 1:
            break
        flags = word(header, 0x84)

        def string(offset):
            return header[offset:offset + 32].split(b"\0", 1)[0].decode(errors="replace")

        return {"fgApp": string(0xa0), "mode": string(0xc0), "homeReady": bool(flags & 256),
                "locked": bool(flags & 1), "covers": bool(flags & 8), "asleep": bool(flags & 16)}
    return {}


def frame_sequence(read):
    header = read(DIRTY, 16)  # magic, first row, end row, sequence
    return word(header, 12) if header[:4] == b"DIRT" else None


def png_from_bgra(frame, width, height):
    """Encode the scanout as opaque RGB; the framebuffer's alpha is unused."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    stride = width * 4
    rows = bytearray(height * (1 + width * 3))
    for y in range(height):
        row = frame[y * stride:(y + 1) * stride]
        dest = y * (1 + width * 3) + 1  # filter type 0
        for i in range(3):
            rows[dest + i:dest + width * 3:3] = row[2 - i::4]
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, level=3)) + chunk(b"IEND", b""))


def touch_report(x, y):
    # Same six-byte touch-controller report as viewer.c and the QEMU tests.
    return bytes([9, x >> 4, y >> 4, ((x & 15) << 4) | (y & 15), 1, 1])


def runtime_log(read):
    data = read(OLOG, 4096)
    if data[:4] != b"OLOG":
        return b""
    head = word(data, 4)
    ring = data[8:]
    if head <= len(ring):
        return ring[:head]
    at = head % len(ring)
    return ring[at:] + ring[:at]


def file_tail(path):
    with path.open("rb") as stream:
        length = stream.seek(0, os.SEEK_END)
        stream.seek(max(0, length - LOG_LIMIT))
        return stream.read(LOG_LIMIT)


class Session:
    def __init__(self, path, ram, guest):
        self.path, self.ram, self.guest = path, ram, guest
        self.stopping = False

    def read(self, offset, size):
        return os.pread(self.ram, size, offset)

    def status(self):
        frame = frame_sequence(self.read)
        shm = telemetry(self.read)
        return {"ok": True, "backend": "headless", "state": "starting" if frame is None else "running",
                "running": self.guest.poll() is None, "accel": "tcg", "guestPid": self.guest.pid,
                "width": WIDTH, "height": HEIGHT, "frameSeq": frame, "shm": shm}

    def screenshot(self):
        for _ in range(4):
            seq = frame_sequence(self.read)
            if seq is None:
                raise RequestError(409, "guest has not drawn its first frame; wait for Home")
            frame = self.read(FRAME, FRAME_BYTES)
            if seq == frame_sequence(self.read):
                return png_from_bgra(frame, WIDTH, HEIGHT)
        raise RequestError(409, "frame changed during capture; retry screenshot")

    def tap(self, body):
        x, y, hold = body.get("x"), body.get("y"), body.get("holdMs", 0)
        if (type(x) is not int or type(y) is not int or not (0 <= x < WIDTH and 0 <= y < HEIGHT)
                or type(hold) is not int or not 0 <= hold <= 1000):
            raise RequestError(400, "expected integer guest coordinates (720×1600) and holdMs in 0..1000")
        if frame_sequence(self.read) is None or telemetry(self.read).get("asleep"):
            raise RequestError(409, "guest display is not ready for input")
        try:
            fd = self.guest.stdin.fileno()
            report, release = touch_report(x, y), bytes(6)
            if hold:
                os.write(fd, report)
                time.sleep(hold / 1000)
                os.write(fd, release)
            else:
                # Deliver both reports together, even if QEMU is briefly starved.
                os.write(fd, report + release)
        except (BlockingIOError, BrokenPipeError) as exc:
            raise RequestError(503, "guest input pipe is unavailable") from exc
        return {"ok": True}

    def logs(self, source, tail):
        path = self.path / f"{source}.log" if source in ("serial", "qemu") else None
        if path is not None:
            data = file_tail(path)
        elif source == "runtime":
            data = runtime_log(self.read)
        else:
            raise RequestError(400, "headless log sources are serial, qemu and runtime")
        lines = data.decode(errors="replace").splitlines()[-tail:]
        return {"ok": True, "source": source, "tail": tail, "lineCount": len(lines),
                "lines": lines, "text": "\n".join(lines)}


class ControlHandler(BaseHTTPRequestHandler):
    # HTTP over a mode-0700 directory, accessible to the same OS user only.
    # One request at a time serializes touch input; idle clients time out.
    def setup(self):
        self.request.settimeout(2)
        super().setup()

    def log_message(self, *_):
        pass

    def respond(self, status, body):
        kind = "image/png" if isinstance(body, bytes) else "application/json"
        if kind == "application/json":
            body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.handle_control()

    def do_POST(self):
        self.handle_control()

    def handle_control(self):
        try:
            # Consume even an unused POST body (e.g. stop). HTTPConnection can
            # send headers and body separately; closing early breaks that send.
            body = {}
            if self.command == "POST":
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 <= length <= 1024:
                    raise RequestError(400, "expected a JSON input body of up to 1024 bytes")
                if length:
                    body = json.loads(self.rfile.read(length))
                    if not isinstance(body, dict):
                        raise RequestError(400, "expected a JSON object")
            self.respond(200, self.dispatch(body))
        except RequestError as exc:
            self.respond(exc.status, {"ok": False, "error": str(exc)})
        except ValueError:
            self.respond(400, {"ok": False, "error": "invalid request"})

    def dispatch(self, body):
        session = self.server.session
        url = urlsplit(self.path)
        route = (self.command, url.path)
        if route not in ROUTES:
            raise RequestError(404, "not supported by the standalone emulator; see ctl capabilities")
        query = parse_qs(url.query, keep_blank_values=True, max_num_fields=8)
        if url.path == "/v1/capabilities":
            return {"ok": True, "backend": "headless", "apiVersion": 1,
                    "routes": [f"{method} {path}" for method, path in sorted(ROUTES)]}
        if url.path == "/v1/status":
            return session.status()
        if url.path == "/v1/logs":
            tail = int(query.get("tail", ["200"])[0])
            if not 1 <= tail <= 2000:
                raise RequestError(400, "tail must be in 1..2000")
            return session.logs(query.get("source", ["serial"])[0], tail)
        if url.path == "/v1/screenshot":
            fmt = query.get("format", ["png"])[0]
            if query.get("source", ["ram"])[0] != "ram" or fmt not in ("png", "json"):
                raise RequestError(400, "headless screenshots support source=ram and format=png or json")
            png = session.screenshot()
            if fmt == "png":
                return png
            return {"ok": True, "format": "png", "source": "ram", "width": WIDTH, "height": HEIGHT,
                    "imageBase64": base64.b64encode(png).decode("ascii")}
        if url.path == "/v1/input/tap":
            return session.tap(body)
        session.stopping = True
        return {"ok": True, "state": "stopping"}


class ControlServer(UnixStreamServer):
    timeout = 0.1

    def handle_error(self, request, client_address):
        # A client may disconnect during e.g. a screenshot. It must not end the session.
        if not isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionResetError, TimeoutError)):
            super().handle_error(request, client_address)


def serve(image):
    image = image.resolve()
    if not all((image / name).is_file() for name in ("qemu64.json", "qemu64.bin", "initfs.cpio")):
        raise SystemExit(f"{image}: missing AArch64 image files; run make qemu-image")
    with tempfile.TemporaryDirectory(prefix="violet-") as tmp:
        path = Path(tmp).resolve()
        socket_path = path / "control.sock"
        ram, disk = path / "guest.ram", path / "guest.disk"
        with ram.open("w+b") as memory, disk.open("wb") as drive, \
                (path / "serial.log").open("wb") as serial, (path / "qemu.log").open("wb") as qemu, \
                ControlServer(str(socket_path), ControlHandler) as server:
            memory.truncate(run.RAM_SIZE)
            drive.truncate(16 * 1024**2)
            cmd = run.machine(image=image, arch="aarch64", accel="tcg", disk=disk, isolated=True) + [
                "-object", f"memory-backend-file,id=ram,size=1G,mem-path={str(ram).replace(',', ',,')},share=on",
                "-machine", "memory-backend=ram", "-serial", "stdio",
            ]
            interrupted = False

            def stop_on_signal(*_):
                nonlocal interrupted
                interrupted = True

            old_handlers = {sig: signal.signal(sig, stop_on_signal) for sig in (signal.SIGTERM, signal.SIGINT)}
            try:
                guest = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=serial, stderr=qemu, start_new_session=True)
                try:
                    session = server.session = Session(path, memory.fileno(), guest)
                    os.set_blocking(guest.stdin.fileno(), False)
                    print(json.dumps({"ok": True, "socketPath": str(socket_path), "guestPid": guest.pid}), flush=True)
                    while not (interrupted or session.stopping) and guest.poll() is None:
                        server.handle_request()
                    if not (interrupted or session.stopping):
                        qemu_log = session.logs("qemu", 20)["text"]
                        serial_log = session.logs("serial", 20)["text"]
                        raise SystemExit(f"QEMU exited unexpectedly ({guest.returncode})\n{qemu_log}\n{serial_log}")
                finally:
                    guest.stdin.close()
                    run.finish(guest)
            finally:
                for sig, handler in old_handlers.items():
                    signal.signal(sig, handler)
    return 0
