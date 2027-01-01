"""Recover verified pieces from a second folder or a renamed backup in the Windows client.

python scripts/smoke_windows_recover_folder.py path/to/rusttorrent.exe [--capture result.png]
python scripts/smoke_windows_recover_folder.py path/to/rusttorrent.exe --file [--baseline]
"""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import stat
import tempfile

from smoke_seek_fixture import PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import FILES, PIECES_PER_FILE, PriorityFixture


SELECTED = 1
OMITTED = 4
FROM_COPY = 2
FROM_PEER = 4
PRIORITIES = {str(SELECTED): "high", str(OMITTED): "low"}


def corrupt(data, *pieces, marker):
    altered = bytearray(data)
    for piece in pieces:
        altered[piece * PIECE + 37] ^= marker
    return bytes(altered)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the native recovery result before the network repair")
    parser.add_argument("--file", action="store_true", help="select one renamed backup for a specific torrent member")
    parser.add_argument("--baseline", action="store_true", help="expect the 0.70 folder-only behavior with --file")
    args = parser.parse_args()
    if args.baseline and not args.file:
        parser.error("--baseline requires --file")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-copy-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        torrent = PriorityFixture(work, cleanup)
        length = PIECES_PER_FILE * PIECE
        original = torrent.payload[SELECTED * length:(SELECTED + 1) * length]
        optional = torrent.payload[OMITTED * length:(OMITTED + 1) * length]
        selected = torrent.folder / FILES[SELECTED]
        initial = corrupt(original, FROM_COPY, FROM_PEER, marker=0x40)
        partial = corrupt(original, FROM_PEER, marker=0x40)
        selected.write_bytes(initial)
        omitted = torrent.folder / FILES[OMITTED]
        omitted.parent.mkdir()
        sentinel = optional[:PIECE] + bytes(length - PIECE)
        omitted.write_bytes(sentinel)

        donor = torrent.folder.parent / "Copia del atlas"
        donor.mkdir()
        sources = {
            FILES[OMITTED]: optional,
            "Notas.txt": b"Unrelated donor file\n",
        }
        renamed = "Archivo personal/Respaldo de junio.bin"
        wrong = "Otra edición/Referencia.bin"
        if args.file:
            # Only one missing piece fits entirely inside the renamed short copy.
            sources[renamed] = original[:3 * PIECE + PIECE // 2]
            sources[wrong] = bytes([0xfe]) * length
        else:
            sources[FILES[SELECTED]] = corrupt(original, 0, FROM_PEER, marker=0x20)
            sources["Otra edición/" + FILES[SELECTED]] = original
        for name, data in sources.items():
            path = donor / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        read_only = donor / (renamed if args.file else FILES[SELECTED])
        previous_mode = read_only.stat().st_mode
        read_only.chmod(stat.S_IREAD)
        cleanup.callback(read_only.chmod, previous_mode)
        stamps = {name: (donor / name).stat().st_mtime_ns for name in sources}

        session = json.loads(torrent.session.read_text(encoding="utf-8"))
        row = session["torrents"]["0"]
        included = [0, SELECTED] if args.file else [SELECTED]
        if args.file:
            neighbor = torrent.folder / FILES[0]
            neighbor.write_bytes(torrent.payload[:length])
            neighbor_stamp = neighbor.stat().st_mtime_ns
        row.update(only_files=included, file_priorities=PRIORITIES)
        limits = {"download_bps": 262144, "upload_bps": 16384}
        if args.file:
            row["ratelimits"] = limits
        trackers = row["trackers"]
        torrent.session.write_text(json.dumps(session), encoding="utf-8")
        peer_piece = SELECTED * PIECES_PER_FILE + FROM_PEER

        def verify_files(expected, paused):
            records = json.loads(torrent.session.read_text(encoding="utf-8"))["torrents"]
            row, = records.values()
            if (row["info_hash"] != torrent.digest.hex() or not Path(row["output_folder"]).samefile(torrent.folder)
                    or row["trackers"] != trackers or row["only_files"] != included
                    or row["file_priorities"] != PRIORITIES or row["is_paused"] != paused):
                raise RuntimeError("Recovery changed torrent identity, folder, priorities, trackers, selection or pause")
            if args.file and row.get("ratelimits") != limits:
                raise RuntimeError("Recovery changed the transfer's download or upload limit")
            actual = {p.relative_to(donor).as_posix(): p.read_bytes() for p in donor.rglob("*") if p.is_file()}
            if actual != sources or selected.read_bytes() != expected or omitted.read_bytes() != sentinel:
                raise RuntimeError("Unexpected bytes in the source folder, selected file or omitted file")
            if any((donor / name).stat().st_mtime_ns != written for name, written in stamps.items()):
                raise RuntimeError("Recovery changed a source file's modification time")
            if args.file and (neighbor.read_bytes() != torrent.payload[:length] or neighbor.stat().st_mtime_ns != neighbor_stamp):
                raise RuntimeError("Recovering one member changed its already verified neighbor")
            if (torrent.folder / "Notas.txt").exists() or (torrent.folder / "Otra edición").exists():
                raise RuntimeError("Recovery copied a path outside the torrent manifest")
            for index, name in enumerate(FILES):
                path = torrent.folder / name
                if index not in included and index != OMITTED and path.is_file() and any(path.read_bytes()):
                    raise RuntimeError(f"Recovery wrote data to an omitted file: {name}")

        def step_peer():
            if not (work / "resume").is_file():
                if torrent.announced.is_set() or torrent.connected.is_set() or torrent.requested.is_set():
                    raise RuntimeError("The paused transfer contacted its tracker or peer before manual resumption")
                for phase, data in (("cancelled", initial), ("no-match", initial), ("copied", partial), ("no-new-pieces", partial)):
                    receipt = work / (phase + "-checked")
                    if not receipt.exists() and (work / phase).is_file():
                        verify_files(data, True)
                        receipt.touch()
                return
            with torrent.mutex:
                requested = set(torrent.requests)
                served = set(torrent.served_pieces)
            if requested - {peer_piece}:
                raise RuntimeError(f"Incorrect piece requests after local recovery: {requested}")
            torrent.gate.set()
            if served == {peer_piece} and not (work / "repaired").exists() and selected.read_bytes() == original:
                (work / "repaired").touch()

        options = ["-SourcePath", str(donor.resolve())]
        if args.file:
            options.extend(["-FileSource", str(read_only.resolve()), "-WrongSource", str((donor / wrong).resolve())])
        if args.baseline:
            options.append("-Baseline")
        if args.capture:
            options.append("-Capture")
        helpers = ["smoke_windows_transfer_rows.ps1"] if args.file else []
        if args.file and not args.baseline:
            helpers.append("smoke_windows_file_picker.ps1")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=step_peer, timeout=180, helpers=helpers)
        except RuntimeError:
            if args.capture and (work / "recovery.png").exists():
                args.capture.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "recovery.png", args.capture.with_suffix(".error.png"))
            raise
        if args.baseline:
            if torrent.requests:
                raise RuntimeError("The baseline requested peer data while paused")
            verify_files(initial, True)
        else:
            if set(torrent.requests) != {peer_piece} or torrent.sent_bytes != PIECE or not (work / "repaired").is_file():
                raise RuntimeError("The remaining corrupt piece was not repaired by the local peer")
            verify_files(original, False)
        if args.file:
            for path in torrent.profile.rglob("*"):
                if path.suffix.lower() in (".json", ".log") and torrent.folder.parent not in path.parents:
                    contents = path.read_text(encoding="utf-8-sig")
                    if any(Path(name).name in contents for name in (renamed, wrong)):
                        raise RuntimeError("A donor file name was retained in the application profile")
        if args.capture:
            args.capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "recovery.png", args.capture)
    if args.baseline:
        print("Neither the 0.70 file menu nor the scoped piece map offered a file picker. "
              "Folder recovery found zero pieces in the renamed backup. The member stayed at 4/6, "
              "with no tracker announce or peer request.")
        return
    print(f"Verified picker cancellation, a {PIECE}-byte recovery in {FILES[SELECTED]}, "
          "navigation from the change report to its piece map, and a second scan with zero new pieces. "
          f"Only piece {peer_piece} (zero based) was requested after resuming. "
          "All source files, the omitted destination file and torrent settings were preserved.")
    if args.file:
        print("The unrelated file recovered zero pieces. The short read-only backup with a different name "
              "recovered one piece. The other included file kept its bytes and modification time. "
              "The transfer kept its speed limits. No donor name appeared in application JSON or logs.")


if __name__ == "__main__":
    main()
