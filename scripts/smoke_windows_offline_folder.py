"""Restore a saved Windows transfer before and after its download folder returns."""

import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_seek_fixture import PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import EXPECTED_PRIORITIES, FILES, INCLUDED, PIECES_PER_FILE, PriorityFixture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the unavailable folder inspector or its pending location controls")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--missing-transfer-folder", action="store_true",
                        help="detach only the torrent's folder after a successful startup on the same volume")
    mode.add_argument("--locate", choices=("parent", "folder"), nargs="?", const="parent",
                      help="reconnect the files at a different location through the native folder picker")
    parser.add_argument("--baseline", action="store_true", help="show that 0.77 cannot locate a changed folder")
    args = parser.parse_args()
    if args.baseline and not args.locate:
        parser.error("--baseline requires --locate")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-offline-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        torrent = PriorityFixture(work, cleanup)
        destination = work / "Disco de archivo"
        offline = work / "Desconectado"
        destination.mkdir()
        torrent.folder = torrent.folder.rename(destination / torrent.digest.hex())
        n = PIECES_PER_FILE
        (torrent.folder / FILES[0]).write_bytes(torrent.payload[:2 * PIECE])
        (torrent.folder / FILES[1]).write_bytes(torrent.payload[n * PIECE:2 * n * PIECE])
        present = {0, 1, *range(n, 2 * n)}

        session = json.loads(torrent.session.read_text(encoding="utf-8"))
        row = session["torrents"]["0"]
        row.update(output_folder=str(torrent.folder), file_priorities=EXPECTED_PRIORITIES)
        baseline = torrent.metainfo.read_bytes()

        # Keep a second transfer on the normal volume to distinguish a missing
        # transfer from the entire library being unavailable.
        note = b"Notas del puerto"
        info = {b"name": b"Cuaderno del puerto.txt", b"length": len(note), b"private": 1,
                b"piece length": PIECE, b"pieces": hashlib.sha1(note).digest()}
        note_hash = hashlib.sha1(bencode(info)).hexdigest()
        note_dir = torrent.profile / "downloads" / note_hash
        note_dir.mkdir()
        note_file = note_dir / info[b"name"].decode()
        note_file.write_bytes(note)
        torrent.session.with_name(f"{note_hash}.torrent").write_bytes(bencode({b"info": info}))
        session["torrents"]["1"] = {"info_hash": note_hash, "is_paused": True,
                                   "output_folder": str(note_dir), "trackers": []}
        torrent.session.write_text(json.dumps(session), encoding="utf-8")

        def verify_library(output=None, paused=True):
            rows = json.loads(torrent.session.read_text(encoding="utf-8"))["torrents"]
            if (set(rows) != {"0", "1"} or rows["1"]["info_hash"] != note_hash
                    or rows["1"]["output_folder"] != str(note_dir) or not rows["1"]["is_paused"]
                    or rows["1"]["trackers"] or note_file.read_bytes() != note):
                raise RuntimeError("A transfer disappeared or the independent note changed")
            current = rows["0"]
            if paused and not current["is_paused"]:
                raise RuntimeError("Recovery lost the transfer's saved manual pause")
            if Path(current["output_folder"]) != (output or Path(row["output_folder"])):
                raise RuntimeError("The saved download folder differs from the expected location")
            for key in ("info_hash", "file_priorities", "trackers"):
                if current[key] != row[key]:
                    raise RuntimeError(f"Recovery changed {key}")
            if sorted(current["only_files"]) != INCLUDED:
                raise RuntimeError("Recovery changed the selected files")
            if torrent.metainfo.read_bytes() != baseline:
                raise RuntimeError("The saved metainfo changed during recovery")

        worker = Path(__file__).with_suffix(".ps1")
        missing = torrent.folder if args.missing_transfer_folder else destination
        if args.missing_transfer_folder:
            run_desktop(app, work, worker, ["-Prime"])
            verify_library()
            saved = json.loads(torrent.session.read_text(encoding="utf-8"))["torrents"]["0"]
            if saved.get("output_folder_initialized") is not True:
                raise RuntimeError("The normal startup did not record that the torrent folder was initialized")
        # The drive's last checkpoint claims the whole torrent. Verification
        # after reconnecting must recover only the eight pieces currently on disk.
        stale = bytearray((torrent.count + 7) // 8)
        for index in range(torrent.count):
            stale[index // 8] |= 0x80 >> (index % 8)
        torrent.metainfo.with_suffix(".bitv").write_bytes(stale)
        missing.rename(offline)
        if args.locate:
            torrent.folder = offline / torrent.digest.hex()
            neighbour = torrent.folder / "notes-from-before.txt"
            neighbour.write_bytes(b"keep this file")
            wrong = work / "Disco equivocado" / torrent.digest.hex()
            wrong.mkdir(parents=True)
            marker = wrong / "unrelated.txt"
            marker.write_bytes(b"existing unrelated data")
            impostor = wrong / FILES[0]
            different_piece = b"x" * PIECE
            impostor.write_bytes(different_piece)
            (work / "locate.json").write_text(json.dumps({
                "wrong": str(wrong),
                "choice": str(offline if args.locate == "parent" else torrent.folder),
            }), encoding="utf-8")
        reconnected = False
        resumed = False

        def tick():
            nonlocal reconnected, resumed
            if (args.locate or not reconnected) and missing.exists():
                raise RuntimeError("RustTorrent recreated the missing download folder")
            if args.missing_transfer_folder and not destination.is_dir():
                raise RuntimeError("The parent of the detached torrent folder also disappeared")
            if not resumed and torrent.requested.is_set() and not (work / "resume").exists():
                raise RuntimeError("A peer received a request before the user resumed the transfer")
            if args.locate and (work / "rejected").is_file() and not (work / "checked").is_file():
                verify_library()
                if (set(wrong.iterdir()) != {marker, impostor} or marker.read_bytes() != b"existing unrelated data"
                        or impostor.read_bytes() != different_piece):
                    raise RuntimeError("The rejected location was modified")
                (work / "checked").touch()
            if args.locate and (work / "scheduled").is_file() and not (work / "ready").is_file():
                verify_library()
                if ((torrent.folder / FILES[0]).read_bytes() != torrent.payload[:2 * PIECE]
                        or (torrent.folder / FILES[1]).read_bytes() != torrent.payload[n * PIECE:2 * n * PIECE]):
                    raise RuntimeError("Scheduling the new location modified existing payload")
                (work / "ready").touch()
            if not reconnected and (work / "reconnect").exists():
                verify_library()
                offline.rename(missing)
                reconnected = True
                (work / "reconnected").touch()
            if not resumed and (work / "resume").exists():
                verify_library(torrent.folder if args.locate else None)
                resumed = True
                torrent.gate.set()
                (work / "resume-checked").touch()
            if resumed and not (work / "downloaded").exists() and torrent.selected_files_match():
                (work / "downloaded").touch()

        options = ["-Capture"] if args.capture else []
        if args.locate:
            options.append("-Locate")
        if args.baseline:
            options.append("-Baseline")
        run_desktop(app, work, worker, options, tick=tick, timeout=180,
                    helpers=("smoke_windows_file_picker.ps1", "smoke_windows_offline_locate.ps1")
                    if args.locate and not args.baseline else ())
        if args.capture:
            shutil.copyfile(work / "offline.png", args.capture)
        if args.baseline:
            verify_library()
            if missing.exists() or torrent.requested.is_set():
                raise RuntimeError("The unavailable transfer changed while testing the baseline")
            print("0.77 kept the original unavailable path and offered only a same-path retry.")
            return
        verify_library(torrent.folder if args.locate else None, paused=False)
        if args.locate:
            if not (work / "checked").exists() or missing.exists():
                raise RuntimeError("The wrong folder was not checked or the old path was recreated")
            if (neighbour.read_bytes() != b"keep this file" or marker.read_bytes() != b"existing unrelated data"
                    or impostor.read_bytes() != different_piece):
                raise RuntimeError("A neighbouring file was changed during recovery")
        expected = {p for p in range(torrent.count) if p // n in INCLUDED} - present
        with torrent.mutex:
            requested = set(torrent.requests)
        if requested != expected or not torrent.selected_files_match():
            raise RuntimeError(f"Unexpected peer requests after reconnecting: {sorted(requested)}")
        skipped = torrent.folder / FILES[4]
        if skipped.exists() and any(skipped.read_bytes()):
            raise RuntimeError("Data was written to the skipped file")
        if args.locate:
            print(f"Windows rejected unrelated data, cancelled a pending change, then restarted using the chosen {args.locate}.")
        print(f"The offline torrent and independent transfer survived two offline starts. "
              f"The recovered folder supplied {len(present)} pieces. The transfer stayed paused after recovery and restart. "
              f"Explicit resume requested only the other {len(expected)} selected pieces.")


if __name__ == "__main__":
    main()
