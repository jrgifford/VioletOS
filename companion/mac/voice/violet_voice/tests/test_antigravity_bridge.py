"""Unit tests for the Google Antigravity ACP voice bridge and host integration."""
from __future__ import annotations

import json
import os
import queue
import stat
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

VOICE_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(VOICE_ROOT))

from violet_voice.codex_client import CodexClient
from violet_voice.host import Bridge, VoiceServer, startup_failure


FAKE_AGY = Path(__file__).resolve().parent / "fake_antigravity_acp.py"


class AntigravityBridgeTests(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmpdir.cleanup)
        # Ensure fake executable bit is set
        FAKE_AGY.chmod(FAKE_AGY.stat().st_mode | stat.S_IXUSR)
        self.events = queue.Queue()

    def _spawn(self, extra_env=None):
        env = dict(os.environ)
        env["VIOLET_AGY_BIN"] = str(FAKE_AGY)
        env.pop("FAKE_AGY_SIGNED_OUT", None)
        env.pop("GEMINI_API_KEY", None)
        if extra_env:
            env.update(extra_env)
        patcher = mock.patch.dict(os.environ, env, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)
        client = CodexClient(self.events.put, provider="antigravity")
        self.addCleanup(client.close)
        return client

    def _wait_event(self, kind, timeout=10.0):
        seen = []
        deadline = __import__("time").monotonic() + timeout
        while True:
            rem = deadline - __import__("time").monotonic()
            if rem <= 0:
                self.fail(f"Timed out waiting for event {kind!r}; saw {seen}")
            ev = self.events.get(timeout=rem)
            seen.append(ev)
            if ev.get("event") == kind:
                return ev, seen

    def test_open_submit_stream_and_per_turn_model_switch(self):
        client = self._spawn()
        opened = client.request(
            "open",
            "conversation",
            cwd=self.tmpdir.name,
            model="gemini-4-hydrogen",
            modelPerTurn=True,
            instructions="Speak plainly.",
            tools=[],
        )
        self.assertEqual(opened["threadId"], "fake-agy-session-1")
        self.assertEqual(opened["authMode"], "google")
        self.assertTrue(opened["client"].startswith("antigravity-acp"))
        self.assertIsInstance(opened["account"], list)

        # Missing route under modelPerTurn is refused
        with self.assertRaises(RuntimeError) as ctx:
            client.request("submit", "conversation", text="hello")
        self.assertEqual(str(ctx.exception), "model_required")

        # Unknown model is refused
        with self.assertRaises(RuntimeError) as ctx:
            client.request("submit", "conversation", text="hello", route={"model": "nonexistent", "effort": "low"})
        self.assertEqual(str(ctx.exception), "model_unavailable")

        # Valid model + effort switches and streams response
        res = client.request(
            "submit",
            "conversation",
            text="hi there",
            route={"model": "gemini-4-hydrogen", "effort": "medium"},
        )
        self.assertIn("turn", res)
        done, seen = self._wait_event("done")
        self.assertEqual(done["turn"]["status"], "completed")
        deltas = "".join(e["delta"] for e in seen if e.get("event") == "delta")
        self.assertEqual(deltas, "[gemini-4-hydrogen-medium] echo: hi there")

        # Switch to another model on the next turn
        client.request(
            "submit",
            "conversation",
            text="second",
            route={"model": "gemini-pro-orchestrator-neon", "effort": None},
        )
        done2, seen2 = self._wait_event("done")
        self.assertEqual(done2["turn"]["status"], "completed")
        deltas2 = "".join(e["delta"] for e in seen2 if e.get("event") == "delta")
        self.assertEqual(deltas2, "[gemini-pro-orchestrator-neon] echo: second")

    def test_signed_out_rejected(self):
        client = self._spawn({"FAKE_AGY_SIGNED_OUT": "1"})
        with self.assertRaises(RuntimeError) as ctx:
            client.request("open", "conversation", cwd=self.tmpdir.name, model="gemini-4-hydrogen", instructions="", tools=[])
        self.assertEqual(str(ctx.exception), "antigravity_login_required")

    def test_missing_binary_classified_distinctly(self):
        client = self._spawn({"VIOLET_AGY_BIN": "/nonexistent/path/to/agy"})
        with self.assertRaises(RuntimeError) as ctx:
            client.request("open", "conversation", cwd=self.tmpdir.name, model="gemini-4-hydrogen", instructions="", tools=[])
        self.assertEqual(str(ctx.exception), "antigravity_missing")

    def test_reopen_account_switch_via_dynamic_email_file(self):
        email_file = Path(self.tmpdir.name) / "email.txt"
        email_file.write_text("alice@example.com\n")
        wrapper = Path(self.tmpdir.name) / "dyn_agy.py"
        wrapper.write_text(
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            f"os.environ['FAKE_AGY_EMAIL'] = pathlib.Path({str(email_file)!r}).read_text().strip()\n"
            f"os.execv({str(FAKE_AGY)!r}, [{str(FAKE_AGY)!r}] + sys.argv[1:])\n"
        )
        wrapper.chmod(0o755)
        client = self._spawn({"VIOLET_AGY_BIN": str(wrapper)})
        client.request("open", "conversation", cwd=self.tmpdir.name, model="gemini-4-hydrogen", modelPerTurn=True, instructions="", tools=[])
        client.request("submit", "conversation", text="TRIGGER_EXIT", route={"model": "gemini-4-hydrogen", "effort": "low"})
        self._wait_event("failure")
        email_file.write_text("bob@example.com\n")
        with self.assertRaises(RuntimeError) as ctx:
            client.request("open", "conversation", cwd=self.tmpdir.name, model="gemini-4-hydrogen", modelPerTurn=True, instructions="", tools=[], reopen=True)
        self.assertEqual(str(ctx.exception), "account_changed")

    def test_mcp_rejects_bad_bearer_token(self):
        client = self._spawn()
        tools = [{"name": "find_apps", "description": "Search", "inputSchema": {"type": "object", "properties": {}}}]
        client.request("open", "conversation", cwd=self.tmpdir.name, model="gemini-4-hydrogen", modelPerTurn=True, instructions="", tools=tools)
        client.request("submit", "conversation", text="TRIGGER_UNAUTHORIZED_MCP", route={"model": "gemini-4-hydrogen", "effort": "low"})
        done, seen = self._wait_event("done")
        self.assertEqual(done["turn"]["status"], "completed")
        deltas = "".join(e["delta"] for e in seen if e.get("event") == "delta")
        self.assertEqual(deltas, "MCP_AUTH:401")

    def test_mcp_tool_allowed_and_host_shell_rejected(self):
        client = self._spawn()
        tools = [
            {
                "name": "find_apps",
                "description": "Search GitHub for VioletOS apps.",
                "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]},
            }
        ]
        client.request(
            "open",
            "conversation",
            cwd=self.tmpdir.name,
            model="gemini-4-hydrogen",
            modelPerTurn=True,
            instructions="Use tools.",
            tools=tools,
        )

        # 1. MCP tool call round-trip through violet_voice tool_result
        client.request("submit", "conversation", text="TRIGGER_TOOL", route={"model": "gemini-4-hydrogen", "effort": "low"})
        tool_ev, _ = self._wait_event("tool")
        self.assertEqual(tool_ev["params"]["tool"], "find_apps")
        self.assertEqual(tool_ev["params"]["arguments"], {"query": "chess"})
        client.send({
            "op": "tool_result",
            "session": "conversation",
            "callId": tool_ev["callId"],
            "result": {"success": True, "contentItems": [{"type": "inputText", "text": json.dumps({"apps": ["chess"]})}]},
        })
        done, seen = self._wait_event("done")
        self.assertEqual(done["turn"]["status"], "completed")
        deltas = "".join(e["delta"] for e in seen if e.get("event") == "delta")
        self.assertIn('TOOL:{"apps": ["chess"]}', deltas)

        # 2. Unauthorized host shell permission request must be denied
        client.request("submit", "conversation", text="TRIGGER_SHELL", route={"model": "gemini-4-hydrogen", "effort": "low"})
        done2, seen2 = self._wait_event("done")
        self.assertEqual(done2["turn"]["status"], "completed")
        deltas2 = "".join(e["delta"] for e in seen2 if e.get("event") == "delta")
        self.assertEqual(deltas2, "SHELL_OUTCOME:deny")

    def test_quota_error_classified_as_usage_limit(self):
        client = self._spawn()
        client.request("open", "conversation", cwd=self.tmpdir.name, model="gemini-4-hydrogen", modelPerTurn=True, instructions="", tools=[])
        client.request("submit", "conversation", text="TRIGGER_ERROR_QUOTA", route={"model": "gemini-4-hydrogen", "effort": "low"})
        done, _ = self._wait_event("done")
        self.assertEqual(done["turn"]["status"], "failed")
        self.assertEqual(done["turn"]["error"]["code"], "usage_limit")

    def test_voice_server_accepts_antigravity_assistant_and_chat_model(self):
        stub = types.ModuleType("violet_voice.transport")
        stub.PhoneTransport = type("PhoneTransport", (), {"__init__": lambda self, *a, **kw: None})
        with mock.patch.dict(sys.modules, {"violet_voice.transport": stub}):
            srv = VoiceServer(
                Path(self.tmpdir.name),
                voice="zoey",
                local_only=False,
                nano_port=0,
                phone_control=False,
                bridge=Bridge(),
                assistant="antigravity",
            )
            self.addCleanup(srv.transcripts.close)
            self.assertEqual(srv.assistant, "antigravity")
            self.assertFalse(srv.local_only)
            srv.set_chat_model("gemini-4-neon", "high", seq=1)
            self.assertEqual(srv.chat_route(), {"model": "gemini-4-neon", "effort": "high"})
            msg = startup_failure(RuntimeError("boom"), local_only=False, assistant="antigravity")
            self.assertIn("Google Antigravity", msg)


if __name__ == "__main__":
    unittest.main()
