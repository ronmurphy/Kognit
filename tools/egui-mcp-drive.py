#!/usr/bin/env python3
"""
Drive a running Kognit through the egui-mcp server, from a shell.

Kognit must have been started with inspection on, and egui-mcp installed:

    EGUI_INSPECTION=1 kognit            # listens on 127.0.0.1:5719
    cargo install egui_mcp              # puts `egui-mcp` on PATH

Then, from anywhere:

    tools/egui-mcp-drive.py tools                  # what the server offers
    tools/egui-mcp-drive.py tree                   # the widget tree (roles, labels, values, ids)
    tools/egui-mcp-drive.py widgets                # just the buttons and text boxes, one per line
    tools/egui-mcp-drive.py click "New chat"       # click the widget whose label/value contains this
    tools/egui-mcp-drive.py type "hello" --into "" # click the chat box, then type into it
    tools/egui-mcp-drive.py key Enter --ctrl       # press a key (with modifiers)
    tools/egui-mcp-drive.py shot out.png           # screenshot to a file

This is the same thing Claude Code or Codex does when the `egui` MCP
server is configured (`claude mcp add egui egui-mcp`); the script exists
so a headless test, or an agent without MCP, can do it from a terminal.
It speaks MCP's JSON-RPC over the server's stdin/stdout, which is simple
enough that no library is needed.

Pass `--server /path/to/egui-mcp` if the binary is not on PATH.
"""
import argparse
import base64
import json
import shutil
import subprocess
import sys


class Mcp:
    """A minimal MCP client over stdio: initialize, list tools, call tools."""

    def __init__(self, server):
        self.p = subprocess.Popen(
            [server], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, text=True, bufsize=1,
        )
        self.seq = 0
        self.call("initialize", {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "egui-mcp-drive", "version": "0"},
        })
        self.notify("notifications/initialized")

    def _send(self, msg):
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()

    def notify(self, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)

    def call(self, method, params=None):
        self.seq += 1
        msg = {"jsonrpc": "2.0", "id": self.seq, "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)
        while True:
            line = self.p.stdout.readline()
            if not line:
                sys.exit("egui-mcp closed the connection")
            reply = json.loads(line)
            if reply.get("id") == self.seq:
                if "error" in reply:
                    sys.exit(f"{method}: {reply['error']}")
                return reply["result"]

    def tool(self, name, args=None):
        """Call a tool; return its structured result, or its text."""
        r = self.call("tools/call", {"name": name, "arguments": args or {}})
        if r.get("isError"):
            sys.exit(f"{name}: " + "".join(c.get("text", "") for c in r["content"]))
        return r.get("structuredContent") or r.get("content")

    def close(self):
        self.p.stdin.close()


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--server", default=shutil.which("egui-mcp"), help="path to the egui-mcp binary")
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("tools")
    sub.add_parser("tree")
    sub.add_parser("widgets")
    c = sub.add_parser("click"); c.add_argument("text", help="substring of the widget's label or value")
    t = sub.add_parser("type"); t.add_argument("text"); t.add_argument("--into", default=None, help="label/value substring of the text box to click first ('' = the empty one)")
    k = sub.add_parser("key"); k.add_argument("key"); k.add_argument("--ctrl", action="store_true"); k.add_argument("--shift", action="store_true"); k.add_argument("--alt", action="store_true")
    s = sub.add_parser("shot"); s.add_argument("path")
    a = ap.parse_args()
    if not a.server:
        sys.exit("egui-mcp not found on PATH; install with `cargo install egui_mcp` or pass --server")

    m = Mcp(a.server)
    if a.cmd == "tools":
        for tool in m.call("tools/list")["tools"]:
            print(f"{tool['name']:12} {tool.get('description', '').splitlines()[0][:90]}")
        return
    att = m.tool("attach")
    if not att.get("ok"):
        sys.exit(f"could not attach (is Kognit running with EGUI_INSPECTION=1?): {att}")

    if a.cmd == "tree":
        print(json.dumps(m.tool("widget_tree"), indent=1))
    elif a.cmd == "widgets":
        for top in m.tool("widget_tree")["nodes"]:
            for n in walk(top):
                if n.get("role") in ("Button", "TextInput", "MultilineTextInput", "CheckBox", "ComboBox", "Tab"):
                    text = (n.get("label") or n.get("value") or "").replace("\n", "\\n")
                    print(f"{n['role']:18} {n['id']:18} {text[:70]!r}")
    elif a.cmd == "click":
        # Buttons first: a caption or tooltip often repeats a button's text.
        r = m.call("tools/call", {"name": "click", "arguments": {"content_contains": a.text, "role": "Button"}})
        if r.get("isError"):
            r = m.call("tools/call", {"name": "click", "arguments": {"content_contains": a.text}})
        print(r.get("structuredContent") or "".join(c.get("text", "") for c in r["content"]))
    elif a.cmd == "type":
        if a.into is not None:
            if a.into == "":
                # The chat input: the empty text box if there is one, else
                # the last one (the chat box is drawn after the editor).
                boxes = [
                    n for top in m.tool("widget_tree")["nodes"] for n in walk(top)
                    if n.get("role") == "MultilineTextInput"
                ]
                if not boxes:
                    sys.exit("no text box found")
                target = next((n for n in boxes if not n.get("value")), boxes[-1])
                m.tool("click", {"id": target["id"]})
            else:
                m.tool("click", {"content_contains": a.into})
        print(m.tool("type_text", {"text": a.text}))
    elif a.cmd == "key":
        mods = {"ctrl": a.ctrl, "shift": a.shift, "alt": a.alt}
        print(m.tool("press_key", {"key": a.key, "modifiers": mods}))
    elif a.cmd == "shot":
        result = m.call("tools/call", {"name": "screenshot", "arguments": {}})
        for c in result["content"]:
            if c.get("type") == "image":
                with open(a.path, "wb") as f:
                    f.write(base64.b64decode(c["data"]))
                print("wrote", a.path)
    m.close()


if __name__ == "__main__":
    main()
