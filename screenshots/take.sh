#!/usr/bin/env bash
# Makes light.png and dark.png again, with a fake Hermes and made-up chats.
#
# The app runs on a screen that isn't shown, with its own home, settings and keyring, so nothing of yours gets
# into the pictures or is changed.
#
# Needs: bun, python-gobject, dbus, gnome-keyring, xvfb-run, xdotool and ffmpeg.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" != inside ]; then
    cargo build --release --manifest-path "$here/../Cargo.toml"
    for mode in light dark; do
        home=$(mktemp -d)
        mkdir -m 700 "$home/run"
        env -u WAYLAND_DISPLAY -u GNOME_KEYRING_CONTROL HOME="$home" XDG_RUNTIME_DIR="$home/run" \
            XDG_CONFIG_HOME="$home/config" XDG_DATA_HOME="$home/data" XDG_STATE_HOME="$home/state" \
            XDG_CACHE_HOME="$home/cache" GPUI_X11_SCALE_FACTOR=2 PORT=$((18700 + ${#mode})) \
            dbus-run-session -- xvfb-run -a -s "-screen 0 2400x1600x24" "$here/take.sh" inside "$mode"
        rm -r "$home"
    done
    exit
fi

trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
cd "$HOME"
printf 'HERMES_URL=http://127.0.0.1:%s\nHERMES_USERNAME=demo\nHERMES_PASSWORD=demo\n' "$PORT" >.env
printf demo | gnome-keyring-daemon --unlock --components=secrets --foreground >/dev/null 2>&1 &
python3 "$here/portal.py" "$2" &
bun "$here/hermes.js" &
sleep 1.5
"$here/../target/release/hermes-neutron" 2>/dev/null &
window=$(xdotool search --sync --onlyvisible --class hermes-neutron | head -n 1)
xdotool windowmove "$window" 0 0 windowsize "$window" 2400 1600
sleep 2
# The page of the groups, its only group, and the chats again.
for place in "46 156" "400 128" "46 60"; do
    # shellcheck disable=SC2086
    xdotool mousemove $place sleep 0.2 click 1
    sleep 1
done
# The second chat below the two pinned ones and the three projects. The first one just got something new.
xdotool mousemove 400 718 click 1
sleep 3
# The empty part of the rail, where nothing shows up. The pointer of this screen gets no further than 1279, 1023.
xdotool mousemove 46 900
sleep 1
ffmpeg -loglevel error -y -f x11grab -draw_mouse 0 -video_size 2400x1600 -i "$DISPLAY" -frames:v 1 "$here/$2.png"
