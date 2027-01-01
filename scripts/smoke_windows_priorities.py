"""Verify file and folder priorities on the native Windows UI and the BitTorrent wire.

python scripts/smoke_windows_priorities.py path/to/rusttorrent.exe
"""

import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import shutil
import tempfile
import threading

from smoke_linux_playback import bencode
from smoke_seek_fixture import PIECE, LocalServer, Seed, Tracker
from smoke_windows_desktop import run_desktop


FILES = ("Apendice.txt", "Resumen.txt", "Mapas/Costa.txt", "Mapas/Estuario.txt", "Mapas/Reserva.txt")
PIECES_PER_FILE = 6
INCLUDED = [0, 1, 2, 3]
EXPECTED_PRIORITIES = {"0": "low", "2": "high", "4": "high"}


class RecordingSeed(Seed):
    def block_requested(self, index, offset, size):
        super().block_requested(index, offset, size)
        with self.server.fixture.mutex:
            self.server.fixture.requests.append(index)


class PriorityFixture:
    def __init__(self, work, cleanup, *, include_tracker=True, tracker_handler=Tracker, seed_handler=RecordingSeed):
        self.profile = work / "profile"
        self.count = len(FILES) * PIECES_PER_FILE
        self.advertised = set(range(self.count))
        self.payload = b"".join(bytes([piece + 1]) * PIECE for piece in range(self.count))
        self.requests = []
        self.served_pieces = set()
        self.sent_bytes = 0
        self.mutex = threading.Lock()
        self.announced = threading.Event()
        self.connected = threading.Event()
        self.requested = threading.Event()
        self.gate = threading.Event()
        info = {
            b"name": b"Atlas de costa", b"private": 1, b"piece length": PIECE,
            b"files": [{b"path": name.encode().split(b"/"), b"length": PIECES_PER_FILE * PIECE} for name in FILES],
            b"pieces": b"".join(hashlib.sha1(self.payload[i:i + PIECE]).digest() for i in range(0, len(self.payload), PIECE)),
        }
        self.digest = hashlib.sha1(bencode(info)).digest()
        self.seed = cleanup.enter_context(LocalServer(("127.0.0.1", 0), seed_handler))
        self.tracker = cleanup.enter_context(LocalServer(("127.0.0.1", 0), tracker_handler))
        self.seed.fixture = self.tracker.fixture = self
        for server in (self.seed, self.tracker):
            threading.Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
        cleanup.callback(self.gate.set)
        announce = f"http://127.0.0.1:{self.tracker.server_address[1]}/announce"
        self.folder = self.profile / "downloads" / self.digest.hex()
        self.folder.mkdir(parents=True)
        session = self.profile / "session"
        session.mkdir()
        self.metainfo = session / (self.digest.hex() + ".torrent")
        meta = {b"info": info}
        if include_tracker:
            meta[b"announce"] = announce.encode()
        self.metainfo.write_bytes(bencode(meta))
        torrent = {"info_hash": self.digest.hex(), "output_folder": str(self.folder), "is_paused": True,
                   "only_files": INCLUDED, "trackers": [announce] if include_tracker else []}
        # A previous-version session without file_priorities starts at Normal.
        self.session = session / "session.json"
        self.session.write_text(json.dumps({"torrents": {"0": torrent}}), encoding="utf-8")
        (self.profile / "language.json").write_text('"es"', encoding="utf-8")
        (self.profile / "library-view.json").write_text(
            '{"theme":"light","desktop_notifications":false,"close_to_tray":false}', encoding="utf-8")
        (self.profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")

    def verify_transfer(self, included, retained):
        # Compare first REQUESTs, not completion times. A single peer advertised every piece
        # before the torrent resumed, so neither availability nor prior reservations bias the result.
        with self.mutex:
            order = list(dict.fromkeys(self.requests))
        wanted = {index * PIECES_PER_FILE + offset for index in included for offset in range(PIECES_PER_FILE)}
        if set(order) != wanted:
            raise RuntimeError(f"Unexpected REQUESTs for included/excluded files: {order}")
        priorities = [EXPECTED_PRIORITIES.get(str(piece // PIECES_PER_FILE), "normal") for piece in order]
        expected = ["high"] * PIECES_PER_FILE + ["normal"] * (2 * PIECES_PER_FILE) + ["low"] * PIECES_PER_FILE
        if priorities != expected:
            raise RuntimeError(f"Incorrect piece priority order: {list(zip(order, priorities))}")
        if not self.selected_files_match(included):
            raise RuntimeError("Downloaded bytes differ for an included file")
        for index, name in enumerate(FILES):
            if index in included:
                continue
            path = self.folder / name
            if index in retained:
                if not path.is_file() or path.read_bytes() != retained[index]:
                    raise RuntimeError(f"Omitting {name} removed or changed its existing bytes")
            elif path.exists() and any(path.read_bytes()):
                raise RuntimeError(f"The excluded file {name} received data")
        saved, = json.loads(self.session.read_text(encoding="utf-8"))["torrents"].values()
        if (saved["info_hash"] != self.digest.hex() or saved["file_priorities"] != EXPECTED_PRIORITIES
                or sorted(saved["only_files"]) != included):
            raise RuntimeError("The final persisted priorities, selection or torrent identity changed")
        print(f"Native Windows UI and transfer verified. Downloaded {len(order)} pieces in priority order: "
              f"{PIECES_PER_FILE} high, {2 * PIECES_PER_FILE} normal, {PIECES_PER_FILE} low. "
              f"First REQUEST per piece: {order}. No excluded piece requested. Files {included} match.")
        if retained:
            print("The excluded partial file remained byte-identical across restart and transfer.")

    def selected_files_match(self, included=INCLUDED):
        length = PIECES_PER_FILE * PIECE
        for index in included:
            path = self.folder / FILES[index]
            if not path.is_file() or path.read_bytes() != self.payload[index * length:(index + 1) * length]:
                return False
        return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save a PNG of the batch priority menu or the import file picker")
    parser.add_argument("--capture-selection", type=Path, help="save the Files menu with both download actions enabled")
    parser.add_argument("--import-torrent", action="store_true", help="set the same priorities in the native torrent import dialog")
    args = parser.parse_args()
    if args.import_torrent and args.capture_selection:
        parser.error("--capture-selection requires the library Files inspector")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-priorities-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        fixture = PriorityFixture(work, cleanup)
        worker = Path(__file__).with_suffix(".ps1")
        included = INCLUDED if args.import_torrent else [0, 1, 3, 4]
        retained = {}
        if args.import_torrent:
            fixture.metainfo.rename(work / "import.torrent")
            fixture.session.unlink()
            worker = worker.with_name("smoke_windows_import.ps1")
        else:
            # Costa starts included and already owns its first piece. The UI
            # omits it, includes it again and ultimately swaps it for Reserva.
            index = FILES.index("Mapas/Costa.txt")
            begin = index * PIECES_PER_FILE * PIECE
            retained[index] = fixture.payload[begin:begin + PIECE] + bytes((PIECES_PER_FILE - 1) * PIECE)
            path = fixture.folder / FILES[index]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(retained[index])

        def resume_peer():
            if (work / "resume").exists():
                fixture.gate.set()
                with fixture.mutex:
                    excluded = {piece for piece in fixture.requests if piece // PIECES_PER_FILE not in included}
                    delivered = len(fixture.served_pieces) == PIECES_PER_FILE * len(included)
                if excluded:
                    raise RuntimeError(f"The peer received REQUESTs for excluded pieces: {sorted(excluded)}")
                if delivered and not (work / "downloaded").exists() and fixture.selected_files_match(included):
                    (work / "downloaded").touch()
            elif fixture.requested.is_set():
                raise RuntimeError("The manually paused torrent requested data before resuming")

        options = ["-Capture"] if args.capture else []
        if args.capture_selection:
            options.append("-CaptureSelection")
        run_desktop(app, work, worker, options, tick=resume_peer, timeout=120 if args.import_torrent else 210)
        fixture.verify_transfer(included, retained)
        if args.capture:
            shutil.copyfile(work / "priorities.png", args.capture)
        if args.capture_selection:
            shutil.copyfile(work / "selection.png", args.capture_selection)


if __name__ == "__main__":
    main()
