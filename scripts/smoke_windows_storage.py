"""Recover a failed Windows transfer, then verify its recovery on the wire and disk."""

import argparse
from contextlib import ExitStack
import json
import msvcrt
from pathlib import Path
import shutil
import tempfile

from smoke_seek_fixture import PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import EXPECTED_PRIORITIES, FILES, INCLUDED, PIECES_PER_FILE, PriorityFixture


def spanish_size(size):
    if size < 1024:
        return f"{size} B"
    for unit in ("KiB", "MiB", "GiB", "TiB"):
        size /= 1024
        if size < 1024 or unit == "TiB":
            return f"{size:.1f} {unit}".replace(".", ",")


def source_files(folder):
    return {p.relative_to(folder): p.read_bytes() for p in folder.rglob("*") if p.is_file()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--from-inspector", action="store_true", help="move directly from the selected failed transfer")
    action.add_argument("--retry-in-place", action="store_true", help="retry a locked transfer before and after releasing the file")
    parser.add_argument("--capture", type=Path, help="save the move review or the affected-file editor")
    parser.add_argument("--capture-files", type=Path, help="save the detached on-disk file list in the move review")
    parser.add_argument("--capture-issue", type=Path, help="save the storage issue under the Trackers tab")
    parser.add_argument("--capture-notices", type=Path, help="save the pending lock in the notification center")
    args = parser.parse_args()
    if args.capture_issue and not args.retry_in_place:
        parser.error("--capture-issue requires --retry-in-place")
    if args.capture_notices and not args.retry_in_place:
        parser.error("--capture-notices requires --retry-in-place")
    if args.capture_files and args.retry_in_place:
        parser.error("--capture-files requires moving the download")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-storage-") as directory, ExitStack() as cleanup:
        # Exercise the compact path display with real, long directory names.
        work = Path(directory) / "Campaña de cartografía del litoral" / "Cuadernos de campo del estuario"
        work.mkdir(parents=True)
        torrent = PriorityFixture(work, cleanup)
        old = torrent.folder
        unused = old.parent / "Borradores"
        unused.mkdir()
        occupied = old.parent / "Cartografía"
        reserved = occupied / old.name / "notas.txt"
        reserved.parent.mkdir(parents=True)
        reserved.write_bytes(b"Existing survey notes")
        destination = occupied / "Archivo de mapas"
        destination.mkdir()
        recovered = old if args.retry_in_place else destination / old.name
        case = {"old": str(old.resolve()), "unused": str(unused.resolve()), "occupied": str(occupied.resolve()),
                "root": str(destination.resolve()), "hash": old.name, "failed_file": FILES[2]}
        (work / "review.json").write_text(json.dumps(case), encoding="utf-8")
        preferences = torrent.session.parent / "folders.json"

        def moves():
            return json.loads(preferences.read_text(encoding="utf-8")).get("moves", {}) if preferences.exists() else {}

        session = json.loads(torrent.session.read_text(encoding="utf-8"))
        row = session["torrents"]["0"]
        row["file_priorities"] = EXPECTED_PRIORITIES
        saved_trackers = list(row["trackers"])
        torrent.session.write_text(json.dumps(session), encoding="utf-8")

        # A partial low priority file and a complete normal file are already on disk.
        n = PIECES_PER_FILE
        (old / FILES[0]).write_bytes(torrent.payload[:2 * PIECE])
        (old / FILES[1]).write_bytes(torrent.payload[n * PIECE:2 * n * PIECE])
        problem = old / FILES[2]
        problem.parent.mkdir()
        problem.touch()
        torrent.advertised = {2 * n} if args.retry_in_place else set(range(2 * n, 3 * n))
        locked_file = None
        given_back = False
        after_error = None
        before_review = None
        cancel_checked = False
        collision = unused / old.name

        def unlock():
            nonlocal locked_file
            if locked_file is not None:
                try:
                    locked_file.seek(0)
                    msvcrt.locking(locked_file.fileno(), msvcrt.LK_UNLCK, n * PIECE)
                finally:
                    locked_file.close()
                    locked_file = None

        cleanup.callback(unlock)

        def tick():
            nonlocal locked_file, given_back, after_error, before_review, cancel_checked
            if locked_file is None and not given_back and torrent.requested.is_set():
                # The engine has already checked the pre-existing pieces. Only writes to
                # the high-priority file fail, from the first incoming block onwards.
                locked_file = problem.open("r+b", buffering=0)
                msvcrt.locking(locked_file.fileno(), msvcrt.LK_NBLCK, n * PIECE)
                torrent.gate.set()
            if args.retry_in_place and (work / "retry-locked").exists() and not (work / "retry-ready").exists():
                # This piece was absent from the first peer bitfield. A REQUEST for it
                # proves the retry opened a new connection while the file was still locked.
                torrent.gate.clear()
                torrent.advertised = {2 * n + 1}
                (work / "retry-ready").touch()
            if args.retry_in_place and (work / "retry-ready").exists() and not given_back:
                with torrent.mutex:
                    requested = 2 * n + 1 in torrent.requests
                if requested and not (work / "retry-requested").exists():
                    (work / "retry-requested").touch()
                if (work / "serve-locked").exists():
                    torrent.gate.set()
            if not given_back and (work / "saw-error").exists():
                if locked_file is None:
                    raise RuntimeError("The UI reported a failure before any peer write was blocked")
                unlock()
                before_review = source_files(old)
                disk = sum(map(len, before_review.values()))
                print(f"Captured the failed transfer: {len(before_review)} files on disk, {disk} bytes.", flush=True)
                (work / "physical.txt").write_text(
                    f"{len(before_review)} archivos en disco · {spanish_size(disk)}", encoding="utf-8")
                (work / "physical-files.json").write_text(json.dumps([
                    {"path": str(path), "bytes": len(data), "size": spanish_size(len(data))}
                    for path, data in before_review.items()
                ]), encoding="utf-8")
                if args.retry_in_place:
                    with torrent.mutex:
                        if 2 * n + 1 not in torrent.served_pieces:
                            raise RuntimeError("The second write error preceded the new peer response")
                        after_error = len(torrent.requests)
                given_back = True
                torrent.advertised = set(range(torrent.count))
                (work / "released").touch()
            if (work / "preview-ready").exists() and not (work / "collision-created").exists():
                collision.mkdir()
                (collision / "field-notes.txt").write_bytes(b"Notes added while reviewing")
                (work / "collision-created").touch()
            if (work / "stale-preview-refused").exists() and not (work / "collision-cleared").exists():
                if moves() or (collision / "field-notes.txt").read_bytes() != b"Notes added while reviewing":
                    raise RuntimeError("Confirming a stale preview overwrote an occupied target or scheduled a move")
                print("Revalidation preserved the newly occupied target.", flush=True)
                collision.rename(work / "preserved-notes")
                (work / "collision-cleared").touch()
            if not cancel_checked and (work / "move-cancelled").exists():
                if (moves() or source_files(old) != before_review or list(unused.iterdir())
                        or recovered.exists() or reserved.read_bytes() != b"Existing survey notes"):
                    raise RuntimeError("Cancelling the preview changed the transfer, its move journal or the destination")
                cancel_checked = True
                print("Cancelling kept the source bytes and move journal intact.", flush=True)
                (work / "cancel-verified").touch()
            # Record the failed connection's request boundary before the UI
            # restarts. Only requests from the new session count as recovery.
            if given_back and (work / "move-scheduled").exists() and after_error is None:
                pending = moves()
                if (set(pending) != {old.name} or Path(pending[old.name]["source"]) != old.resolve()
                        or Path(pending[old.name]["destination"]) != recovered.resolve() or pending[old.name]["cross_volume"]
                        or source_files(old) != before_review or recovered.exists()):
                    raise RuntimeError("The scheduled same-volume move changed data before restart or recorded the wrong paths")
                with torrent.mutex:
                    after_error = len(torrent.requests)
                print("Verified the saved relocation before restart.", flush=True)
                (work / "ready-to-restart").touch()
            if after_error is not None and recovered.is_dir() and not (work / "downloaded").exists():
                torrent.folder = recovered
                if torrent.selected_files_match():
                    (work / "downloaded").touch()

        options = ["-Capture"] if args.capture else []
        if args.capture_issue:
            options.append("-CaptureIssue")
        if args.capture_notices:
            options.append("-CaptureNotices")
        if args.capture_files:
            options.append("-CaptureFiles")
        if args.from_inspector:
            options.append("-FromInspector")
        if args.retry_in_place:
            options.append("-RetryInPlace")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=tick, timeout=200)
        except TimeoutError as error:
            phase = work / "phase.txt"
            if phase.is_file():
                raise TimeoutError(f"Windows storage test timed out at: {phase.read_text(encoding='utf-8')}") from error
            raise
        finally:
            if args.capture_files and (work / "move-files.png").is_file():
                shutil.copyfile(work / "move-files.png", args.capture_files)
                metrics = work / "inventory-alignment.jsonl"
                if metrics.is_file():
                    shutil.copyfile(metrics, args.capture_files.with_suffix(".alignment.jsonl"))
        with torrent.mutex:
            order = list(dict.fromkeys(torrent.requests[after_error:]))
        priority_groups = [set(range(2 * n, 3 * n)), set(range(3 * n, 4 * n)), set(range(2, n))]
        offset = 0
        for expected in priority_groups:
            if set(order[offset:offset + len(expected)]) != expected:
                raise RuntimeError(f"Incorrect recovery requests for priority group {sorted(expected)}: {order}")
            offset += len(expected)
        if len(order) != offset or old.exists() != args.retry_in_place or not torrent.selected_files_match():
            raise RuntimeError("Unexpected piece requests, download directory or final bytes")
        if (not args.retry_in_place and not cancel_checked) or moves() or list(unused.iterdir()) or reserved.read_bytes() != b"Existing survey notes":
            raise RuntimeError("Recovery affected an unconfirmed destination, existing file or move journal")
        excluded = recovered / FILES[4]
        if excluded.exists() and any(excluded.read_bytes()):
            raise RuntimeError("Data was downloaded for an excluded file")
        final = json.loads(torrent.session.read_text(encoding="utf-8"))["torrents"]["0"]
        if (final["info_hash"] != torrent.digest.hex() or not Path(final["output_folder"]).samefile(recovered)
                or final["file_priorities"] != EXPECTED_PRIORITIES or sorted(final["only_files"]) != INCLUDED
                or final["trackers"] != saved_trackers):
            raise RuntimeError("Recovery changed the saved transfer metadata or destination")
        log = (torrent.profile / "diagnostics/debug.log").read_text(encoding="utf-8")
        private_values = ["Atlas de costa", *(Path(name).name for name in FILES),
                          saved_trackers[0], torrent.digest.hex(), str(work), work.name, "127.0.0.1"]
        if "transfer_file_in_use" not in log or any(secret in log for secret in private_values):
            raise RuntimeError("The private log missed the write error or contains identifying details")
        if args.capture:
            shutil.copyfile(work / "review.png", args.capture)
        if args.capture_issue:
            shutil.copyfile(work / "issue.png", args.capture_issue)
        if args.capture_notices:
            shutil.copyfile(work / "pending-notice.png", args.capture_notices)
        if args.retry_in_place:
            print("The first in-place retry hit the real Win32 lock again; the second completed in the original folder. "
                  "The notification stayed pending while its peer withheld the next piece and closed after recovery. "
                  f"Reused {2 + n} verified pieces. The other {len(order)} arrived in priority order. "
                  "Selected bytes, skipped file, private log and restored session verified.")
            return
        action = "inspector" if args.from_inspector else "notification"
        print(f"Recovered a real Windows write failure through the native {action} and folder chooser. "
              f"Reused {2 + n} verified pieces. Requested the other {len(order)} in high, normal, low order. "
              "Verified move preview paths, on-disk file search, cancellation, occupied destination, explicit restart, "
              "selected bytes, excluded file, tracker, priorities and private log.")


if __name__ == "__main__":
    main()
