#!/usr/bin/env bash
# Run inside an isolated Xvfb display and D-Bus session.
set -euo pipefail

image=$(realpath "$1")
codecs_test=$(realpath "$(dirname "$0")/bundle_linux_smoke.py")
playback_test=$(realpath "$(dirname "$0")/smoke_linux_playback.py")
scratch=$(mktemp -d)
app_pid=""
wm_pid=""
cleanup() {
  for pid in "$app_pid" "$wm_pid"; do
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      timeout 5 tail --pid="$pid" -f /dev/null || kill -KILL "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  rm -rf -- "$scratch"
}
trap cleanup EXIT

cd "$scratch"
export HOME="$scratch/home" XDG_RUNTIME_DIR="$scratch/runtime"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_CACHE_HOME="$HOME/.cache"
export GDK_BACKEND=x11 WINIT_UNIX_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1
mkdir -p -m 700 "$HOME" "$XDG_RUNTIME_DIR"

chmod u+x "$image"
"$image" --appimage-extract > /dev/null
test -s "$scratch/squashfs-root/usr/share/doc/RustTorrent/packages.tsv"
desktop_entry="$scratch/squashfs-root/usr/share/applications/RustTorrent.desktop"
grep -Eq '^MimeType=(.*;)?application/x-bittorrent(;|$)' "$desktop_entry"
grep -Eq '^Exec=.*%F([[:space:]]|$)' "$desktop_entry"
ffmpeg -nostdin -loglevel error -f lavfi -i 'testsrc2=size=128x96:rate=8' -t 3 \
  -c:v libx265 -preset ultrafast -x265-params 'log-level=error:pools=1' -an muestra.mkv
python3 "$codecs_test" "$scratch/squashfs-root" "$scratch/muestra.mkv"
ffmpeg -nostdin -loglevel error -f lavfi -i 'color=c=red:s=160x96:r=4:d=76' \
  -f lavfi -i 'color=c=blue:s=160x96:r=4:d=76' \
  -map 0:v -c:v libx264 -preset ultrafast -threads 1 -g 8 rojo.mkv \
  -map 1:v -c:v libx265 -preset ultrafast -x265-params 'log-level=error:pools=1:keyint=8' azul.mkv
digest=$(python3 "$playback_test" prepare "$scratch")
openbox --sm-disable &
wm_pid=$!
timeout 10 bash -c 'until wmctrl -m >/dev/null 2>&1; do sleep 0.2; done'

export RUSTTORRENT_DATA_DIR="$scratch/profile"
APPIMAGE="$image" APPDIR="$scratch/squashfs-root" ./squashfs-root/AppRun "$scratch/temporada.torrent" &
app_pid=$!
window=$(timeout 45 xdotool search --sync --onlyvisible --limit 1 --name '^RustTorrent$')
printf -v window_id '0x%x' "$window"
xprop -id "$window_id" _NET_WM_WINDOW_TYPE | grep -qw _NET_WM_WINDOW_TYPE_NORMAL
kill -0 "$app_pid"
python3 "$playback_test" verify "$scratch" "$digest" "$window" "$app_pid"
wmctrl -ic "$window_id"
timeout 20 tail --pid="$app_pid" -f /dev/null
wait "$app_pid"
app_pid=""
echo "RustTorrent opened its main window and exited when it closed."
