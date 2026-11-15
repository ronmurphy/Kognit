#!/usr/bin/env python3
"""A tiny language server for Kognit's tests (and for trying the new code
editor's completion and hover by hand without a real one).

It speaks the Language Server Protocol over stdin/stdout, as a real server
does, and answers from the text it was shown:

- completion: the names defined with `fn` in the document, as functions,
  and `answer_to_everything` as a constant;
- hover: `fn <word>()` for the word under the position, in a code block,
  with a line of documentation after a rule;
- definition: where `fn <word>` (or `func <word>`) is written in the
  documents it has been shown, or nothing.

Use it from a project's kognit.toml:

    [language_servers.rust]
    command = "python3"
    args = ["/path/to/Kognit/tools/fake-lsp.py"]
    extensions = ["rs"]

With `--port N` it plays Godot's GDScript server instead: it listens on
127.0.0.1:N (one client at a time, like a server inside an editor that
keeps running) and, as Godot does, says which project it has open
(`gdscript_client/changeWorkspace`) before answering `initialize`. The
project is the folder it was started in, or `--project PATH`. It prints
the port it listens on: with `--port 0` the system picks a free one.
"""

import json
import os
import re
import socket
import sys

documents = {}


def read_message(incoming):
    """One message: headers, a blank line, then Content-Length bytes."""
    length = None
    while True:
        line = incoming.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        name, _, value = line.decode().partition(":")
        if name.lower() == "content-length":
            length = int(value.strip())
    return json.loads(incoming.read(length))


def send(outgoing, message):
    body = json.dumps(message).encode()
    outgoing.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    outgoing.flush()


def word_at(text, line, character):
    """The word at a position (columns counted in UTF-16, as the protocol
    does; ASCII here, so characters)."""
    lines = text.split("\n")
    if line >= len(lines):
        return None, 0, 0
    row = lines[line]
    start = end = min(character, len(row))
    while start > 0 and (row[start - 1].isalnum() or row[start - 1] == "_"):
        start -= 1
    while end < len(row) and (row[end].isalnum() or row[end] == "_"):
        end += 1
    return (row[start:end] or None), start, end


def answer(message):
    method = message.get("method")
    params = message.get("params", {})
    if method == "initialize":
        return {"capabilities": {"completionProvider": {"triggerCharacters": ["."]},
                                 "hoverProvider": True,
                                 "definitionProvider": True,
                                 "textDocumentSync": 1}}
    if method == "textDocument/completion":
        text = documents.get(params["textDocument"]["uri"], "")
        names = sorted(set(re.findall(r"\bfn\s+(\w+)", text)))
        items = [{"label": n, "kind": 3, "detail": "fn()", "sortText": "a" + n} for n in names]
        items.append({"label": "answer_to_everything", "kind": 21, "detail": "i32",
                      "sortText": "b"})
        return {"isIncomplete": False, "items": items}
    if method == "textDocument/hover":
        text = documents.get(params["textDocument"]["uri"], "")
        pos = params["position"]
        word, start, end = word_at(text, pos["line"], pos["character"])
        if not word:
            return None
        return {"contents": {"kind": "markdown",
                             "value": "```rust\nfn %s()\n```\n\n---\n\nA fake hover." % word},
                "range": {"start": {"line": pos["line"], "character": start},
                          "end": {"line": pos["line"], "character": end}}}
    if method == "textDocument/definition":
        text = documents.get(params["textDocument"]["uri"], "")
        pos = params["position"]
        word, _, _ = word_at(text, pos["line"], pos["character"])
        if not word:
            return None
        for uri, doc in documents.items():
            for number, row in enumerate(doc.split("\n")):
                found = re.search(r"\b(?:fn|func)\s+(%s)\b" % re.escape(word), row)
                if found:
                    return {"uri": uri,
                            "range": {"start": {"line": number, "character": found.start(1)},
                                      "end": {"line": number, "character": found.end(1)}}}
        return None
    if method == "shutdown":
        return None
    return None


def serve(incoming, outgoing, project=None):
    """Answer one client until it goes. `project`: say it, as Godot does."""
    while True:
        message = read_message(incoming)
        if message is None:
            return
        if project and message.get("method") == "initialize":
            send(outgoing, {"jsonrpc": "2.0", "method": "gdscript_client/changeWorkspace",
                            "params": {"path": project}})
        method = message.get("method")
        params = message.get("params", {})
        if method == "textDocument/didOpen":
            documents[params["textDocument"]["uri"]] = params["textDocument"]["text"]
        elif method == "textDocument/didChange":
            documents[params["textDocument"]["uri"]] = params["contentChanges"][-1]["text"]
        elif method == "exit":
            return
        if "id" in message and method is not None:
            send(outgoing, {"jsonrpc": "2.0", "id": message["id"], "result": answer(message)})


def main():
    args = sys.argv[1:]
    if "--port" not in args:
        serve(sys.stdin.buffer, sys.stdout.buffer)
        return
    port = int(args[args.index("--port") + 1])
    project = os.getcwd()
    if "--project" in args:
        project = args[args.index("--project") + 1]
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", port))
    listener.listen()
    print(listener.getsockname()[1], flush=True)
    # Like an editor: it stays when a client goes, for the next one.
    while True:
        client, _ = listener.accept()
        with client:
            try:
                serve(client.makefile("rb"), client.makefile("wb"), project)
            except (OSError, ValueError):
                pass


if __name__ == "__main__":
    main()
