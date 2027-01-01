"""Jump to a verified Matroska chapter while another read stays unavailable."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_seek_fixture import PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist
from smoke_windows_track_languages import element, episode, picture


def prepare(work):
    title, filename = "Archivo del puerto", "Travesía.mkv"
    chapters = [(0, "Salida"), (3000, "Dársena"), (10000, "Estuario"), (23000, "Canal")]
    # An uncompressed PNG per second keeps the missing area beyond VLC's initial reads.
    red, blue = [picture(320, 180, rgb, compress_level=0) for rgb in ((190, 28, 20), (19, 35, 194))]
    payload = episode((), 2, seconds=40, chapters=chapters, frame_at=lambda sec: blue if 3 <= sec < 7 else red)
    digest = write_playlist(work, [(filename, payload)], title, PIECE)
    profile = work / "profile"
    session = profile / "session"
    session.mkdir()
    folder = profile / "downloads" / digest
    media = folder / filename
    # Cluster Timecode followed by its video SimpleBlock. Only whole torrent pieces are removed.
    def piece_start(second):
        return payload.index(element("E7", second * 1000) + bytes.fromhex("A3")) // PIECE * PIECE

    start, end = piece_start(15), piece_start(30)
    with media.open("r+b") as stream:
        stream.seek(start)
        stream.write(bytes(end - start))
    shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
    row = {"info_hash": digest, "output_folder": str(folder), "is_paused": False, "trackers": []}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
    (work / "fixture.json").write_text(json.dumps(
        {"title": title, "video": filename, "start": start, "end": end}), encoding="utf-8")
    return media, start, end


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--pending", action="store_true", help="reopen the chapter list during an unavailable seek and select a verified chapter")
    parser.add_argument("--capture", type=Path, help="save the reopened chapter list with --pending")
    args = parser.parse_args()
    if args.capture and not args.pending:
        parser.error("--capture requires --pending")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-chapter-stall-") as directory:
        work = Path(directory)
        media, start, end = prepare(work)
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), ["-Pending"] if args.pending else [],
                        helpers=("smoke_windows_transport.ps1",), timeout=115)
        finally:
            if args.capture and (work / "chapters.png").is_file():
                shutil.copyfile(work / "chapters.png", args.capture)
        with media.open("rb") as stream:
            stream.seek(start)
            if stream.read(end - start) != bytes(end - start):
                raise AssertionError("The missing interval changed during chapter navigation")
        result = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
        if args.pending:
            print("The reopened chapter list highlighted Canal at 0:23 while its bytes were still missing.")
        print(f"Verified a paused blue chapter at 0:03 after a confirmed blocked read at byte {result['offset']}. "
              f"The unavailable range [{start}, {end}) stayed unfilled; the chapter displayed in {result['milliseconds']} ms.")


if __name__ == "__main__":
    main()
