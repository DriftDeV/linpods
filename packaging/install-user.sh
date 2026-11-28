#!/usr/bin/env bash
# Installs linpods for the current user only (no root): the .desktop entry and the icon in ~/.local/share, and a
# ~/.local/bin/linpods link to the built binary. The GlobalShortcuts portal (hotkeys on Wayland) and the notification
# hints need the .desktop file installed under the app id io.github.driftdev.linpods.
#
#   packaging/install-user.sh [path/to/linpods]   # default: target/app/release/linpods, else target/app/debug/linpods
#   packaging/install-user.sh --uninstall
set -euo pipefail

ID=io.github.driftdev.linpods
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(dirname "$HERE")
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
APPS=$DATA/applications
ICONS=$DATA/icons/hicolor/scalable/apps
BIN=$HOME/.local/bin

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$APPS" || true
}

if [[ ${1:-} == --uninstall ]]; then
    rm -f "$APPS/$ID.desktop" "$ICONS/$ID.svg"
    [[ -L $BIN/linpods ]] && rm -f "$BIN/linpods"
    refresh
    echo "linpods removed (settings in ${XDG_CONFIG_HOME:-$HOME/.config}/linpods are kept)"
    exit 0
fi

exe=${1:-}
if [[ -z $exe ]]; then
    for candidate in "$ROOT/target/app/release/linpods" "$ROOT/target/app/debug/linpods"; do
        [[ -x $candidate ]] && exe=$candidate && break
    done
fi
[[ -n $exe && -x $exe ]] || { echo "linpods binary not found: build it first (cargo build -p linpods) or pass its path" >&2; exit 1; }
exe=$(realpath "$exe")

mkdir -p "$APPS" "$ICONS" "$BIN"
# A link, not a copy: the debug binary is hundreds of MB.
ln -sfn "$exe" "$BIN/linpods"
sed "s|^Exec=.*|Exec=$BIN/linpods|" "$HERE/$ID.desktop" > "$APPS/$ID.desktop"
install -m 0644 "$HERE/$ID.svg" "$ICONS/$ID.svg"
refresh
echo "installed: $APPS/$ID.desktop, $ICONS/$ID.svg, $BIN/linpods -> $exe"
