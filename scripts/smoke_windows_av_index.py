"""Play and seek a paused AVC/AAC torrent with identical media and an available or missing final index."""

import argparse
import json
from pathlib import Path
import shutil
import struct
import tempfile

from fixtures.partial_matroska import elements, seek_head
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist
from smoke_windows_track_languages import element


PIECE = 16_384
TITLE = "Carta audiovisual"
FILE = "Carta AVC AAC.mkv"


def indexed_movie():
    source = Path(__file__).with_name("fixtures").joinpath("vfr-avc-aac.mkv").read_bytes()
    header, segment = elements(source)
    parts = list(elements(segment[1]))
    original_info = dict(parts)["1549A966"]
    stride = 5000
    copies = 12
    duration = (copies - 1) * stride + int(struct.unpack(">d", dict(elements(original_info))["4489"])[0])
    info = element("1549A966", b"".join(
        element(tag, struct.pack(">d", duration) if tag == "4489" else body)
        for tag, body in elements(original_info) if tag != "BF"
    ))
    tracks = element("1654AE6B", dict(parts)["1654AE6B"])
    codecs = {}
    for kind, body in elements(dict(parts)["1654AE6B"]):
        if kind == "AE":
            fields = dict(elements(body))
            codecs[int.from_bytes(fields["D7"], "big")] = fields["86"]
    if codecs != {1: b"V_MPEG4/ISO/AVC", 2: b"A_AAC"}:
        raise ValueError("Expected the committed AVC and AAC tracks")
    head_size = len(seek_head(0, 0, 0))
    prefix_size = head_size + len(info) + len(tracks)
    clusters = bytearray()
    points = bytearray()
    seek_packet = None
    for copy in range(copies):
        for tag, cluster in parts:
            if tag != "1F43B675":
                continue
            children = list(elements(cluster))
            timestamp = copy * stride + int.from_bytes(dict(children)["E7"], "big")
            blocks = [block for kind, block in children if kind == "A3"]
            encoded = element("1F43B675", element("E7", timestamp) +
                              b"".join(element("A3", block) for block in blocks))
            for block in blocks:
                if block[0] != 0x81 or not block[3] & 0x80:
                    continue
                time = timestamp + struct.unpack_from(">h", block, 1)[0]
                position = element("F7", 1) + element("F1", prefix_size + len(clusters))
                points.extend(element("BB", element("B3", time) + element("B7", position)))
                if time == 47_458:
                    # The preceding AVC random-access packet is needed to decode the 48 s target.
                    seek_packet = prefix_size + len(clusters) + encoded.index(block) + len(block) // 2
            clusters.extend(encoded)
    head = element(*header)
    cues = element("1C53BB6B", points)
    base = prefix_size + len(clusters)
    segment_header = len(element("18538067", bytes(base + len(cues)))) - base - len(cues)
    gap = -(len(head) + segment_header + base) % PIECE
    if gap < 4:
        gap += PIECE
    # A three-byte EBML size leaves the Void exactly 'gap' bytes long. The last
    # torrent piece then contains only Cues, with every media packet before it.
    padding = b"\xec" + (0x200000 | (gap - 4)).to_bytes(3, "big") + bytes(gap - 4)
    seek = seek_head(head_size, head_size + len(info), base + gap)
    movie = head + element("18538067", seek + info + tracks + clusters + padding + cues)
    start = len(movie) - len(cues)
    if start % PIECE or start <= 512 * 1024 or not 0 < len(cues) < PIECE:
        raise ValueError("The fixture must end in a single, independent index piece")
    if seek_packet is None:
        raise ValueError("Missing the AVC keyframe preceding the negative seek")
    return movie, start, len(head) + segment_header + seek_packet, duration


def check(exe, mode, captures):
    movie, start, packet, duration = indexed_movie()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-av-index-") as temp:
        work = Path(temp)
        digest = write_playlist(work, [(FILE, movie)], TITLE, piece=PIECE)
        profile = work / "profile"
        folder = profile / "downloads" / digest
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        transfer = {"info_hash": digest, "output_folder": str(folder), "is_paused": True, "trackers": []}
        saved = session / "session.json"
        saved.write_text(json.dumps({"torrents": {"0": transfer}}), encoding="utf-8")
        (profile / "library-view.json").write_text(
            '{"theme":"dark","desktop_notifications":false,"close_to_tray":false}', encoding="utf-8")
        hole = packet // PIECE * PIECE if mode == "missing-media" else start
        after = min(hole + PIECE, len(movie))
        expected = movie if mode == "complete" else movie[:hole] + bytes(after - hole) + movie[after:]
        (folder / FILE).write_bytes(expected)
        pieces = start // PIECE + 1
        case = {"file": FILE, "title": TITLE, "duration": duration, "missing_media": mode == "missing-media",
                "hole": hole, "end": after, "pieces": f"{pieces if mode == 'complete' else pieces - 1} de {pieces} piezas verificadas"}
        (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
        print(f"{case['pieces']}. Cues occupy [{start}, {len(movie)}), after all AVC/AAC clusters.", flush=True)
        if mode == "missing-media":
            print(f"Only the media piece [{hole}, {after}) is unavailable.", flush=True)
        try:
            run_desktop(exe, work, Path(__file__).with_suffix(".ps1"),
                        ["-Capture"] if captures else [], helpers=("smoke_windows_transport.ps1",), timeout=140)
        finally:
            if captures:
                output = captures / mode
                output.mkdir(parents=True, exist_ok=True)
                for path in work.glob("av-*"):
                    shutil.copyfile(path, output / path.name)
            if (folder / FILE).read_bytes() != expected or not json.loads(saved.read_text())["torrents"]["0"]["is_paused"]:
                raise RuntimeError("Playback changed the paused transfer or its bytes")
        print((work / "av-result.txt").read_text(encoding="utf-8-sig").strip())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--control", dest="mode", action="store_const", const="complete",
                      help="supply the original Cues to the same paused transfer")
    mode.add_argument("--missing-media", dest="mode", action="store_const", const="missing-media",
                      help="keep Cues available but withhold the piece containing an AVC keyframe")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    check(args.application.resolve(strict=True), args.mode or "missing-index", args.capture_directory)
