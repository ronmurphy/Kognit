#!/usr/bin/env bash
# A second, throwaway Kognit for testing changes live, beside the real one.
#
#   tools/test-copy/run.sh         build the debug binary and start it
#   tools/test-copy/run.sh stop    stop it
#
# It runs inside a headless gamescope: nothing shows on the desktop, and it
# keeps drawing while the screen is locked (the real window pauses). Drive
# it with the egui MCP server on port 5720 (the real Kognit has 5719), or
# on KOGNIT_TEST_PORT: a real Kognit started while another had 5719 takes
# 5720 itself.
# Its settings (home/) and scratch workspaces (ws/, a small git repository,
# and ws2/, a plain folder) are kept here rather than in /tmp, so they
# survive a reboot; delete them to start over. Settings come from config.toml: the fake ACP agent, with
# Remote Control on.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
bin="$repo/target/debug/kognit"

# Stop a running copy. Processes are picked by their program file, never by
# a `pkill -f` pattern, which can match the shell running this script. A
# rebuilt binary reads ".../kognit (deleted)", hence the prefix match.
stop() {
    for p in $(pgrep -f "^$bin" || true); do
        if [[ "$(readlink "/proc/$p/exe")" == "$bin"* ]]; then
            kill "$p"
        fi
    done
    for p in $(pgrep -f '^gamescope --backend headless -w 1400 -h 900' || true); do
        if [[ "$(readlink "/proc/$p/exe")" == /usr/bin/gamescope* ]]; then
            kill "$p"
        fi
    done
}

if [[ "${1:-}" == stop ]]; then
    stop
    exit 0
fi
stop # one copy at a time: a second could not take port 5720

mkdir -p "$here/home/kognit" "$here/ws"
if [[ ! -f "$here/home/kognit/config.toml" ]]; then
    sed "s|@REPO@|$repo|g; s|@WS@|$here/ws|g" "$here/config.toml" \
        >"$here/home/kognit/config.toml"
fi
if [[ ! -d "$here/ws/.git" ]]; then
    printf '# Notes\n' >"$here/ws/notes.md"
    git -C "$here/ws" init -q
    git -C "$here/ws" add notes.md
    git -C "$here/ws" -c user.name=test -c user.email=test@example.com commit -qm start
fi

# A second folder, for trying File > Open Recent and Close Folder and Chat
# (the folder dialog cannot be driven in the headless copy; list it in
# `recent_folders` in home/kognit/config.toml).
if [[ ! -d "$here/ws2" ]]; then
    mkdir -p "$here/ws2"
    printf '# Second folder\n' >"$here/ws2/second.md"
fi

(cd "$repo" && cargo build -q)
port="${KOGNIT_TEST_PORT:-5720}"
XDG_CONFIG_HOME="$here/home" EGUI_INSPECTION="127.0.0.1:$port" \
    nohup gamescope --backend headless -w 1400 -h 900 -W 1400 -H 900 -- \
    env -u WAYLAND_DISPLAY "$bin" >"$here/home/gamescope.log" 2>&1 &
echo "Test copy starting: attach the egui MCP server to port $port."
echo "Log: $here/home/gamescope.log"
