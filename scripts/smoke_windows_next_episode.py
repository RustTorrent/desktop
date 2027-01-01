"""Observe the next episode's first and index pieces on a real Windows player's peer connection."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import tempfile
import threading

from smoke_seek_fixture import LocalServer, Seed, Tracker
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


PIECE = 16_384  # One wire block per piece makes the two-piece allowance exact.
TITLE = "Archivo de las rías"
FIRST = "01 - Norte.avi"
NEXT = "02 - Sur.avi"
CHOICE = "03 - Costa.avi"
FOLLOWING = "04 - Puerto.avi"
BULK = "Mapas.dat"


class TwoPieceSeed(Seed):
    def message(self, kind, body):
        if kind == 1:
            # Announce availability normally and remain choked until the
            # current picture is confirmed. The peer cannot reserve a piece yet.
            self.server.fixture.choked.set()
            while not self.server.fixture.offer.wait(1):
                self.request.sendall(bytes(4))
        super().message(kind, body)

    def read_block(self, index, offset, size):
        swarm = self.server.fixture
        start = index * PIECE + offset
        return swarm.payload[start:start + size]

    def block_requested(self, index, offset, size):
        swarm = self.server.fixture
        with swarm.mutex:
            if len(swarm.orders) < 2:
                swarm.orders.append((index, offset, size))
                return
        # Stay connected but withhold the rest, even if the second player
        # subsequently asks for data. Handoff must use the two delivered pieces.
        swarm.stop.wait(60)
        raise ConnectionAbortedError


def aligned(data):
    return data + bytes(-len(data) % PIECE)


class Swarm:
    def __init__(self, work, cleanup, autoplay, choose, first_seconds):
        first = aligned(solid_video((205, 50, 40), seconds=first_seconds, fps=4))
        second = aligned(solid_video((32, 55, 205), seconds=94, width=64, height=48, fps=4))
        bulk = bytes([193]) * (PIECE * 80)
        files = [(FIRST, first), (NEXT, second)]
        self.incomplete = {NEXT: second}
        if choose:
            third = aligned(solid_video((34, 182, 60), seconds=12, width=128, height=96, fps=4))
            fourth = aligned(solid_video((205, 50, 40), seconds=45, fps=4))
            files.extend([(CHOICE, third), (FOLLOWING, fourth)])
            # Eight playable files expose the native playlist search. The fixed
            # cancel action must still work when the chosen row is filtered out.
            files.extend((f"{n:02} - Ría.avi", fourth) for n in range(5, 9))
            if autoplay:
                self.incomplete[CHOICE] = third
        files.append((BULK, bulk))
        self.priorities = {str(i): "low" for i, (name, _) in enumerate(files) if name in (NEXT, CHOICE)}
        self.priorities[str(len(files) - 1)] = "high"
        self.payload = b"".join(data for _, data in files)
        self.count = len(self.payload) // PIECE
        self.edges = {}
        offset = 0
        for name, data in files:
            if name in self.incomplete:
                self.edges[name] = {offset // PIECE, (offset + len(data)) // PIECE - 1}
            offset += len(data)
        self.bulk_start = self.count - len(bulk) // PIECE
        self.advertised = set(range(self.bulk_start, self.count)).union(*self.edges.values())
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
        self.seed = cleanup.enter_context(LocalServer(("127.0.0.1", 0), TwoPieceSeed))
        tracker = cleanup.enter_context(LocalServer(("127.0.0.1", 0), Tracker))
        url = f"http://127.0.0.1:{tracker.server_address[1]}/announce"
        digest = write_playlist(work, files, TITLE, PIECE, url)
        self.digest = bytes.fromhex(digest)
        profile = work / "profile"
        self.folder = profile / "downloads" / digest
        for name in self.incomplete:
            with (self.folder / name).open("r+b") as stream:
                stream.write(bytes(PIECE))
                stream.seek(-PIECE, 2)
                stream.write(bytes(PIECE))
        (self.folder / BULK).write_bytes(bytes(len(bulk)))
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        row = {"info_hash": digest, "output_folder": str(self.folder), "is_paused": False,
               "trackers": [url], "file_priorities": self.priorities}
        (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
        viewing = {"autoplay": autoplay, "keep_controls_visible": True}
        (profile / "viewing.json").write_text(json.dumps(viewing), encoding="utf-8")
        (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
        for server in (self.seed, tracker):
            server.fixture = self
            threading.Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
        cleanup.callback(self.offer.set)
        cleanup.callback(self.stop.set)


def verify(app, mode, baseline, capture=None):
    autoplay = mode not in ("off", "manual")
    choose = mode in ("choose", "manual")
    prepared = mode in ("choose", "speed") or (mode == "on" and not baseline)
    target = CHOICE if choose and not baseline else NEXT
    # More than 30 but less than 60 seconds remain when we switch to double speed.
    first_seconds = 55 if mode == "speed" else 30
    if mode == "choose" and not baseline:
        # Leave time for filtering and cancelling before checking the active target.
        first_seconds = 38
    with tempfile.TemporaryDirectory(prefix="rusttorrent-next-episode-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        swarm = Swarm(work, cleanup, autoplay, choose, first_seconds)
        if mode == "cancel" or choose:
            # Keep the current video running during several native menu and
            # diagnostics interactions on slower Windows runners.
            (work / "profile/reproductor.json").write_text('{"speed":0.5}', encoding="utf-8")
        (work / "fixture.json").write_text(json.dumps({"title": TITLE, "first": FIRST, "next": NEXT,
                                                      "duration": first_seconds,
                                                      "choice": CHOICE, "following": FOLLOWING}), encoding="utf-8")
        delivered = work / "delivered"

        def tick():
            if swarm.choked.is_set() and not (work / "peer-ready").exists():
                (work / "peer-ready").touch()
            if (work / "offer").exists():
                swarm.offer.set()
            with swarm.mutex:
                if swarm.sent_bytes != 2 * PIECE or delivered.exists():
                    return
                orders = list(swarm.orders)
            order = [piece for piece, _, _ in orders]
            expected = swarm.edges.get(target, set())
            correct_files = set(order) == expected if prepared else all(i >= swarm.bulk_start for i in order)
            if (not correct_files or len(set(order)) != 2
                    or any((offset, size) != (0, PIECE) for _, offset, size in orders)):
                raise AssertionError(f"Unexpected wire REQUESTs {orders}, next-file edges are {sorted(expected)}")
            if prepared and (swarm.folder / target).read_bytes() != swarm.incomplete[target]:
                return  # Wait for both writes after the socket sends.
            if choose and not baseline:
                with (swarm.folder / NEXT).open("rb") as previous:
                    head = previous.read(PIECE)
                    previous.seek(-PIECE, 2)
                    if any(head) or any(previous.read(PIECE)):
                        raise AssertionError("The previous next episode also received data")
            delivered.touch()

        options = ["-ExpectPrepared"] if prepared else ["-CancelPreparation"] if mode == "cancel" else []
        if choose:
            options.append("-PreviousVersion" if baseline else "-ChooseNext")
        if mode == "manual":
            options.append("-Manual")
        if mode == "speed":
            options.append("-SpeedWindow")
        if prepared and capture:
            options.append("-Capture")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=tick,
                        helpers=("smoke_windows_transport.ps1",), timeout=175 if choose or mode == "speed" else 125)
        except Exception as error:
            stage = work / "stage"
            if stage.exists():
                error.add_note(f"Last Windows UI operation: {stage.read_text(encoding='utf-8')}")
            if (work / "speed-window").exists():
                error.add_note((work / "speed-window").read_text(encoding="ascii"))
            if isinstance(error, TimeoutError) and (work / "error.txt").exists():
                error.add_note((work / "error.txt").read_text(encoding="utf-8-sig"))
            error.add_note(f"Announced={swarm.announced.is_set()}, offered={swarm.offer.is_set()}, "
                           f"connected={swarm.connected.is_set()}, orders={swarm.orders}, bytes={swarm.sent_bytes}.")
            raise
        if not delivered.exists() or swarm.sent_bytes != 2 * PIECE:
            raise AssertionError("The peer did not deliver exactly two wire pieces")
        row, = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"].values()
        if row.get("file_priorities") != swarm.priorities or row.get("only_files") is not None or row["is_paused"]:
            raise AssertionError("Preparing an episode changed the user's file selection, queue or priorities")
        if json.loads((work / "profile/viewing.json").read_text(encoding="utf-8"))["autoplay"] != (mode in ("on", "choose", "speed")):
            raise AssertionError("The autoplay setting on disk differs from the last user selection")
        if prepared or mode == "manual":
            history = json.loads((work / "profile/reproductor.json").read_text(encoding="utf-8"))
            expected_finished = (0, 2) if mode == "choose" and not baseline else (0,)
            if set(history.get("finished", [])) != {f"{swarm.digest.hex()}/{i}" for i in expected_finished}:
                raise AssertionError(f"Expected only episodes {expected_finished} to finish, got {history.get('finished')}")
        if prepared and capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / ("choice.png" if choose and not baseline else "preparation.png"), capture)
        at = int((work / "red-clock").read_text(encoding="ascii"))
        if mode == "speed":
            print((work / "speed-window").read_text(encoding="ascii"), flush=True)
        if mode == "manual":
            outcome = "Autoplay stayed off and the native end card opened the selected green episode."
        elif choose and not baseline:
            outcome = "The chosen green episode and its red successor decoded after natural EOF."
        elif prepared:
            outcome = "The blue episode decoded after natural EOF."
        else:
            outcome = "Both pieces went to the high-priority data file."
        print(f"Case {mode}, first episode playing at 0:{at:02}. "
              f"Wire REQUESTs: {[i for i, _, _ in swarm.orders]}. {outcome}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    scenarios = parser.add_mutually_exclusive_group()
    scenarios.add_argument("--choose-next", action="store_true", help="retarget active preparation to a later episode")
    scenarios.add_argument("--speed-window", action="store_true",
                           help="verify the preparation window while switching between 1x, 2x and 0.5x")
    parser.add_argument("--baseline", action="store_true", help="expect previous-version behavior (0.68 for --choose-next, otherwise 0.67)")
    parser.add_argument("--capture", type=Path, help="save the chosen playlist row or preparation statistics during playback")
    args = parser.parse_args()
    if args.speed_window and args.baseline:
        parser.error("--baseline supports the original autoplay and --choose-next scenarios")
    app = args.application.resolve(strict=True)
    if args.speed_window:
        modes = ("speed",)
    elif args.choose_next:
        modes = ("choose",) if args.baseline else ("choose", "manual")
    else:
        modes = ("off", "on") if args.baseline else ("off", "on", "cancel")
    for mode in modes:
        verify(app, mode, args.baseline, args.capture)
