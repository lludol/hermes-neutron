#!/usr/bin/env bash
# Builds the app and adds it to the launcher of the desktop, for the current user only. Run it again to update.
# `./install.sh remove` takes it away again, and keeps your settings.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

data=${XDG_DATA_HOME:-$HOME/.local/share}
program=$HOME/.local/bin/hermes-neutron
entry=$data/applications/hermes-neutron.desktop
icon=$data/icons/hicolor/scalable/apps/hermes-neutron.svg

if [ "${1:-}" = remove ]; then
    rm -f "$program" "$entry" "$icon"
    echo "Removed hermes-neutron."
    exit
fi

cargo build --release
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/hermes-neutron" "$program"
install -Dm644 assets/icon.svg "$icon"
install -Dm644 assets/hermes-neutron.desktop "$entry"
# The launcher may not look for programs in ~/.local/bin.
sed -i "s|^Exec=.*|Exec=\"$program\"|" "$entry"
if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$data/applications" || true
fi
echo "Installed. Look for “Hermes Neutron” in your launcher."
