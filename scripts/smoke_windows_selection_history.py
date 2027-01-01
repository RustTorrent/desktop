"""Check draft history, filtered totals and returns to a search on an isolated Windows desktop."""

import argparse
from itertools import product
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist
from smoke_windows_storage import spanish_size


def prepare(work, theme, editor, scroll=False):
    # The manifest order differs from the two results' display order. Sizes
    # distinguish selecting the wrong row even when both counts are correct.
    files = [
        ("Notas.txt", b"a" * 1024),
        ("Costa/Sur1.avi", solid_video((25, 165, 85), seconds=2)),
        ("Costa/Mapa.txt", b"b" * 2048),
        ("Costa/Norte1.avi", solid_video((175, 50, 30), seconds=1)),
    ]
    if scroll:
        # The same query matches both videos and the folder of every extra
        # result. The two original text files stay outside this search.
        files.extend((f"Costa 1/Zona {i:02}.txt", bytes([i]) * 128) for i in range(1, 39))
    digest = write_playlist(work, files, "Atlas de costa")
    profile = work / "profile"
    (profile / "library-view.json").write_text(json.dumps({
        "theme": theme, "close_to_tray": False, "desktop_notifications": False,
    }), encoding="utf-8")
    if editor == "files":
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        (session / "session.json").write_text(json.dumps({"torrents": {"0": {
            "info_hash": digest, "output_folder": str(profile / "downloads" / digest),
            "is_paused": True, "trackers": [],
        }}}), encoding="utf-8")
    sizes = {
        "both": spanish_size(len(files[3][1]) + len(files[1][1])),
        "north": spanish_size(len(files[3][1])),
        "all": spanish_size(sum(len(data) for _, data in files)),
        "hidden": spanish_size(len(files[0][1]) + len(files[2][1])),
        "none": spanish_size(0),
    }
    if scroll:
        sizes.update(total=len(files), last=files[-1][0], target=files[-2][0])
    (work / "sizes.json").write_text(json.dumps(sizes), encoding="utf-8")
    return digest, files


def check(app, work, theme, editor, mode, captures, scroll=False):
    label = f"{theme}-{editor}-{mode}"
    if scroll:
        label += "-scroll"
    print(f"Checking {label}", flush=True)
    digest, files = prepare(work, theme, editor, scroll)
    options = ["-Editor", editor]
    if scroll:
        options.append("-Scroll")
    if mode == "detached":
        options.append("-Detached")
    if captures:
        options.append("-Capture")
    try:
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                    timeout=150, helpers=("smoke_windows_transfer_rows.ps1",))
    finally:
        if captures:
            captures.mkdir(parents=True, exist_ok=True)
            for picture in work.glob("*.png"):
                shutil.copyfile(picture, captures / f"{label}-{picture.name}")
    session = work / "profile/session/session.json"
    entries = json.loads(session.read_bytes())["torrents"] if session.exists() else {}
    if editor == "import":
        if entries:
            raise AssertionError("Cancelling the selection imported the transfer")
    else:
        entry, = entries.values()
        if entry["info_hash"] != digest or not entry["is_paused"] or entry.get("only_files") is not None:
            raise AssertionError("Cancelling the selection changed the saved transfer")
    for path, data in files:
        if (work / "profile" / "downloads" / digest / path).read_bytes() != data:
            raise AssertionError(f"Modified fixture {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--theme", choices=("light", "dark"))
    parser.add_argument("--editor", choices=("import", "files"))
    parser.add_argument("--mode", choices=("attached", "detached"))
    parser.add_argument("--scroll", action="store_true",
                        help="check focus and scroll restoration in a long search instead of the short history test")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    themes = (args.theme,) if args.theme else ("light", "dark")
    editors = (args.editor,) if args.editor else ("import", "files")
    modes = (args.mode,) if args.mode else ("attached", "detached")
    for theme, editor, mode in product(themes, editors, modes):
        with tempfile.TemporaryDirectory(prefix="rusttorrent-selection-") as directory:
            check(app, Path(directory), theme, editor, mode, args.capture_directory, args.scroll)
    if args.scroll:
        print("Returned from other included files with the original search, row and scroll position.")
    else:
        print("Selection history, text editing and filtered byte counts passed.")


if __name__ == "__main__":
    main()
