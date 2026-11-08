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
import sys
import time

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


def chunk(session_id, text, kind="agent_message_chunk"):
    notify("session/update", {
        "sessionId": session_id,
        "update": {"sessionUpdate": kind, "content": {"type": "text", "text": text}},
    })


def handle_prompt(req_id, params):
    sid = params["sessionId"]
    cwd = SESSION_CWD.get(sid, ".")
    user_text = " ".join(b.get("text", "") for b in params.get("prompt", []) if b.get("type") == "text")
    LOG.write(f"fake-acp-agent: prompt: {user_text!r}\n")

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
                "agentCapabilities": {"loadSession": True},
                "agentInfo": {"name": "fake-acp-agent", "version": "0.1"},
            }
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
            chunk(sid, "earlier question", kind="user_message_chunk")
            chunk(sid, "earlier answer", kind="agent_message_chunk")
            respond(req_id, {"modes": {"currentModeId": "ask", "availableModes": [
                {"id": "ask", "name": "Ask first"}, {"id": "accept", "name": "Accept edits"}]}})
        elif method == "session/new" and NEEDS_AUTH and not AUTHED:
            # Like a registry agent before sign-in: refuse until authenticate.
            send({"jsonrpc": "2.0", "id": req_id,
                  "error": {"code": -32000, "message": "Authentication required"}})
        elif method == "session/new":
            sid = f"sess_{int(time.time())}"
            SESSION_CWD[sid] = params.get("cwd", ".")
            # Two modes, like Claude Code's "ask" and "accept edits", and two
            # session options (a model select and a boolean), like the
            # model / thinking choices real agents expose.
            respond(req_id, {"sessionId": sid, "modes": {
                "currentModeId": "ask",
                "availableModes": [
                    {"id": "ask", "name": "Ask first", "description": "Ask before each edit"},
                    {"id": "accept", "name": "Accept edits", "description": "Edit without asking"},
                ]}, "configOptions": config_options()})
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
