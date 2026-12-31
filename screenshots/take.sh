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
app="$here/../target/release/hermes-neutron"

# The first launch takes over the machine of .env, and makes its id. The files below need it.
"$app" 2>/dev/null &
first=$!
settings=$XDG_CONFIG_HOME/hermes-neutron state=$XDG_STATE_HOME/hermes-neutron
for _ in $(seq 100); do
    [ -s "$settings/machines.json" ] && break
    sleep 0.1
done
machine=$(grep -oE '"id": *"[^"]+"' "$settings/machines.json" | cut -d '"' -f 4)
kill "$first"
wait "$first" || true

# A narrow list, so that two tiles have room. Two agents are pinned. At the left the chat of the agent that
# coordinates, and at the right an ordinary chat, with a group in a tab behind it.
mkdir -p "$state"
echo 290 >"$state/sidebar-width"
printf '[{"machine":"%s","profile":"personal","name":"Juno"},{"machine":"%s","profile":"work","name":"Moss"}]' \
    "$machine" "$machine" >"$state/pinned-agents.json"
agent='{"is_permanent":true,"key":{"machine":"'$machine'","profile":"personal","id":"bot-personal"},"title":"Juno"}'
group='{"room":{"machine":"'$machine'","profile":"work","id":"demo-group"},"title":"Shop release"}'
chat='{"key":{"machine":"'$machine'","profile":"work","id":"demo-0"},"title":"Faster search"}'
printf '{"root":{"Tile":{"id":1,"tabs":[%s,%s],"active":0}},"active":1,"next_id":1}' "$agent" "$chat" >"$state/layout.json"
left='{"Tile":{"id":1,"tabs":['$agent'],"active":0}}'
right='{"Tile":{"id":2,"tabs":['$group','$chat'],"active":1}}'
printf '{"root":{"Split":{"id":3,"axis":"Horizontal","children":[[0.5,%s],[0.5,%s]]}},"active":1,"next_id":3}' \
    "$left" "$right" >"$state/layout-groups.json"

"$app" 2>/dev/null &
window=$(xdotool search --sync --onlyvisible --class hermes-neutron | head -n 1)
xdotool windowmove "$window" 0 0 windowsize "$window" 2400 1600
# Without the focus, nothing counts as read.
xdotool windowfocus "$window"
sleep 3
# The page of the agents.
xdotool mousemove 46 250 click 1
sleep 2
# The empty part of the rail, where nothing shows up. The pointer of this screen gets no further than 1279, 1023.
xdotool mousemove 46 900
sleep 1
ffmpeg -loglevel error -y -f x11grab -draw_mouse 0 -video_size 2400x1600 -i "$DISPLAY" -frames:v 1 "$here/$2.png"
