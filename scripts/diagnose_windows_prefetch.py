"""Compare libVLC read-ahead policies for an incomplete AVI from an extracted Windows MSI.

python scripts/diagnose_windows_prefetch.py path/to/rusttorrent.exe --trials 3

Both runs delay the demuxer by one second after the first HTTP request. This
allows its prefetch worker to run ahead. The test server withholds the same
middle pieces until the decoder stops. All media and HTTP traffic are local.
"""

import argparse
import ctypes
import http.server
import os
from pathlib import Path
import re
import threading
import time
import zlib
from contextlib import ExitStack

from media_engine import RUNTIME_DIR
from smoke_seek_fixture import FPS, HEIGHT, PIECE, WIDTH, movie


class PartialAvi(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        server = self.server
        size = len(server.payload)
        header = self.headers.get("Range")
        match = re.fullmatch(r"bytes=(\d+)-(\d*)", header or "")
        start = int(match[1]) if match else 0
        end = min(int(match[2]) + 1, size) if match and match[2] else size
        if self.path != "/opening.avi":
            self.send_error(404)
            return
        if (header and not match) or start >= end:
            self.send_error(416)
            return
        server.requests.append((start, end, server.elapsed_ms()))
        server.first_request.set()
        self.send_response(206 if match else 200)
        self.send_header("Content-Type", "video/x-msvideo")
        self.send_header("Content-Length", str(end - start))
        self.send_header("Accept-Ranges", "bytes")
        if match:
            self.send_header("Content-Range", f"bytes {start}-{end - 1}/{size}")
        self.end_headers()
        try:
            while start < end:
                if server.prefix <= start < server.tail:
                    if server.blocked is None:
                        server.blocked = start
                    server.stop.wait()
                    break
                following = min(start + PIECE, end)
                if start < server.prefix:
                    following = min(following, server.prefix)
                self.wfile.write(server.payload[start:following])
                start = following
        except OSError:
            # libVLC can abandon this connection when it seeks to another range.
            pass
        self.close_connection = True


def decode(library, server, bounded):
    ptr = ctypes.c_void_p

    def api(name, result, *arguments):
        function = getattr(library, f"libvlc_{name}")
        function.restype = result
        function.argtypes = arguments
        return function

    options = [b"--ignore-config", b"--verbose=2", b"--intf=dummy", b"--no-video-title-show",
               b"--no-media-library", b"--no-metadata-network-access", b"--no-sub-autodetect-file",
               b"--network-caching=450", b"--no-plugins-scan"]
    if bounded:
        options.extend([b"--prefetch-buffer-size=256", b"--prefetch-read-size=65536"])
    delay = []
    get_object = api("log_get_object", None, ptr, ctypes.POINTER(ctypes.c_char_p),
                     ctypes.POINTER(ctypes.c_char_p), ctypes.POINTER(ctypes.c_size_t))

    @ctypes.CFUNCTYPE(None, ptr, ctypes.c_int, ptr, ctypes.c_char_p, ptr)
    def delay_demux(_opaque, _level, context, message, _arguments):
        if delay or not server.first_request.is_set() or not message or not message.startswith(b"looking for"):
            return
        kind = ctypes.c_char_p()
        get_object(context, ctypes.byref(kind), None, None)
        if kind.value == b"demux" and not delay:
            delay.append(server.elapsed_ms())
            time.sleep(1)

    stride = 128 * 4
    pixels = ctypes.create_string_buffer(stride * 96 + 31)
    plane = (ctypes.addressof(pixels) + 31) & ~31
    first_picture = None
    pictures = set()

    @ctypes.CFUNCTYPE(ptr, ptr, ctypes.POINTER(ptr))
    def lock(_opaque, planes):
        planes[0] = plane
        return None

    @ctypes.CFUNCTYPE(None, ptr, ptr)
    def display(_opaque, _picture):
        nonlocal first_picture
        red, green, blue = ctypes.string_at(plane + 48 * stride + 32 * 4, 3)
        if red > green + 60 and red > blue + 60:
            if first_picture is None:
                first_picture = server.elapsed_ms()
            pictures.add(zlib.crc32(ctypes.string_at(plane, stride * 96)))

    with ExitStack() as resources:
        instance = api("new", ptr, ctypes.c_int, ctypes.POINTER(ctypes.c_char_p))(
            len(options), (ctypes.c_char_p * len(options))(*options))
        if not instance:
            raise RuntimeError("Could not initialize the packaged libVLC")
        resources.callback(api("release", None, ptr), instance)
        api("log_set", None, ptr, ptr, ptr)(instance, delay_demux, None)
        url = f"http://127.0.0.1:{server.server_port}/opening.avi".encode("ascii")
        media = api("media_new_location", ptr, ptr, ctypes.c_char_p)(instance, url)
        if not media:
            raise RuntimeError("Could not open the local AVI URL")
        resources.callback(api("media_release", None, ptr), media)
        player = api("media_player_new_from_media", ptr, ptr)(media)
        if not player:
            raise RuntimeError("Could not create the native player")
        resources.callback(api("media_player_release", None, ptr), player)
        api("video_set_callbacks", None, ptr, ptr, ptr, ptr, ptr)(player, lock, None, display, None)
        api("video_set_format", None, ptr, ctypes.c_char_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint)(
            player, b"RGBA", 128, 96, stride)
        clock = api("media_player_get_time", ctypes.c_int64, ptr)
        began = time.monotonic()
        server.elapsed_ms = lambda: round(1000 * (time.monotonic() - began))
        if api("media_player_play", ctypes.c_int, ptr)(player):
            raise RuntimeError("The decoder refused to start")
        try:
            while time.monotonic() - began < 8 and (len(pictures) < 2 or clock(player) < 200):
                time.sleep(0.025)
            position = clock(player)
        finally:
            server.stop.set()
            api("media_player_stop", None, ptr)(player)
    if len(delay) != 1:
        raise RuntimeError("The one-second demux delay did not run exactly once after the first GET")
    return first_picture, len(pictures), position, delay[0]


def trial(library, payload, first_frame, bounded):
    stride = 8 + WIDTH * HEIGHT * 3
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), PartialAvi) as server:
        server.payload = payload
        server.prefix = (first_frame + 22 * FPS * stride) // PIECE * PIECE
        server.tail = (first_frame + 66 * FPS * stride + PIECE - 1) // PIECE * PIECE
        server.requests = []
        server.first_request = threading.Event()
        server.blocked = None
        server.stop = threading.Event()
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            picture, distinct, clock, delay = decode(library, server, bounded)
        finally:
            server.stop.set()
            server.shutdown()
            thread.join()
    index = payload.rindex(b"idx1")
    index_get = next(((start, ms) for start, end, ms in server.requests if server.tail <= start <= index < end), None)
    lookup = f"byte {index_get[0]} at {index_get[1]} ms" if index_get else "not requested"
    first = f"{picture} ms" if picture is not None else "not presented in 8 s"
    blocked = f"byte {server.blocked}" if server.blocked is not None else "none"
    print(f"  {'256 KiB' if bounded else 'default'} | demux delayed at {delay} ms | "
          f"index GET {lookup} | first red picture {first} | "
          f"{distinct} distinct pictures | clock {clock} ms | first blocked read {blocked}", flush=True)
    return index_get is not None, distinct >= 2 and clock >= 200


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("application", type=Path, help="rusttorrent.exe extracted from a Windows x64 MSI")
    parser.add_argument("--trials", type=int, default=1, help="number of paired comparisons (default 1)")
    args = parser.parse_args()
    if args.trials < 1:
        parser.error("--trials must be positive")
    installation = args.application.resolve(strict=True).parent
    codec = installation / RUNTIME_DIR / "bin"
    for variable in ("VLC_PLUGIN_PATH", "VLC_DATA_PATH"):
        os.environ.pop(variable, None)
    # Keep the exact core DLL from this installation loaded for all paired trials.
    core = ctypes.CDLL(str(codec / "libvlccore.dll"), winmode=0x800)
    library = ctypes.CDLL(str(codec / "libvlc.dll"), winmode=0x800)
    payload, first_frame = movie(center_marker=True)
    results = []
    for attempt in range(args.trials):
        print(f"Trial {attempt + 1}", flush=True)
        results.append([trial(library, payload, first_frame, bounded) for bounded in (False, True)])
    reproduced = sum(not default[0] and limited == (True, True) for default, limited in results)
    print(f"{reproduced}/{args.trials} pairs recovered index access and playback only with bounded read-ahead. "
          f"Playback advanced in {sum(default[1] for default, _ in results)} default and "
          f"{sum(limited[1] for _, limited in results)} bounded trials.")


if __name__ == "__main__":
    main()
