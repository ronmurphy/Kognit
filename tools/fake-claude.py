#!/usr/bin/env python3
"""
A tiny stand-in for the Anthropic Messages API, for developing Kognit's UI
without spending API credits or needing a network.

    python3 tools/fake-claude.py            # listens on http://127.0.0.1:8787
    python3 tools/fake-claude.py 9000       # other port

Then in Kognit: File > Settings > API base URL = http://127.0.0.1:8787
(any non-empty API key works).

Behaviour: on the first request of a conversation it streams a short text
reply and an `edit_document` tool call that changes the first line of the
document. When it receives the tool result it streams a closing message.
If the document is empty it uses `write_document` instead. It speaks the
same Server-Sent Events format as the real API, so the whole Kognit
pipeline (streaming, tool loop, diff review) runs for real.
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

    def do_POST(self):
        if self.path != "/v1/messages":
            self.send_error(404)
            return
        length = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(length) or b"{}")
        messages = body.get("messages", [])
        last = messages[-1] if messages else {}
        content = last.get("content", "")

        # Did the client just send us tool results?
        has_tool_result = isinstance(content, list) and any(
            b.get("type") == "tool_result" for b in content
        )

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.end_headers()

        if has_tool_result:
            self.stream_text("Done. I changed the first line and added a note at the end. Let me know if you want it different.", stop="end_turn")
        else:
            self.stream_edit_turn(body)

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

    def stream_edit_turn(self, body):
        # Find the document text the client told us about, if any, by
        # looking for a system prompt mention; otherwise make a generic edit.
        self.stream_text("Sure, I'll make that change now.", stop=None, index=0, finish=False)

        tools = {t["name"] for t in body.get("tools", [])}
        if "edit_document" in tools:
            # We can't see the document without calling read_document, so this
            # fake simply proposes replacing the whole document with a known
            # text when it's empty, or a targeted edit otherwise. Kognit's
            # tool layer will report an error if old_text doesn't match, which
            # is also a useful path to exercise.
            tool_input = {"old_text": "# Kitten intake notes", "new_text": "# Kitten intake notes (reviewed)"}
            name = "edit_document"
        else:
            tool_input = {"content": "Hello from fake Claude.\n"}
            name = "write_document"

        self.emit(sse("content_block_start", {"index": 1, "content_block": {"type": "tool_use", "id": "toolu_fake1", "name": name, "input": {}}}))
        raw = json.dumps(tool_input)
        for i in range(0, len(raw), 12):
            self.emit(sse("content_block_delta", {"index": 1, "delta": {"type": "input_json_delta", "partial_json": raw[i:i + 12]}}))
            time.sleep(0.02)
        self.emit(sse("content_block_stop", {"index": 1}))

        # Second tool call in the same turn: append a line at the end.
        self.emit(sse("content_block_start", {"index": 2, "content_block": {"type": "tool_use", "id": "toolu_fake2", "name": "edit_document", "input": {}}}))
        raw = json.dumps({"old_text": "```\n", "new_text": "```\n\n_Reviewed by fake Claude._\n"})
        self.emit(sse("content_block_delta", {"index": 2, "delta": {"type": "input_json_delta", "partial_json": raw}}))
        self.emit(sse("content_block_stop", {"index": 2}))

        self.emit(sse("message_delta", {"delta": {"stop_reason": "tool_use", "stop_sequence": None}, "usage": {"output_tokens": 77}}))
        self.emit(sse("message_stop", {}))


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8787
    print(f"fake-claude listening on http://127.0.0.1:{port}  (Ctrl+C to stop)")
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
