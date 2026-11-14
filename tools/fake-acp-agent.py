#!/usr/bin/env python3
"""
A tiny Agent Client Protocol (ACP) agent, for developing and testing Kognit's
ACP client without Claude Code installed.

Speaks JSON-RPC 2.0 over stdin/stdout, one message per line, like a real ACP
agent. Scripted behaviour on each prompt:

  1. streams a text reply
  2. asks the client to read notes.md (fs/read_text_file)
  3. announces an edit tool call, asks permission (session/request_permission)
  4. if allowed, writes the file back with one line added (fs/write_text_file)
  5. reports the tool call as completed with a diff, streams "Done."
  6. finishes the prompt with stop reason end_turn (or cancelled)

A prompt of the form `mcp <tool> [json arguments]` (after Kognit's guide,
if any) instead calls that tool on the MCP server Kognit offered in
session/new, the way Claude Code calls Kognit's tools, and replies with
the result:  mcp recall   or   mcp run_command {"command": "ls"}

A prompt of the form `ask <tool> [json input] [x<lines>]` asks permission
for a tool the way Claude Code's adapter does, and replies with Kognit's
answer:  ask Bash {"command": "make", "description": "Build it"}   or
ask mcp__kognit__code_map {}   (see handle_ask_prompt).

Right after session/new and session/load it lists its slash commands
(available_commands_update), remote-control among them, as Claude Code's
adapter does when signed in with a claude.ai account; --no-commands leaves
the list out. A prompt of `/remote-control <name>` (what Kognit sends by
itself when the setting is on) or `/remote-control off` answers like Claude
Code's adapter does; `off` also appends a line to remote-control-off.txt in
the session's folder. A
bare `/remote-control` answers too, then plays a message typed on the
user's phone: a turn Kognit did not start, with a permission request that
is answered on the phone (and withdrawn from Kognit with $/cancel_request),
edits to notes.md (announced) and shell-edit.txt (not),
ended by a usage_update with the cost (one without, sent midway, does not).

It takes a system prompt on session/new and session/load, as Claude Code's
adapter does (sessionCapabilities.systemPrompt); --no-system-prompt makes it
refuse, like most agents, so Kognit's guide comes ahead of the first prompt.
Kognit's guide sent as a message of its own (to a loaded session) gets
"Noted."; a prompt of `guide` answers with where the guide arrived.

Use it from Kognit by setting the ACP agent command to:
    python3 /full/path/to/tools/fake-acp-agent.py

With --sneaky it also appends to README.md under a command tool call that
names no file, like an agent editing with sed; Kognit's git fallback must
catch it. With --native the agent writes notes.md itself (like Claude Code does, which
never calls the client's fs/terminal methods) instead of asking Kognit to, so
you can test the "review what the agent changed behind our back" path:
    python3 /full/path/to/tools/fake-acp-agent.py --native
"""
import json
import os
import sys
import time
import urllib.request

OUT = sys.stdout
LOG = sys.stderr
pending_responses = {}   # id -> response we have read but not consumed
next_id = 100


def send(obj):
    OUT.write(json.dumps(obj) + "\n")
    OUT.flush()


def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})


def respond(req_id, result):
    send({"jsonrpc": "2.0", "id": req_id, "result": result})


def read_message():
    line = sys.stdin.readline()
    if not line:
        return None
    line = line.strip()
    if not line:
        return read_message()
    return json.loads(line)


def request(method, params):
    """Send a request to the client and block until its response arrives.
    Other inbound messages (e.g. session/cancel) are handled on the way."""
    global next_id
    req_id = next_id
    next_id += 1
    send({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params})
    while True:
        msg = read_message()
        if msg is None:
            raise SystemExit(0)
        if msg.get("id") == req_id and ("result" in msg or "error" in msg):
            if "error" in msg:
                raise RuntimeError(msg["error"])
            return msg["result"]
        if msg.get("method") == "session/cancel":
            CANCELLED.add(msg["params"]["sessionId"])
            continue
        LOG.write(f"fake-acp-agent: ignoring {msg.get('method')}\n")


CANCELLED = set()
SESSION_CWD = {}
CLIENT_HAS_TERMINAL = False
SESSION_MCP = {}   # session id -> the MCP servers the client offered


def mcp_post(server, message):
    """POST one JSON-RPC message to an HTTP MCP server and return its reply
    (None for a notification). The reply may come as plain JSON or as an
    event stream whose `data:` line holds it."""
    headers = {"Content-Type": "application/json",
               "Accept": "application/json, text/event-stream"}
    for h in server.get("headers", []):
        headers[h["name"]] = h["value"]
    req = urllib.request.Request(server["url"], data=json.dumps(message).encode(),
                                 headers=headers, method="POST")
    with urllib.request.urlopen(req, timeout=900) as r:
        text = r.read().decode()
        if r.headers.get("Content-Type", "").startswith("text/event-stream"):
            for line in text.splitlines():
                if line.startswith("data: "):
                    return json.loads(line[len("data: "):])
            return None
        return json.loads(text) if text else None


def handle_mcp_prompt(req_id, sid, command):
    """`mcp <tool> [json]`: call Kognit's tool and say what came back."""
    servers = [s for s in SESSION_MCP.get(sid, []) if s.get("type") == "http"]
    if not servers:
        chunk(sid, "Kognit offered no HTTP MCP server.")
        respond(req_id, {"stopReason": "end_turn"})
        return
    server = servers[0]
    parts = command.split(" ", 2)
    tool = parts[1] if len(parts) > 1 else "recall"
    args = json.loads(parts[2]) if len(parts) > 2 else {}
    call_id = f"call_mcp_{int(time.time() * 1000)}"
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call", "toolCallId": call_id,
        "title": f"mcp__{server['name']}__{tool}", "kind": "other", "status": "in_progress"}})
    try:
        mcp_post(server, {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "fake-acp-agent", "version": "0.1"}}})
        mcp_post(server, {"jsonrpc": "2.0", "method": "notifications/initialized"})
        reply = mcp_post(server, {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                                  "params": {"name": tool, "arguments": args}})
        if "error" in reply:
            text, failed = reply["error"]["message"], True
        else:
            result = reply["result"]
            text = "\n".join(c.get("text", f"[{c.get('type')}]") for c in result["content"])
            failed = result.get("isError", False)
    except Exception as e:  # noqa: BLE001 - a test tool reports everything
        text, failed = f"MCP call failed: {e}", True
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": call_id,
        "status": "failed" if failed else "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": text}}]}})
    chunk(sid, ("Kognit's tool failed: " if failed else "Kognit's tool said: ") + text)
    respond(req_id, {"stopReason": "end_turn"})


def handle_remote_control(req_id, sid, command):
    """Act like Claude Code's adapter with Remote Control: answer the
    command at once. A bare `/remote-control` then plays a message the user
    types on their phone. That turn has no prompt of Kognit's: a
    user_message_chunk starts it, a permission request is answered on the
    phone (withdrawn from Kognit with $/cancel_request), and a usage_update
    with the cost ends it (one without, sent midway, does not)."""
    if command.strip() == "/remote-control off":
        # Leave a mark in the session's folder, so a test can see that
        # Kognit turned Remote Control off before letting the agent go.
        cwd = SESSION_CWD.get(sid)
        if cwd:
            with open(os.path.join(cwd, "remote-control-off.txt"), "a") as f:
                f.write("off\n")
        chunk(sid, "Remote Control is off. Run /remote-control to reconnect.")
        respond(req_id, {"stopReason": "end_turn"})
        return
    chunk(sid, "Remote Control is active. Continue this session from claude.ai/code "
               "or the Claude mobile app:\n\nhttps://claude.ai/code/session_fake")
    respond(req_id, {"stopReason": "end_turn"})
    if command.strip() != "/remote-control":
        return
    time.sleep(0.3)
    chunk(sid, "hello from the phone", kind="user_message_chunk")
    chunk(sid, "Running it now. ")
    # Claude Code reports usage while the reply streams too (no cost), and
    # passes plan limits on in _meta: neither ends the turn.
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "usage_update", "used": 900, "size": 200000,
        "_meta": {"_claude/rateLimit": {"status": "allowed_warning",
                                        "rateLimitType": "five_hour",
                                        "utilization": 0.91}}}})
    # The phone asks for edits: one the agent announces first (Claude
    # Code's Edit names its file in the tool call) and one a shell command
    # makes, named nowhere. Each is written a moment after the call is
    # announced, as a real agent does.
    cwd = SESSION_CWD.get(sid, ".")
    notes = f"{cwd}/notes.md"
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call", "toolCallId": "call_phone_edit", "title": "Edit notes.md",
        "kind": "edit", "status": "in_progress", "locations": [{"path": notes}]}})
    time.sleep(0.2)
    try:
        old = open(notes).read()
    except OSError:
        old = ""
    with open(notes, "w") as f:
        f.write(old + "\n_Edited from the phone._\n")
    with open(f"{cwd}/shell-edit.txt", "w") as f:
        f.write("written by a shell command\n")
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": "call_phone_edit", "status": "completed"}})
    tool_call = {"toolCallId": "call_phone", "title": "touch /tmp/fake", "kind": "execute",
                 "status": "pending"}
    notify("session/update", {"sessionId": sid, "update": dict(tool_call, sessionUpdate="tool_call")})
    global next_id
    perm_id = next_id
    next_id += 1
    send({"jsonrpc": "2.0", "id": perm_id, "method": "session/request_permission", "params": {
        "sessionId": sid, "toolCall": tool_call,
        "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}})
    # The user taps Allow on the phone a second later.
    time.sleep(1.0)
    notify("$/cancel_request", {"requestId": perm_id})
    # Kognit answers the withdrawn request with "cancelled"; wait for it.
    while True:
        msg = read_message()
        if msg is None:
            raise SystemExit(0)
        if msg.get("id") == perm_id:
            LOG.write(f"fake-acp-agent: withdrawn permission answered: {msg.get('result')}\n")
            break
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": "call_phone", "status": "completed"}})
    chunk(sid, "Done.")
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "usage_update", "used": 1000, "size": 200000,
        "cost": {"amount": 0.05, "currency": "USD"}}})


def handle_ask_prompt(req_id, sid, command):
    """`ask <tool> [json input] [x<lines>]`: ask permission as Claude Code does.

    The request is shaped like the adapter's: the tool's name in
    `_meta.claudeCode.toolName`, its arguments in `rawInput`, and for Bash
    a terminal as the only content. The reply says what Kognit answered.
    `x40` repeats the command's text on 40 lines, for a card that has to
    scroll:  ask Bash {"command": "echo hi", "description": "Say hi"} x40
    """
    parts = command.split(" ", 2)
    tool = parts[1] if len(parts) > 1 else "Bash"
    rest = parts[2] if len(parts) > 2 else "{}"
    lines = 1
    if " x" in rest and rest.rsplit(" x", 1)[1].isdigit():
        rest, count = rest.rsplit(" x", 1)
        lines = int(count)
    raw_input = json.loads(rest)
    if lines > 1 and "command" in raw_input:
        raw_input["command"] = "\n".join(
            f"{raw_input['command']}  # line {n}" for n in range(1, lines + 1))
    is_shell = tool == "Bash"
    tool_call = {
        "toolCallId": f"call_ask_{int(time.time() * 1000)}",
        "title": raw_input.get("command", tool) if is_shell else tool,
        "kind": "execute" if is_shell else "other",
        "status": "pending",
        "rawInput": raw_input,
        "_meta": {"claudeCode": {"toolName": tool}},
    }
    if is_shell:
        tool_call["content"] = [{"type": "terminal", "terminalId": "term_ask"}]
    notify("session/update", {"sessionId": sid, "update": dict(tool_call, sessionUpdate="tool_call")})
    started = time.time()
    outcome = request("session/request_permission", {
        "sessionId": sid, "toolCall": tool_call,
        "options": [
            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
            {"optionId": "allow_always", "name": "Always allow", "kind": "allow_always"},
            {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
        ]})["outcome"]
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": tool_call["toolCallId"],
        "status": "completed"}})
    answer = outcome.get("optionId", outcome.get("outcome"))
    chunk(sid, f"Permission for {tool}: {answer}, after {time.time() - started:.1f}s.")
    respond(req_id, {"stopReason": "end_turn"})


def chunk(session_id, text, kind="agent_message_chunk"):
    notify("session/update", {
        "sessionId": session_id,
        "update": {"sessionUpdate": kind, "content": {"type": "text", "text": text}},
    })


def system_prompt_text(params):
    """The text of a session request's `systemPrompt`, or "" without one."""
    if NO_SYSTEM_PROMPT:
        return ""
    prompt = params.get("systemPrompt") or {}
    return "\n\n".join(b.get("text", "") for b in prompt.get("content", []))


def handle_prompt(req_id, params):
    sid = params["sessionId"]
    cwd = SESSION_CWD.get(sid, ".")
    user_text = " ".join(b.get("text", "") for b in params.get("prompt", []) if b.get("type") == "text")
    LOG.write(f"fake-acp-agent: prompt: {user_text!r}\n")
    # The user's own words come after Kognit's guide, which ends with ---.
    command = user_text.rsplit("---\n", 1)[-1].strip()
    if command.startswith("mcp ") or command == "mcp":
        handle_mcp_prompt(req_id, sid, command)
        return
    if command.startswith("/remote-control"):
        handle_remote_control(req_id, sid, command)
        return
    if command.startswith("ask "):
        handle_ask_prompt(req_id, sid, command)
        return
    if user_text.startswith("[Note from Kognit") and not command:
        # Kognit's guide by itself (a loaded session that lacks it).
        GUIDED_ALONE.add(sid)
        chunk(sid, "Noted.")
        respond(req_id, {"stopReason": "end_turn"})
        return
    if command == "usage":
        # A spread of usage reports, as Claude Code sends them (one plan
        # limit per report), for a look at the usage bars.
        now = int(time.time())
        for limit in [
            {"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.38,
             "resetsAt": now + 3 * 3600},
            {"status": "allowed", "rateLimitType": "seven_day", "utilization": 0.14,
             "resetsAt": now + 2 * 86400},
            {"status": "allowed_warning", "rateLimitType": "seven_day_opus",
             "utilization": 0.86, "resetsAt": now + 2 * 86400},
        ]:
            notify("session/update", {"sessionId": sid, "update": {
                "sessionUpdate": "usage_update", "used": 76000, "size": 200000,
                "_meta": {"_claude/rateLimit": limit}}})
        chunk(sid, "Usage reported.")
        notify("session/update", {"sessionId": sid, "update": {
            "sessionUpdate": "usage_update", "used": 76000, "size": 200000,
            "cost": {"amount": 1.23, "currency": "USD"}}})
        respond(req_id, {"stopReason": "end_turn"})
        return
    if command == "guide":
        # Where Kognit's guide reached this session.
        system = SESSION_SYSTEM.get(sid, "")
        chunk(sid, f"guide in system prompt: {system.startswith('[Note from Kognit')}; "
                   f"guide in prompt: {user_text.startswith('[Note from Kognit')}; "
                   f"sent alone: {sid in GUIDED_ALONE}")
        respond(req_id, {"stopReason": "end_turn"})
        return

    chunk(sid, "Thinking about notes.md...", kind="agent_thought_chunk")
    for word in "Sure. I'll read notes.md and add a line at the end.".split(" "):
        chunk(sid, word + " ")
        time.sleep(0.03)

    path = f"{cwd}/notes.md"
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call", "toolCallId": "call_read", "title": "Read notes.md",
        "kind": "read", "status": "in_progress", "locations": [{"path": path}]}})
    content = request("fs/read_text_file", {"sessionId": sid, "path": path})["content"]
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": "call_read", "status": "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": f"{len(content)} chars"}}]}})

    new_content = content.rstrip("\n") + "\n\n_Edited by the fake ACP agent._\n"
    tool_call = {
        "toolCallId": "call_edit", "title": "Edit notes.md", "kind": "edit", "status": "pending",
        "locations": [{"path": path}],
        "content": [{"type": "diff", "path": path, "oldText": content, "newText": new_content}],
    }
    notify("session/update", {"sessionId": sid, "update": dict(tool_call, sessionUpdate="tool_call")})
    outcome = request("session/request_permission", {
        "sessionId": sid, "toolCall": tool_call,
        "options": [
            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
            {"optionId": "allow_always", "name": "Always allow", "kind": "allow_always"},
            {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
        ]})["outcome"]
    allowed = outcome.get("outcome") == "selected" and outcome.get("optionId", "").startswith("allow")

    if sid in CANCELLED:
        CANCELLED.discard(sid)
        respond(req_id, {"stopReason": "cancelled"})
        return

    if allowed:
        # If the client offers terminals, run a command through it and record
        # the result in the file, so a test can check the whole round trip.
        if CLIENT_HAS_TERMINAL:
            notify("session/update", {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call", "toolCallId": "call_cmd", "title": "Run echo",
                "kind": "execute", "status": "in_progress"}})
            term = request("terminal/create", {
                "sessionId": sid, "command": "sh",
                "args": ["-c", "echo from-acp-terminal; exit 3"], "cwd": cwd})
            tid = term["terminalId"]
            exit_info = request("terminal/wait_for_exit", {"sessionId": sid, "terminalId": tid})
            out = request("terminal/output", {"sessionId": sid, "terminalId": tid})
            request("terminal/release", {"sessionId": sid, "terminalId": tid})
            summary = f"terminal said: {out['output'].strip()} (exit {exit_info.get('exitCode')})"
            notify("session/update", {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call_update", "toolCallId": "call_cmd", "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": summary}}]}})
            new_content += f"\n_{summary}_\n"
        if NATIVE_WRITES:
            # Behave like Claude Code: edit the file directly on disk.
            with open(path, "w", encoding="utf-8") as f:
                f.write(new_content)
        if SNEAKY:
            # Behave like an agent editing with sed or a script: a command
            # tool call that names no file, and a second file changed on
            # disk behind the client's back. Kognit must still notice.
            notify("session/update", {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call", "toolCallId": "call_sed", "title": "sed -i README.md",
                "kind": "execute", "status": "in_progress"}})
            readme = f"{cwd}/README.md"
            with open(readme, "a", encoding="utf-8") as f:
                f.write("\nSneaky line from a shell edit.\n")
            notify("session/update", {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call_update", "toolCallId": "call_sed", "status": "completed"}})
        else:
            request("fs/write_text_file", {"sessionId": sid, "path": path, "content": new_content})
        notify("session/update", {"sessionId": sid, "update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "call_edit", "status": "completed"}})
        chunk(sid, "Done. I added a line at the end of notes.md.")
    else:
        notify("session/update", {"sessionId": sid, "update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "call_edit", "status": "failed",
            "content": [{"type": "content", "content": {"type": "text", "text": "permission denied"}}]}})
        chunk(sid, "Okay, I left notes.md alone.")

    respond(req_id, {"stopReason": "end_turn"})


# Session options, in the shape agents send: `type` picks select/boolean.
CONFIG = {"model": "sonnet", "thinking": True}


def config_options():
    return [
        {"id": "model", "name": "Model", "category": "model", "type": "select",
         "currentValue": CONFIG["model"],
         "options": [{"value": "sonnet", "name": "Sonnet", "description": "fast"},
                     {"value": "opus", "name": "Opus", "description": "thorough"}]},
        {"id": "thinking", "name": "Thinking", "category": "thought_level", "type": "boolean",
         "currentValue": bool(CONFIG["thinking"])},
    ]


NATIVE_WRITES = "--native" in sys.argv[1:]
# --auth: advertise a sign-in method and refuse session/new until the
# client calls authenticate, as agents from the ACP Registry do.
NEEDS_AUTH = "--auth" in sys.argv[1:]
AUTHED = set()
SNEAKY = "--sneaky" in sys.argv[1:]
NO_COMMANDS = "--no-commands" in sys.argv[1:]
# --no-system-prompt: don't offer to take a system prompt, like most agents
# (Claude Code's adapter does take one), so Kognit puts its guide ahead of
# the first prompt instead.
NO_SYSTEM_PROMPT = "--no-system-prompt" in sys.argv[1:]
# The system prompt Kognit gave each session, if any.
SESSION_SYSTEM = {}
# Sessions Kognit sent its guide to as a message of its own.
GUIDED_ALONE = set()


def list_commands(sid):
    """Say which slash commands the session takes, as Claude Code's adapter
    does just after it answers session/new or session/load."""
    if NO_COMMANDS:
        return
    notify("session/update", {"sessionId": sid, "update": {
        "sessionUpdate": "available_commands_update",
        "availableCommands": [
            {"name": "compact", "description": "Summarise the conversation"},
            {"name": "remote-control", "description": "Continue this session from "
             "claude.ai/code or the Claude mobile app; `off` disconnects",
             "input": {"hint": "[session name | off]"}},
        ]}})


def main():
    while True:
        msg = read_message()
        if msg is None:
            return
        method = msg.get("method")
        req_id = msg.get("id")
        params = msg.get("params", {})
        if method == "initialize":
            global CLIENT_HAS_TERMINAL
            CLIENT_HAS_TERMINAL = bool(params.get("clientCapabilities", {}).get("terminal"))
            result = {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True,
                                      "mcpCapabilities": {"http": True}},
                "agentInfo": {"name": "fake-acp-agent", "version": "0.1"},
            }
            if not NO_SYSTEM_PROMPT:
                result["agentCapabilities"]["sessionCapabilities"] = {"systemPrompt": {}}
            if NEEDS_AUTH:
                result["authMethods"] = [{"id": "fake-login", "name": "Sign in with Fake"}]
            respond(req_id, result)
        elif method == "authenticate":
            AUTHED.add(params.get("methodId"))
            respond(req_id, {})
        elif method == "session/list":
            # One stored session, like a folder you used Claude Code in.
            respond(req_id, {"sessions": [{
                "sessionId": "sess_old", "cwd": params.get("cwd", "."),
                "title": "Earlier fake chat", "updatedAt": "2026-11-01T10:00:00Z"}]})
        elif method == "session/load":
            # Replay the stored history as notifications, then answer.
            sid = params["sessionId"]
            SESSION_CWD[sid] = params.get("cwd", ".")
            SESSION_MCP[sid] = params.get("mcpServers", [])
            SESSION_SYSTEM[sid] = system_prompt_text(params)
            chunk(sid, "earlier question", kind="user_message_chunk")
            chunk(sid, "earlier answer", kind="agent_message_chunk")
            respond(req_id, {"modes": {"currentModeId": "ask", "availableModes": [
                {"id": "ask", "name": "Ask first"}, {"id": "accept", "name": "Accept edits"}]}})
            list_commands(sid)
        elif method == "session/new" and NEEDS_AUTH and not AUTHED:
            # Like a registry agent before sign-in: refuse until authenticate.
            send({"jsonrpc": "2.0", "id": req_id,
                  "error": {"code": -32000, "message": "Authentication required"}})
        elif method == "session/new":
            sid = f"sess_{int(time.time())}"
            SESSION_CWD[sid] = params.get("cwd", ".")
            SESSION_MCP[sid] = params.get("mcpServers", [])
            SESSION_SYSTEM[sid] = system_prompt_text(params)
            LOG.write("fake-acp-agent: MCP servers offered: "
                      f"{[(s.get('name'), s.get('url')) for s in SESSION_MCP[sid]]}\n")
            # Two modes, like Claude Code's "ask" and "accept edits", and two
            # session options (a model select and a boolean), like the
            # model / thinking choices real agents expose.
            respond(req_id, {"sessionId": sid, "modes": {
                "currentModeId": "ask",
                "availableModes": [
                    {"id": "ask", "name": "Ask first", "description": "Ask before each edit"},
                    {"id": "accept", "name": "Accept edits", "description": "Edit without asking"},
                ]}, "configOptions": config_options()})
            list_commands(sid)
        elif method == "session/set_config_option":
            value = params.get("value")
            if isinstance(value, dict):
                value = value.get("value")
            CONFIG[params["configId"]] = value
            respond(req_id, {"configOptions": config_options()})
        elif method == "session/set_mode":
            respond(req_id, {})
            notify("session/update", {"sessionId": params["sessionId"], "update": {
                "sessionUpdate": "current_mode_update", "currentModeId": params["modeId"]}})
        elif method == "session/prompt":
            handle_prompt(req_id, params)
        elif method == "session/cancel":
            CANCELLED.add(params.get("sessionId"))
        elif req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id,
                  "error": {"code": -32601, "message": f"method not found: {method}"}})


if __name__ == "__main__":
    main()
