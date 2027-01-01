"""Recheck external file changes and inspect or repair pieces through the Windows library.

python scripts/smoke_windows_recheck.py path/to/rusttorrent.exe [--capture recheck.png]
"""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import tempfile

from smoke_seek_fixture import PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import FILES, PIECES_PER_FILE, PriorityFixture


WANTED = 1
RETAINED = 4
BAD_PIECE = WANTED * PIECES_PER_FILE + 2
PRIORITIES = {str(WANTED): "high", str(RETAINED): "low"}


def check_one_piece(app, capture):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-recheck-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        torrent = PriorityFixture(work, cleanup)
        length = PIECES_PER_FILE * PIECE
        expected = torrent.payload[WANTED * length:(WANTED + 1) * length]
        altered = bytearray(expected)
        offset = (BAD_PIECE - WANTED * PIECES_PER_FILE) * PIECE + 37
        altered[offset] ^= 0x80
        selected = torrent.folder / FILES[WANTED]
        selected.write_bytes(expected)
        # The omitted file already has one valid piece and five incomplete pieces.
        # Announce all of them at the peer so an accidental request is observable.
        sentinel = torrent.payload[RETAINED * length:RETAINED * length + PIECE] + bytes(length - PIECE)
        omitted = torrent.folder / FILES[RETAINED]
        omitted.parent.mkdir(parents=True, exist_ok=True)
        omitted.write_bytes(sentinel)
        session = json.loads(torrent.session.read_text(encoding="utf-8"))
        row = session["torrents"]["0"]
        row.update(only_files=[WANTED], file_priorities=PRIORITIES)
        trackers = row["trackers"]
        torrent.session.write_text(json.dumps(session), encoding="utf-8")
        before_clean_check = None

        def check_saved(paused):
            saved = json.loads(torrent.session.read_text(encoding="utf-8"))["torrents"]
            row, = saved.values()
            if (row["info_hash"] != torrent.digest.hex() or not Path(row["output_folder"]).samefile(torrent.folder)
                    or row["trackers"] != trackers or row["only_files"] != [WANTED]
                    or row["file_priorities"] != PRIORITIES or row["is_paused"] != paused):
                raise RuntimeError(f"Unexpected persisted state for rechecked transfer (paused={paused})")

        def tick():
            nonlocal before_clean_check
            if (work / "initially-verified").is_file() and not (work / "corrupted").exists():
                check_saved(True)
                before = selected.stat()
                with selected.open("r+b") as stream:
                    stream.seek(offset)
                    stream.write(altered[offset:offset + 1])
                    stream.flush()
                    os.fsync(stream.fileno())
                os.utime(selected, ns=(before.st_atime_ns, before.st_mtime_ns))
                if selected.read_bytes() != altered:
                    raise RuntimeError("The intended one-byte edit did not reach the disposable file")
                (work / "corrupted").touch()
            if not (work / "resume").exists():
                if torrent.requested.is_set():
                    raise RuntimeError("The paused transfer requested peer data before manual resumption")
                if (work / "checked").exists() and not (work / "can-resume").exists():
                    check_saved(True)
                    if selected.read_bytes() != altered or omitted.read_bytes() != sentinel:
                        raise RuntimeError("Rechecking wrote to an existing file")
                    (work / "can-resume").touch()
                return
            torrent.gate.set()
            with torrent.mutex:
                requested = set(torrent.requests)
                served = set(torrent.served_pieces)
                request_count = len(torrent.requests)
            if requested - {BAD_PIECE}:
                raise RuntimeError(f"The client requested a verified or omitted piece: {requested}")
            if served == {BAD_PIECE} and not (work / "repaired").exists() and selected.read_bytes() == expected:
                (work / "repaired").touch()
            if (work / "clean-check").exists() and before_clean_check is None:
                before_clean_check = request_count
                (work / "clean-ready").touch()

        options = ["-Capture"] if capture else []
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=tick, timeout=150)
        if not (work / "repaired").is_file() or set(torrent.requests) != {BAD_PIECE}:
            raise RuntimeError("The client did not request and repair exactly the damaged piece")
        if len(torrent.requests) != before_clean_check:
            raise RuntimeError("Rechecking the fully repaired transfer triggered more peer requests")
        check_saved(False)
        if selected.read_bytes() != expected or omitted.read_bytes() != sentinel:
            raise RuntimeError("Unexpected final contents in the repaired or excluded file")
        for index, name in enumerate(FILES):
            p = torrent.folder / name
            if index not in (WANTED, RETAINED) and p.is_file() and any(p.read_bytes()):
                raise RuntimeError(f"Unexpected data in omitted file {name}")
        if capture:
            shutil.copyfile(work / "checked.png", capture)
    print(f"The paused selected file went from 6/6 verified pieces to 5/6 after rechecking. "
          f"Only piece {BAD_PIECE} (zero based) was requested after manual resumption. "
          "Rechecking after repair found no changes and left the transfer active. "
          "The original data, priorities, trackers, folder and selection were verified.")


def check_affected_files(app, baseline, capture):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-check-files-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        torrent = PriorityFixture(work, cleanup)
        length = PIECE * PIECES_PER_FILE
        paths = [torrent.folder / name for name in FILES]
        originals = [torrent.payload[i * length:(i + 1) * length] for i in range(len(FILES))]
        initial = originals.copy()
        initial[2] = originals[2][:PIECE] + bytes(length - PIECE)
        initial[3] = bytes(2 * PIECE) + originals[3][2 * PIECE:]
        initial[4] = originals[4][:PIECE] + bytes(length - PIECE)
        for path, contents in zip(paths, initial):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(contents)
        session = json.loads(torrent.session.read_text(encoding="utf-8"))
        saved = session["torrents"]["0"]
        # Also audit a formerly verified piece in a file outside the selection.
        saved.update(only_files=[0, 1, 3], file_priorities=PRIORITIES)
        torrent.session.write_text(json.dumps(session), encoding="utf-8")
        changed = initial.copy()
        damaged = bytearray(originals[1])
        damaged[2 * PIECE + 37] ^= 0x80
        changed[1], changed[2], changed[3] = bytes(damaged), None, originals[3]

        def tick():
            if torrent.requested.is_set():
                raise RuntimeError("A paused recheck requested data from the local peer")
            if (work / "initially-verified").exists() and not (work / "changed").exists():
                before = paths[1].stat()
                paths[1].write_bytes(changed[1])
                os.utime(paths[1], ns=(before.st_atime_ns, before.st_mtime_ns))
                paths[2].unlink()
                paths[3].write_bytes(changed[3])
                (work / "changed").touch()

        options = ["-AffectedFiles"]
        if baseline:
            options.append("-Baseline")
        if capture:
            options.append("-Capture")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=tick, timeout=150)
        if not (work / "changed").exists() or torrent.requested.is_set():
            raise RuntimeError("The paused transfer did not see the intended external edits")
        actual = [path.read_bytes() if path.exists() else None for path in paths]
        if actual != changed:
            raise RuntimeError("Rechecking modified the contents of the test download")
        row, = json.loads(torrent.session.read_text(encoding="utf-8"))["torrents"].values()
        for key in ("info_hash", "is_paused", "output_folder", "trackers", "only_files", "file_priorities"):
            if row[key] != saved[key]:
                raise RuntimeError(f"The recheck changed the saved {key}")
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "checked.png", capture)
        outcome = ("The previous version showed aggregate totals only." if baseline else
                   "The report named three files and opened each one's piece map. The next check cleared it.")
        print(f"Two 64 KiB pieces lost and two recovered. The total stayed at 18/30. {outcome}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--affected-files", action="store_true", help="inspect file-by-file changes after a recheck")
    parser.add_argument("--baseline", action="store_true", help="expect the 0.69 report showing only aggregate changes")
    parser.add_argument("--capture", type=Path, help="save the verified piece map or the changed-files report")
    args = parser.parse_args()
    if args.baseline and not args.affected_files:
        parser.error("--baseline requires --affected-files")
    app = args.application.resolve(strict=True)
    if args.affected_files:
        check_affected_files(app, args.baseline, args.capture)
    else:
        check_one_piece(app, args.capture)
