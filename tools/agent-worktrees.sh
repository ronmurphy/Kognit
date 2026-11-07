#!/usr/bin/env bash
# Manage the "two agents, same prompt" experiment: one git worktree per
# agent, each on its own branch, next to this checkout.
#
#   tools/agent-worktrees.sh make            # ../Kognit-api on agent/api, ../Kognit-acp on agent/acp
#   tools/agent-worktrees.sh make api acp foo   # any names you like
#   tools/agent-worktrees.sh status          # what each worktree has committed
#   tools/agent-worktrees.sh push            # push every agent/* branch
#   tools/agent-worktrees.sh reset api       # throw away the agent's work, back to origin/main
#   tools/agent-worktrees.sh remove          # delete the worktree folders (branches stay)
#
# A worktree is a second folder checked out from the same repository on a
# different branch. Commits made in ../Kognit-api land on agent/api; your
# main checkout is untouched. See `git help worktree`.
#
# The api worktree needs its own key.txt (the file is ignored by git, so it is
# not copied); `make` copies it from this checkout when present.
set -euo pipefail

repo_root=$(git rev-parse --show-toplevel)
repo_name=$(basename "$repo_root")
parent=$(dirname "$repo_root")
cmd=${1:-help}
shift || true
names=("$@")
if [ ${#names[@]} -eq 0 ]; then
    names=(api acp)
fi

dir_for() { echo "$parent/$repo_name-$1"; }
branch_for() { echo "agent/$1"; }

case "$cmd" in
make)
    git fetch origin main
    for n in "${names[@]}"; do
        dir=$(dir_for "$n"); br=$(branch_for "$n")
        if [ -e "$dir" ]; then
            echo "skip: $dir already exists"
            continue
        fi
        if git show-ref --verify --quiet "refs/heads/$br"; then
            # Branch exists from an earlier round: reuse it, moved to main.
            git branch -f "$br" origin/main
            git worktree add "$dir" "$br"
        else
            git worktree add -b "$br" "$dir" origin/main
        fi
        if [ -f "$repo_root/key.txt" ]; then
            cp "$repo_root/key.txt" "$dir/key.txt"
            echo "copied key.txt into $dir (ignored by git there too)"
        fi
        echo "ready: $dir on $br"
    done
    echo
    echo "Open each folder in its own Kognit (File > Open Folder), pick the backend,"
    echo "and give both the same prompt with the branch name filled in."
    echo "If the task is visual, start Kognit with EGUI_INSPECTION=1 and let the"
    echo "agents use the egui MCP server (tools/egui-mcp-drive.py --help) rather"
    echo "than desktop automation."
    ;;
status)
    git worktree list
    echo
    for n in "${names[@]}"; do
        br=$(branch_for "$n")
        git show-ref --verify --quiet "refs/heads/$br" || continue
        echo "== $br (commits not on origin/main):"
        git log --oneline origin/main.."$br" || true
        dir=$(dir_for "$n")
        if [ -d "$dir" ]; then
            (cd "$dir" && git status --short | sed 's/^/   /')
        fi
    done
    ;;
push)
    for n in "${names[@]}"; do
        br=$(branch_for "$n")
        git show-ref --verify --quiet "refs/heads/$br" || { echo "no branch $br"; continue; }
        git push -u origin "$br"
    done
    ;;
reset)
    git fetch origin main
    for n in "${names[@]}"; do
        dir=$(dir_for "$n")
        [ -d "$dir" ] || { echo "no worktree at $dir"; continue; }
        # --hard drops commits and tracked changes; clean -fd drops new files
        # but not ignored ones (key.txt stays).
        (cd "$dir" && git reset --hard origin/main && git clean -fd)
        echo "reset: $dir back to origin/main"
    done
    ;;
remove)
    for n in "${names[@]}"; do
        dir=$(dir_for "$n")
        [ -d "$dir" ] || continue
        git worktree remove --force "$dir"
        echo "removed: $dir (branch $(branch_for "$n") kept)"
    done
    git worktree prune
    ;;
*)
    sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
    ;;
esac
