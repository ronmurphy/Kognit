#!/usr/bin/env bash
# Install Kognit for the current user, no sudo: a release build to
# ~/.local/bin, the icon set into the hicolor theme, and a desktop entry so
# it shows in the application menu, the taskbar and "Open with".
#
#   tools/install-desktop.sh            # build and install
#   tools/install-desktop.sh --no-build # reuse target/release/kognit
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="$HOME/.local/bin"
ICONS="$DATA/icons/hicolor"
APPS="$DATA/applications"

if [[ "${1:-}" != "--no-build" ]]; then
    cargo build --release --manifest-path "$HERE/Cargo.toml" -p kognit-app
fi

# `install -D` creates the target directories as it goes.
install -Dm755 "$HERE/target/release/kognit" "$BIN_DIR/kognit"

for s in 16 22 24 32 48 64 128 256 512; do
    install -Dm644 "$HERE/assets/icons/png/kognit_$s.png" "$ICONS/${s}x${s}/apps/kognit.png"
done
install -Dm644 "$HERE/assets/icons/svg/kognit.svg" "$ICONS/scalable/apps/kognit.svg"
install -Dm644 "$HERE/assets/icons/svg/kognit-symbolic.svg" "$ICONS/scalable/apps/kognit-symbolic.svg"

# The desktop entry, with Exec pointing at the installed binary by full
# path (launchers do not always have ~/.local/bin on PATH).
mkdir -p "$APPS"
sed "s|^Exec=.*|Exec=$BIN_DIR/kognit %F|" "$HERE/assets/icons/kognit.desktop" > "$APPS/kognit.desktop"

# Refresh the caches so KDE and GNOME see it without a re-login.
update-desktop-database "$APPS" >/dev/null 2>&1 || true
gtk-update-icon-cache -f -t "$ICONS" >/dev/null 2>&1 || true
for k in kbuildsycoca6 kbuildsycoca5; do
    command -v "$k" >/dev/null 2>&1 && "$k" --noincremental >/dev/null 2>&1 || true
done

echo "Installed: $BIN_DIR/kognit, icons in $ICONS, $APPS/kognit.desktop"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "Note: $BIN_DIR is not on your PATH; the menu entry works anyway." ;;
esac
