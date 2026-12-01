#!/bin/sh
# Install Unrealizer for the current user (no root needed).
#   ./install.sh              installs to ~/.local
#   PREFIX=/usr/local sudo -E ./install.sh   installs system-wide
#   ./install.sh --uninstall  removes it again
set -eu

PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin"
APPS="$PREFIX/share/applications"
HERE="$(cd "$(dirname "$0")" && pwd)"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN/unrealizer" "$BIN/unrealizer-viewer" "$APPS/unrealizer-viewer.desktop"
    echo "Removed Unrealizer from $PREFIX"
    exit 0
fi

mkdir -p "$BIN" "$APPS"
install -m 755 "$HERE/unrealizer" "$HERE/unrealizer-viewer" "$BIN/"
sed "s|^Exec=.*|Exec=$BIN/unrealizer-viewer %F|" "$HERE/unrealizer-viewer.desktop" > "$APPS/unrealizer-viewer.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" >/dev/null 2>&1 || true

echo "Installed unrealizer and unrealizer-viewer to $BIN"
case ":$PATH:" in
    *":$BIN:"*) ;;
    *) echo "Add $BIN to your PATH to run 'unrealizer' from a terminal." ;;
esac
