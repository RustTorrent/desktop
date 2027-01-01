"""Sort a real, partially verified manifest in the native Windows Files inspector."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


PIECE = 16 * 1024
# The manifest interleaves folders. Equal basenames must keep their own file identities.
PLANS = [
    ("Costa 10/Plano 2.csv", 4),
    ("Costa 2/Plano 10.csv", 2),
    ("Costa 10/Plano 10.csv", 3),
    ("Costa 2/Plano 2.csv", 1),
]
SHEETS = [(f"Hojas/Hoja {i}.csv", 12 if i == 117 else 1) for i in range(1, 161)]
FILES = [*PLANS, *SHEETS, ("Notas.txt", 2)]
WANTED = [0, 1, 3, len(FILES) - 1]
INITIAL_PRIORITIES = {"1": "low", "5": "low"}


def prepare(work, theme="light", second_transfer=False):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    contents = [bytes([index + 1]) * PIECE for index in range(len(FILES))]
    info = {
        b"name": b"Cartas de costa", b"private": 1, b"piece length": PIECE,
        b"files": [{b"path": name.encode().split(b"/"), b"length": count * PIECE} for name, count in FILES],
        b"pieces": b"".join(hashlib.sha1(piece).digest() * count for piece, (_, count) in zip(contents, FILES)),
    }
    digest = hashlib.sha1(bencode(info)).hexdigest()
    (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
    folder = profile / "downloads" / digest
    # Four pieces in file 0, just the first one verifies. Keep independent original
    # bytes in the omitted file to catch unwanted writes when changing sort/priority.
    disk = {
        0: contents[0] + bytes(3 * PIECE), 1: bytes(2 * PIECE),
        2: b"x" * (3 * PIECE), 3: contents[3], len(FILES) - 1: contents[-1] * 2,
    }
    preserved = {}
    for index, data in disk.items():
        path = folder / FILES[index][0]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        preserved[path] = data
    torrent = {
        "info_hash": digest, "output_folder": str(folder), "is_paused": True,
        "only_files": WANTED, "file_priorities": INITIAL_PRIORITIES, "trackers": [],
    }
    torrents = {"0": torrent}
    if second_transfer:
        data = b"Field notes for the river survey.\n"
        appendix = b"River mouth\n"
        other = {b"name": b"Cartas del rio", b"piece length": PIECE, b"pieces": hashlib.sha1(data + appendix).digest(),
                 b"private": 1, b"files": [{b"path": [b"Notas.txt"], b"length": len(data)},
                                             {b"path": [b"Apendice.txt"], b"length": len(appendix)}]}
        other_hash = hashlib.sha1(bencode(other)).hexdigest()
        trackers = [f"http://127.0.0.1:{port}/announce" for port in (27401, 27402)]
        (session / f"{other_hash}.torrent").write_bytes(bencode({
            b"info": other, b"announce": trackers[0].encode(), b"announce-list": [[t.encode()] for t in trackers],
        }))
        other_folder = profile / "downloads" / other_hash
        other_folder.mkdir()
        for name, payload in (("Notas.txt", data), ("Apendice.txt", appendix)):
            path = other_folder / name
            path.write_bytes(payload)
            preserved[path] = payload
        torrents["1"] = {"info_hash": other_hash, "output_folder": str(other_folder), "is_paused": True,
                         "only_files": [0], "trackers": trackers, "use_saved_trackers": True}
    (session / "session.json").write_text(json.dumps({"torrents": torrents}), encoding="utf-8")
    for name, value in {
        "language": "es", "native-updates": {"check": False, "install": False},
        "library-view": {"theme": theme, "close_to_tray": False, "desktop_notifications": False},
    }.items():
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")
    return digest, preserved


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    case = parser.add_mutually_exclusive_group()
    case.add_argument("--search-return", action="store_true", help="return from a result's folder to the original search")
    case.add_argument("--search-scope", action="store_true", help="use the active panel's search while switching transfers")
    case.add_argument("--file-menu", action="store_true",
                      help="inspect file menus without running commands. Captures include -group and -keyboard siblings")
    parser.add_argument("--theme", choices=("light", "dark"), default="light")
    parser.add_argument("--capture", type=Path, help="save the filtered file inspector or the restored search")
    parser.add_argument("--capture-compact", type=Path, help="save the compact inspector's selection or visited folder")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-file-sort-") as directory:
        work = Path(directory)
        digest, preserved = prepare(work, args.theme, second_transfer=args.search_scope)
        options = []
        if args.capture:
            options.append("-Capture")
        if args.capture_compact:
            options.append("-CaptureCompact")
        helpers = ()
        if args.search_return:
            options.append("-SearchReturn")
            helpers = ("smoke_windows_transfer_rows.ps1", "smoke_windows_file_search_return.ps1")
        elif args.search_scope:
            options.append("-SearchScope")
            helpers = ("smoke_windows_transfer_rows.ps1", "smoke_windows_library_search.ps1")
            original = json.loads((work / "profile/session/session.json").read_bytes())["torrents"]
        elif args.file_menu:
            options.append("-FileMenu")
            helpers = ("smoke_windows_transfer_rows.ps1",)
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, timeout=180, helpers=helpers)
        if args.search_return and args.capture:
            print((work / "input-focus.txt").read_text(encoding="utf-8-sig").strip(), flush=True)
        rows = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
        if args.search_scope:
            unchanged = ("info_hash", "is_paused", "only_files", "output_folder")
            if rows.keys() != original.keys() or any(
                rows[k][field] != before[field] for k, before in original.items() for field in unchanged
            ):
                raise AssertionError("Searching changed the saved transfers")
            row = rows["0"]
        else:
            row, = rows.values()
        expected = INITIAL_PRIORITIES.copy()
        if not (args.search_scope or args.file_menu):
            expected.update({"0": "high"} if args.search_return else {"0": "high", "2": "high", "3": "high"})
        if (row["info_hash"] != digest or not row["is_paused"] or sorted(row["only_files"]) != WANTED
                or row["file_priorities"] != expected):
            raise AssertionError(f"Sorting or batch priority affected an unrelated file: {row}")
        if any(path.read_bytes() != data for path, data in preserved.items()):
            raise AssertionError("Sorting and changing priority modified an original file")
        if args.file_menu and (Path(row["output_folder"]) != work / "profile/downloads" / digest or row.get("trackers")):
            raise AssertionError("Browsing the file menus changed the download folder or trackers")
        for image, destination in [("file-sort.png", args.capture), ("file-sort-compact.png", args.capture_compact)]:
            if destination:
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / image, destination)
                if args.file_menu:
                    for suffix in ("-group", "-keyboard"):
                        shutil.copyfile(work / (Path(image).stem + suffix + ".png"),
                                        destination.with_stem(destination.stem + suffix))
    if args.file_menu:
        print("Verified Files menus for two selected files and one completed file at 1120 x 720 and 680 x 470. "
              "Right-click and Shift+F10 left the download, priorities and file contents unchanged.")
    elif args.search_scope:
        print("Verified contextual search and F3 across two transfers, including a file present in both.")
    elif args.search_return:
        print("Returned to four size-sorted results by button and Alt+Left. The same three paths were selected, "
              "the visited namesake had focus and only its priority changed. Ctrl+F selected the query; Down "
              "focused the first match. Clearing the query restored the original folder. File bytes matched.")
    else:
        print("Verified size and download ordering in both directions, natural names, duplicate leaf names, "
              "a disjoint selection after sorting, and a deep row in a 165-file torrent.")


if __name__ == "__main__":
    main()
