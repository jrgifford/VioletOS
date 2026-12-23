"""The real Codex voice bridge (Node) against a fake app-server that records every request."""
from __future__ import annotations

import json
import os
import queue
import shutil
import signal
import stat
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1]))
sys.path.insert(0, str(HERE))

from test_chat_model import FakeLife, FakePhone
from test_mac_typed_audio import _FakeBridge, _wait_for

from violet_voice.bus import Bus
from violet_voice.codex_client import CodexClient
from test_mac_typed_audio import _FakeSpeaker, _FakeUtterance
from violet_voice.codex_conductor import TaskAnnouncement
from violet_voice.conductor import VioletConductor
from violet_voice.local_inkling import InklingUnavailable, LocalInklingChat
from violet_voice.transcripts import Transcripts

NODE = os.environ.get("VIOLET_NODE_BIN") or shutil.which("node")
FIVE = ["low", "medium", "high", "xhigh", "max"]


def model(mid, efforts=(*FIVE, "ultra"), tiers=("priority",), **extra):
    return {"id": mid, "model": mid, "displayName": mid, "hidden": False, "isDefault": False,
            "supportedReasoningEfforts": [{"reasoningEffort": e} for e in efforts],
            "defaultReasoningEffort": "medium", "serviceTiers": [{"id": t} for t in tiers],
            "inputModalities": ["text", "image"], **extra}


def account(email="a@example.invalid", workspace="ws-a", kind="chatgpt"):
    return {"account": {"type": kind, "email": email},
            "workspaceRouting": {"chatgptAccountId": workspace} if workspace else None}


TERRA, SOL, ASTRA = model("gpt-6.1-terra"), model("gpt-6.2-sol", isDefault=True), model("gpt-6.2-astra", tiers=())
CONFIG = {"default_permissions": "violet_voice", "permissions": {"violet_voice": {
    "filesystem": {":root": "deny", ":minimal": "read", ":tmpdir": "deny", ":slash_tmp": "deny",
                   "/private/var/tmp": "deny"}, "network": {"enabled": False}}}}


class FakeCodex:
    """A directory with the fake `codex` program, its state and its record of calls."""

    def __init__(self, case):
        tmp = tempfile.TemporaryDirectory()
        case.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.now = {}
        self.set(account=account(), pages=[[TERRA, SOL], [ASTRA]], config=CONFIG, turns=[{}])
        program = self.dir / "codex"
        # the version without starting Python: the bridge waits 3 s for it, which a busy machine can exceed
        program.write_text(f"#!/bin/sh\n[ \"$1\" = --version ] && echo 'codex-cli 0.169.0' && exit\nexec '{sys.executable}' '{HERE / 'fake_codex_voice.py'}' \"$@\"\n")
        program.chmod(program.stat().st_mode | stat.S_IXUSR)
        env = patch.dict(os.environ, {"VIOLET_CODEX_BIN": str(program), "FAKE_CODEX_DIR": str(self.dir),
                                      "VIOLET_NODE_BIN": NODE})
        env.start()
        case.addCleanup(env.stop)
        os.environ.pop("VIOLET_CODEX_WRAPPER", None)

    def set(self, **changes):
        self.now.update(changes)
        fresh = self.dir / "state.new"
        fresh.write_text(json.dumps(self.now))
        fresh.replace(self.dir / "state.json")

    def calls(self, *methods):
        path = self.dir / "calls.jsonl"
        rows = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        return [r["params"] for r in rows if r["method"] in methods]

    def stop(self, thread):
        """Ends the fake process that holds ``thread``, as a crash would."""
        os.kill(int(thread.removeprefix("thread-")), signal.SIGKILL)

    def turns(self):
        return [(p["model"], p["effort"], p["serviceTierForTurn"]) for p in self.calls("turn/start")]


@unittest.skipUnless(NODE, "node is not installed")
class CodexBridgeTests(unittest.TestCase):
    def setUp(self):
        self.codex = FakeCodex(self)
        self.events = queue.Queue()
        self.client = CodexClient(self.events.put)
        self.addCleanup(self.client.close)

    def open(self, per_turn=True, **extra):
        if per_turn:
            extra["modelPerTurn"] = True
        return self.client.request("open", "chat", cwd=str(self.codex.dir), model="gpt-6.1-terra",
                                   instructions="", tools=[{"name": "phone_task", "inputSchema": {}}], **extra)

    def say(self, mid, effort="medium"):
        return self.client.request("submit", "chat", text="hi", route={"model": mid, "effort": effort})

    def until(self, kind):
        seen = []
        while True:
            event = self.events.get(timeout=10)
            seen.append(event)
            if event["event"] == kind:
                return seen

    def refused(self, code, *args, **kwargs):
        before = len(self.codex.calls("turn/start", "turn/steer"))
        with self.assertRaises(RuntimeError) as caught:
            self.say(*args, **kwargs)
        self.assertEqual(str(caught.exception), code)
        self.assertEqual(len(self.codex.calls("turn/start", "turn/steer")), before, "a refused route reached Codex")

    def test_each_turn_carries_its_own_model_level_and_speed_on_one_thread(self):
        opened = self.open()
        self.assertEqual((opened["model"], opened["client"]), ("gpt-6.1-terra", "0.169.0"))
        for route in (("gpt-6.2-sol", "high"), ("gpt-6.2-astra", "low"), ("gpt-6.2-sol", "max"), ("gpt-6.1-terra", "medium")):
            self.say(*route)
            self.until("done")
        self.assertEqual(self.codex.turns(), [("gpt-6.2-sol", "high", "priority"), ("gpt-6.2-astra", "low", "default"),
                                              ("gpt-6.2-sol", "max", "priority"), ("gpt-6.1-terra", "medium", "priority")])
        starts = self.codex.calls("thread/start")
        self.assertEqual(len(starts), 1)
        self.assertNotIn("allowProviderModelFallback", starts[0])
        self.assertEqual({p["threadId"] for p in self.codex.calls("turn/start")}, {opened["threadId"]})
        self.assertEqual(len(self.codex.calls("model/list")), 2, "two pages once; no list per turn")

    def test_a_per_turn_session_never_chooses_a_model_itself(self):
        self.open()
        for route in ({}, {"route": None}, {"route": {"effort": "high"}}, {"route": {"model": ""}}):
            with self.subTest(route=route), self.assertRaisesRegex(RuntimeError, "^model_required$"):
                self.client.request("submit", "chat", text="hi", **route)
        self.assertEqual(self.codex.turns(), [])

    def test_missing_and_hidden_models_are_refused_after_one_new_list(self):
        secret = model("gpt-secret", hidden=True)
        self.codex.set(pages=[[TERRA, secret]], leak_hidden=True)
        self.open()
        for mid in ("gpt-gone", "gpt-secret"):
            before = len(self.codex.calls("model/list"))
            self.refused("model_unavailable", mid)
            self.assertEqual(len(self.codex.calls("model/list")), before + 1)

    def test_a_model_that_appeared_since_opening_is_found_on_a_later_page(self):
        self.codex.set(pages=[[TERRA]])
        self.open()
        self.codex.set(pages=[[TERRA], [SOL], [ASTRA]])
        self.say("gpt-6.2-astra")
        self.assertEqual(self.codex.turns(), [("gpt-6.2-astra", "medium", "default")])

    def test_levels_must_be_offered_by_the_model_and_by_violet(self):
        bare = model("gpt-bare", efforts=(), defaultReasoningEffort="none")
        self.codex.set(pages=[[TERRA, model("gpt-low", efforts=("low", "ultra")), bare]])
        self.open()
        for mid, effort in (("gpt-low", "high"), ("gpt-low", "ultra"), ("gpt-low", None), ("gpt-bare", "low")):
            with self.subTest(model=mid, effort=effort):
                self.refused("effort_unavailable", mid, effort)
        self.say("gpt-low", "low")
        self.until("done")
        self.say("gpt-bare", None)  # states the model's own level, so the last turn's does not carry over
        self.assertEqual(self.codex.turns(), [("gpt-low", "low", "priority"), ("gpt-bare", "none", "priority")])

    def test_a_model_without_image_input_is_refused(self):
        self.codex.set(pages=[[TERRA, model("gpt-text", inputModalities=["text"])]])
        self.open()
        self.refused("model_unsupported", "gpt-text")

    def test_speed_is_fast_where_offered_and_standard_otherwise(self):
        self.codex.set(pages=[[TERRA, model("gpt-fast", tiers=("ultrafast", "fast")), model("gpt-ultra", tiers=("ultrafast",))]])
        self.open()
        self.say("gpt-fast")
        self.until("done")
        self.say("gpt-ultra")
        self.assertEqual([t[2] for t in self.codex.turns()], ["fast", "default"])

    def test_a_running_turn_is_steered_only_on_its_own_route(self):
        self.codex.set(turns=[{"hold": True}])
        self.open()
        self.say("gpt-6.2-sol", "high")
        self.until("started")
        self.refused("turn_in_progress", "gpt-6.2-astra", "high")
        self.refused("turn_in_progress", "gpt-6.2-sol", "low")
        self.say("gpt-6.2-sol", "high")
        self.assertEqual((len(self.codex.calls("turn/start")), len(self.codex.calls("turn/steer"))), (1, 1))

    def test_requested_configured_and_rerouted_are_reported_apart(self):
        self.codex.set(turns=[{"configured": "gpt-6.2-sol", "early": True, "reroute": "gpt-6.1-terra"},
                              {"configured": "gpt-6.2-astra"}, {}])
        self.open()
        self.say("gpt-6.2-sol", "high")
        first = {e["event"]: e for e in self.until("done")}
        self.say("gpt-6.2-astra", "low")
        second = {e["event"]: e for e in self.until("done")}
        self.say("gpt-6.2-sol", "high")
        third = {e["event"]: e for e in self.until("done")}
        pick = lambda e: {k: e.get(k) for k in ("turnId", "model", "effort", "tier", "configured")}
        self.assertEqual(pick(first["route"]), {"turnId": first["route"]["turnId"], "model": "gpt-6.2-sol", "effort": "high",
                                                "tier": "priority", "configured": "gpt-6.2-sol"})
        self.assertEqual((first["rerouted"]["turnId"], first["rerouted"]["from"], first["rerouted"]["to"]),
                         (first["route"]["turnId"], "gpt-6.2-sol", "gpt-6.1-terra"))
        self.assertIsNone(second["route"]["configured"])
        self.assertEqual(second["configured"]["configured"], "gpt-6.2-astra")
        self.assertIsNone(third["route"]["configured"], "an earlier turn's report was reused")
        self.assertNotIn("rerouted", third)

    def test_failed_turns_give_one_code_and_no_provider_detail(self):
        kinds = {"modelNotFound": "model_unavailable", "unauthorized": "chatgpt_login_required",
                 "usageLimitExceeded": "usage_limit", "rateLimitExceeded": "rate_limit",
                 "serverOverloaded": "overloaded", "contextWindowExceeded": "chat_too_long",
                 "badRequest": "turn_failed", "toString": "turn_failed"}
        turns = [{"error": k} for k in kinds] + [{"error": {"httpConnectionFailed": {"httpStatusCode": 500}}}]
        self.codex.set(turns=turns)
        self.open()
        for code in [*kinds.values(), "turn_failed"]:
            self.say("gpt-6.2-sol")
            done = self.until("done")[-1]
            self.assertEqual((done["turn"]["status"], done["turn"]["error"]["code"]), ("failed", code))
            self.assertNotIn("PRIVATE", json.dumps(done))
        self.assertEqual(len(self.codex.turns()), len(turns), "a failed turn was retried")

    def test_a_model_the_provider_rejected_is_looked_up_again(self):
        self.codex.set(turns=[{"error": "modelNotFound"}])
        self.open()
        self.say("gpt-6.2-sol")
        self.until("done")
        self.codex.set(pages=[[TERRA]])
        self.refused("model_unavailable", "gpt-6.2-sol")

    def test_another_account_never_continues_the_thread(self):
        self.codex.set(account=account(workspace=None))
        self.open()
        self.say("gpt-6.2-sol")
        self.until("done")
        self.codex.set(account=account(workspace="ws-a"))  # only now reported: still the same account
        self.say("gpt-6.2-sol")
        self.until("done")
        for other in (account("b@example.invalid"), account(workspace="ws-b"), account("b@example.invalid", None)):
            with self.subTest(other=other):
                self.codex.set(account=other)
                self.refused("account_changed", "gpt-6.2-sol")
        self.codex.set(account={"account": None})
        self.refused("chatgpt_login_required", "gpt-6.2-sol")
        self.codex.set(account=account())
        self.say("gpt-6.2-sol")

    def test_a_stopped_codex_is_refused_at_once_and_replaced_only_for_its_own_account(self):
        first = self.open()["threadId"]
        with self.assertRaisesRegex(RuntimeError, "^codex_request_failed$"):
            self.open(reopen=True)  # it still runs
        self.codex.stop(first)
        self.assertTrue(self.until("failure")[-1]["stopped"])
        started = time.monotonic()
        self.refused("codex_request_failed", "gpt-6.2-sol")
        self.assertLess(time.monotonic() - started, 5, "a message waited for a process that had ended")
        self.codex.set(account=account("b@example.invalid", "ws-b"))
        for _ in range(2):  # a refusal does not forget whose chat it was
            with self.assertRaisesRegex(RuntimeError, "^account_changed$"):
                self.open(reopen=True)
        self.codex.set(account=account())
        self.assertNotEqual(self.open(reopen=True)["threadId"], first)
        self.say("gpt-6.2-sol")
        self.until("done")

    def test_app_work_opens_only_under_the_account_of_the_thread_that_asked(self):
        self.codex.set(account=account(workspace=None))
        asker = self.open()["threadId"]
        app = lambda **extra: self.client.request("open", "app", cwd=str(self.codex.dir), model="gpt-6.1-terra",
                                                  instructions="", tools=[], modelPerTurn=True, **extra)
        self.codex.set(account=account(workspace="ws-a"))  # only now reported: still the same account
        app(sameAccountAs=asker)
        self.client.request("close", "app")
        self.codex.set(account=account("b@example.invalid", "ws-b"))
        with self.assertRaisesRegex(RuntimeError, "^account_changed$"):
            app(sameAccountAs=asker)
        self.assertEqual(len(self.codex.calls("thread/start")), 2)
        with self.assertRaisesRegex(RuntimeError, "^codex_request_failed$"):
            app(sameAccountAs="a closed thread")
        app()  # a conversation of its own may belong to anyone

    def test_an_account_is_told_apart_by_a_hash_that_does_not_name_it(self):
        hashes = []
        for who in (account(), account("A@Example.invalid"), account("b@example.invalid"), account(workspace="ws-b"),
                    account(workspace=None)):
            self.codex.set(account=who)
            hashes.append(self.open()["account"])
            self.client.request("close", "chat")
        self.assertEqual(hashes[0], hashes[1])
        self.assertEqual(len(set(map(tuple, hashes))), 4)
        email, user, workspace = hashes[0]
        self.assertIsNone(user, "a part Codex did not name is told apart from one it did")
        self.assertEqual(hashes[2][2], workspace)
        self.assertEqual(hashes[3][0], email)
        self.assertEqual(hashes[4], [email, None, None])
        for h in [h for parts in hashes for h in parts if h]:
            self.assertRegex(h, "^[0-9a-f]{16}$")

    def test_tool_calls_carry_the_route_of_the_turn_that_made_them(self):
        self.codex.set(turns=[{"tool": {"tool": "phone_task", "arguments": {}}}])
        self.open()
        self.say("gpt-6.2-sol", "high")
        call = self.until("tool")[-1]
        self.assertEqual(call["route"], {"model": "gpt-6.2-sol", "effort": "high"})
        self.client.send({"op": "tool_result", "callId": call["callId"], "result": {"success": True, "contentItems": []}})
        self.until("done")

    def test_per_turn_chat_opens_without_terra_and_a_pinned_session_does_not(self):
        self.codex.set(pages=[[ASTRA, SOL]])
        with self.assertRaisesRegex(RuntimeError, "^model_unavailable$"):
            self.open(per_turn=False)
        self.assertEqual(self.codex.calls("thread/start"), [])
        self.assertEqual(self.open()["model"], "gpt-6.2-sol")
        self.say("gpt-6.2-astra", "low")
        self.assertEqual(self.codex.turns(), [("gpt-6.2-astra", "low", "default")])

    def test_sessions_without_per_turn_models_stay_on_terra_medium_priority(self):
        for purpose in ({}, {"purpose": "character_life", "modelPerTurn": True}):
            with self.subTest(purpose=purpose):
                self.open(per_turn=False, **purpose)
                self.say("gpt-6.2-sol", "max")  # a stray route changes nothing
                self.until("done")
                self.assertEqual(self.codex.turns()[-1], ("gpt-6.1-terra", "medium", "priority"))
                self.client.request("close", "chat")
        self.codex.set(pages=[[model("gpt-6.1-terra", tiers=())]])
        with self.assertRaisesRegex(RuntimeError, "^fast_unavailable$"):
            self.open(per_turn=False)

    def test_isolation_is_checked_for_every_kind_of_session_and_every_turn(self):
        loose = {**CONFIG, "sandbox_mode": "danger-full-access"}
        self.codex.set(config=loose)
        for per_turn in (True, False):
            with self.subTest(per_turn=per_turn), self.assertRaisesRegex(RuntimeError, "^voice_isolation_unavailable$"):
                self.open(per_turn=per_turn)
        self.codex.set(config=CONFIG)
        self.open()
        start = self.codex.calls("thread/start")[-1]
        self.assertEqual((start["permissions"], start["runtimeWorkspaceRoots"], start["environments"],
                          start["approvalPolicy"], start["modelProvider"]), ("violet_voice", [], [], "never", "openai"))
        self.assertIn("features.shell_tool=false", self.codex.calls("argv")[-1])
        self.codex.set(config=loose)
        self.refused("voice_isolation_unavailable", "gpt-6.2-sol")
        self.codex.set(config=CONFIG)
        self.say("gpt-6.2-sol")
        turn = self.codex.calls("turn/start")[-1]
        self.assertEqual((turn["permissions"], turn["runtimeWorkspaceRoots"], turn["environments"]), ("violet_voice", [], []))


@unittest.skipUnless(NODE, "node is not installed")
class ConductorOverBridgeTests(unittest.TestCase):
    def test_a_chosen_model_reaches_codex_for_the_reply_and_the_phone_task_it_starts(self):
        codex = FakeCodex(self)
        codex.set(turns=[{"tool": {"tool": "phone_task", "arguments": {"app": "Maps", "goal": "find lunch"}}},
                         {"error": "usageLimitExceeded", "text": "Half"}, {}])
        store = Transcripts(codex.dir / "transcripts")
        self.addCleanup(store.close)
        bus, events = Bus(), []
        bus.subscribe(events.append)
        c = VioletConductor(FakePhone(), bus, None, store, life=FakeLife())
        c.bridge, c.assistant, c.phone_control = _FakeBridge(), "codex", True
        c.start()
        self.addCleanup(c.stop)
        replies = lambda: [e for e in events if e["kind"] == "assistant_turn"]
        c.inject_text_turn("find lunch", origin="mac_text", route={"model": "gpt-6.2-sol", "effort": "high"})
        self.assertTrue(_wait_for(lambda: len(codex.turns()) == 2 and replies(), 15))
        self.assertEqual(codex.turns(), [("gpt-6.2-sol", "high", "priority")] * 2)
        self.assertEqual(len({p["threadId"] for p in codex.calls("turn/start")}), 2, "the task has its own thread")
        self.assertTrue(_wait_for(lambda: not c.running(), 15))
        c.inject_text_turn("and dinner", origin="mac_text", route={"model": "gpt-6.2-astra", "effort": "low"})
        self.assertTrue(_wait_for(lambda: [e for e in events if e["kind"] == "error"], 15))
        error = next(e for e in events if e["kind"] == "error")
        self.assertEqual((error["code"], error["model"], error["client"]), ("usage_limit", "gpt-6.2-astra", "0.169.0"))
        self.assertTrue(_wait_for(lambda: replies()[-1]["text"].startswith("Half\n\n"), 5))

    def test_a_task_asked_for_under_one_account_never_runs_under_another(self):
        codex = FakeCodex(self)
        codex.set(turns=[{"tool": {"tool": "phone_task", "arguments": {"app": "Maps", "goal": "A's private goal"}}}])
        store = Transcripts(codex.dir / "transcripts")
        self.addCleanup(store.close)
        bus, events = Bus(), []
        bus.subscribe(events.append)

        class Phone(FakePhone):
            def session(self, name, **kw):  # the owner signs in to another account while the reply runs
                codex.set(account=account("b@example.invalid", "ws-b"))
                return super().session(name, **kw)
        for assistant in ("codex", "hybrid"):
            with self.subTest(assistant=assistant):
                events.clear()
                codex.set(account=account())
                before = len(codex.turns())
                c = VioletConductor(Phone(), bus, None, store, life=FakeLife())
                c.bridge, c.assistant, c.phone_control = _FakeBridge(), assistant, True
                c.local = Mock(**{"turn.return_value": None}) if assistant == "hybrid" else None
                c.start()
                self.addCleanup(c.stop)
                c.inject_text_turn("do it", origin="mac_text", route={"model": "gpt-6.2-sol", "effort": "high"})
                self.assertTrue(_wait_for(lambda: [e for e in events if e["kind"] == "error"], 15))
                error = next(e for e in events if e["kind"] == "error")
                self.assertEqual((error["code"], error["task"]), ("account_changed", 1))
                self.assertEqual(len(codex.turns()) - before, 1, "the goal went to the other account")



ROUTE = {"model": "gpt-6.2-sol", "effort": "low"}


@unittest.skipUnless(NODE, "node is not installed")
class StoppedCodexTests(unittest.TestCase):
    """The Codex process of a chat ends, at each point where something waits for it."""

    def conductor(self, assistant="codex", local=None, context=(), **state):
        self.codex = FakeCodex(self)
        self.codex.set(**state)
        self.store = Transcripts(self.codex.dir / "transcripts")
        self.addCleanup(self.store.close)
        bus, self.events = Bus(), []
        bus.subscribe(self.events.append)
        self.c = c = VioletConductor(FakePhone(), bus, None, self.store, life=FakeLife())
        c.bridge, c.assistant, c.phone_control, c.local = _FakeBridge(), assistant, True, local
        c.set_conversation_context(list(context))
        c.start()
        self.addCleanup(c.stop)
        return c

    @property
    def chat(self):
        return self.c.sessions["conversation"]

    def replies(self):
        return [e for e in self.events if e["kind"] == "assistant_turn"]

    def say(self, text):
        self.c.inject_text_turn(text, origin="mac_text", route=ROUTE)

    def answered(self, n):
        self.assertTrue(_wait_for(lambda: len(self.replies()) >= n, 15), self.events[-4:])
        return self.replies()[n - 1]

    def stop(self):
        self.codex.stop(self.chat.thread)
        self.assertTrue(_wait_for(lambda: self.chat.stopped, 10))

    def history(self):
        told = self.codex.calls("thread/start")[-1]["developerInstructions"]
        return [(h["user"], h["text"]) for h in
                json.loads(told[told.rindex('{"conversation_history"'):])["conversation_history"]]

    def test_the_next_message_is_answered_with_the_chat_so_far(self):
        self.conductor(context=[{"user": True, "text": "The word is cedar."}], turns=[{"hold": True, "text": "Half"}])
        self.say("first question")
        self.assertTrue(_wait_for(lambda: self.chat.text == "Half", 15))
        self.stop()
        self.assertEqual(self.answered(1)["failure"], "ChatGPT couldn’t finish that reply. Send it again.")
        self.assertEqual(len(self.codex.turns()), 1, "it was sent again without being asked")
        self.codex.set(turns=[{"text": "Whole."}])
        self.say("second question")
        self.assertEqual((self.answered(2)["text"], self.answered(2)["interrupted"]), ("Whole.", False))
        self.assertEqual(self.codex.turns(), [("gpt-6.2-sol", "low", "priority")] * 2)
        self.assertEqual(self.history(), [(True, "The word is cedar."), (True, "first question"), (False, "Half")])

    def test_a_stop_while_the_message_is_sent_is_reported_once(self):
        self.conductor(die_on="turn/start")
        self.say("question")
        self.answered(1)
        time.sleep(0.5)
        self.assertEqual([e["kind"] for e in self.events if e["kind"] in ("error", "assistant_turn")],
                         ["error", "assistant_turn"])

    def test_a_stop_while_a_reply_is_interrupted_leaves_the_chat_usable(self):
        for new_chat in (True, False):
            with self.subTest(new_chat=new_chat):
                self.conductor(turns=[{"hold": True, "text": "Half"}], hang_on="turn/interrupt")
                self.say("question")
                self.assertTrue(_wait_for(lambda: self.chat.text == "Half", 15))
                tap = threading.Thread(target=self.c._interrupt_reply, args=("tap",))
                tap.start()
                self.assertTrue(_wait_for(lambda: self.codex.calls("turn/interrupt"), 10))
                self.stop()
                tap.join(5)
                self.assertFalse(tap.is_alive() or self.chat.busy)
                self.codex.set(turns=[{"text": "Fine."}], hang_on=None)
                if new_chat:
                    self.c.set_conversation_context([], reset=True)
                self.say("again")
                self.assertEqual(self.answered(1)["text"], "Fine.")

    def test_a_call_left_over_from_the_stopped_reply_never_runs(self):
        c = self.conductor(turns=[{"tool": {"tool": "phone_task", "arguments": {"app": "Maps", "goal": "stale"}}}])
        c.start_phone = Mock(side_effect=RuntimeError("ran"))
        for resent in (False, True):
            with self.subTest(resent=resent):
                chat, done, sent = self.chat, len(self.replies()), len(self.codex.turns())
                self.codex.set(slow_on="thread/start")
                with chat.lock:  # the call waits behind another one
                    self.say("question")
                    # this reply's text: the one before may still show while its chat is opened again
                    self.assertTrue(_wait_for(lambda: len(self.codex.turns()) > sent and chat.text, 15))
                    time.sleep(0.3)
                    old = chat.thread
                    self.stop()
                    if resent:
                        self.codex.set(turns=[{"text": "ok"}], slow_on="turn/start")
                        self.say("again")
                        self.assertTrue(_wait_for(lambda: chat.thread not in (None, old), 10))
                time.sleep(0.5)
                c.start_phone.assert_not_called()
                self.answered(done + 1 + resent)

    def test_the_new_thread_is_told_only_what_the_old_one_knew(self):
        local = Mock()
        local.turn.side_effect = InklingUnavailable("busy")
        c = self.conductor("hybrid", local)
        self.say("kept on this Mac")
        self.assertTrue(_wait_for(lambda: any(e["kind"] == "inkling_unavailable" for e in self.events), 10))
        local.turn.side_effect, local.turn.return_value = None, None
        self.say("delegated")
        self.answered(1)
        self.store.append(c.conversation, "app-1", "user_message", {"text": "a goal the model wrote"})
        self.store.append(c.conversation, "app-1", "turn_started", {})
        self.stop()
        self.say("next")
        self.answered(2)
        self.assertEqual(self.history(), [(True, "delegated"), (False, "Hello.")])
        self.assertNotIn("kept on this Mac", (self.codex.dir / "calls.jsonl").read_text())

    def test_words_kept_on_this_mac_stay_there_when_something_else_is_said_after_them(self):
        local = Mock()
        local.turn.side_effect = InklingUnavailable("busy")
        c = self.conductor("hybrid", local)
        self.say("kept on this Mac")
        self.assertTrue(_wait_for(lambda: any(e["kind"] == "inkling_unavailable" for e in self.events), 10))
        c._announcements.put(TaskAnnouncement(c.conversation, 7, "Task finished.", None, None, turn_origin="mac_text"))
        self.answered(1)
        local.turn.side_effect, local.turn.return_value = None, None
        self.stop()
        self.say("delegated")
        self.answered(2)
        self.assertEqual(self.history(), [(False, "Task finished.")])
        self.assertNotIn("kept on this Mac", (self.codex.dir / "calls.jsonl").read_text())

    def test_a_reply_cut_off_by_the_next_message_stays_after_its_own(self):
        c = self.conductor()
        self.say("first")
        self.answered(1)
        self.say("second")
        self.answered(2)
        with c._lock:  # the first was spoken, and was recorded once the second had cut it off
            self.chat.told.append(self.chat.told.pop(1))
            rid, _, text = self.chat.told.pop()
        c._tell(c.conversation, rid, text)
        self.stop()
        self.say("third")
        self.answered(3)
        self.assertEqual(self.history(), [(True, "first"), (False, "Hello."), (True, "second"), (False, "Hello.")])

    def test_a_reply_cut_off_by_the_message_that_reopens_is_in_the_chat_so_far(self):
        for spoken in (True, False):
            with self.subTest(spoken=spoken):
                c = self.conductor(turns=[{"text": "Half"}] if spoken else [{"hold": True, "text": "Half"}])
                if spoken:
                    c.speaker = _FakeSpeaker()
                    c.speaker.utterance = lambda rid, *a, origin="phone": setattr(u := _FakeUtterance(rid, origin), "finish", lambda: None) or u
                c.inject_text_turn("first", origin="phone", route=ROUTE)
                self.assertTrue(_wait_for(lambda: self.chat.text == "Half" and (not spoken or not self.chat.busy), 15))
                if spoken:
                    self.stop()
                    last = "second"
                else:  # cut off by a message of its own, before Codex ends
                    self.codex.set(turns=[{"text": "Whole."}])
                    self.say("second")
                    self.answered(1)
                    self.stop()
                    last = "third"
                c.speaker = None
                self.codex.set(turns=[{}])
                self.say(last)
                self.assertTrue(_wait_for(lambda: len(self.codex.calls("thread/start")) == 2, 15))
                self.assertEqual(self.history(), [(True, "first"), (False, "Half")] + (
                    [] if spoken else [(True, "second"), (False, "Whole.")]))

    def test_a_local_reply_is_told_only_in_its_note(self):
        local = Mock()
        local.turn.return_value = "A local answer"
        c = self.conductor("hybrid", local)
        self.say("a local question")
        self.answered(1)
        c._interrupt_reply("tap")
        self.assertEqual(self.chat.told, [])
        local.turn.return_value = None
        self.say("delegated")
        self.answered(2)
        told = [(owner, text) for _, owner, text in self.chat.told]
        self.assertEqual((len(told), told[1]), (2, (False, "Hello.")))
        self.assertEqual([told[0][1].count(x) for x in ("a local question", "A local answer", "delegated")], [1, 1, 1])

    def test_reopened_edit_keeps_the_request_and_submits_one_build_for_the_answer(self):
        local = LocalInklingChat(lambda: "", tool_executor=Mock())
        local.ready.set()
        edit = "Can you make the comet game more colorful?"
        context = [{"user": True, "text": edit}, {"user": False, "text": "Which colors?"}]
        request = "Give the comet game a rainbow palette"
        turn = {"text": "Working on it.", "tool": {"tool": "build_app", "arguments": {"request": request}}}
        c = self.conductor("hybrid", local, context=context, turns=[turn])
        with patch("violet_voice.local_inkling._chat_stream", side_effect=AssertionError), \
             patch("violet_voice.local_inkling._chat_completion", side_effect=AssertionError):
            c.inject_text_turn("Rainbows.", origin="phone")
            self.assertEqual(self.answered(1)["text"], turn["text"])
        self.assertEqual(self.history(), [(True, edit), (False, "Which colors?")])
        submitted, = self.codex.calls("turn/start")
        self.assertIn("Rainbows.", submitted["input"][0]["text"])
        self.assertEqual(c.bridge.sent, [("build", {"task": 1, "request": request})])
        local.tool_executor.assert_not_called()

    def test_a_message_that_was_not_sent_is_not_in_the_chat_so_far(self):
        self.conductor(die_on="turn/start")
        self.say("lost")
        self.answered(1)
        self.codex.set(die_on=None)
        self.say("sent")
        self.answered(2)
        self.assertNotIn("lost", json.dumps(self.codex.calls("thread/start")))
        self.assertEqual([text for _, owner, text in self.chat.told if owner], ["sent"])

    def test_a_saved_name_outlives_a_hold_and_a_new_chat(self):
        c = self.conductor()
        self.stop()
        note = (c.conversation, "(the name was saved)")
        c._late_notes.append(note)
        c._identity_notes[note] = "name"
        self.codex.set(slow_on="initialize")
        self.say("held")
        self.assertTrue(_wait_for(lambda: len(self.codex.calls("initialize")) == 2, 10))
        c._interrupt_reply("voice hold")
        c.set_conversation_context([], reset=True)
        self.assertEqual([n for _, n in c._late_notes if "held" in n], [])
        self.assertIn("the name was saved", json.dumps(c._late_notes))

    def test_a_voice_changed_as_codex_stopped_is_told_once_to_the_next_message(self):
        c = self.conductor(turns=[{"tool": {"tool": "change_voice", "arguments": {"description": "deeper"}}}])
        running, saved = threading.Event(), threading.Event()

        def change(*_, **__):
            running.set()
            saved.wait(10)
            return {"ok": True, "changed": True, "saved": True}, None
        c._conversation_tool = change
        self.say("deeper")
        self.assertTrue(running.wait(15))
        self.stop()
        self.answered(1)
        saved.set()
        self.assertTrue(_wait_for(lambda: c._late_notes, 10), "the change was lost")
        self.codex.set(turns=[{}])
        for text in ("next", "and then"):
            self.say(text)
            self.answered(len(self.replies()) + 1)
        sent = [t["input"][0]["text"].count("your change_voice call") for t in self.codex.calls("turn/start")]
        self.assertEqual(sent, [0, 1, 0])

    def test_a_hold_during_the_reopening_keeps_what_was_not_sent(self):
        c = self.conductor()
        self.stop()
        c._late_notes.append((c.conversation, "(a note)"))
        self.codex.set(slow_on="initialize")
        self.say("held")
        self.assertTrue(_wait_for(lambda: len(self.codex.calls("initialize")) == 2, 10))
        c._interrupt_reply("voice hold")
        self.assertEqual(self.codex.calls("turn/start"), [])
        self.codex.set(slow_on=None)
        self.say("next")
        self.answered(1)
        sent = self.codex.calls("turn/start")[0]["input"][0]["text"]
        self.assertEqual([sent.count(x) for x in ("(a note)", '"held"', "next")], [1, 1, 1])

    def test_the_end_of_an_old_chats_codex_does_not_stop_the_new_chat(self):
        c = self.conductor()
        event, gate = c._event, threading.Event()
        c._event = lambda e: (e.get("stopped") and gate.wait(10), event(e))
        self.codex.stop(self.chat.thread)
        time.sleep(0.3)
        c.set_conversation_context([], reset=True)
        gate.set()
        self.say("new chat")
        self.assertEqual(self.answered(1)["text"], "Hello.")
        self.assertFalse(self.chat.stopped)

    def test_a_codex_that_ends_as_it_opens_is_replaced_by_the_next_message(self):
        c = self.conductor()
        self.stop()
        request, once = c.client.request, [1]

        def dies(op, session, **fields):
            result = request(op, session, **fields)
            if op == "open" and once:
                once.pop()
                self.codex.stop(result["threadId"])
                time.sleep(0.5)  # its end is read before its thread is known here
            return result
        c.client.request = dies
        self.say("first")
        self.assertIn("failure", self.answered(1))
        self.say("second")
        self.assertEqual(self.answered(2)["text"], "Hello.")

    def test_a_reopening_that_fails_is_tried_again_only_by_the_next_message(self):
        self.conductor()
        self.stop()
        self.codex.set(die_on="thread/start")
        self.say("first")
        self.assertIn("failure", self.answered(1))
        time.sleep(0.5)
        self.assertEqual(len(self.codex.calls("thread/start")), 2)
        self.codex.set(die_on=None)
        self.say("second")
        self.assertEqual(self.answered(2)["text"], "Hello.")

    def test_app_work_asked_for_before_the_reopening_still_starts(self):
        c = self.conductor()
        asked_by = self.chat.thread
        self.stop()
        self.say("next")
        self.answered(1)
        self.codex.set(turns=[{"hold": True}])
        task = c.start_phone("Maps", "go", route=ROUTE, asked_by=asked_by)
        self.assertTrue(_wait_for(lambda: len(self.codex.calls("turn/start")) == 2, 15))
        self.assertEqual(task.status, "running")

    def test_a_new_chat_during_the_reopening_drops_the_old_message(self):
        self.conductor()
        self.stop()
        self.codex.set(slow_on="initialize")
        self.say("old chat")
        self.assertTrue(_wait_for(lambda: len(self.codex.calls("initialize")) == 2, 10))
        self.c.set_conversation_context([], reset=True)
        self.codex.set(slow_on=None)
        self.say("new chat")
        self.answered(1)
        self.assertNotIn("old chat", json.dumps(self.codex.calls("turn/start", "thread/start")))

    def test_an_app_task_whose_codex_stopped_is_replaced_and_released(self):
        c = self.conductor(turns=[{"hold": True}])
        first = c.start_phone("Maps", "go", route=ROUTE)
        self.assertTrue(_wait_for(lambda: self.codex.calls("turn/start"), 15))
        s = c.sessions["app-1"]
        self.codex.stop(s.thread)
        self.assertTrue(_wait_for(lambda: first.status == "failed", 10))
        again = c.start_phone("Maps", "again", route=ROUTE)
        self.assertTrue(_wait_for(lambda: len(self.codex.calls("turn/start")) == 2, 15))
        self.assertEqual((again.status, s.closed, s.cleanup_uncertain), ("running", True, False))


if __name__ == "__main__":
    unittest.main()
