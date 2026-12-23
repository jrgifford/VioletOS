"""Thread-safe stdio client of the Node Codex voice bridge."""
from __future__ import annotations

import concurrent.futures
import itertools
import json
import os
import subprocess
import threading
from pathlib import Path


class NodeMissing(FileNotFoundError):
    """The Node that runs the bridge is not on this Mac."""


class CodexClient:
    def __init__(self, on_event, command=None, provider="codex"):
        bridge_dir = Path(__file__).resolve().parents[1] / "codex-bridge"
        self.cwd = bridge_dir
        self.on_event = on_event
        self.lock = threading.Lock()
        self.ids = itertools.count(1)
        self.pending = {}
        self.closed = False
        # Violet Agent sets VIOLET_NODE_BIN to the Node it bundles.
        node_bin = os.environ.get("VIOLET_NODE_BIN") or os.environ.get("ROSE_NODE_BIN") or "node"
        env = dict(os.environ)
        if provider != "codex":
            env["VIOLET_BRIDGE_PROVIDER"] = provider
        try:
            self.process = subprocess.Popen(
                command or [node_bin, str(bridge_dir / "bridge.mjs")],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                encoding="utf-8",
                errors="strict",
                bufsize=1,
                env=env,
            )
        except FileNotFoundError as exc:
            if command:
                raise
            raise NodeMissing(exc.errno, exc.strerror, node_bin) from exc
        self.reader = threading.Thread(target=self._read, name="codex-events", daemon=True)
        self.reader.start()

    def send(self, message):
        with self.lock:
            if self.closed:
                raise RuntimeError("Codex bridge stopped")
            self.process.stdin.write(json.dumps(message) + "\n")
            self.process.stdin.flush()

    def request(self, op, session, _timeout=100, **params):
        fid = next(self.ids)
        future = concurrent.futures.Future()
        with self.lock:
            self.pending[fid] = future
        try:
            self.send(dict(id=fid, op=op, session=session, **params))
            return future.result(timeout=_timeout)
        finally:
            with self.lock:
                self.pending.pop(fid, None)

    def _read(self):
        try:
            for line in self.process.stdout:
                try:
                    m = json.loads(line)
                except ValueError:
                    continue
                if "id" in m:
                    with self.lock:
                        fut = self.pending.pop(m["id"], None)
                    if fut and not fut.done():
                        if m.get("error"):
                            fut.set_exception(RuntimeError(m["error"]))
                        else:
                            fut.set_result(m.get("result", {}))
                else:
                    self.on_event(m)
        finally:
            with self.lock:
                self.closed = True
                for fut in self.pending.values():
                    if not fut.done():
                        fut.set_exception(RuntimeError("Codex bridge stopped"))
                self.pending.clear()
            self.on_event({"event": "bridge_failure"})

    def close(self):
        with self.lock:
            if not self.closed:
                self.process.stdin.close()
        forced = False
        try:
            code = self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            forced = True
            self.process.kill()
            code = self.process.wait(timeout=5)
        self.reader.join(timeout=5)
        self.process.stdout.close()
        return not forced and code == 0 and not self.reader.is_alive()
