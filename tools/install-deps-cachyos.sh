#!/usr/bin/env bash
#
# Install everything needed to build and run Kognit on CachyOS (or any
# Arch-based distro: Arch, EndeavourOS, Manjaro, Garuda...).
#
#   ./tools/install-deps-cachyos.sh              # toolchain + build/runtime libs
#   ./tools/install-deps-cachyos.sh --dev        # also rust-analyzer, clippy, rustfmt, mold
#   ./tools/install-deps-cachyos.sh --acp        # also Node.js, Claude Code and the ACP adapter
#   ./tools/install-deps-cachyos.sh --rustup-sh  # use the rustup.rs installer instead of pacman's rustup
#
# Safe to re-run: pacman skips packages that are already installed and
# rustup only updates what is missing.

set -euo pipefail

WITH_DEV=0
WITH_ACP=0
USE_RUSTUP_SH=0
for arg in "$@"; do
    case "$arg" in
        --dev) WITH_DEV=1 ;;
        --acp) WITH_ACP=1 ;;
        --rustup-sh) USE_RUSTUP_SH=1 ;;
        -h|--help)
            sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) echo "unknown option: $arg (try --help)" >&2; exit 2 ;;
    esac
done

info()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn()  { printf '\033[1;33mwarning:\033[0m %s\n' "$*" >&2; }
die()   { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

command -v pacman >/dev/null 2>&1 || die "pacman not found; this script is for Arch-based systems."

# Run pacman as root, via sudo if we are not root already.
if [[ $EUID -eq 0 ]]; then
    SUDO=""
else
    command -v sudo >/dev/null 2>&1 || die "sudo not found; run this script as root."
    SUDO="sudo"
fi

# --- 1. Packages -----------------------------------------------------------

# Compiler, linker, make, pkg-config: the C side that some Rust crates need
# at build time (even pure-Rust projects link against system libraries).
BUILD_PKGS=(
    base-devel
    git
    pkgconf
)

# Libraries that eframe/egui (via winit + glow) load at runtime on Linux.
# Most of these are already present on any desktop install, but listing them
# makes the script work on a minimal one too.
GUI_PKGS=(
    wayland             # Wayland client library
    libxkbcommon        # keyboard handling (Wayland and X11)
    libxkbcommon-x11    # X11 backend for the above (winit needs it under X11)
    libx11 libxcursor libxrandr libxi libxcb   # X11 fallback
    mesa libglvnd       # OpenGL (glow renderer)
    fontconfig freetype2
)

# Native file dialogs: rfd talks to the XDG desktop portal over D-Bus, and
# the portal needs a desktop-specific backend to actually show a dialog.
PORTAL_PKGS=(xdg-desktop-portal)
case "${XDG_CURRENT_DESKTOP:-}" in
    *KDE*)   PORTAL_PKGS+=(xdg-desktop-portal-kde) ;;
    *GNOME*) PORTAL_PKGS+=(xdg-desktop-portal-gnome) ;;
    *)       PORTAL_PKGS+=(xdg-desktop-portal-gtk) ;;
esac

PKGS=("${BUILD_PKGS[@]}" "${GUI_PKGS[@]}" "${PORTAL_PKGS[@]}")

if [[ $USE_RUSTUP_SH -eq 0 ]]; then
    # Arch packages rustup itself (not a pinned rustc), so toolchains are
    # still managed with the normal `rustup` commands afterwards.
    PKGS+=(rustup)
fi

if [[ $WITH_DEV -eq 1 ]]; then
    PKGS+=(mold)   # fast linker; see the note at the end
fi

if [[ $WITH_ACP -eq 1 ]]; then
    # The Claude Code ACP adapter and Claude Code itself are npm packages.
    PKGS+=(nodejs npm)
fi

info "Installing packages with pacman: ${PKGS[*]}"
$SUDO pacman -S --needed --noconfirm "${PKGS[@]}"

# --- 2. Rust toolchain -----------------------------------------------------

if [[ $USE_RUSTUP_SH -eq 1 ]]; then
    if command -v rustup >/dev/null 2>&1; then
        info "rustup already installed; skipping rustup.rs installer"
    else
        info "Installing rustup from rustup.rs"
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path
        # shellcheck disable=SC1091
        source "$HOME/.cargo/env"
        warn "Add 'source \$HOME/.cargo/env' to your shell rc file to put cargo on PATH."
    fi
fi

# pacman's rustup ships with no toolchain selected; pick stable.
if ! rustup show active-toolchain >/dev/null 2>&1; then
    info "Installing the stable Rust toolchain"
    rustup default stable
else
    info "Rust toolchain already set up: $(rustup show active-toolchain)"
fi

COMPONENTS=(clippy rustfmt)
if [[ $WITH_DEV -eq 1 ]]; then
    COMPONENTS+=(rust-analyzer rust-src)
fi
info "Ensuring rustup components: ${COMPONENTS[*]}"
rustup component add "${COMPONENTS[@]}"

# --- 3. ACP: Claude Code + adapter (optional) ---------------------------------

if [[ $WITH_ACP -eq 1 ]]; then
    # Global npm installs go to a user-writable prefix so no sudo is needed
    # and the binaries land on PATH via ~/.local/bin.
    NPM_PREFIX="$HOME/.local"
    info "Installing Claude Code and the ACP adapter with npm (prefix $NPM_PREFIX)"
    npm install -g --prefix "$NPM_PREFIX" @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp
    if ! command -v claude-agent-acp >/dev/null 2>&1; then
        warn "$NPM_PREFIX/bin is not on your PATH. Kognit finds it anyway, but for"
        warn "the \`claude\` command in a terminal add it once:"
        warn "    fish:      fish_add_path ~/.local/bin"
        warn "    bash/zsh:  echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.bashrc   (or ~/.zshrc)"
    fi
fi

# --- 4. Summary ------------------------------------------------------------

info "Versions:"
rustc --version
cargo --version

cat <<'MSG'

Done. Build and run Kognit with:

    export ANTHROPIC_API_KEY=sk-ant-...
    cargo run --release -p kognit-app -- /path/to/a/folder

MSG

if [[ $WITH_ACP -eq 1 ]]; then
    cat <<'MSG'
ACP: log Claude Code in to your subscription once, then pick the
"ACP agent" backend in Kognit's chat header (Settings holds the command,
default: claude-agent-acp).

    claude          # then type /login and follow the browser flow, then /exit

MSG
fi

if [[ $WITH_DEV -eq 1 ]]; then
    cat <<'MSG'
Optional: faster debug-build linking with mold. Create .cargo/config.toml
(in this repo or in ~/.cargo) containing:

    [target.x86_64-unknown-linux-gnu]
    linker = "clang"
    rustflags = ["-C", "link-arg=-fuse-ld=mold"]

(install clang with: sudo pacman -S clang)

MSG
fi
