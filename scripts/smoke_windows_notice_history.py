"""Check notification paging, transfer jumps and folder recovery in two Windows layouts."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


def prepare(work, theme):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    torrents = {}
    expected = []
    # All 41 private torrents have their own valid metadata but an unavailable
    # destination. No peers, trackers, real user folders or removable drives.
    size = 16384
    for index in range(41):
        title = f"Atlas local, sección {index + 1:02} del mapa topográfico de la costa del archipiélago de referencia"
        info = {b"name": title.encode(), b"private": 1, b"length": size, b"piece length": size,
                b"pieces": hashlib.sha1(bytes([index]) * size).digest()}
        digest = hashlib.sha1(bencode(info)).hexdigest()
        (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
        destination = str(work / "absent" / digest)
        torrents[str(index)] = dict(info_hash=digest, output_folder=destination, is_paused=True, trackers=[])
        expected.append(dict(title=title, destination=destination))
    (session / "session.json").write_text(json.dumps(dict(torrents=torrents)), encoding="utf-8")
    (work / "expected.json").write_text(json.dumps(expected), encoding="utf-8")
    (profile / "language.json").write_text('"es"', encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    view = dict(theme=theme, desktop_notifications=False, close_to_tray=False)
    (profile / "library-view.json").write_text(json.dumps(view), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--capture-directory", type=Path)
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    args = parser.parse_args()
    failures = []
    for width, height in ((680, 470), (1120, 720)):
        with tempfile.TemporaryDirectory(prefix="rusttorrent-history-") as directory:
            work = Path(directory)
            prepare(work, args.theme)
            options = [str(width), str(height)]
            if args.capture_directory:
                options.append("-Capture")
            try:
                run_desktop(args.app.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"), options,
                            helpers=("smoke_windows_transfer_rows.ps1",))
            except RuntimeError as exc:
                # Save both layouts even when one of them regresses.
                failures.append(f"{width}x{height}: {exc}")
                continue
            finally:
                if args.capture_directory:
                    destination = args.capture_directory / f"{width}x{height}"
                    destination.mkdir(parents=True, exist_ok=True)
                    for source in work.glob("history-*"):
                        shutil.copyfile(source, destination / source.name)
            print(f"{width}x{height}: next unread, second page, transfer jump and recovery verified.", flush=True)
    if failures:
        raise RuntimeError("\n".join(failures))


if __name__ == "__main__":
    main()
