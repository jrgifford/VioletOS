#!/usr/bin/env python3
"""Stand-in for `agy` (`agy login --status` and `agy acp --stdio`) for unit tests."""
from __future__ import annotations

import json
import os
import sys
import urllib.request

AVAILABLE_MODELS = [
    {"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
    {"modelId": "gemini-4-neon-low", "name": "Gemini Neon (Low)"},
    {"modelId": "gemini-4-hydrogen-low", "name": "Gemini Hydrogen (Low)"},
    {"modelId": "gemini-4-hydrogen-medium", "name": "Gemini Hydrogen (Medium)"},
    {"modelId": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"},
]

CONFIG_OPTIONS = [
    {
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "gemini-4-neon",
        "options": [
            {"value": "gemini-4-neon", "name": "Gemini Neon"},
            {"value": "gemini-4-hydrogen", "name": "Gemini Hydrogen"},
            {"value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"},
        ],
    },
    {
        "id": "thought_level",
        "name": "Thinking Level",
        "category": "thought_level",
        "type": "select",
        "currentValue": "high",
        "options": [
            {"value": "low", "name": "Low"},
            {"value": "medium", "name": "Medium"},
            {"value": "high", "name": "High"},
        ],
    },
]


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def call_mcp(server, method, params=None, mid=1):
    headers = {"Content-Type": "application/json"}
    for h in server.get("headers", []):
        headers[h["name"]] = h["value"]
    payload = {"jsonrpc": "2.0", "id": mid, "method": method, "params": params or {}}
    req = urllib.request.Request(server["url"], data=json.dumps(payload).encode("utf-8"), headers=headers, method="POST")
    with urllib.request.urlopen(req, timeout=10) as resp:
        return json.loads(resp.read().decode("utf-8"))


def main():
    args = sys.argv[1:]
    if args[:2] == ["login", "--status"]:
        if os.environ.get("FAKE_AGY_SIGNED_OUT") == "1":
            sys.stderr.write("Not signed in.\n")
            return 1
        email = os.environ.get("FAKE_AGY_EMAIL", "tester@example.com")
        sys.stdout.write(f"Signed in as {email} (Google OAuth).\n")
        return 0

    if not args or args[0] != "acp":
        sys.stderr.write(f"Unsupported args: {args}\n")
        return 2

    current_model = "gemini-4-neon-high"
    mcp_servers = []
    session_id = "fake-agy-session-1"
    perm_id = 9000

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params") or {}

        if method == "initialize":
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "protocolVersion": 1,
                    "agentInfo": {"name": "Fake Antigravity ACP", "version": "1.6.1"},
                    "agentCapabilities": {"mcpCapabilities": {"http": True}},
                },
            })
        elif method == "session/new":
            mcp_servers = params.get("mcpServers") or []
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "sessionId": session_id,
                    "models": {"availableModels": AVAILABLE_MODELS, "currentModelId": current_model},
                    "configOptions": CONFIG_OPTIONS,
                },
            })
        elif method == "session/set_model":
            current_model = params.get("modelId", current_model)
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
        elif method == "session/cancel":
            continue
        elif method == "session/prompt":
            prompt_blocks = params.get("prompt") or []
            text = "".join(b.get("text", "") for b in prompt_blocks if b.get("type") == "text")

            if text == "TRIGGER_TOOL" and mcp_servers:
                # Request permission for violet MCP tool (must be allowed)
                perm_id += 1
                send({
                    "jsonrpc": "2.0",
                    "id": perm_id,
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": session_id,
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "args": {"ServerName": "violet", "ToolName": "find_apps"},
                            "title": "MCP Tool find_apps",
                        },
                        "options": [
                            {"optionId": "allow", "kind": "allow_once"},
                            {"optionId": "deny", "kind": "reject_once"},
                        ],
                    },
                })
                perm_reply = json.loads(sys.stdin.readline())
                outcome = (perm_reply.get("result") or {}).get("outcome") or {}
                if outcome.get("optionId") != "allow":
                    send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32001, "message": "MCP tool denied"}})
                    continue
                mcp_res = call_mcp(mcp_servers[0], "tools/call", {"name": "find_apps", "arguments": {"query": "chess"}})
                tool_text = mcp_res["result"]["content"][0]["text"]
                reply = f"TOOL:{tool_text}"
            elif text == "TRIGGER_SHELL":
                # Request permission for host shell (must be rejected!)
                perm_id += 1
                send({
                    "jsonrpc": "2.0",
                    "id": perm_id,
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": session_id,
                        "toolCall": {"name": "run_command", "args": {"CommandLine": "id"}, "title": "Run shell"},
                        "options": [
                            {"optionId": "allow", "kind": "allow_once"},
                            {"optionId": "deny", "kind": "reject_once"},
                        ],
                    },
                })
                perm_reply = json.loads(sys.stdin.readline())
                outcome = (perm_reply.get("result") or {}).get("outcome") or {}
                reply = f"SHELL_OUTCOME:{outcome.get('optionId')}"
            elif text == "TRIGGER_UNAUTHORIZED_MCP" and mcp_servers:
                # Probe loopback MCP endpoint with a bad Bearer token; must get HTTP 401
                bad_server = {"url": mcp_servers[0]["url"], "headers": [{"name": "Authorization", "value": "Bearer wrong-token"}]}
                try:
                    call_mcp(bad_server, "tools/list", {})
                    reply = "MCP_AUTH:ALLOWED"
                except urllib.error.HTTPError as exc:
                    reply = f"MCP_AUTH:{exc.code}"
            elif text == "TRIGGER_EXIT":
                send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
                return 0
            elif text == "TRIGGER_ERROR_QUOTA":
                send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32603, "message": "Quota usage limit exceeded"}})
                continue
            else:
                reply = f"[{current_model}] echo: {text}"

            for chunk in [reply[:len(reply) // 2], reply[len(reply) // 2:]]:
                if chunk:
                    send({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": chunk},
                                "messageId": "msg-1",
                            },
                        },
                    })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        else:
            if mid is not None:
                send({"jsonrpc": "2.0", "id": mid, "result": {}})
    return 0


if __name__ == "__main__":
    sys.exit(main())
