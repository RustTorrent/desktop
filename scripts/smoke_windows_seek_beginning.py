"""Open an unavailable saved position and replay a verified beginning without taking a download slot."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import tempfile

from smoke_seek_fixture import Fixture, PIECE, TARGET
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import PriorityFixture
from smoke_windows_queued_playback import prepare as queued_session
from smoke_windows_seek import WithholdingSeed, restore_transfer, verified_on_disk


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def run(app, case, captures):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-beginning-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        active = case == "downloading"
        film = cleanup.enter_context(Fixture(work, initial_seconds=22, center_marker=True,
                                             seed_handler=WithholdingSeed if active else None))
        key = f"{film.digest.hex()}/0"
        if case == "queued":
            atlas = PriorityFixture(work / "atlas", cleanup)
            session = queued_session(work, film, atlas, 1)
        else:
            session = restore_transfer(film)
            if not active:
                records = load(session / "session.json")
                records["torrents"]["0"]["is_paused"] = True
                (session / "session.json").write_text(json.dumps(records), encoding="utf-8")
        original = {row["info_hash"]: row["is_paused"] for row in load(session / "session.json")["torrents"].values()}
        queue_file = session / "download-queue.json"
        original_queue = load(queue_file) if case == "queued" else None
        if case == "no-prefix":
            with film.file.open("r+b") as video:
                video.write(bytes(PIECE))
            film.missing.add(0)
        local = set(range(film.count)) - film.missing
        if verified_on_disk(film, set(range(film.count))) != local or film.target_piece in local:
            raise RuntimeError("The saved scene or verified beginning does not match the case")
        history = film.profile / "reproductor.json"
        history.write_text(json.dumps({"speed": 1, "volume": 85, "muted": True, "files": [[key, TARGET * 1000]]}),
                           encoding="utf-8")
        # The history command always resumes its saved position. A normal open
        # in the baseline comparison can independently verify the local intro.
        (film.profile / "viewing.json").write_text('{"reopen":"ask"}', encoding="utf-8")
        (film.profile / "language.json").write_text('"es"', encoding="utf-8")
        (film.profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
        (film.profile / "library-view.json").write_text(json.dumps(dict(theme="dark" if case == "queued" else "light",
                                                                        close_to_tray=False, desktop_notifications=False)),
                                                       encoding="utf-8")
        (work / "case.json").write_text(json.dumps(dict(mode=case, file=film.file.name, key=key,
                                                        pieces=f"{len(local)} de {film.count} piezas verificadas",
                                                        capture=bool(captures))), encoding="utf-8-sig")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), helpers=("smoke_windows_transport.ps1",),
                        timeout=155)
        finally:
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                for frame in work.glob("beginning-*.png"):
                    shutil.copyfile(frame, captures / f"{case}-{frame.name}")
        final = {row["info_hash"]: row["is_paused"] for row in load(session / "session.json")["torrents"].values()}
        if final != original or original_queue is not None and load(queue_file) != original_queue:
            raise RuntimeError("Viewing the local beginning changed the queue order or transfer pause")
        if film.requested.is_set() != active:
            raise RuntimeError(f"Unexpected peer request state for {case}")
        if film.sent_bytes or verified_on_disk(film, set(range(film.count))) != local:
            raise RuntimeError("The player fetched content or changed the verified ranges")
        saved = dict(load(history)["files"]).get(key)
        if case in ("no-prefix", "paused-close"):
            if saved != TARGET * 1000:
                raise RuntimeError(f"Leaving without playing the intro overwrote the saved position with {saved}")
        elif saved is None or not 10_000 <= saved < 22_000:
            raise RuntimeError(f"Expected the newly watched, verified intro in history, found {saved}")
        print(f"Verified {case}: saved position {saved} ms, {len(local)} original pieces, unchanged slot and zero downloads.",
              flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    cases = parser.add_mutually_exclusive_group()
    cases.add_argument("--case", choices=("paused", "paused-close", "queued", "downloading", "no-prefix", "baseline"))
    cases.add_argument("--positive", action="store_true", help="check the available beginning in both player windows")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    scenarios = ("paused", "paused-close", "queued", "downloading")
    if not args.positive:
        scenarios += ("no-prefix",)
    for scenario in ((args.case,) if args.case else scenarios):
        run(args.application.resolve(strict=True), scenario, args.capture_directory)
