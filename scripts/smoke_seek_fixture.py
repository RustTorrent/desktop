"""Local BitTorrent swarm and indexed, two-colour AVI for playback tests.

The original is generated in memory. RustTorrent's private test profile starts
with complete pieces at the beginning and end of the video. The tracker and
seed are bound to loopback; the seed sends missing blocks only after release().
"""

import hashlib
import http.server
import json
import math
import socket
import socketserver
import struct
import threading
from urllib.parse import parse_qs, urlsplit

from smoke_linux_playback import bencode


FPS = 8
WIDTH = 160
HEIGHT = 96
SECONDS = 72
TARGET = 48
PHASE_START = 90
PHASE_STRIDE = 7
PHASE_WIDTH = 2
TICK_COLUMNS = tuple(12 + phase * 19 for phase in range(FPS))
RETURN_TICK_COLUMNS = TICK_COLUMNS[::-1]
TICK_ROWS = range(12, 20)
PIECE = 64 * 1024
FILENAME = "Estudio de movimiento.avi"


def chunk(name, body):
    return name + struct.pack("<I", len(body)) + body + (b"\0" if len(body) % 2 else b"")


def movie(center_marker=False, mark_resume_scene=False, second_origin=None):
    """Uncompressed DIB frames make target colours and byte offsets deterministic."""
    frame_bytes = WIDTH * HEIGHT * 3
    frames = FPS * SECONDS
    main = struct.pack("<14I", 1_000_000 // FPS, frame_bytes * FPS, 0, 0x10,
                       frames, 0, 1, frame_bytes, WIDTH, HEIGHT, 0, 0, 0, 0)
    stream = struct.pack("<4s4sIHHIIIIIIIIhhhh", b"vids", b"DIB ", 0, 0, 0, 0, 1,
                         FPS, 0, frames, frame_bytes, 0xffffffff, 0, 0, 0, WIDTH, HEIGHT)
    bitmap = struct.pack("<IiiHHIIiiII", 40, WIDTH, HEIGHT, 1, 24, 0, frame_bytes,
                         0, 0, 0, 0)
    video = chunk(b"LIST", b"strl" + chunk(b"strh", stream) + chunk(b"strf", bitmap))
    header = chunk(b"LIST", b"hdrl" + chunk(b"avih", main) + video)
    off = 4
    pixels = bytearray()
    index = bytearray()
    # A stepped luminance chart and a travelling marker give both scenes
    # identifiable pixels and visible motion, including on an unhurried peer.
    # Only the return test holds phase zero under a lower-left waiting notice.
    # Start its tick on the right so the whole mark stays visible.
    columns = TICK_COLUMNS if second_origin is None else RETURN_TICK_COLUMNS
    charts = {}
    for blue in (False, True):
        for phase in range(FPS):
            chart = bytearray()
            # The resume test identifies the scene with the green mark while
            # the travelling white mark identifies individual decoded frames.
            green_x = PHASE_START + (0 if blue and mark_resume_scene else phase * PHASE_STRIDE)
            for y in range(HEIGHT):
                for x in range(WIDTH):
                    level = 155 + 9 * (x // 16)
                    if y < 9 or y >= HEIGHT - 9:
                        grey = 160 if x % 16 == 0 else 34
                        pixel = (grey, grey, grey)
                    elif x == columns[phase] and y in TICK_ROWS:
                        pixel = (220, 220, 220)
                    elif center_marker and green_x <= x < green_x + PHASE_WIDTH and 44 <= y < 52:
                        # The buffering notice occupies the lower left of the
                        # new layout. This marker stays clear of it and of the HUD.
                        pixel = (65, 225, 65)
                    else:
                        pixel = (level, 62, 33) if blue else (35, 57, level)
                    chart.extend(pixel)
            charts[blue, phase] = chunk(b"00db", chart)
    for frame in range(frames):
        # The blue frame can only come from the requested four-second interval;
        # the already verified end of the file cannot satisfy the pixel check.
        target_scene = TARGET * FPS <= frame < (TARGET + 4) * FPS
        pixels.extend(charts[target_scene, frame % FPS])
        if second_origin is not None:
            # A white tick moves one source pixel each second. The green
            # marker on the right identifies the frame within that second.
            middle = second_origin + frame // FPS
            for y in range(HEIGHT // 2 - 4, HEIGHT // 2 + 4):
                start = len(pixels) - frame_bytes + (y * WIDTH + middle - 2) * 3
                pixels[start:start + 12] = b"\xff" * 12
        index.extend(struct.pack("<4sIII", b"00db", 0x10, off, frame_bytes))
        off += 8 + frame_bytes
    payload = chunk(b"RIFF", b"AVI " + header + chunk(b"LIST", b"movi" + pixels) + chunk(b"idx1", index))
    first_frame = 12 + len(header) + 12
    return payload, first_frame


class Fixture:
    def __init__(self, work, previous_lookahead=False, initial_seconds=22, seed_handler=None, center_marker=False,
                 filename=FILENAME, mark_resume_scene=False, nested_video=False, extra_prefix_pieces=0,
                 mark_seconds=False):
        origin = WIDTH // 2 - SECONDS - 1 if mark_seconds else None
        if mark_seconds:
            if origin < 2:
                raise ValueError("The frame needs room for the clock in its left half")
            (work / "frame-clock.json").write_text(json.dumps({
                "width": WIDTH, "height": HEIGHT, "origin": origin,
                "target": TARGET, "fps": FPS,
                "phaseCenter": PHASE_START + PHASE_WIDTH / 2, "phaseStride": PHASE_STRIDE,
                "tickColumns": RETURN_TICK_COLUMNS, "tickRows": list(TICK_ROWS),
            }), encoding="ascii")
        self.payload, frame_start = movie(center_marker, mark_resume_scene, origin)
        video_length = len(self.payload)
        self.media_offset = PIECE if nested_video else 0
        if nested_video:
            self.payload = b"A" * PIECE + self.payload
            frame_start += PIECE
        self.gate = threading.Event()
        self.connected = threading.Event()
        self.requested = threading.Event()
        self.served_pieces = set()
        self.announced = threading.Event()
        self.sent_bytes = 0
        self.mutex = threading.Lock()
        self.count = math.ceil(len(self.payload) / PIECE)
        stride = 8 + WIDTH * HEIGHT * 3
        self.target_piece = (frame_start + TARGET * FPS * stride) // PIECE
        first_missing = (frame_start + initial_seconds * FPS * stride) // PIECE
        after_missing = math.ceil((frame_start + 66 * FPS * stride) / PIECE)
        self.missing = set(range(first_missing, after_missing))
        # A partial peer has enough data for the destination scene, but cannot
        # finish the torrent. The player must recover before completion.
        target_scene = set(range(self.target_piece - 7, self.target_piece + 48))
        self.advertised = (set(range(self.count)) - self.missing) | target_scene
        if previous_lookahead:
            # The 0.11 player sometimes needed to finish its outstanding read
            # before issuing the new HTTP range. Only the baseline allows it.
            self.advertised.update(range(first_missing, first_missing + 12))
        info = {
            b"name": filename.encode(), b"private": 1,
            b"piece length": PIECE, b"pieces": b"".join(
                hashlib.sha1(self.payload[i:i + PIECE]).digest() for i in range(0, len(self.payload), PIECE)
            ),
        }
        # The shared-space test grows only the first file's manifest. Local
        # media offsets and payload hashes still describe the same tiny AVI.
        self.extra_prefix_pieces = extra_prefix_pieces
        if nested_video:
            info[b"name"] = b"Cuaderno de rodaje"
            info[b"files"] = [
                {b"path": [b"Archivo", filename.encode()], b"length": (1 + extra_prefix_pieces) * PIECE},
                {b"path": [b"Coleccion", b"Rodaje", filename.encode()], b"length": video_length},
            ]
            if extra_prefix_pieces:
                hashes = info[b"pieces"]
                info[b"pieces"] = hashes[:20] + bytes(20 * extra_prefix_pieces) + hashes[20:]
        else:
            info[b"length"] = video_length
        self.digest = hashlib.sha1(bencode(info)).digest()
        self.profile = work / "profile"
        self.folder = self.profile / "downloads" / self.digest.hex()
        self.file = self.folder / filename
        if nested_video:
            sibling = self.folder / "Archivo" / filename
            sibling.parent.mkdir(parents=True)
            sibling.write_bytes(self.payload[:PIECE])
            self.file = self.folder / "Coleccion" / "Rodaje" / filename
        self.file.parent.mkdir(parents=True)
        a = first_missing * PIECE
        b = after_missing * PIECE
        with self.file.open("wb") as file:
            file.write(self.payload[self.media_offset:a])
            file.seek(b - self.media_offset)
            file.write(self.payload[b:])
        self.seed = LocalServer(("127.0.0.1", 0), seed_handler or Seed)
        self.tracker = LocalServer(("127.0.0.1", 0), Tracker)
        self.seed.fixture = self.tracker.fixture = self
        self.torrent = work / "Estudio.torrent"
        url = f"http://127.0.0.1:{self.tracker.server_address[1]}/announce".encode()
        self.torrent.write_bytes(bencode({b"info": info, b"announce": url}))

    def __enter__(self):
        for server in (self.seed, self.tracker):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        return self

    def release(self):
        self.gate.set()

    def __exit__(self, *_):
        self.release()
        for server in (self.tracker, self.seed):
            server.shutdown()
            server.server_close()


class LocalServer(socketserver.ThreadingTCPServer):
    daemon_threads = True


class Tracker(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        fixture = self.server.fixture
        request = urlsplit(self.path.encode("ascii"))
        # parse_qs on bytes tries to decode binary info_hash as ASCII.
        query = parse_qs(request.query.decode("ascii"), encoding="latin1")
        if request.path != b"/announce" or query.get("info_hash") != [fixture.digest.decode("latin1")]:
            self.send_error(404)
            return
        fixture.announced.set()
        body = bencode(self.announce(fixture))
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def announce(self, fixture):
        peers = socket.inet_aton("127.0.0.1") + struct.pack("!H", fixture.seed.server_address[1])
        return {b"interval": 30, b"complete": 1, b"incomplete": 1, b"peers": peers}


class Seed(socketserver.StreamRequestHandler):
    def handle(self):
        fixture = self.server.fixture
        peer = self.request
        peer.settimeout(45)
        peer.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        try:
            hello = self.rfile.read(68)
            if hello[:20] != b"\x13BitTorrent protocol" or hello[28:48] != fixture.digest:
                return
            peer.sendall(hello[:20] + bytes(8) + fixture.digest + b"-RT0001-qa0123456789")
            bitfield = bytearray(math.ceil(fixture.count / 8))
            for idx in fixture.advertised:
                bitfield[idx // 8] |= 0x80 >> (idx % 8)
            self.message(5, bitfield)
            self.message(1, b"")
            fixture.connected.set()
            while prefix := self.rfile.read(4):
                length, = struct.unpack("!I", prefix)
                if length > PIECE:
                    return
                data = self.rfile.read(length)
                if len(data) != length:
                    return
                if length != 13 or data[0] != 6:
                    continue
                index, offset, size = struct.unpack("!III", data[1:])
                if index not in fixture.advertised or size > 16_384 or offset + size > PIECE:
                    return
                block = self.read_block(index, offset, size)
                if len(block) != size:
                    return
                self.block_requested(index, offset, size)
                if not fixture.gate.wait(120):
                    return
                self.message(7, data[1:9] + block)
                with fixture.mutex:
                    fixture.sent_bytes += size
                    fixture.served_pieces.add(index)
        except (ConnectionError, TimeoutError, struct.error):
            return

    def message(self, kind, body):
        self.request.sendall(struct.pack("!IB", len(body) + 1, kind) + body)

    def block_requested(self, index, offset, size):
        self.server.fixture.requested.set()

    def read_block(self, index, offset, size):
        start = index * PIECE + offset
        return self.server.fixture.payload[start:start + size]
