#!/usr/bin/env python3
"""A tiny language server for Kognit's tests (and for trying the new code
editor's completion and hover by hand without a real one).

It speaks the Language Server Protocol over stdin/stdout, as a real server
does, and answers from the text it was shown:

- completion: the names defined with `fn` in the document, as functions,
  and `answer_to_everything` as a constant;
- hover: `fn <word>()` for the word under the position, in a code block,
  with a line of documentation after a rule.

Use it from a project's kognit.toml:

    [language_servers.rust]
    command = "python3"
    args = ["/path/to/Kognit/tools/fake-lsp.py"]
    extensions = ["rs"]
"""

import json
import re
import sys

documents = {}


def read_message():
    """One message: headers, a blank line, then Content-Length bytes."""
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        name, _, value = line.decode().partition(":")
        if name.lower() == "content-length":
            length = int(value.strip())
    return json.loads(sys.stdin.buffer.read(length))


def send(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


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
    if method == "shutdown":
        return None
    return None


def main():
    while True:
        message = read_message()
        if message is None:
            return
        method = message.get("method")
        params = message.get("params", {})
        if method == "textDocument/didOpen":
            documents[params["textDocument"]["uri"]] = params["textDocument"]["text"]
        elif method == "textDocument/didChange":
            documents[params["textDocument"]["uri"]] = params["contentChanges"][-1]["text"]
        elif method == "exit":
            return
        if "id" in message and method is not None:
            send({"jsonrpc": "2.0", "id": message["id"], "result": answer(message)})


if __name__ == "__main__":
    main()
