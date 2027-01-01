"""Exercise inactive and recovering private downloads on the native Windows desktop."""

import argparse
from contextlib import ExitStack
from pathlib import Path
import shutil
import tempfile
import threading

from smoke_seek_fixture import PIECE, Tracker
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import INCLUDED, PIECES_PER_FILE, PriorityFixture, RecordingSeed


class QuietTracker(Tracker):
    def do_GET(self):
        fixture = self.server.fixture
        if not fixture.allow_announces.is_set():
            fixture.refused.set()
            self.send_error(403)
            return
        super().do_GET()

    def announce(self, fixture):
        if fixture.offer_peer.is_set():
            return super().announce(fixture)
        return {b"interval": 2, b"complete": 0, b"incomplete": 1, b"peers": b""}


class PacedSeed(RecordingSeed):
    def block_requested(self, index, offset, size):
        super().block_requested(index, offset, size)
        fixture = self.server.fixture
        # A live but idle peer sends protocol keepalives while withholding payload.
        # Then one block clears the diagnosis before a whole piece can verify.
        release = fixture.send_rest if fixture.sent_bytes else fixture.gate
        for _ in range(60):
            if release.wait(2):
                return
            self.request.sendall(b"\x00\x00\x00\x00")
        raise TimeoutError("The test did not release the seed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="copy the compact transfer diagnosis as a PNG")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    worker = Path(__file__).with_suffix(".ps1")

    with tempfile.TemporaryDirectory(prefix="rusttorrent-no-discovery-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        isolated = PriorityFixture(work, cleanup, include_tracker=False)
        run_desktop(app, work, worker, options=["-NoTracker"])
        if isolated.announced.is_set() or isolated.connected.is_set():
            raise RuntimeError("The private trackerless download discovered a fixture peer")

    with tempfile.TemporaryDirectory(prefix="rusttorrent-health-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        swarm = PriorityFixture(work, cleanup, tracker_handler=QuietTracker, seed_handler=PacedSeed)
        swarm.refused = threading.Event()
        swarm.allow_announces = threading.Event()
        swarm.offer_peer = threading.Event()
        swarm.send_rest = threading.Event()
        cleanup.callback(swarm.send_rest.set)

        def update_swarm():
            if swarm.refused.is_set() and not (work / "refused").exists():
                (work / "refused").touch()
            if (work / "allow-announces").exists():
                swarm.allow_announces.set()
            if (work / "offer-peer").exists():
                swarm.offer_peer.set()
            elif swarm.connected.is_set():
                raise RuntimeError("A peer connected before the tracker offered it")
            if swarm.announced.is_set() and not (work / "announced").exists():
                (work / "announced").touch()
            if swarm.requested.is_set() and not (work / "requested").exists():
                (work / "requested").touch()
            if (work / "send-block").exists():
                swarm.gate.set()
            elif swarm.sent_bytes:
                raise RuntimeError("A block arrived while the fixture peer withheld data")
            if (work / "send-rest").exists():
                swarm.send_rest.set()
            elif swarm.sent_bytes:
                if swarm.sent_bytes >= PIECE:
                    raise RuntimeError("The test intended to serve less than one complete piece")
                if not (work / "partial-block").exists():
                    (work / "partial-block").touch()
            if swarm.gate.is_set() and not (work / "verified").exists() and swarm.selected_files_match():
                (work / "verified").touch()

        options = ["-Capture"] if args.capture else []
        run_desktop(app, work, worker, options, tick=update_swarm, timeout=165)
        expected = set(range(len(INCLUDED) * PIECES_PER_FILE))
        if set(swarm.requests) != expected or swarm.served_pieces != expected or swarm.sent_bytes < len(expected) * PIECE:
            raise RuntimeError("The client did not request and receive the selected pieces")
        if not swarm.selected_files_match():
            raise RuntimeError("Recovered files do not match the announced torrent")
        if args.capture:
            shutil.copyfile(work / "health.png", args.capture)
    print("Verified native no-source, no-peer and idle-peer diagnoses, tracker HTTP 403 and retry, "
          "direct editor and inspector actions, pause reset, recovery on the first partial piece and byte-identical files.")


if __name__ == "__main__":
    main()
