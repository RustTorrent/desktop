"""Fixture BitTorrent y controles de la prueba de escritorio dentro de Xvfb."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def bencode(value):
    if isinstance(value, bytes):
        return str(len(value)).encode() + b":" + value
    if isinstance(value, int):
        return b"i" + str(value).encode() + b"e"
    if isinstance(value, list):
        return b"l" + b"".join(map(bencode, value)) + b"e"
    return b"d" + b"".join(bencode(k) + bencode(value[k]) for k in sorted(value)) + b"e"


def prepare(work):
    # The manifest lists the episodes in reverse playback order.
    episodes = [(b"Episodio 10.mkv", (work / "azul.mkv").read_bytes()),
                (b"Episodio 2.mkv", (work / "rojo.mkv").read_bytes())]
    piece = 16_384
    payload = b"".join(data for _, data in episodes)
    info = {
        b"files": [{b"length": len(data), b"path": [b"Temporada", name]} for name, data in episodes],
        b"name": b"Ensayo de reproduccion", b"private": 1, b"piece length": piece,
        b"pieces": b"".join(hashlib.sha1(payload[i:i + piece]).digest() for i in range(0, len(payload), piece)),
    }
    digest = hashlib.sha1(bencode(info)).hexdigest()
    destination = work / "profile" / "downloads" / digest / "Temporada"
    destination.mkdir(parents=True)
    for name, data in episodes:
        (destination / name.decode()).write_bytes(data)
    (work / "temporada.torrent").write_bytes(bencode({b"info": info}))
    return digest


def command(*args):
    return subprocess.check_output(args, timeout=6)


def wait_for(description, check, seconds=30, retry=None):
    deadline = time.monotonic() + seconds
    next_retry = 0
    while time.monotonic() < deadline:
        if check():
            return
        if retry and time.monotonic() >= next_retry:
            retry()
            next_retry = time.monotonic() + 1
        time.sleep(0.2)
    raise RuntimeError(description)


def read_json(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return {}


def rgb_frame(frame, channel):
    # Sample a 24×24 region to tolerate compositor dithering.
    if len(frame) != 24 * 24 * 3:
        return False
    count = sum(rgb[channel] > 170 and all(x < 80 for i, x in enumerate(rgb) if i != channel)
                for rgb in zip(frame[::3], frame[1::3], frame[2::3]))
    return count > 24 * 24 * 0.9


def verify(work, digest, window, pid):
    profile = work / "profile"
    if int(command("xdotool", "getwindowpid", window)) != pid:
        raise RuntimeError("The window does not belong to the RustTorrent process")
    command("xdotool", "windowactivate", "--sync", window)

    def key(name):
        if int(command("xdotool", "getactivewindow")) != int(window):
            raise RuntimeError("RustTorrent lost focus on the test desktop")
        command("xdotool", "key", "--clearmodifiers", name)

    def imported():
        session = read_json(profile / "session" / "session.json").get("torrents", {})
        return any(t.get("info_hash") == digest for t in session.values())

    wait_for("The local torrent was not imported", imported, retry=lambda: key("Return"))
    geometry = dict(line.split("=", 1) for line in
                    command("xdotool", "getwindowgeometry", "--shell", window).decode().splitlines())
    x = int(geometry["X"]) + int(geometry["WIDTH"]) * 2 // 5
    y = int(geometry["Y"]) + int(geometry["HEIGHT"]) * 2 // 5

    def painted(channel):
        frame = command("ffmpeg", "-nostdin", "-loglevel", "error", "-f", "x11grab",
                        "-draw_mouse", "0", "-video_size", "24x24", "-framerate", "12",
                        "-i", f"{os.environ['DISPLAY']}+{x},{y}", "-frames:v", "1",
                        "-threads", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1")
        return rgb_frame(frame, channel)

    def saved(index):
        history = read_json(profile / "reproductor.json").get("files", [])
        return any(k == f"{digest}/{index}" and 10_000 <= t < 68_000 for k, t in history)

    wait_for("The first episode did not appear in the video surface", lambda: painted(0), retry=lambda: key("Return"))
    key("Right")
    wait_for("The first episode did not save its playback position", lambda: saved(1))
    key("Next")  # Page Down on X11.
    wait_for("Page Down did not show the second episode in the same window", lambda: painted(2))
    key("Right")
    wait_for("The second episode did not save its own playback position", lambda: saved(0))
    windows = {int(fields[0], 16) for line in command("wmctrl", "-lp").decode().splitlines()
               if len(fields := line.split()) >= 3 and fields[2] == str(pid)}
    if windows != {int(window)}:
        raise RuntimeError("Playback moved to another window")
    print("Verified both files in the original window using their frame colors and saved playback positions.")


if __name__ == "__main__":
    work = Path(sys.argv[2])
    if sys.argv[1] == "prepare":
        print(prepare(work))
    elif sys.argv[1] == "verify":
        verify(work, sys.argv[3], sys.argv[4], int(sys.argv[5]))
    else:
        raise SystemExit("Expected prepare or verify")
