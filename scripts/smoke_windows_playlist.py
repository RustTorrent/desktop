"""Verify that a detached Windows player follows file selections made in the library."""

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import struct
import tempfile

from smoke_linux_playback import bencode
from smoke_seek_fixture import chunk
from smoke_windows_desktop import run_desktop


def solid_video(rgb, seconds=90, width=32, height=24, fps=2, later_scene=None):
    """Generate an indexed AVI with a known duration and identifiable decoded frames."""
    frames = fps * seconds
    def picture(colour):
        row = bytes(reversed(colour)) * width
        return (row + bytes(-len(row) % 4)) * height
    pixels = picture(rgb)
    frame_size = len(pixels)
    main = struct.pack("<14I", 1_000_000 // fps, frame_size * fps, 0, 0x10,
                       frames, 0, 1, frame_size, width, height, 0, 0, 0, 0)
    stream = struct.pack("<4s4sIHHIIIIIIIIhhhh", b"vids", b"DIB ", 0, 0, 0, 0, 1,
                         fps, 0, frames, frame_size, 0xffffffff, 0, 0, 0, width, height)
    bitmap = struct.pack("<IiiHHIIiiII", 40, width, height, 1, 24, 0, frame_size, 0, 0, 0, 0)
    video = chunk(b"LIST", b"strl" + chunk(b"strh", stream) + chunk(b"strf", bitmap))
    header = chunk(b"LIST", b"hdrl" + chunk(b"avih", main) + video)
    frame = chunk(b"00db", pixels)
    index = b"".join(struct.pack("<4sIII", b"00db", 0x10, 4 + pos * len(frame), frame_size)
                     for pos in range(frames))
    if later_scene:
        second, colour = later_scene
        split = second * fps
        data = frame * split + chunk(b"00db", picture(colour)) * (frames - split)
    else:
        data = frame * frames
    return chunk(b"RIFF", b"AVI " + header + chunk(b"LIST", b"movi" + data) + chunk(b"idx1", index))


def prepare(work, search=False):
    # Manifest order intentionally differs from playback order. C is blue and A is red.
    colours = [(10, (50, 180, 50)), (3, (20, 40, 210)), (1, (210, 40, 20)), (2, (160, 120, 45))]
    files = [(f"Episode {number}.avi", solid_video(rgb)) for number, rgb in colours]
    if search:
        # Both manifest order and lexical order differ from natural playback order.
        files.extend((name, solid_video(rgb)) for name, rgb in (
            ("Film lab 20.avi", (20, 40, 210)), ("Extra.avi", (80, 80, 80)),
            ("Film lab 7.avi", (50, 180, 50)), ("Film lab 2.avi", (210, 40, 20)),
            ("Credits.avi", (90, 90, 90)),
        ))
    return write_playlist(work, files, "Playlist study")


def write_playlist(work, files, title, piece=16_384, announce=None):
    payload = b"".join(data for _, data in files)
    info = {
        b"name": title.encode(), b"private": 1, b"piece length": piece,
        b"files": [{b"path": [part.encode() for part in PurePosixPath(name).parts], b"length": len(data)}
                   for name, data in files],
        b"pieces": b"".join(hashlib.sha1(payload[i:i + piece]).digest() for i in range(0, len(payload), piece)),
    }
    digest = hashlib.sha1(bencode(info)).hexdigest()
    profile = work / "profile"
    destination = profile / "downloads" / digest
    destination.mkdir(parents=True)
    for name, data in files:
        path = destination / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    metadata = {b"info": info}
    if announce:
        metadata[b"announce"] = announce.encode()
    (work / "Season.torrent").write_bytes(bencode(metadata))
    (profile / "language.json").write_text('"es"', encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    (profile / "viewing.json").write_text('{"reopen":"beginning"}', encoding="utf-8")
    return digest


def verify_cancel_opening(app, work):
    piece = 16_384
    blocked = solid_video((210, 40, 20))
    # Keep the complete MKV on its own piece. No peer or tracker can supply the first AVI.
    blocked += bytes(-len(blocked) % piece)
    chart = Path(__file__).with_name("fixtures").joinpath("color-bars-hevc.mkv").read_bytes()
    files = [("Offline.avi", blocked), ("Chart.mkv", chart)]
    for first_open in (True, False):
        case = work / ("first-open" if first_open else "after-cancel")
        digest = write_playlist(case, files, "Opening study", piece)
        destination = case / "profile" / "downloads" / digest
        (destination / "Offline.avi").write_bytes(bytes(len(blocked)))
        run_desktop(app, case, Path(__file__).with_name("smoke_windows_cancel_opening.ps1"),
                    ["-FirstOpen"] if first_open else [], helpers=("smoke_windows_transport.ps1",))
        if any((destination / "Offline.avi").read_bytes()) or (destination / "Chart.mkv").read_bytes() != chart:
            raise RuntimeError("The offline film or complete HEVC sample changed during playback")
        result = json.loads((case / "result.json").read_text(encoding="utf-8-sig"))
        phase = "First HEVC open"
        if not first_open:
            print(f"Returned from a missing first frame to the library in {result['backMs']} ms.")
            phase = "Replacement HEVC open"
        print(f"{phase}: chart visible after {result['frameMs']} ms, clock at {result['seconds']} s.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--search", action="store_true", help="use a nine-video playlist to test keyboard search")
    modes.add_argument("--cancel-opening", action="store_true", help="leave an unavailable first frame and open a complete HEVC film")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-playlist-") as directory:
        work = Path(directory)
        if args.cancel_opening:
            verify_cancel_opening(args.application.resolve(strict=True), work)
            raise SystemExit(0)
        digest = prepare(work, search=args.search)
        worker = Path(__file__).with_name("smoke_windows_playlist_search.ps1") if args.search else Path(__file__).with_suffix(".ps1")
        run_desktop(args.application.resolve(strict=True), work, worker, timeout=180 if args.search else 120)
        with (work / "profile" / "session" / "session.json").open(encoding="utf-8") as session:
            item, = json.load(session)["torrents"].values()
        if args.search:
            included = item.get("only_files")
            if item["info_hash"] != digest or (included is not None and sorted(included) != list(range(9))):
                raise RuntimeError("Searching the playlist changed the torrent file selection")
            print("Typing kept playback paused. Escape restored transport shortcuts. "
                  "Arrow, Home and End focus stayed in the filtered list. Enter decoded the "
                  "second result from its row and the first result from the search field.")
        elif item["info_hash"] != digest or sorted(item["only_files"]) != [0, 2]:
            raise RuntimeError("The saved file selection does not match the live playlist.")
        else:
            print("Saving the detached file editor preserved the episode added in the library. "
                  "The native player kept playing the completed episode when it was skipped, "
                  "then followed the updated playlist in both directions.")
