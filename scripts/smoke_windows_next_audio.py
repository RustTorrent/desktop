"""Observe the first three wire REQUESTs while RustTorrent prepares an audio track."""

import argparse
from contextlib import ExitStack
import io
import json
from pathlib import Path
import shutil
import struct
import tempfile
import threading
import wave

from smoke_seek_fixture import LocalServer, Tracker
from smoke_windows_desktop import run_desktop
from smoke_windows_next_episode import PIECE, TwoPieceSeed, aligned
from smoke_windows_playlist import solid_video, write_playlist


RATE = 48_000
TITLE = "Archivo de sonido"
FIRST = "01 - Norte.avi"
FIRST_SECONDS = 25
BULK = "Mapas.dat"
PRIORITIES = {"1": "low", "2": "high"}


def wav(length):
    """Silent stereo PCM with the same piece boundaries as the M4A."""
    stream = io.BytesIO()
    with wave.open(stream, "wb") as recording:
        recording.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        recording.writeframes(bytes(length - 44))  # PCM RIFF header
    return stream.getvalue()


def m4a():
    """Non-fragmented Apple Lossless, with the complete sample table after mdat."""
    def box(kind, *parts):
        body = b"".join(parts)
        return struct.pack(">I4s", 8 + len(body), kind) + body

    def words(*values):
        return struct.pack(f">{len(values)}I", *values)

    # ALAC stereo channel pair, uncompressed 16-bit samples, END and byte alignment.
    # Explicit sample sizes make the real index larger than one 16 KiB wire piece.
    frames, samples = 4096, 512
    packet = b"\x20\x00\x02" + bytes(samples * 4 - 1) + b"\x01\xc0"
    duration = frames * samples
    ftyp = box(b"ftyp", b"M4A ", words(0), b"M4A isommp42")
    mdat = box(b"mdat", packet * frames)
    config = struct.pack(">IBBBBBBHIII", samples, 0, 16, 40, 10, 14, 2, 255, len(packet),
                         len(packet) * 8 * RATE // samples, RATE)
    entry = box(b"alac", struct.pack(">6xH8xHH4xI", 1, 2, 16, RATE << 16),
                box(b"alac", words(0), config))
    stbl = box(b"stbl",
               box(b"stsd", words(0, 1), entry),
               box(b"stts", words(0, 1, frames, samples)),
               box(b"stsc", words(0, 1, 1, frames, 1)),
               box(b"stsz", words(0, 0, frames), words(len(packet)) * frames),
               box(b"stco", words(0, 1, len(ftyp) + 8)))
    dinf = box(b"dinf", box(b"dref", words(0, 1), box(b"url ", words(1))))
    minf = box(b"minf", box(b"smhd", words(0, 0)), dinf, stbl)
    mdia = box(b"mdia", box(b"mdhd", words(0, 0, 0, RATE, duration, 0x55C40000)),
               box(b"hdlr", words(0, 0), b"soun", bytes(12), b"Audio\0"), minf)
    matrix = words(65536, 0, 0, 0, 65536, 0, 0, 0, 1 << 30)
    tkhd = box(b"tkhd", words(7, 0, 0, 1, 0, duration, 0, 0, 0, 1 << 24), matrix, bytes(8))
    mvhd = box(b"mvhd", words(0, 0, 0, RATE, duration, 65536, 1 << 24), bytes(8), matrix, bytes(24), words(2))
    moov = box(b"moov", mvhd, box(b"trak", tkhd, mdia))
    if not PIECE < len(moov) < 2 * PIECE:
        raise AssertionError("The M4A index must require both final pieces")
    padding = box(b"free", bytes(-(len(ftyp) + len(mdat) + 8 + len(moov)) % PIECE))
    return ftyp + mdat + padding + moov


class AudioSeed(TwoPieceSeed):
    def block_requested(self, index, offset, size):
        swarm = self.server.fixture
        with swarm.mutex:
            if len(swarm.orders) < 3:
                swarm.orders.append((index, offset, size))
                return
        # Playback of the new track must work without a fourth delivery.
        swarm.stop.wait(120)
        raise ConnectionAbortedError


class Swarm:
    def __init__(self, work, cleanup, kind, baseline):
        self.track = f"02 - Sur.{kind}"
        self.indexed = kind == "m4a" and not baseline
        first = aligned(solid_video((205, 50, 40), seconds=FIRST_SECONDS, fps=4))
        second = m4a()
        if kind == "wav":
            second = wav(len(second))
        bulk = bytes([193]) * (PIECE * 80)
        if len(first) % PIECE or len(second) % PIECE or len(second) <= PIECE * 80:
            raise AssertionError("Head and tail must be aligned, disjoint and outside the neighbouring files")
        self.head = len(first) // PIECE
        self.bulk_start = self.head + len(second) // PIECE
        self.payload = first + second + bulk
        self.count = len(self.payload) // PIECE
        self.advertised = {self.head, *range(self.bulk_start - 2, self.count)}
        self.offer = threading.Event()
        self.choked = threading.Event()
        self.stop = threading.Event()
        self.gate = threading.Event()
        self.gate.set()
        self.announced = threading.Event()
        self.connected = threading.Event()
        self.served_pieces = set()
        self.sent_bytes = 0
        self.orders = []
        self.mutex = threading.Lock()
        self.seed = cleanup.enter_context(LocalServer(("127.0.0.1", 0), AudioSeed))
        tracker = cleanup.enter_context(LocalServer(("127.0.0.1", 0), Tracker))
        url = f"http://127.0.0.1:{tracker.server_address[1]}/announce"
        digest = write_playlist(work, [(FIRST, first), (self.track, second), (BULK, bulk)], TITLE, PIECE, url)
        self.digest = bytes.fromhex(digest)
        profile = work / "profile"
        folder = profile / "downloads" / digest
        self.track_path = folder / self.track
        # Use nonzero damage even for the WAV's silent tail. All three hashes
        # must fail before the private peer is allowed to offer a single block.
        missing = bytes([91]) * (2 * PIECE)
        self.track_path.write_bytes(missing[:PIECE] + second[PIECE:-2 * PIECE] + missing)
        self.expected = second if self.indexed else second[:-2 * PIECE] + missing
        (folder / BULK).write_bytes(bytes(len(bulk)))
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        row = {"info_hash": digest, "output_folder": str(folder), "is_paused": False,
               "trackers": [url], "file_priorities": PRIORITIES}
        (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
        (profile / "viewing.json").write_text('{"autoplay":true,"keep_controls_visible":true}', encoding="utf-8")
        (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
        (profile / "reproductor.json").write_text('{"speed":1,"volume":0,"muted":true,"files":[]}', encoding="utf-8")
        fixture = {"title": TITLE, "first": FIRST, "next": self.track, "duration": FIRST_SECONDS,
                   "pending": "77 de 80 piezas" if self.indexed else "63 de 64 piezas",
                   "complete": "80 de 80 piezas" if self.indexed else "64 de 64 piezas",
                   "missingIndex": baseline and kind == "m4a"}
        (work / "fixture.json").write_text(json.dumps(fixture), encoding="utf-8")
        for server in (self.seed, tracker):
            server.fixture = self
            threading.Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
        cleanup.callback(self.offer.set)
        cleanup.callback(self.stop.set)

    def tick(self, work):
        if self.choked.is_set() and not (work / "peer-ready").exists():
            (work / "peer-ready").touch()
        if (work / "offer").exists():
            self.offer.set()
        delivered = work / "delivered"
        with self.mutex:
            if self.sent_bytes != 3 * PIECE or delivered.exists():
                return
            orders = list(self.orders)
        indices = [piece for piece, _, _ in orders]
        tail = [self.bulk_start - 1, self.bulk_start - 2]
        expected_after_head = indices[1:] == tail if self.indexed else all(i >= self.bulk_start for i in indices[1:])
        if (indices[0] != self.head or len(set(indices)) != 3 or not expected_after_head
                or any((offset, size) != (0, PIECE) for _, offset, size in orders)):
            raise AssertionError(f"Unexpected wire REQUESTs {orders}, head={self.head}, tail={tail}, indexed={self.indexed}")
        if self.track_path.read_bytes() == self.expected:
            delivered.touch()


def verify(app, kind, baseline, capture=None):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-next-audio-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        swarm = Swarm(work, cleanup, kind, baseline)
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), ["-Capture"] if capture else [],
                        tick=lambda: swarm.tick(work),
                        helpers=("smoke_windows_transport.ps1",), timeout=120)
        except Exception as error:
            error.add_note(f"{kind}: offered={swarm.offer.is_set()}, orders={swarm.orders}, bytes={swarm.sent_bytes}")
            raise
        if swarm.sent_bytes != 3 * PIECE or swarm.track_path.read_bytes() != swarm.expected:
            raise AssertionError("Unexpected deliveries after the third wire REQUEST")
        row, = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"].values()
        if row.get("file_priorities") != PRIORITIES or row.get("only_files") is not None or row["is_paused"]:
            raise AssertionError("Preparing audio changed the user's file selection, pause state or priorities")
        history = json.loads((work / "profile/reproductor.json").read_text(encoding="utf-8"))
        if history.get("finished") != [f"{swarm.digest.hex()}/0"]:
            raise AssertionError(f"Expected only the first track to finish, got {history.get('finished')}")
        if capture:
            capture.mkdir(parents=True, exist_ok=True)
            for phase in ("prepared", "handoff"):
                shutil.copyfile(work / f"{phase}.png", capture / f"{kind}-{phase}.png")
        report = (work / "result.txt").read_text(encoding="utf-8")
        print(f"{kind}: {report} Wire REQUESTs: {swarm.orders}.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--baseline", action="store_true", help="expect the prefix-only M4A behavior of 0.191.0")
    parser.add_argument("--format", choices=("m4a", "wav"), help="run only one format")
    parser.add_argument("--capture-directory", type=Path, help="save preparation statistics and the second track")
    args = parser.parse_args()
    for kind in (args.format,) if args.format else ("m4a", "wav"):
        verify(args.application.resolve(strict=True), kind, args.baseline, args.capture_directory)
