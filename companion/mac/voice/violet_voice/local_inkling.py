"""Violet's local conversation & tool-use engine powered by Inkling 2 Mini on nanoattention.

Handles normal local conversation, and in `local_only=True` mode handles ALL turns
(conversation + VioletOS tools + multimodal screen inspection) with zero Codex CLI dependency.
"""
from __future__ import annotations

import base64
import json
import os
import re
import threading
import time
import urllib.error
import urllib.request
from typing import Callable

_THINK_BLOCK_RE = re.compile(r"<\|content_thinking\|>.*?(?:<\|end_message\|>|$)", re.DOTALL)
_CTRL_TAG_RE = re.compile(r"<\|[^|>]+\|>")
_TOOL_INTENT_RE = re.compile(
    r"\b("
    r"app|apps|build|make me|create|modify|edit|change my|update my|"
    r"open|launch|start|close|remove|delete|uninstall|list|installed|"
    r"share|publish|github|search|find|"
    r"screen|screenshot|display|look at|what'?s on|what is on|showing|read the|"
    r"layout|overlap|cut off|clipped|button|looks like|see my|what do you see|notch|"
    r"stopwatch|settings|music|timer|calculator|counter|weather|tracker"
    r")\b",
    re.IGNORECASE,
)


_APP_RETRY_RE = re.compile(
    r"^\s*(?:okay[, ]+)?(?:(?:can|could|would) you )?(?:please )?"
    r"(?:(?:retry|rebuild) [^.!?]*\bapp|try [^.!?]*\bapp again)"
    r"(?:[, ]+please)?[.!?]?\s*$",
    re.IGNORECASE,
)


_EMULATOR_INTENT_RE = re.compile(r"\b(emulator|qemu|reboot|logs?|initfs)\b", re.IGNORECASE)


# A request to revise an app can omit every tool keyword ("make the puzzle game brighter").
# Keep this narrower than needs_tools: merely mentioning an app is still ordinary chat.
_APP_EDIT_RE = re.compile(
    r"^(?:(?:okay|hey|violet|please)[, ]+)*(?:(?:can|could|would|will) you (?:please )?)?"
    r"(?:(?:change|update|edit|modify|fix|redesign|improve|customize)\b|"
    r"make (?:the|my|our|this|that)\b|add\b[^.!?]{1,120}\bto\b)"
    r"[^.!?]{0,120}\b(?:game|app)\b",
    re.IGNORECASE,
)


def _app_edit_turn(text: str, history: list[dict]) -> bool:
    if _APP_EDIT_RE.search(text):
        return True
    # A short answer to a revision question can be just a color. Don't carry
    # this route past a topic change, a completed edit or a chat reset.
    if len(history) < 2 or not text or len(text.split()) > 16 or "?" in text:
        return False
    if re.match(r"(?:never ?mind|forget it|thanks?|thank you|hello|hi|tell me|what|why|how)\b", text, re.I):
        return False
    previous = history[-1]["content"].strip()
    if not (previous.endswith("?") or re.search(r"\bask\b.*\bwhat\b.*\bchang(?:e|ed)\b", previous, re.I)):
        return False
    # On reopening a stuck chat, the same clarification may already have
    # followed several answers. Only look through that exact repeated reply.
    for i in range(len(history) - 1, 0, -2):
        request, reply = history[i - 1], history[i]
        if reply["role"] != "assistant" or request["role"] != "user" or reply["content"].strip() != previous:
            break
        if _APP_EDIT_RE.search(request["content"].strip()):
            return True
    return False


def needs_tools(text: str, history: list[dict] | None = None, emulator_tools: bool = False) -> bool:
    """Fast intent check: pure conversation skips tool schemas so nano_server force-prefills
    `<|message_model|><|content_text|>` (zero thinking tokens, ~300-480ms warm turns)."""
    if _TOOL_INTENT_RE.search(text or ""):
        return True
    if emulator_tools and _EMULATOR_INTENT_RE.search(text or ""):
        return True
    # Short confirmations ("yes", "go ahead", "do it") right after assistant asked to confirm a tool action
    if history and len(history) >= 1 and history[-1].get("role") == "assistant":
        prev = (history[-1].get("content") or "").lower()
        if any(k in prev for k in ("remove", "delete", "sure you want", "publish", "share", "build")):
            if re.search(r"\b(yes|yeah|yep|sure|go ahead|do it|confirm|ok|okay)\b", (text or "").lower()):
                return True
    return False


def sanitize_inkling_text(text: str) -> str:
    """Strip any leaked Inkling `<|content_thinking|>...` blocks or `<|...|>` control tokens."""
    if not text:
        return ""
    cleaned = _THINK_BLOCK_RE.sub("", text)
    cleaned = _CTRL_TAG_RE.sub("", cleaned)
    return cleaned.strip()


class _StreamSanitizer:
    """Incrementally strips `<|content_thinking|>...` and `<|...|>` tokens from SSE deltas."""

    def __init__(self, emit: Callable[[str], None]):
        self._emit = emit
        self._buf = ""
        self._in_thinking = False
        self._emitted_text = False
        self._done = False

    def feed(self, chunk: str) -> None:
        if not chunk or self._done:
            return
        self._buf += chunk
        while self._buf and not self._done:
            if self._in_thinking:
                end = self._buf.find("<|end_message|>")
                if end != -1:
                    self._buf = self._buf[end + len("<|end_message|>"):]
                    self._in_thinking = False
                    continue
                keep = self._buf[-15:]
                self._buf = keep if "<" in keep else ""
                return
            tag_start = self._buf.find("<|")
            if tag_start == -1:
                if self._buf.endswith("<"):
                    safe, self._buf = self._buf[:-1], "<"
                else:
                    safe, self._buf = self._buf, ""
                if safe:
                    self._emitted_text = True
                    self._emit(safe)
                return
            if tag_start > 0:
                self._emitted_text = True
                self._emit(self._buf[:tag_start])
                self._buf = self._buf[tag_start:]
            tag_end = self._buf.find("|>")
            if tag_end == -1:
                return
            tag = self._buf[:tag_end + 2]
            self._buf = self._buf[tag_end + 2:]
            if tag == "<|content_thinking|>":
                self._in_thinking = True
            elif tag == "<|end_message|>" and self._emitted_text:
                # End of the model's visible text turn: ignore any trailing duplicate block
                self._done = True
                self._buf = ""
                return

    def flush(self) -> None:
        if not self._done and not self._in_thinking and self._buf and not self._buf.startswith("<|"):
            self._emit(self._buf)
        self._buf = ""

class _ChatRoute:
    """Read the optional routing line before forwarding any speech."""
    def __init__(self, emit: Callable[[str], None]):
        self.emit = emit
        self.route = None
        self.prefix = ""

    def feed(self, piece: str) -> None:
        if self.route is not None:
            if self.route == "chat":
                self.emit(piece)
            return

        self.prefix += piece
        first, newline, rest = self.prefix.lstrip().partition("\n")
        heading = first.strip().lower()
        if newline:
            if heading == "route: codex":
                self.route = "codex"
            else:
                self.route = "chat"
                visible = rest if heading == "route: chat" else self.prefix
                if visible:
                    self.emit(visible)
            self.prefix = ""
        elif not any(marker.startswith(heading) for marker in ("route: chat", "route: codex")):
            self.route = "chat"
            self.emit(self.prefix)
            self.prefix = ""

    def finish(self) -> None:
        if self.route is None and self.prefix.strip().lower() == "route: codex":
            self.route = "codex"


DEFAULT_PORT = int(os.environ.get("VIOLET_NANO_PORT", "8080"))
DEFAULT_MODEL = os.environ.get("VIOLET_NANO_MODEL", "flint")
MAX_HISTORY_TURNS = 24

VIOLET_LOCAL_TOOLS = [
    {"type": "function", "function": {
        "name": "find_apps",
        "description": "Search GitHub for public VioletOS apps tagged with violetos.",
        "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]},
    }},
    {"type": "function", "function": {
        "name": "build_app",
        "description": "Build a new app for the owner's VioletOS phone, or modify an existing one.",
        "parameters": {"type": "object", "properties": {"request": {"type": "string"}}, "required": ["request"]},
    }},
    {"type": "function", "function": {
        "name": "open_app",
        "description": "Open an installed app on the VioletOS phone.",
        "parameters": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
    }},
    {"type": "function", "function": {
        "name": "list_apps",
        "description": "List apps installed on the VioletOS phone.",
        "parameters": {"type": "object", "properties": {}},
    }},
    {"type": "function", "function": {
        "name": "remove_app",
        "description": "Remove an installed app after the owner explicitly confirmed removal.",
        "parameters": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
    }},
    {"type": "function", "function": {
        "name": "share_app",
        "description": "Publish a built app to GitHub when the owner asks to share it.",
        "parameters": {"type": "object", "properties": {
            "name": {"type": "string"},
            "description": {"type": "string"},
        }, "required": ["name"]},
    }},
    {"type": "function", "function": {
        "name": "look_at_screen",
        "description": "Capture and inspect the current phone screen.",
        "parameters": {"type": "object", "properties": {}},
    }},
]

EMULATOR_CAPABILITY_LOCAL_TOOL = {
    "type": "function",
    "function": {
        "name": "emulator_capability",
        "description": "Execute a typed VioletOS emulator capability when paired to the local emulator.",
        "parameters": {
            "type": "object",
            "properties": {
                "capability": {"type": "string"},
                "params": {"type": "object"},
            },
            "required": ["capability"],
        },
    },
}


def _models_healthy(port: int, model: str, timeout: float = 2.0) -> bool:
    url = f"http://127.0.0.1:{port}/v1/models"
    req = urllib.request.Request(url, headers={"Authorization": "Bearer local"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=timeout) as r:
            if r.status != 200:
                return False
            body = json.load(r)
            ids = [m.get("id") for m in (body.get("data") or []) if isinstance(m, dict)]
            return model in ids or bool(ids)
    except Exception:
        return False


def _chat_completion(port: int, payload: dict, timeout: float = 60.0, max_busy_retries: int = 8) -> dict:
    url = f"http://127.0.0.1:{port}/v1/chat/completions"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for attempt in range(max_busy_retries + 1):
        req = urllib.request.Request(
            url,
            data=json.dumps(payload).encode(),
            headers={"Content-Type": "application/json", "Authorization": "Bearer local"},
        )
        try:
            with opener.open(req, timeout=timeout) as r:
                return json.load(r)
        except urllib.error.HTTPError as exc:
            if exc.code in (429, 503) and attempt < max_busy_retries:
                time.sleep(min(0.4 * (1.6 ** attempt), 3.0))
                continue
            raise
    raise RuntimeError("Inkling completion retries exhausted")


def _chat_stream(port: int, payload: dict, on_delta: Callable[[str], None], cancelled: Callable[[], bool],
                 timeout: float = 60.0, max_busy_retries: int = 8) -> tuple[str, list[dict]]:
    """Stream SSE deltas from nanoattention for minimum time-to-first-spoken-word."""
    url = f"http://127.0.0.1:{port}/v1/chat/completions"
    stream_payload = dict(payload, stream=True)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for attempt in range(max_busy_retries + 1):
        if cancelled():
            return "", []
        req = urllib.request.Request(
            url,
            data=json.dumps(stream_payload).encode(),
            headers={"Content-Type": "application/json", "Authorization": "Bearer local"},
        )
        full = []
        tool_calls: dict[int, dict] = {}
        sanitizer = _StreamSanitizer(lambda s: (full.append(s), on_delta(s)))
        try:
            with opener.open(req, timeout=timeout) as r:
                for raw_line in r:
                    if cancelled():
                        break
                    line = raw_line.decode("utf-8", errors="ignore").strip()
                    if not line.startswith("data:"):
                        continue
                    data = line[5:].strip()
                    if data == "[DONE]":
                        break
                    try:
                        chunk = json.loads(data)
                    except ValueError:
                        continue
                    if chunk.get("error"):
                        raise RuntimeError("Inkling reported a streaming error")
                    delta = (chunk.get("choices") or [{}])[0].get("delta") or {}
                    text_part = delta.get("content")
                    if text_part:
                        sanitizer.feed(text_part)
                    for tc in delta.get("tool_calls") or []:
                        idx = tc.get("index", 0)
                        cur = tool_calls.setdefault(idx, {"id": tc.get("id", f"call_{idx}"), "type": "function",
                                                          "function": {"name": "", "arguments": ""}})
                        fn = tc.get("function") or {}
                        if fn.get("name"):
                            cur["function"]["name"] += fn["name"]
                        if fn.get("arguments"):
                            cur["function"]["arguments"] += fn["arguments"]
            sanitizer.flush()
            ordered_tools = [tool_calls[k] for k in sorted(tool_calls)]
            return sanitize_inkling_text("".join(full)), ordered_tools
        except urllib.error.HTTPError as exc:
            if exc.code in (429, 503) and attempt < max_busy_retries and not cancelled():
                time.sleep(min(0.4 * (1.6 ** attempt), 3.0))
                continue
            raise
    raise RuntimeError("Inkling stream retries exhausted")


class InklingBusy(RuntimeError):
    """The single inference slot is occupied, but the worker is healthy."""


class InklingUnavailable(RuntimeError):
    pass


class LocalInklingChat:
    """Drop-in replacement for LocalChat (Qwen) using Inkling 2 Mini on nanoattention.

    Implements the same `.ready`, `.start()`, `.turn(text, on_piece, cancelled)`,
    and `.record(user, reply)` interface used by `VioletConductor`, plus optional
    full local tool execution when `local_only=True`.
    """

    def __init__(
        self,
        system: Callable[[], str],
        *,
        port: int = DEFAULT_PORT,
        history: list[dict] | None = None,
        model: str = DEFAULT_MODEL,
        local_only: bool = False,
        emulator_tools: bool = False,
        tool_executor: Callable[[str, dict], dict] | None = None,
        log: Callable[[str], None] = print,
    ):
        self.system = system
        self.port = port
        self.model = model
        self.local_only = local_only
        self.emulator_tools = bool(emulator_tools)
        self.tool_executor = tool_executor
        self.log = log
        self.ready = threading.Event()
        self.history = [{"role": "user" if row["user"] else "assistant", "content": row["text"]}
                        for row in (history or [])[-2 * MAX_HISTORY_TURNS:]]
        self._lock = threading.Lock()

    def start(self) -> None:
        self.ready.clear()
        started = time.monotonic()
        startup_prompt = {
            "model": self.model,
            "messages": [{"role": "user", "content": "Say ok."}],
            "temperature": 0.0,
            "max_tokens": 8,
        }
        try:
            try:
                response = _chat_completion(self.port, startup_prompt, timeout=45.0)
            except urllib.error.HTTPError as exc:
                if exc.code in (429, 503) and _models_healthy(self.port, self.model):
                    # Shared single-slot Inkling server is alive and busy serving another tenant.
                    self.log(f"[violet] Inkling on port {self.port} is busy (HTTP {exc.code}) but healthy; marking ready")
                    self.ready.set()
                    return
                if exc.code != 502:
                    raise
                # The adapter discards the failed native session. Try once with a fresh worker.
                self.log("[violet] Inkling startup check failed; retrying with a fresh worker")
                response = _chat_completion(self.port, startup_prompt, timeout=45.0)
            if not isinstance(response["choices"][0]["message"], dict):
                raise ValueError("Inkling returned an invalid chat response")
        except Exception as exc:
            raise InklingUnavailable("Inkling 2 Mini did not respond to its startup check") from exc
        self.ready.set()
        self.log(f"[violet] Inkling 2 Mini ready on port {self.port} in {time.monotonic() - started:.1f}s")

    def reset(self) -> None:
        with self._lock:
            self.history.clear()

    def replace_history(self, lines: list[dict]) -> None:
        with self._lock:
            self.history = [
                {"role": "user" if row["user"] else "assistant", "content": row["text"]}
                for row in lines[-2 * MAX_HISTORY_TURNS:]
            ]

    def _trim(self) -> None:
        if len(self.history) > MAX_HISTORY_TURNS * 2:
            self.history = self.history[-MAX_HISTORY_TURNS * 2:]

    def _stream_reply(self, payload: dict, on_piece: Callable[[str], None],
                      cancelled: Callable[[], bool]) -> tuple[str | None, list[dict]]:
        # Inkling also counts reasoning against max_tokens. Give spoken replies room
        # to finish, and retry locally once if no visible answer made it out.
        for limit in (256, 512):
            if cancelled():
                break
            route = _ChatRoute(on_piece) if not self.local_only else None
            emit = route.feed if route is not None else on_piece
            content, calls = _chat_stream(self.port, {**payload, "max_tokens": limit}, emit, cancelled, timeout=45.0)
            if route is not None:
                route.finish()
                if route.route == "codex":
                    return None, []
                if route.route is None:
                    content = ""
                else:
                    content = re.sub(r"^route: chat\s*(?:\n|$)", "", content, count=1, flags=re.IGNORECASE)
            if content.strip() or calls:
                return content, calls
        return "", []

    def turn(self, text: str, on_piece: Callable[[str], None], cancelled: Callable[[], bool]) -> str | None:
        """Handle one user turn on Inkling 2 Mini.

        Returns None only when hybrid mode explicitly delegates to Codex.
        Otherwise streams the local reply to `on_piece` and returns it.
        """
        if not self.ready.is_set():
            raise InklingUnavailable("Inkling 2 Mini is not ready")
        with self._lock:
            if cancelled():
                return ""
            text = text.strip()
            edit = _app_edit_turn(text, self.history)
            if edit and not self.local_only:
                # Hand off before Inkling can speak or remember a speculative reply.
                return None
            sys_prompt = self.system()
            if self.local_only:
                sys_prompt += (
                    "\nReply in 1 short spoken sentence with plain words (no markdown, no lists, no follow-up questions). "
                    "When the user names an app to open, edit, or publish, call open_app, build_app, or share_app directly without calling list_apps first. "
                    "Only say an app build started after build_app returns ok. "
                    "Before calling remove_app, ask for spoken confirmation without calling any tool."
                )
            retry_app = self.local_only and self.tool_executor is not None and bool(_APP_RETRY_RE.search(text))
            if retry_app:
                sys_prompt += ("\nThe owner explicitly asked to retry an app build. Call build_app with the full app "
                               "requirements from this conversation. If you don’t know the requirements, ask for them.")
            messages = [{"role": "system", "content": sys_prompt}, *self.history, {"role": "user", "content": text}]
            use_tools = (self.local_only or self.tool_executor is not None) and (
                edit or needs_tools(text, self.history, emulator_tools=self.emulator_tools)
            )
            tools = (
                VIOLET_LOCAL_TOOLS + ([EMULATOR_CAPABILITY_LOCAL_TOOL] if self.emulator_tools else [])
                if use_tools
                else None
            )

            for _step in range(4):
                if cancelled():
                    return ""
                payload = {
                    "model": self.model,
                    "messages": messages,
                    "temperature": 0.0,
                    "max_tokens": 256,
                }
                if retry_app:
                    payload["tools"] = VIOLET_LOCAL_TOOLS
                    payload["tool_choice"] = {"type": "function", "function": {"name": "build_app"}}
                    payload["parallel_tool_calls"] = False
                elif tools:
                    payload["tools"] = tools
                try:
                    if not tools and not retry_app:
                        content, tool_calls = self._stream_reply(payload, on_piece, cancelled)
                        if content is None:
                            return None
                        msg = {"role": "assistant", "content": content}
                    else:
                        body = _chat_completion(self.port, payload, timeout=45.0)
                        msg = body["choices"][0]["message"]
                        tool_calls = msg.get("tool_calls") or []
                        content = sanitize_inkling_text(msg.get("content") or "")
                        if not self.local_only and not tool_calls and content:
                            # A tool-enabled completion can return a route instead of a call.
                            # Parse it before sending anything to speech, chat or history.
                            visible = []
                            route = _ChatRoute(visible.append)
                            route.feed(content)
                            route.finish()
                            if route.route == "codex":
                                return None
                            content = "".join(visible).strip()
                        if retry_app:
                            if cancelled():
                                return ""
                            content = self._submit_app_retry(tool_calls)
                            tool_calls = []
                            on_piece(content)
                        elif not tool_calls and not content and not cancelled():
                            chat_payload = {key: value for key, value in payload.items() if key != "tools"}
                            content, tool_calls = self._stream_reply(chat_payload, on_piece, cancelled)
                            if content is None:
                                return None
                            msg = {"role": "assistant", "content": content}
                        elif not tool_calls and content and not cancelled():
                            for piece in _chunk_speech(content):
                                if cancelled():
                                    break
                                on_piece(piece)
                except Exception as exc:
                    if cancelled():
                        return ""
                    if isinstance(exc, urllib.error.HTTPError) and exc.code in (429, 503):
                        if _models_healthy(self.port, self.model):
                            raise InklingBusy from exc
                    self.ready.clear()
                    raise InklingUnavailable("Inkling 2 Mini could not complete the turn") from exc

                if tool_calls:
                    if not self.local_only or self.tool_executor is None:
                        # Escalate tool-using turn to Codex in hybrid mode
                        return None
                    messages.append(msg)
                    for tc in tool_calls:
                        fn = tc["function"]["name"]
                        try:
                            args = json.loads(tc["function"].get("arguments") or "{}")
                        except ValueError:
                            args = {}
                        result = self.tool_executor(fn, args)
                        # Support multimodal screen capture returned as png_bytes
                        if fn == "look_at_screen" and isinstance(result, dict) and result.get("png_b64"):
                            messages.append({
                                "role": "tool",
                                "tool_call_id": tc.get("id", "call_0"),
                                "name": fn,
                                "content": json.dumps({k: v for k, v in result.items() if k != "png_b64"}),
                            })
                            messages.append({
                                "role": "user",
                                "content": [
                                    {"type": "text", "text": "Here is the current phone screen. Answer concisely in 1-2 spoken sentences."},
                                    {"type": "image_url", "image_url": {"url": f"data:image/png;base64,{result['png_b64']}", "detail": "low"}},
                                ],
                            })
                        else:
                            messages.append({
                                "role": "tool",
                                "tool_call_id": tc.get("id", "call_0"),
                                "name": fn,
                                "content": json.dumps(result),
                            })
                    continue

                if cancelled() or not content.strip():
                    return ""
                self.history.append({"role": "user", "content": text})
                self.history.append({"role": "assistant", "content": content})
                self._trim()
                return content
            return ""

    def _submit_app_retry(self, calls: list[dict]) -> str:
        if len(calls) == 1 and self.tool_executor is not None:
            function = calls[0].get("function", {})
            try:
                arguments = json.loads(function.get("arguments") or "{}")
            except ValueError:
                arguments = {}
            request = arguments.get("request") if isinstance(arguments, dict) else None
            if function.get("name") == "build_app" and isinstance(request, str) and request.strip():
                result = self.tool_executor("build_app", {"request": request})
                if result.get("ok") is True:
                    return "I queued the build."
                return result.get("message") or "I couldn’t queue that build."
        return "I couldn’t queue the retry. Tell me what the app should do."

    def record(self, user: str, reply: str) -> None:
        if self.ready.is_set():
            with self._lock:
                self.history.append({"role": "user", "content": user.strip()})
                self.history.append({"role": "assistant", "content": reply.strip()})
                self._trim()


def _chunk_speech(text: str):
    """Yield small chunks so the TTS pipeline can start speaking immediately."""
    words = text.split(" ")
    for i, w in enumerate(words):
        yield w + (" " if i + 1 < len(words) else "")
