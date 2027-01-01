"""Edit one season in the native Windows file picker of a restored torrent."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


# Deliberately interleave seasons so a filtered row offset cannot stand in for its torrent index.
FILES = ("T01 - Invierno/Piloto.mkv", "T02 - Verano/Piloto.mkv",
         "T01 - Invierno/Final.mkv", "T02 - Verano/Final.mkv")
EXTENSION_FILES = (
    FILES[0], FILES[1], "T01 - Invierno/Muelle.MP4", "T01 - Invierno/Notas.mkv.txt",
    "Archivo.mkv/T01 rodaje.txt", "T01 - Invierno/Plano.MKV", "T02 - Verano/Plano.mp4",
    "T02 - Verano/Piloto.mkv.srt", "Ficha.txt",
)
PIECE = 16384
OTHER_SEASON = {"1": "low", "3": "high"}


def prepare(work, files=FILES, *, importing=False, language="es", theme="dark"):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    pieces = [bytes([i + 1]) * PIECE for i in range(len(files))]
    info = {
        b"name": b"Cuaderno de campo", b"private": 1, b"piece length": PIECE,
        b"files": [{b"path": name.encode().split(b"/"), b"length": PIECE} for name in files],
        b"pieces": b"".join(hashlib.sha1(data).digest() for data in pieces),
    }
    digest = hashlib.sha1(bencode(info)).hexdigest()
    metainfo = work / "import.torrent" if importing else session / f"{digest}.torrent"
    metainfo.write_bytes(bencode({b"info": info}))
    folder = profile / "downloads" / digest
    preserved = {folder / files[i]: pieces[i] for i in (1, 3)}
    for path, data in preserved.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    if not importing:
        torrent = {
            "info_hash": digest, "output_folder": str(folder), "is_paused": True,
            "only_files": [0, 1, 2], "file_priorities": {**OTHER_SEASON, "2": "low"}, "trackers": [],
        }
        (session / "session.json").write_text(json.dumps({"torrents": {"0": torrent}}), encoding="utf-8")
    for name, settings in {
        "language": language, "native-updates": {"check": False, "install": False},
        "library-view": {"theme": theme, "desktop_notifications": False, "close_to_tray": False},
    }.items():
        (profile / f"{name}.json").write_text(json.dumps(settings), encoding="utf-8")
    return digest, folder, preserved


def verify(work, digest, folder, preserved, priorities, selected=(0, 1)):
    saved = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))
    row, = saved["torrents"].values()
    if (row["info_hash"] != digest or Path(row["output_folder"]) != folder or not row["is_paused"] or row.get("trackers")
            or sorted(row["only_files"]) != list(selected) or row["file_priorities"] != priorities):
        raise RuntimeError(f"Unexpected saved torrent after closing the client: {row}")
    for path, data in preserved.items():
        if not path.is_file() or path.read_bytes() != data:
            raise RuntimeError(f"The file editor changed the other season's file {path.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--reveal", action="store_true", help="only check the inspector handoff to a detached file editor")
    mode.add_argument("--extensions", action="store_true", help="filter by file extension in the import, Files and Pieces views")
    parser.add_argument("--capture", type=Path, help="save the omitted-file review or filtered Files inspector")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    worker = Path(__file__).with_suffix(".ps1")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-file-editor-") as directory:
        work = Path(directory)
        digest, folder, preserved = prepare(work, EXTENSION_FILES if args.extensions else FILES,
                                            importing=args.extensions)
        if args.extensions:
            priorities = {"0": "high", "2": "high", "5": "high"}
            worker = worker.with_name("smoke_windows_extensions.ps1")
            for phase, selected in (("Import", [1, 3, 4, 6, 7, 8]), ("Inspect", [0, 1, 3, 4, 5, 6, 7, 8])):
                options = ["-Phase", phase]
                if phase == "Inspect" and args.capture:
                    options.append("-Capture")
                run_desktop(app, work, worker, options)
                verify(work, digest, folder, preserved, priorities, selected)
                if phase == "Import":
                    print("The paused import saved exactly three matching winter videos as skipped with high priority.", flush=True)
            if args.capture:
                args.capture.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "extensions.png", args.capture)
            print("After restart the piece picker opened the summer pilot at piece 2. Searching from a selected MKV "
                  "matched three files across both seasons, preserved the MP4 exclusion and left "
                  "similarly named folders, sidecars and existing bytes untouched. Escape restored the winter folder.")
            return
        run_desktop(app, work, worker, ["-Phase", "Reveal"])
        verify(work, digest, folder, preserved, {**OTHER_SEASON, "2": "low"}, selected=(0, 1, 2))
        print("Choosing files from a search result focused the exact episode. Choosing its namesake in the "
              "other season reused the detached editor and preserved its unsaved checkbox and priority.")
        if args.reveal:
            return
        for phase in ("Edit", "Reset", "Verify"):
            options = ["-Phase", phase]
            if phase == "Edit" and args.capture:
                options.append("-Capture")
            run_desktop(app, work, worker, options)
            expected = {**OTHER_SEASON, "0": "high", "2": "high"} if phase == "Edit" else OTHER_SEASON
            verify(work, digest, folder, preserved, expected)
        if args.capture:
            args.capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "editor.png", args.capture)
            print((work / "controls.txt").read_text(encoding="utf-8"))
    print("Included and omitted views tracked the selection while filtering by season and episode name. "
          "Priorities and file choices survived two restarts. Cancel discarded the draft. "
          "The other season kept its priorities, selection and original bytes.")


if __name__ == "__main__":
    main()
