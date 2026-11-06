#!/usr/bin/env bash
# Install the Kognit icon into the freedesktop hicolor theme.
#   ./install.sh            -> ~/.local/share/icons (per-user, no sudo)
#   ./install.sh --system   -> /usr/share/icons    (needs sudo)
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$HERE/dist/hicolor"

if [[ ! -d "$SRC" ]]; then
  echo "dist/hicolor missing - run 'python3 package.py' first" >&2
  exit 1
fi

if [[ "${1:-}" == "--system" ]]; then
  TARGET="/usr/share/icons"
  SUDO="sudo"
else
  TARGET="${XDG_DATA_HOME:-$HOME/.local/share}/icons"
  SUDO=""
fi

$SUDO mkdir -p "$TARGET"
$SUDO cp -r "$SRC/." "$TARGET/hicolor/"

# Refresh caches so KDE picks the icon up without a re-login.
gtk-update-icon-cache -f -t "$TARGET/hicolor" >/dev/null 2>&1 || true
for k in kbuildsycoca6 kbuildsycoca5; do
  command -v "$k" >/dev/null 2>&1 && "$k" --noincremental >/dev/null 2>&1 || true
done

echo "Installed Kognit icons into $TARGET/hicolor"
echo "Desktop entry: Icon=kognit"
