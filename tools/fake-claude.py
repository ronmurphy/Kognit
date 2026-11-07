#!/usr/bin/env python3
"""
A tiny stand-in for the Anthropic Messages API, for developing Kognit's UI
without spending API credits or needing a network.

    python3 tools/fake-claude.py            # listens on http://127.0.0.1:8787
    python3 tools/fake-claude.py 9000       # other port
    python3 tools/fake-claude.py 8787 --command "sleep 40; echo done"
                                            # turn 2 runs this instead of
                                            # `echo hello...` (Tasks pane tests)

Then in Kognit: File > Settings > API base URL = http://127.0.0.1:8787
(any non-empty API key works).

Behaviour, scripted over three turns: edit the open document twice and
call open_file("main.rs"); then edit main.rs; then a closing message. It
speaks the same Server-Sent Events format as the real API, so the whole
Kognit pipeline (streaming, tool loop, multi-file diff review) runs for
real. Works best with the demo folder created by tools/demo-workspace.sh.
"""
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def sse(event_type, payload):
    payload = dict(payload, type=event_type)
    return f"event: {event_type}\ndata: {json.dumps(payload)}\n\n".encode()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):  # quieter log
        sys.stderr.write("fake-claude: " + fmt % args + "\n")

    def do_GET(self):
        """GET /v1/models: a small fixed list so the model picker has entries."""
        if not self.path.startswith("/v1/models"):
            self.send_error(404)
            return
        body = json.dumps({"data": [
            {"id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "type": "model"},
            {"id": "claude-sonnet-5-5", "display_name": "Claude Sonnet 5.5", "type": "model"},
            {"id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5", "type": "model"},
            {"id": "fake-claude", "display_name": "Fake Claude (this server)", "type": "model"},
        ], "has_more": False}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.path != "/v1/messages":
            self.send_error(404)
            return
        length = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(length) or b"{}")
        messages = body.get("messages", [])

        # How far into the scripted conversation are we? Count the user
        # messages that carry tool results.
        rounds = sum(
            1
            for m in messages
            if m.get("role") == "user"
            and isinstance(m.get("content"), list)
            and any(b.get("type") == "tool_result" for b in m["content"])
        )

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.end_headers()

        tools = {t["name"] for t in body.get("tools", [])}
        if rounds == 0:
            self.turn_edit_current_and_open_other(tools)
        elif rounds == 1 and "open_file" in tools:
            self.turn_edit_other()
        else:
            self.stream_text(
                "Done. I updated the heading here and the doc comment in main.rs. "
                "Let me know if you want it different.",
                stop="end_turn",
            )

    def emit(self, chunk):
        self.wfile.write(chunk)
        self.wfile.flush()

    def start_message(self):
        self.emit(sse("message_start", {"message": {
            "id": "msg_fake", "type": "message", "role": "assistant",
            "model": "fake-claude", "content": [], "stop_reason": None,
            "usage": {"input_tokens": 123, "output_tokens": 0}}}))

    def stream_text(self, text, stop, index=0, finish=True):
        if index == 0:
            self.start_message()
        self.emit(sse("content_block_start", {"index": index, "content_block": {"type": "text", "text": ""}}))
        for word in text.split(" "):
            self.emit(sse("content_block_delta", {"index": index, "delta": {"type": "text_delta", "text": word + " "}}))
            time.sleep(0.04)
        self.emit(sse("content_block_stop", {"index": index}))
        if finish:
            self.emit(sse("message_delta", {"delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 42}}))
            self.emit(sse("message_stop", {}))

    def tool_call(self, index, tool_id, name, tool_input, chunk=12):
        """Stream one tool_use block, with the JSON input in fragments."""
        self.emit(sse("content_block_start", {"index": index, "content_block": {"type": "tool_use", "id": tool_id, "name": name, "input": {}}}))
        raw = json.dumps(tool_input)
        for i in range(0, len(raw), chunk):
            self.emit(sse("content_block_delta", {"index": index, "delta": {"type": "input_json_delta", "partial_json": raw[i:i + chunk]}}))
            time.sleep(0.02)
        self.emit(sse("content_block_stop", {"index": index}))

    def end_turn(self, stop):
        self.emit(sse("message_delta", {"delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 77}}))
        self.emit(sse("message_stop", {}))

    def turn_edit_current_and_open_other(self, tools):
        """Turn 1: edit the open document, then switch to main.rs."""
        self.stream_text("Sure, I'll tidy the heading here and then fix main.rs.", stop=None, index=0, finish=False)
        if "edit_document" in tools:
            self.tool_call(1, "toolu_fake1", "edit_document",
                           {"old_text": "# Kitten intake notes", "new_text": "# Kitten intake notes (reviewed)"})
            self.tool_call(2, "toolu_fake2", "edit_document",
                           {"old_text": "```\n", "new_text": "```\n\n_Reviewed by fake Claude._\n"})
        else:
            self.tool_call(1, "toolu_fake1", "write_document", {"content": "Hello from fake Claude.\n"})
        index = 3
        if "search_files" in tools:
            self.tool_call(index, "toolu_fake_search", "search_files", {"pattern": "fn main", "glob": "*.rs"})
            index += 1
        if "get_selection" in tools:
            self.tool_call(index, "toolu_fake_sel", "get_selection", {})
            index += 1
        if "open_file" in tools:
            self.tool_call(index, "toolu_fake3", "open_file", {"path": "main.rs"})
        self.end_turn("tool_use")

    def turn_edit_other(self):
        """Turn 2: run a command (needs the user's Allow), then edit the file we opened."""
        self.start_message()
        self.tool_call(0, "toolu_fake_cmd", "run_command", {"command": COMMAND})
        self.tool_call(1, "toolu_fake4", "edit_document",
                       {"old_text": "//! Demo file for the editor.", "new_text": "//! Demo file for the editor (reviewed)."})
        self.end_turn("tool_use")


COMMAND = "echo hello from fake claude; ls"

if __name__ == "__main__":
    if "--command" in sys.argv:
        i = sys.argv.index("--command")
        COMMAND = sys.argv[i + 1]
        del sys.argv[i:i + 2]
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8787
    print(f"fake-claude listening on http://127.0.0.1:{port}  (Ctrl+C to stop)")
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
