"""Violet voice server entrypoint for Violet Agent (macOS).

Launched by VoiceAgent.swift inside build/voice-env/bin/python:

    $VOICE_ENV/bin/python companion/mac/voice/violet_voice/host.py --profile DIR [options]

Runs the local MLX audio pipeline (Silero VAD, Nemotron/Parakeet ASR, Smart-Turn,
Phonon TTS), manages voice identity, transcripts, and journal, and routes turns to:
  - Local Inkling 2 Mini on NanoServer (--local-only --nano-port PORT)
  - ChatGPT through Codex CLI (--assistant codex)
  - Google Antigravity through Antigravity CLI (--assistant antigravity)

Communicates with Violet Agent over length-prefixed stdin/stdout frames (frames.py).
"""
from __future__ import annotations

import argparse
import base64
import contextlib
import itertools
import json
import os
import queue
import signal
import sqlite3
import sys
import threading
import time
import traceback
from contextlib import closing
from pathlib import Path

os.environ.setdefault("HF_HUB_OFFLINE", "1")

HERE = Path(__file__).resolve().parent
VOICE_ROOT = HERE.parent
MAC_ROOT = VOICE_ROOT.parent
sys.path.insert(0, str(VOICE_ROOT))
sys.path.insert(0, str(MAC_ROOT))

from violet_voice import frames  # noqa: E402

QUIET = {"vad", "level", "stats"}


class Bridge:
    """Calls from the voice server to Violet Agent, answered by an 'answer' command."""

    def __init__(self):
        self._ids = itertools.count(1)
        self._waiting: dict[int, tuple[threading.Event, dict]] = {}
        self._lock = threading.Lock()

    def send(self, ev, **data):
        frames.event(ev=ev, **data)

    def call(self, name, args, timeout=20.0):
        cid = next(self._ids)
        done, box = threading.Event(), {}
        with self._lock:
            self._waiting[cid] = (done, box)
        frames.event(ev="call", id=cid, name=name, args=args)
        if not done.wait(timeout):
            with self._lock:
                self._waiting.pop(cid, None)
            return {"ok": False, "reason": "Violet Agent did not answer"}
        return box.get("result", {"ok": False})

    def answer(self, cid, result):
        with self._lock:
            waiting = self._waiting.pop(int(cid), None)
        if waiting:
            waiting[1]["result"] = result
            waiting[0].set()


def seed_identity(profile: Path, name: str | None, voice: str | None) -> None:
    path = profile / "identity.json"
    if path.exists() or not (name or voice):
        return
    data = {k: v for k, v in (("name", name), ("voice", voice)) if v}
    path.write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
    os.chmod(path, 0o600)


def recent_conversation(directory: Path, conversation: str | None = None) -> list[dict[str, object]]:
    """Read one explicitly identified conversation's redacted sent/heard messages."""
    if not conversation:
        return []
    path = directory.expanduser() / "conversations.sqlite3"
    if not path.is_file():
        return []
    try:
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1)) as db:
            rows = db.execute(
                """
                SELECT kind, data FROM events
                WHERE conversation = ? AND session = 'conversation' AND kind IN ('user_message', 'assistant_heard')
                ORDER BY seq DESC LIMIT 200
                """, (conversation,)
            ).fetchall()
        history = []
        for kind, data in reversed(rows):
            fields = json.loads(data)
            text = fields.get("text") if isinstance(fields, dict) else None
            if isinstance(text, str) and text.strip():
                history.append({"user": kind == "user_message", "text": text})
        return history
    except (OSError, sqlite3.Error, ValueError) as exc:
        print(f"[violet] could not restore conversation: {type(exc).__name__}", file=sys.stderr)
        return []


def startup_failure(exc: Exception, *, local_only: bool, assistant: str) -> str:
    """What the owner reads when the voice server cannot start."""
    from violet_voice.codex_client import NodeMissing

    if isinstance(exc, NodeMissing):  # name the missing program, and leave the ChatGPT login out of it
        return "Violet Agent could not find Node.js on this Mac. Install the latest Violet Agent, then try again."
    if local_only or isinstance(exc, FileNotFoundError):  # some other missing file is not the login's fault either
        return f"Local Inkling voice startup failed: {type(exc).__name__}. See voice.log."
    if assistant == "antigravity":
        return f"startup failed: {type(exc).__name__}; check Google Antigravity sign-in (`agy login`)"
    msg = f"startup failed: {type(exc).__name__}; check Codex ChatGPT login"
    return msg + (" and Terra Fast availability" if assistant != "codex" else "")


def journal_dir(profile: Path) -> Path:
    """Use profile/journal (migrating legacy profile/rosie-life if present)."""
    target = profile / "journal"
    legacy = profile / "rosie-life"
    if not target.exists() and legacy.exists():
        with contextlib.suppress(OSError):
            legacy.rename(target)
    return target if target.exists() or not legacy.exists() else legacy


class VoiceServer:
    """Owns the local voice pipeline, phone proxy, journal, and conversation conductor."""

    def __init__(
        self,
        profile: Path,
        *,
        voice: str | None,
        local_only: bool,
        nano_port: int,
        phone_control: bool,
        bridge: Bridge,
        model_socket: str | None = None,
        on_model_disconnect=None,
        emulator_tools: bool = False,
        assistant: str | None = None,
        require_conversation: bool = False,
        account_since: float | None = None,
    ):
        from violet_voice.bus import Bus
        from violet_voice.phone import VioletPhone
        from violet_voice.transcripts import Transcripts
        from violet_voice.transport import PhoneTransport
        from violet_voice.voice_identity import IdentityStore, VoiceIdentity

        self.profile = profile
        self.assistant = assistant or ("local" if local_only else "codex")
        if self.assistant not in ("local", "hybrid", "codex", "antigravity") or (local_only and self.assistant != "local"):
            raise ValueError("Invalid assistant selection")
        self.local_only = self.assistant == "local"
        self.nano_port = nano_port
        self.phone_control = phone_control
        self.emulator_tools = bool(emulator_tools)
        self.bridge = bridge
        self.bus = Bus()
        self.identity = VoiceIdentity(IdentityStore(profile))
        self.voice = self.identity.startup_voice(voice)
        self.transcripts = Transcripts(profile / "transcripts")
        self.transport = PhoneTransport()
        self.phone = VioletPhone(
            lambda name, args: bridge.call(name, args, timeout=120 if name == "emulator_capability" else 25)
        )
        self.phone.listeners.append(self._on_phone)

        self.runtime = None
        self.listener = None
        self.speaker = None
        self.conductor = None
        self.model_socket = model_socket
        self.on_model_disconnect = on_model_disconnect
        self.models = None
        self.local_model_runtime = None
        self._audio_lock = threading.Lock()
        self.speak_mac_replies = False
        self.ready = False
        self._stopping = threading.Event()
        self._load_s: dict[str, float] = {}
        self._conversation_lock = threading.RLock()
        self._conversation_ready = threading.Event()
        self._conversation_lines = []
        self._conductor_started = False
        self.require_conversation = require_conversation
        self.account_since = account_since
        self._chat_lock = threading.Lock()
        self._chat_route = None

    def set_chat_model(self, model, effort=None, seq=None) -> None:
        """The owner's cloud model and level. Each turn takes the choice in force when it is accepted.
        An unusable choice clears it: turns are then refused, never sent on an earlier one."""
        if self.assistant not in ("codex", "antigravity"):
            return
        valid = isinstance(model, str) and 0 < len(model) <= 200 and (effort is None or isinstance(effort, str))
        route = {"model": model, "effort": effort} if valid else None
        with self._chat_lock:
            self._chat_route = route
        self.bus.emit("chat_model", seq=seq, **(route or {"model": None, "effort": None}))

    def chat_route(self) -> dict | None:
        with self._chat_lock:
            return dict(self._chat_route) if self._chat_route else None

    def set_conversation(self, lines) -> None:
        if not isinstance(lines, list) or any(
            not isinstance(row, dict) or type(row.get("user")) is not bool
            or not isinstance(row.get("text"), str) for row in lines
        ):
            raise ValueError("Invalid conversation context")
        # "private": for the model on this Mac only; ChatGPT never gets it (it was said under another account)
        history = [{"user": row["user"], "text": row["text"], **({"private": True} if row.get("private") is True else {})}
                   for row in lines if row["text"].strip()]
        with self._conversation_lock:
            if self.conductor is not None and self._conductor_started:
                was_ready = self.ready
                self.ready = False
                self.conductor.set_conversation_context(history, reset=True)
                self.ready = was_ready
            self._conversation_lines = history
            self._conversation_ready.set()

    def submit_text(self, text: str, *, origin: str = "phone", route: dict | None = None) -> None:
        with self._conversation_lock:
            if self.ready and self.conductor is not None:
                self.conductor.inject_text_turn(text, origin=origin, route=route)

    def _step(self, name: str, detail: str, fn):
        self.bus.emit("status", state="loading", detail=detail)
        t = time.monotonic()
        result = fn()
        self._load_s[name] = round(time.monotonic() - t, 2)
        print(f"[violet] {name}: {self._load_s[name]:.1f} s", flush=True)
        return result

    def _load_voice(self):
        try:
            self.speaker.load(self.voice)
        except (ValueError, RuntimeError) as exc:
            if self.voice == "zoey":
                raise
            print(f"[violet] saved voice {self.voice} could not be loaded ({type(exc).__name__}); using zoey", flush=True)
            self.voice = "zoey"
            self.speaker.load(self.voice)

    def start(self) -> None:
        self.bus.emit("status", state="loading", detail="Starting the local voice runtime")
        threading.Thread(target=self._load, name="voice-loader", daemon=True).start()

    def _load(self) -> None:
        t0 = time.monotonic()
        from violet_voice.local_inkling import InklingUnavailable, LocalInklingChat

        try:
            if self.assistant not in ("codex", "antigravity") and not self.nano_port:
                raise InklingUnavailable("No local model server was configured")
            from violet_voice.codex_client import CodexClient
            from violet_voice.conductor import LocalInklingConductor, VioletConductor
            from violet_voice.listener import Listener
            from violet_voice.runtime import Runtime
            from violet_voice.speaker import Speaker

            from violet_voice.model_daemon import Engine, Session, SpeechModels, WorkerConnection

            if self.model_socket:
                self.models = WorkerConnection.connect(self.model_socket, on_disconnect=self.on_model_disconnect)
            else:  # Standalone voice server outside the companion.
                self.local_model_runtime = Runtime()
                self.models = Session(Engine(self.local_model_runtime, SpeechModels()))
            self.runtime = rt = Runtime(gpu=False)
            self.listener = Listener(rt, self.bus, on_event=self._on_listen, models=self.models)
            self._step("listener", "Loading speech detection and transcription", self.listener.load)
            self.speaker = Speaker(rt, self.bus, self.transport, self.models)
            self.speaker.on_audible = self.listener.set_assistant_audible
            self._step("speaker", f"Loading voice ({self.voice})", self._load_voice)
            self.identity.loaded(getattr(self.speaker, "voice", None) or self.voice)

            life = None
            if not self.local_only:
                from violet_voice.life_world import WorldLife, WorldStore

                try:
                    life = WorldLife(WorldStore(journal_dir(self.profile), account_since=self.account_since))
                except Exception:
                    life = None
                    self.bus.emit("warning", message="Journal storage is unavailable; background journal is disabled.")

            conductor_cls = LocalInklingConductor if self.local_only else VioletConductor
            conductor_kwargs = dict(identity=self.identity, life=life)
            if self.assistant == "antigravity":
                conductor_kwargs["client_factory"] = lambda on_event: CodexClient(on_event, provider="antigravity")
                conductor_kwargs["model"] = "gemini-4-hydrogen"
            conductor = conductor_cls(
                self.phone,
                self.bus,
                self.speaker,
                self.transcripts,
                **conductor_kwargs,
            )
            conductor.bridge = self.bridge
            conductor.assistant = self.assistant
            conductor.phone_control = self.phone_control
            conductor.emulator_tools = self.emulator_tools
            conductor.set_speak_mac_replies(self.speak_mac_replies)

            def exec_tool(name, args):
                if name == "look_at_screen":
                    try:
                        png = self.phone.screenshot_png()
                        if png:
                            return {"ok": True, "png_b64": base64.b64encode(png).decode("ascii")}
                        return {
                            "ok": False,
                            "status": getattr(self.phone, "look_status", "") or "unavailable",
                            "error": getattr(self.phone, "look_error", "") or "No screenshot available",
                        }
                    except Exception as exc:
                        return {"ok": False, "error": str(exc)}
                res, _ = conductor._conversation_tool(name, args)
                return res

            if self.assistant not in ("codex", "antigravity"):
                conductor.local = LocalInklingChat(
                    system=conductor.local_system,
                    port=self.nano_port,
                    history=[],
                    local_only=self.local_only,
                    emulator_tools=self.emulator_tools,
                    tool_executor=exec_tool,
                    log=lambda line: print(line, flush=True),
                )

            self.conductor = conductor
            if conductor.local is not None:
                self._step("inkling", "Checking Inkling 2 Mini", conductor.local.start)
            if self.require_conversation and not self._conversation_ready.wait(15):
                raise RuntimeError("Active conversation context was not supplied")
            self._step("conductor", "Starting conversation engine", self._start_conductor)

            self.transport.on_mic = self.listener.push
            self.transport.on_client = self._on_client
            with self._audio_lock:
                if self._stopping.is_set():
                    return
                self.ready = True
                if self.transport.online:
                    self.listener.start()
            seconds = round(time.monotonic() - t0, 1)
            print(f"[violet] voice server ready in {seconds} s", flush=True)
            self.bus.emit("ready", seconds=seconds, load_s=dict(self._load_s))
        except InklingUnavailable:
            traceback.print_exc()
            self.bus.emit("inkling_unavailable")
        except Exception as exc:
            traceback.print_exc()
            msg = startup_failure(exc, local_only=self.local_only, assistant=self.assistant)
            from violet_voice.codex_conductor import TURN_FAILURES

            if str(exc) not in TURN_FAILURES:  # the conductor already gave the reason by its code: do not hide it
                self.bus.emit("error", message=msg)
            from violet_voice.codex_client import NodeMissing

            missing = isinstance(exc, NodeMissing)
            self.bus.emit("status", state="loading",
                          detail=msg if missing else f"Startup failed ({type(exc).__name__}); see voice.log")

    def _start_conductor(self) -> None:
        if self._stopping.is_set():
            return
        with self._conversation_lock:
            self.conductor.set_conversation_context(self._conversation_lines)
            self.conductor.start()
            self._conductor_started = True

    def shutdown(self) -> None:
        if self._stopping.is_set():
            return
        self._stopping.set()
        for obj, method in (
            (self.listener, "stop"),
            (self.conductor, "stop"),
            (self.transport, "stop"),
            (self.runtime, "stop"),
            (self.models, "close"),
            (self.local_model_runtime, "stop"),
        ):
            if obj is not None and hasattr(obj, method):
                with contextlib.suppress(Exception):
                    getattr(obj, method)()
        with contextlib.suppress(Exception):
            self.phone.close()

    def set_speak_mac_replies(self, enabled: bool) -> None:
        self.speak_mac_replies = bool(enabled)
        if self.conductor is not None:
            self.conductor.set_speak_mac_replies(self.speak_mac_replies)

    def set_online(self, online):
        with self._audio_lock:
            if self._stopping.is_set() or online == self.transport.online:
                return
            self.transport.set_online(online)
            self.phone.set_connected(online)
            if self.ready:
                if online:
                    self.listener.start()
                else:
                    self.speaker.stop()
                    self.listener.stop()
                    # End a speech-start/duck that did not reach an endpoint.
                    from violet_voice.listener import ListenEvent
                    self.conductor.on_listen(ListenEvent("noise"))

    def _on_listen(self, ev) -> None:
        route = self.chat_route()  # at the end of speech, not after a chat switch this may wait for
        with self._conversation_lock:
            if self.ready and self.conductor is not None:
                self.conductor.on_listen(ev, route=route)

    def _on_phone(self, what: str, info: dict | None = None) -> None:
        if self.conductor is not None:
            self.conductor.on_phone(what, info or {})

    def _on_client(self, msg: dict) -> None:
        if self.speaker is not None:
            self.speaker.on_client(msg)
        hook = getattr(self.conductor, "on_client", None)
        if hook is not None:
            hook(msg)


def intake(server: VoiceServer, source, pending: queue.Queue) -> None:
    """Read frames as they arrive. A model choice applies at once and stamps each typed turn after it; everything
    else waits its turn in ``pending``, where a chat switch can take seconds. Ends with None."""
    for kind, body in source:
        c = None
        if kind != frames.MIC:
            try:
                c = json.loads(body)
            except ValueError:
                continue
            if not isinstance(c, dict):
                continue
            if c.get("cmd") == "chat_model":
                server.set_chat_model(c.get("model"), c.get("effort"), c.get("seq"))
                continue
            if c.get("cmd") == "text":
                c["route"] = server.chat_route()
        pending.put((kind, body, c))
    pending.put(None)


def main() -> int:
    frames.take_stdout()
    ap = argparse.ArgumentParser(description="Violet voice server for the VioletOS phone")
    ap.add_argument("--profile", type=Path, required=True, help="Profile directory: identity, journal, transcripts")
    ap.add_argument("--model-socket", help="Connect to the companion's shared speech models")
    ap.add_argument("--name", help="Assistant name for a new profile")
    ap.add_argument("--voice", help="Voice name for a new profile")
    ap.add_argument("--no-phone-control", action="store_true", help="Withhold phone_task and look_at_screen")
    ap.add_argument("--emulator-tools", action="store_true", help="Expose emulator_capability tool whenever the Preview emulator is available")
    ap.add_argument("--local-only", action="store_true", help="Use local Inkling 2 Mini for every turn (no Codex CLI)")
    ap.add_argument("--assistant", choices=("local", "hybrid", "codex", "antigravity"), help="Explicit provider for every typed and voice turn")
    ap.add_argument("--conversation-context-required", action="store_true", help="Wait for the host's active chat context before accepting turns")
    ap.add_argument("--account-since", type=float, help="When the signed-in ChatGPT account took over from another one, "
                    "for a journal that has not recorded an account yet")
    ap.add_argument(
        "--nano-port",
        type=int,
        default=int(os.environ.get("VIOLET_NANO_PORT", "0")),
        help="Loopback port of the local Inkling 2 Mini server",
    )
    a = ap.parse_args()

    local_only = a.local_only or os.environ.get("VIOLET_LOCAL_ONLY", "0") == "1"
    if a.assistant in ("codex", "hybrid", "antigravity") and local_only:
        ap.error("Cloud access conflicts with local-only mode")
    if a.assistant is not None:
        local_only = a.assistant == "local"
    emulator_tools = bool(a.emulator_tools or os.environ.get("VIOLET_EMULATOR_CAPABILITY") == "1")
    nano_port = a.nano_port or int(os.environ.get("VIOLET_NANO_PORT", "0"))
    profile = a.profile.expanduser()
    profile.mkdir(parents=True, exist_ok=True, mode=0o700)
    os.environ["VIOLET_VOICE_CONFIG_DIR"] = str(profile)
    if a.model_socket:
        os.environ["VIOLET_TRANSCRIPT_DIR"] = str(profile / "transcripts")
    else:
        os.environ.setdefault("VIOLET_TRANSCRIPT_DIR", str(profile / "transcripts"))
    seed_identity(profile, a.name, a.voice)

    bridge = Bridge()
    stop_event = threading.Event()
    server = VoiceServer(
        profile,
        voice=a.voice,
        local_only=local_only,
        nano_port=nano_port,
        phone_control=not a.no_phone_control,
        bridge=bridge,
        model_socket=a.model_socket,
        on_model_disconnect=stop_event.set,
        emulator_tools=emulator_tools,
        assistant=a.assistant,
        require_conversation=a.conversation_context_required,
        account_since=a.account_since,
    )
    server.bus.subscribe(lambda msg: msg.get("kind") in QUIET or frames.event(ev="bus", msg=msg))

    def handle_signal(_signum, _frame):
        stop_event.set()

    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)

    def commands():
        for kind, body, c in iter(pending.get, None):
            if kind == frames.MIC:
                if server.transport.online:
                    server.transport.mic(body)
                continue
            cmd = c.get("cmd")
            conductor = server.conductor
            if cmd == "phone":
                server.set_online(bool(c.get("online")))
            elif cmd == "client":
                server.transport.report(c.get("msg") or {})
            elif cmd == "speak_mac_replies":
                server.set_speak_mac_replies(bool(c.get("on", False)))
            elif cmd == "conversation":
                try:
                    server.set_conversation(c.get("lines"))
                except Exception:
                    server.ready = False
                    traceback.print_exc()
                    server.bus.emit("error", message="The active chat could not be prepared. Restart the assistant to try again.")
                    server.bus.emit("status", state="loading", detail="Active chat setup failed")
            elif cmd == "text" and conductor is not None:
                origin = str(c.get("origin") or "phone")
                server.submit_text(str(c.get("text", "")), origin=origin, route=c["route"])
            elif cmd == "interrupt" and conductor is not None:
                conductor._background(conductor._interrupt_reply, "phone tap")
            elif cmd == "rename" and conductor is not None and conductor.identity is not None:
                result = conductor.identity.rename(str(c.get("name", "")))
                if result.get("ok"):
                    server.bus.emit("assistant_name", name=result["name"])
            elif cmd == "instructions" and conductor is not None:
                try:
                    server.bus.emit("instruction_settings", **conductor.instruction_settings())
                except (OSError, ValueError) as exc:
                    server.bus.emit("instruction_error", message=str(exc))
            elif cmd == "answer":
                bridge.answer(c.get("id"), c.get("result") or {})
            elif cmd == "build_progress" and conductor is not None:
                conductor.build_progress(c.get("task"), c.get("detail", ""))
            elif cmd == "slow_build" and conductor is not None:
                conductor.announce_slow_build(c.get("task"), c.get("text", ""))
            elif cmd == "build_done" and conductor is not None:
                conductor.build_done(c.get("task"), c.get("status", "failed"), c.get("result", ""))
        stop_event.set()

    pending = queue.Queue()
    threading.Thread(target=intake, args=(server, frames.frames(), pending), name="violet-frames", daemon=True).start()
    threading.Thread(target=commands, name="violet-commands", daemon=True).start()
    print(f"[violet] voice server; profile {profile}; mode={server.assistant}", flush=True)
    server.start()
    while not stop_event.wait(0.5):
        pass
    server.shutdown()
    return 0


if __name__ == "__main__":
    sys.exit(main())
