"""Unit tests verifying Inkling thinking traces and control tokens never leak into speech/UI."""
from __future__ import annotations

import json
import sys
import tempfile
import types
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Barrier
from unittest.mock import Mock, patch
from urllib.error import HTTPError

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
# These routing tests use ListenEvent, without loading or processing audio.
# Keep the event type usable on the dependency-free host test runner.
try:
    import numpy  # noqa: F401
except ModuleNotFoundError:
    sys.modules["numpy"] = types.SimpleNamespace(ndarray=object)

from violet_voice.codex_conductor import CodexConductor, Session
from violet_voice.conductor import VioletConductor
from violet_voice.local_inkling import (
    InklingUnavailable, LocalInklingChat, _ChatRoute, _StreamSanitizer, needs_tools, sanitize_inkling_text,
)


class TestLocalInklingSanitizer(unittest.TestCase):
    def test_strips_escaped_thinking_leak(self):
        raw = (
            "<|end_message|><|message_model|><|content_thinking|>"
            "The user wants to rename me. The system prompt says I'm Violet."
        )
        self.assertEqual(sanitize_inkling_text(raw), "")

    def test_strips_truncated_thinking_block(self):
        raw = (
            "<|message_model|><|content_thinking|>"
            "The user wants to rename me to my dude..."
        )
        self.assertEqual(sanitize_inkling_text(raw), "")

    def test_preserves_text_after_thinking_block(self):
        raw = (
            "<|message_model|><|content_thinking|>User wants a rename.<|end_message|>"
            "<|message_model|><|content_text|>Sure, you can rename me in the top bar!<|end_message|>"
            "<|content_model_end_sampling|>"
        )
        self.assertEqual(sanitize_inkling_text(raw), "Sure, you can rename me in the top bar!")

    def test_stream_sanitizer_split_chunks(self):
        out: list[str] = []
        s = _StreamSanitizer(out.append)
        chunks = [
            "<|end_",
            "message|><|message_model|><|con",
            "tent_thinking|>Secret internal reasoning about VioletOS phone",
            "<|end_mes",
            "sage|><|message_model|><|content_text|>",
            "Hey! ",
            "What's on ",
            "your mind?",
            "<|end_message|>",
        ]
        for c in chunks:
            s.feed(c)
        s.flush()
        self.assertEqual("".join(out), "Hey! What's on your mind?")

    def test_stream_sanitizer_truncated_thinking_emits_nothing(self):
        out: list[str] = []
        s = _StreamSanitizer(out.append)
        for c in ["<|message_model|><|content_thinking|>", "The user wants to rename me", " to my dude"]:
            s.feed(c)
        s.flush()
        self.assertEqual("".join(out), "")

    def test_needs_tools_fast_chat_routing(self):
        self.assertFalse(needs_tools("Hey there."))
        self.assertFalse(needs_tools("I wanna rename you. Can I rename you to my dude?"))
        self.assertFalse(needs_tools("What is 12 times 9?"))
        self.assertTrue(needs_tools("Make me a simple tip calculator app."))
        self.assertTrue(needs_tools("Open settings on my phone."))
        self.assertTrue(needs_tools("What's on my screen right now?"))
        self.assertTrue(
            needs_tools("Yes, go ahead.", [{"role": "assistant", "content": "Are you sure you want to remove counter?"}])
        )


class TestLocalChatAvailability(unittest.TestCase):
    def test_explicit_app_retry_confirms_only_a_submitted_build(self):
        request = "Dice roller for D20, D10, D6 and D4"
        tool = Mock(return_value={"ok": True, "task_id": 1})
        chat = LocalInklingChat(lambda: "", local_only=True, tool_executor=tool)
        chat.ready.set()
        spoken = []
        with patch("violet_voice.local_inkling._chat_completion") as complete:
            complete.return_value = {"choices": [{"message": {"content": "Trying again now."}}]}
            reply = chat.turn("Okay, can you try that dice rolling app again, please?", spoken.append, lambda: False)
            self.assertIn("couldn’t queue", reply)
            self.assertEqual(spoken, [reply])
            tool.assert_not_called()
            self.assertEqual(complete.call_args.args[1]["tool_choice"]["function"]["name"], "build_app")
            complete.return_value = {"choices": [{"message": {"tool_calls": [{
                "function": {"name": "build_app", "arguments": json.dumps({"request": request})}
            }]}}]}
            self.assertEqual(chat.turn("Retry the dice roller app.", spoken.append, lambda: False),
                             "I queued the build.")
            tool.assert_called_once_with("build_app", {"request": request})
            tool.return_value = {"ok": False, "message": "A build is already running."}
            self.assertEqual(chat.turn("Retry the dice roller app.", spoken.append, lambda: False),
                             "A build is already running.")
        with patch("violet_voice.local_inkling._chat_completion") as complete:
            complete.return_value = {"choices": [{"message": {"content": "The build failed."}}]}
            chat.turn("Why did the retry of the app fail?", spoken.append, lambda: False)
            self.assertNotIn("tool_choice", complete.call_args.args[1])

    def test_startup_requires_a_chat_response(self):
        chat = LocalInklingChat(lambda: "", log=Mock())
        with patch("violet_voice.local_inkling._chat_completion", side_effect=ConnectionRefusedError):
            with self.assertRaises(InklingUnavailable):
                chat.start()
        self.assertFalse(chat.ready.is_set())

        with patch("violet_voice.local_inkling._chat_completion",
                   return_value={"choices": [{"message": {"content": "ok"}}]}):
            chat.start()
        self.assertTrue(chat.ready.is_set())

        with patch("violet_voice.local_inkling._chat_completion", return_value={}):
            with self.assertRaises(InklingUnavailable):
                chat.start()
        self.assertFalse(chat.ready.is_set())

    def test_startup_retries_once_after_native_worker_failure(self):
        chat = LocalInklingChat(lambda: "", log=Mock())
        failure = HTTPError("http://127.0.0.1", 502, "Bad Gateway", None, None)
        reply = {"choices": [{"message": {"content": "ok"}}]}
        with patch("violet_voice.local_inkling._chat_completion", side_effect=[failure, reply]) as complete:
            chat.start()
        self.assertTrue(chat.ready.is_set())
        self.assertEqual(complete.call_count, 2)

    def test_only_the_reply_is_spoken_with_a_chat_route(self):
        spoken = []
        route = _ChatRoute(spoken.append)
        for piece in ("Ro", "ute: ch", "at", "\n", "Hello"):
            route.feed(piece)
        route.finish()
        self.assertEqual(route.route, "chat")
        self.assertEqual("".join(spoken), "Hello")

    def test_a_codex_route_speaks_nothing(self):
        spoken = []
        route = _ChatRoute(spoken.append)
        for piece in ("Route:", " codex", "\n", "Do not speak this."):
            route.feed(piece)
        route.finish()
        self.assertEqual(route.route, "codex")
        self.assertEqual(spoken, [])

    def test_empty_reply_retries_locally_with_more_tokens(self):
        spoken, limits = [], []
        chat = LocalInklingChat(lambda: "")
        chat.ready.set()

        def stream(_port, payload, on_piece, _cancelled, **_kwargs):
            limits.append(payload["max_tokens"])
            response = "Route: chat" if len(limits) == 1 else "Route: chat\nHere is a joke."
            on_piece(response)
            return response, []

        with patch("violet_voice.local_inkling._chat_stream", side_effect=stream):
            reply = chat.turn("Tell me a joke.", spoken.append, lambda: False)
        self.assertEqual(limits, [256, 512])
        self.assertEqual(reply, "Here is a joke.")
        self.assertEqual(spoken, ["Here is a joke."])
        self.assertEqual(len(chat.history), 2)

    def test_empty_retry_shows_an_error_without_calling_codex(self):
        conductor = VioletConductor(phone=Mock(), bus=Mock(), speaker=None,
                                   transcripts=Mock(), client_factory=Mock())
        session = Session("conversation")
        conductor.sessions["conversation"] = session
        conductor.local = LocalInklingChat(lambda: "")
        conductor.local.ready.set()

        with patch.object(CodexConductor, "_submit") as cloud_submit, \
             patch("violet_voice.local_inkling._chat_stream", return_value=("", [])) as stream:
            conductor._submit(session, "Tell me a joke.")
            self.assertEqual(stream.call_count, 2)
            cloud_submit.assert_not_called()
        self.assertEqual(conductor.local.history, [])
        conductor.bus.emit.assert_any_call("assistant_turn", id=session.rid,
                                            text="Inkling couldn’t finish that reply. Please try again.",
                                            interrupted=False)

    def test_busy_worker_preserves_session_and_recovers_without_cloud(self):
        for code, healthy in [(429, True), (503, True), (503, False)]:
            conductor = VioletConductor(phone=Mock(), bus=Mock(), speaker=None,
                                        transcripts=Mock(), client_factory=Mock())
            session = Session("conversation")
            conductor.sessions["conversation"] = session
            chat = LocalInklingChat(lambda: "")
            conductor.local = chat
            chat.ready.set()
            failure = HTTPError("http://localhost", code, "busy", {}, None)
            with patch.object(CodexConductor, "_submit") as cloud, patch(
                "violet_voice.local_inkling._models_healthy", return_value=healthy
            ), patch("violet_voice.local_inkling._chat_stream", side_effect=failure):
                conductor._submit(session, "Hello")
                cloud.assert_not_called()
            self.assertEqual(chat.ready.is_set(), healthy)
            self.assertFalse(chat.history)
            if healthy:
                events = conductor.bus.emit.call_args_list
                self.assertEqual(events[-2].args, ("assistant_turn",))
                self.assertTrue(events[-2].kwargs["retryable"])
                self.assertEqual(events[-2].kwargs["id"], session.rid)
                def recovered(port, payload, emit, cancelled, **kwargs):
                    emit("route: chat\nFour.")
                    return "route: chat\nFour.", []
                with patch("violet_voice.local_inkling._chat_stream", side_effect=recovered):
                    self.assertEqual(chat.turn("Two plus two", lambda _: None, lambda: False), "Four.")
            else:
                conductor.bus.emit.assert_called_with("inkling_unavailable")

    def test_inkling_connection_failure_does_not_submit_to_codex(self):
        conductor = VioletConductor(phone=Mock(), bus=Mock(), speaker=None,
                                   transcripts=Mock(), client_factory=Mock())
        session = Session("conversation")
        conductor.sessions["conversation"] = session
        chat = LocalInklingChat(lambda: "")
        conductor.local = chat

        with patch.object(CodexConductor, "_submit") as cloud_submit:
            conductor._submit(session, "Hello")
            conductor.bus.emit.assert_called_with("inkling_unavailable")

            chat.ready.set()
            with patch("violet_voice.local_inkling._chat_stream", side_effect=ConnectionRefusedError):
                conductor._submit(session, "Hello again")
            conductor.bus.emit.assert_called_with("inkling_unavailable")
            self.assertFalse(chat.ready.is_set())
            cloud_submit.assert_not_called()


class TestExplicitAssistantRouting(unittest.TestCase):
    def make_conductor(self, assistant):
        conductor = VioletConductor(phone=Mock(), bus=Mock(), speaker=None,
                                   transcripts=Mock(), client_factory=Mock())
        conductor.assistant = assistant
        conductor.local = Mock()
        conductor._background = lambda fn, *args: fn(*args)
        return conductor

    def test_chatgpt_first_and_followup_turns_bypass_local_for_typed_and_voice(self):
        from violet_voice.listener import ListenEvent
        for voice in (False, True):
            with self.subTest(voice=voice):
                conductor = self.make_conductor("codex")
                with patch.object(CodexConductor, "_submit") as cloud:
                    for text in ("Remember my favorite color is lavender", "What color did I say?"):
                        if voice:
                            conductor.on_listen(ListenEvent("turn_end", text=text))
                        else:
                            conductor.inject_text_turn(text, origin="mac_text")
                    self.assertEqual([call.args[1] for call in cloud.call_args_list],
                                     ["Remember my favorite color is lavender", "What color did I say?"])
                    self.assertTrue(all(call.args[0].reply_origin == ("phone" if voice else "mac_text")
                                        for call in cloud.call_args_list))
                conductor.local.turn.assert_not_called()

    def test_explicit_violet_does_not_send_a_local_route_request_to_cloud(self):
        conductor = self.make_conductor("local")
        conductor.local.turn.return_value = None
        with patch.object(CodexConductor, "_submit") as cloud:
            conductor.inject_text_turn("Please build a timer", origin="mac_text")
            cloud.assert_not_called()
        conductor.local.turn.assert_called_once()
        conductor.bus.emit.assert_any_call("error", message="The local model couldn't finish that turn.")

    def test_tool_enabled_build_request_delegates_without_showing_route(self):
        conductor = self.make_conductor("hybrid")
        conductor.local = LocalInklingChat(lambda: "", tool_executor=Mock())
        conductor.local.ready.set()
        request = "Can you make me a fun unicorn game?"
        reply = {"choices": [{"message": {"content": "Route: codex"}}]}
        with patch("violet_voice.local_inkling._chat_completion", return_value=reply) as complete, \
             patch.object(CodexConductor, "_submit") as cloud:
            conductor.inject_text_turn(request, origin="mac_text")
        self.assertTrue(complete.call_args.args[1]["tools"])
        self.assertEqual([call.args[1] for call in cloud.call_args_list], [request])
        self.assertEqual(conductor.local.history, [])
        self.assertFalse(any(call.args[0] in ("assistant_partial", "assistant_turn")
                             for call in conductor.bus.emit.call_args_list))

    def test_tool_enabled_chat_only_speaks_and_remembers_the_answer(self):
        chat = LocalInklingChat(lambda: "", tool_executor=Mock())
        chat.ready.set()
        spoken = []
        reply = {"choices": [{"message": {"content": "Route: chat\nSounds fun."}}]}
        with patch("violet_voice.local_inkling._chat_completion", return_value=reply):
            answer = chat.turn("I'm excited about the app", spoken.append, lambda: False)
        self.assertEqual(answer, "Sounds fun.")
        self.assertEqual("".join(spoken), answer)
        self.assertEqual(chat.history[-1]["content"], answer)

    def test_hybrid_game_edits_and_answers_bypass_stale_local_replies(self):
        edit = "Can you make the comet game more colourful?"
        stale = "I’ll ask Sam what he wants changed."
        history = [{"user": True, "text": edit}, {"user": False, "text": stale}]
        for request, context in [(edit, []), ("Please add a level to my puzzle game.", []),
                                 ("Update the clock app.", []), ("He wants rainbows.", history),
                                 ("Purple.", history + [{"user": True, "text": "He wants rainbows."},
                                                        {"user": False, "text": stale}])]:
            with self.subTest(request=request):
                conductor = self.make_conductor("hybrid")
                chat = conductor.local = LocalInklingChat(lambda: "", history=context, tool_executor=Mock())
                chat.ready.set()
                before = chat.history.copy()
                with patch("violet_voice.local_inkling._chat_stream") as stream, \
                     patch("violet_voice.local_inkling._chat_completion") as complete, \
                     patch.object(CodexConductor, "_submit") as cloud:
                    conductor.inject_text_turn(request, origin="phone")
                self.assertEqual([call.args[1] for call in cloud.call_args_list], [request])
                stream.assert_not_called()
                complete.assert_not_called()
                chat.tool_executor.assert_not_called()
                self.assertEqual(chat.history, before)
                self.assertFalse(any(call.args[0] in ("assistant_partial", "assistant_turn")
                                     for call in conductor.bus.emit.call_args_list))

    def test_edit_route_ends_with_the_question_or_chat(self):
        chat = LocalInklingChat(lambda: "", tool_executor=Mock())
        chat.ready.set()
        edit = {"user": True, "text": "Make that comet game brighter."}
        question = {"user": False, "text": "Which colors?"}

        def stream(port, payload, emit, cancelled, **kwargs):
            emit("Route: chat\nHi.")
            return "Route: chat\nHi.", []

        with patch("violet_voice.local_inkling._chat_stream", side_effect=stream):
            for message, prior in [("Tell me a joke.", [edit, question]),
                                   ("I love that game.", [edit, {"user": False, "text": "Installed."}]),
                                   ("Purple.", [{"user": True, "text": "I am painting."}, question])]:
                chat.replace_history(prior)
                self.assertEqual(chat.turn(message, lambda _: None, lambda: False), "Hi.")
            chat.replace_history([edit, question])
            self.assertEqual(chat.turn("Purple.", lambda _: None, lambda: True), "")
            chat.reset()
            self.assertEqual(chat.turn("Purple.", lambda _: None, lambda: False), "Hi.")

    def test_edit_routing_stays_local_without_a_connected_assistant(self):
        chat = LocalInklingChat(lambda: "", local_only=True, tool_executor=Mock())
        chat.ready.set()
        answer = "Which colors?"
        with patch("violet_voice.local_inkling._chat_completion",
                   return_value={"choices": [{"message": {"content": answer}}]}) as complete, \
             patch("violet_voice.local_inkling._chat_stream") as stream:
            for request in ("Make the puzzle game brighter.", "Purple."):
                self.assertEqual(chat.turn(request, lambda _: None, lambda: False), answer)
                self.assertIn("build_app", [t["function"]["name"] for t in complete.call_args.args[1]["tools"]])
            stream.assert_not_called()
            chat.tool_executor.assert_not_called()

    def test_connected_violet_uses_inkling_and_delegates_only_on_request(self):
        conductor = self.make_conductor("hybrid")
        conductor.local.turn.side_effect = ["Hello.", None]
        with patch.object(CodexConductor, "_submit") as cloud:
            conductor.inject_text_turn("Hi", origin="mac_text")
            cloud.assert_not_called()
            conductor.inject_text_turn("Build a timer", origin="phone")
            cloud.assert_called_once()
            self.assertEqual(cloud.call_args.args[1], "Build a timer")
        self.assertEqual(conductor.local.turn.call_count, 2)

    def test_cloud_failure_stays_with_selected_assistant(self):
        conductor = self.make_conductor("codex")
        with patch.object(CodexConductor, "_submit", side_effect=ConnectionError("cloud unavailable")) as cloud:
            conductor.inject_text_turn("Hello", origin="mac_text")
            cloud.assert_called_once()
        conductor.local.turn.assert_not_called()
        self.assertTrue(any(call.args == ("error",) for call in conductor.bus.emit.call_args_list))


class TestExplicitConversationContext(unittest.TestCase):
    def make_conductor(self):
        from violet_voice.transcripts import Transcripts
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        store = Transcripts(Path(tmp.name))
        self.addCleanup(store.close)
        client = Mock()
        client.request.return_value = {"threadId": "fresh-thread", "model": "gpt-6.1-terra"}
        conductor = VioletConductor(phone=Mock(), bus=Mock(), speaker=None,
                                   transcripts=store, client_factory=lambda callback: client)
        conductor.local = LocalInklingChat(lambda: "test local policy")
        conductor.instruction_settings = Mock(return_value={"effective": "Test policy", "local": "Local policy"})
        return conductor, client

    def test_phone_text_uses_the_selected_chat_without_the_voice_journal(self):
        conductor, client = self.make_conductor()
        conductor.assistant = "codex"
        conductor.life = Mock()
        conductor.life.context.return_value = {"directions": ["different chat only"]}
        conductor._background = lambda fn, *args: fn(*args)
        conductor.set_conversation_context([], reset=True)
        conductor.inject_text_turn("what was the word", origin="phone_text")
        submit = next(c for c in client.request.call_args_list if c.args[0] == "submit")
        self.assertEqual(submit.kwargs["text"], "what was the word")
        conductor.life.context.assert_not_called()
        conductor.life.record_user.assert_not_called()
        session = conductor.sessions["conversation"]
        conductor.life.call.return_value = {"ok": True, "text": "different chat only"}
        event = {"callId": "probe", "params": {"turnId": session.turn, "callId": "probe",
                 "tool": "journal", "arguments": {"action": "status"}}}
        conductor._run_tool(session, event, None)
        conductor.life.call.assert_not_called()
        result = client.send.call_args.args[0]["result"]
        self.assertFalse(result["success"])
        self.assertIn("journal_unavailable_in_phone_chat", str(result))
        self.assertNotIn("different chat only", str(result))
        conductor._finish_silent_turn(1, conductor.conversation, None, None, "reply", origin="phone_text")
        utterance = Mock(origin="phone_text", interrupted=False)
        utterance.heard.return_value = "spoken reply"
        conductor._heard(utterance, 2, conductor.conversation, None, None)
        conductor.life.record_assistant.assert_not_called()
        # Voice interactions keep their existing journal behavior.
        utterance.origin = "phone"
        conductor._heard(utterance, 3, conductor.conversation, None, None)
        conductor.life.record_assistant.assert_called_once_with("spoken reply", False)

    def test_same_chat_switch_seeds_both_assistants_with_only_supplied_context(self):
        conductor, client = self.make_conductor()
        conductor.local.record("old unrelated chat", "old unrelated reply")
        lines = [{"user": True, "text": "My favorite color is lavender"},
                 {"user": False, "text": "I will remember lavender"}]
        conductor.set_conversation_context(lines, reset=True)
        policy = client.request.call_args_list[-1].kwargs["instructions"]
        self.assertIn("My favorite color is lavender", policy)
        self.assertIn("I will remember lavender", policy)
        self.assertNotIn("old unrelated chat", policy)
        self.assertEqual(conductor.local.history,
                         [{"role": "user", "content": lines[0]["text"]},
                          {"role": "assistant", "content": lines[1]["text"]}])
        # The producer can reuse its mutable array after the handoff.
        lines[0]["text"] = "mutated outside this conversation"
        self.assertIn("My favorite color is lavender", conductor._policy())
        self.assertNotIn("mutated outside", conductor._policy())

    def test_new_chat_clears_local_and_cloud_context(self):
        conductor, client = self.make_conductor()
        conductor.set_conversation_context([{"user": True, "text": "old chat only"}])
        old_conversation = conductor.conversation
        conductor.reset()
        self.assertNotEqual(conductor.conversation, old_conversation)
        self.assertEqual(conductor.local.history, [])
        self.assertNotIn("old chat only", client.request.call_args_list[-1].kwargs["instructions"])
        self.assertNotIn("old chat only", conductor._policy())

    def test_late_reply_from_previous_chat_cannot_poison_new_context(self):
        conductor, _ = self.make_conductor()
        old_conversation = conductor.conversation
        conductor._codex_turns[7] = "old user question"
        conductor.set_conversation_context([{"user": True, "text": "current chat only"}], reset=True)
        conductor._finish_silent_turn(7, old_conversation, None, None, "old late reply")
        self.assertEqual(conductor.local.history, [{"role": "user", "content": "current chat only"}])
        self.assertNotIn("old late reply", conductor._policy())

    def test_queued_text_from_previous_chat_is_dropped_after_reset(self):
        conductor, _ = self.make_conductor()
        queued = []
        conductor._background = lambda fn, *args: queued.append((fn, args))
        conductor.inject_text_turn("old queued text", origin="mac_text")
        conductor.reset()
        with patch.object(conductor, "_submit") as submit:
            fn, args = queued.pop(0)
            fn(*args)
            submit.assert_not_called()
            conductor.inject_text_turn("new chat text", origin="mac_text")
            fn, args = queued.pop(0)
            fn(*args)
            self.assertEqual(submit.call_args.args[1], "new chat text")

    def test_speech_started_in_old_chat_cannot_be_committed_in_new_chat(self):
        from violet_voice.listener import ListenEvent
        conductor, _ = self.make_conductor()
        conductor.on_listen(ListenEvent("speech_start"))
        conductor.reset()
        with patch.object(conductor, "inject_text_turn") as inject:
            conductor.on_listen(ListenEvent("turn_end", text="old speech transcript"))
            inject.assert_not_called()
            conductor.on_listen(ListenEvent("speech_start"))
            conductor.on_listen(ListenEvent("turn_end", text="new speech transcript"))
            inject.assert_called_once_with("new speech transcript", origin="phone", route=None)

    def test_two_phone_workers_keep_context_separate(self):
        first, _ = self.make_conductor()
        second, _ = self.make_conductor()
        first.set_conversation_context([{"user": True, "text": "phone A only"}])
        second.set_conversation_context([{"user": True, "text": "phone B only"}])
        self.assertNotIn("phone B only", first._policy())
        self.assertNotIn("phone A only", second._policy())
        first.set_conversation_context([], reset=True)
        self.assertEqual(first.local.history, [])
        self.assertEqual(second.local.history, [{"role": "user", "content": "phone B only"}])


class TestBuildTaskIsolation(unittest.TestCase):
    def setUp(self):
        self.agent = VioletConductor(phone=Mock(), bus=Mock(), speaker=None,
                                     transcripts=Mock(), client_factory=Mock())
        self.agent.bridge = Mock()

    def tool(self, name, **arguments):
        return self.agent._conversation_tool(name, arguments)[0]

    def test_new_build_does_not_steer_an_active_build(self):
        first = self.tool("build_app", request="Build a music app")
        second = self.tool("build_app", request="Build a video app")
        self.assertEqual(second["reason"], "build_busy")
        self.assertEqual(second["active_task_id"], first["task_id"])
        self.assertNotIn("task_id", second)
        self.agent.bridge.send.assert_called_once_with("build", task=first["task_id"], request="Build a music app")
        self.assertEqual(self.agent.tasks[first["task_id"]].updates, [])

    def test_simultaneous_new_requests_start_only_one_build(self):
        ready = Barrier(2, timeout=5)

        def request(goal):
            ready.wait()
            return self.tool("build_app", request=goal)

        with ThreadPoolExecutor(max_workers=2) as workers:
            results = list(workers.map(request, ("Build a music app", "Build a video app")))
        started, busy = sorted(results, key=lambda result: not result["ok"])
        self.assertTrue(started["ok"])
        self.assertEqual(busy["reason"], "build_busy")
        self.assertEqual(busy["active_task_id"], started["task_id"])
        self.assertEqual(self.agent.bridge.send.call_count, 1)
        self.assertEqual(len(self.agent.tasks), 1)

    def test_only_an_explicit_update_reaches_the_running_build(self):
        first = self.tool("build_app", request="Build a music app")
        task_id = first["task_id"]
        result = self.tool("update_task", task_id=task_id, instruction="Add a shuffle button")
        self.assertEqual(result["task_id"], task_id)
        self.agent.bridge.send.assert_called_with("build_update", task=task_id, instruction="Add a shuffle button")

    def test_update_of_finished_build_does_not_create_a_new_build(self):
        first = self.tool("build_app", request="Build a music app")
        self.agent.build_done(first["task_id"], "done", "Installed")
        self.agent.bridge.reset_mock()
        result = self.tool("update_task", task_id=first["task_id"], instruction="Add a shuffle button")
        self.assertEqual(result["reason"], "build_finished")
        self.assertEqual(result["task_id"], first["task_id"])
        self.agent.bridge.send.assert_not_called()

        revision = self.tool("build_app", request="Add a shuffle button to the music app")
        self.assertNotEqual(revision["task_id"], first["task_id"])
        self.agent.bridge.send.assert_called_once_with("build", task=revision["task_id"],
                                                      request="Add a shuffle button to the music app")


class TestTextNormAndLocalUpdates(unittest.TestCase):
    def test_speakable_strips_chariot_and_github_urls(self):
        from violet_voice.textnorm import speakable

        url = "https://af5e6395ec133947d0faa3e4dcbe1b6418725f119.apps.chariots.sh"
        out = speakable(f"Published backend revision 1 at {url}. Installed Tally.")
        self.assertNotIn("https", out.lower())
        self.assertNotIn("chariots", out.lower())
        self.assertNotIn("133947", out)
        self.assertEqual(out, "Published backend revision one. Installed Tally.")

        gh = speakable("Shared at https://github.com/owner/app.")
        self.assertEqual(gh, "Shared.")

        md = speakable("Check [the site](https://example.com) at 6:30 PM.")
        self.assertEqual(md, "Check the site at six thirty P M.")

    def test_find_existing_app_loads_workspace_code_and_caps(self):
        import tempfile
        from pathlib import Path

        mac_root = Path(__file__).resolve().parents[3]
        if str(mac_root) not in sys.path:
            sys.path.insert(0, str(mac_root))
        from violet_builder.harness import find_existing_app

        with tempfile.TemporaryDirectory() as tmp:
            ws = Path(tmp)
            app = ws / "python" / "scorekeep"
            app.mkdir(parents=True)
            (app / "app.txt").write_text("Score Keeper\n")
            (app / "main.py").write_text("print('v1')\n")
            (app / "manifest.txt").write_text("caps: net audio-out\n")

            found = find_existing_app(ws, "Update my Score Keeper app to add a reset button")
            self.assertIsNotNone(found)
            self.assertEqual(found["name"], "scorekeep")
            self.assertEqual(found["title"], "Score Keeper")
            self.assertEqual(found["lang"], "python")
            self.assertEqual(found["caps"], ["net", "audio-out"])
            self.assertIn("print('v1')", found["code"])

            self.assertIsNone(find_existing_app(ws, "Make me a weather app"))


if __name__ == "__main__":
    unittest.main()
