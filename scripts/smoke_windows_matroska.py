"""Exercise the native Windows player with a complete or partially available silent HEVC Matroska."""

import argparse
import base64
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist
from fixtures import matroska_frames
from fixtures.partial_matroska import CHART_PERIOD_MS, long_ebml_header, partial_movie


# Seek backwards, revisit the same target, and sample two instants held by
# the same variable-duration picture. Several targets have a unique chart.
SEEK_TARGETS = [4000, 1000, 4050, 1400, 2090, 2300, 3000, 4000, 180, 5650, 1000]
PARTIAL_SEEKS = [4000, 1000, 4050, 3000, 180, 2090, 2300]
PIECE_SIZE = 16_384


def report_frames(reference, work, targets, strict):
    rows = (work / "seek-pictures.txt").read_text(encoding="ascii").splitlines()
    if len(rows) != len(targets):
        raise RuntimeError("Missing paused seek measurements")
    mismatches = 0
    for row, target in zip(rows, targets, strict=True):
        clock, data = row.split()
        if int(clock) != target:
            raise RuntimeError(f"The timeline reported {clock} ms after seeking to {target} ms")
        expected, matches, error = matroska_frames.compare(reference, target, base64.b64decode(data, validate=True))
        if not matches:
            raise RuntimeError(f"Unrecognized paused picture at {target} ms (best RGB error {error:.2f}/255)")
        ok = expected in matches
        mismatches += not ok
        # Repeated bars can have several valid source timestamps. Report them
        # all instead of guessing which one is on screen from the slider.
        print(f"{target:4} ms | expected PTS {expected:4} | matching PTS {', '.join(map(str, matches))} | "
              f"RGB error {error:.2f}/255 | {'match' if ok else 'different picture'}")
    print(f"{len(rows) - mismatches} of {len(rows)} paused pictures matched the requested scene.")
    if strict and mismatches:
        raise RuntimeError(f"{mismatches} paused seeks displayed a different picture than requested")


def report_resumed_frames(reference, work, target):
    # UI Automation and PrintWindow are sampled sequentially; the VLC clock
    # updates every few hundred milliseconds. Match the RGB profile first and
    # use this interval only to disambiguate the chart's repeated patterns.
    timeline = []
    for row in (work / "resume-pictures.txt").read_text(encoding="ascii").splitlines():
        clock, data = row.split()
        clock = int(clock)
        _, matches, _ = matroska_frames.compare(reference, target, base64.b64decode(data, validate=True))
        repeat = clock // CHART_PERIOD_MS
        candidates = (copy * CHART_PERIOD_MS + pts for copy in range(max(0, repeat - 1), repeat + 2) for pts in matches)
        nearby = [pts for pts in candidates if abs(pts - clock) <= 650]
        if len(nearby) == 1 and (not timeline or nearby[0] != timeline[-1][1]):
            timeline.append((clock, nearby[0]))
    if len({pts for _, pts in timeline}) < 4 or timeline[-1][0] < target + 1000 or timeline[-1][1] < target + 1000:
        raise RuntimeError(f"Resuming the incomplete video did not advance the picture and clock: {timeline}")
    print(f"Resumed from {target} ms with {len(timeline)} successive matching source pictures. "
          f"The last matched frame had PTS {timeline[-1][1]} ms and clock {timeline[-1][0]} ms.")
    for (_, previous), (clock, pts) in zip(timeline, timeline[1:]):
        if pts < previous:
            print(f"During resume the displayed PTS moved backwards from {previous} to {pts} ms at clock {clock} ms.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the native player after a paused seek")
    parser.add_argument("--paused-frames", choices=("measure", "verify"),
                        help="compare captured frames with FFmpeg; verify also fails on differences")
    cases = parser.add_mutually_exclusive_group()
    cases.add_argument("--long-header", action="store_true",
                       help="verify all eleven seeks and normal playback in a complete HEVC movie with 16 KiB of EBML header padding")
    cases.add_argument("--partial", action="store_true",
                       help="verify paused seeks and resumed motion with only the opening pieces and a missing seek index")
    cases.add_argument("--partial-index", action="store_true",
                       help="also supply the piece containing the beginning of the seek index, keeping its end unavailable")
    parser.add_argument("--downloading", action="store_true",
                        help="leave the incomplete transfer active without peers instead of pausing it")
    args = parser.parse_args()
    if args.downloading and not (args.partial or args.partial_index):
        parser.error("--downloading requires --partial or --partial-index")
    app = args.application.resolve(strict=True)
    clip = matroska_frames.CLIP.read_bytes()
    partial = args.partial or args.partial_index
    targets = PARTIAL_SEEKS if partial else SEEK_TARGETS
    mode = args.paused_frames or ("verify" if partial or args.long_header else None)
    reference = matroska_frames.read_reference(clip) if mode else {}
    payload = long_ebml_header(clip, PIECE_SIZE) if args.long_header else clip
    duration = 5916
    expected_on_disk = payload
    if args.long_header:
        print(f"All {len(payload)} bytes are available; 16 KiB of EBML header padding precedes the unchanged HEVC Segment.")
    verified_pieces = 32
    if partial:
        payload, duration, cues = partial_movie(clip)
        missing = verified_pieces * PIECE_SIZE
        if not any(payload[missing:cues]):
            raise ValueError("The partial fixture must lack genuine media bytes before its trailing Cues")
        expected_on_disk = bytearray(len(payload))
        expected_on_disk[:missing] = payload[:missing]
        if args.partial_index:
            start = cues // PIECE_SIZE * PIECE_SIZE
            end = start + PIECE_SIZE
            if start < missing or not cues + 4 < end < len(payload):
                raise ValueError("The index must span an additional verified piece and a missing final piece")
            expected_on_disk[start:end] = payload[start:end]
            verified_pieces += 1
            print(f"The first {end - cues} bytes of Cues are present; the final {len(payload) - end} are unavailable.")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-silent-matroska-") as directory:
        work = Path(directory)
        digest = write_playlist(work, [("Barras.mkv", payload)], "Carta HEVC", piece=PIECE_SIZE)
        profile = work / "profile"
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        folder = profile / "downloads" / digest
        item = {"info_hash": digest, "output_folder": str(folder), "is_paused": partial and not args.downloading, "trackers": []}
        if partial:
            (folder / "Barras.mkv").write_bytes(expected_on_disk)
        (session / "session.json").write_text(json.dumps({"torrents": {"0": item}}), encoding="utf-8")
        (profile / "library-view.json").write_text(
            '{"theme":"dark","desktop_notifications":false,"close_to_tray":false}', encoding="utf-8")
        options = ["-Capture"] if args.capture else []
        if partial:
            options.append("-Partial")
        if mode:
            options.append("-MeasureFrames")
            if mode == "verify":
                options.append("-VerifyFrameTimestamp")
            target_frames = [(ms, matroska_frames.frame_at(reference, ms)) for ms in targets]
            (work / "seek-samples.json").write_text(json.dumps({
                "duration": duration, "verified_pieces": verified_pieces,
                "total_pieces": (len(payload) + PIECE_SIZE - 1) // PIECE_SIZE,
                "width": matroska_frames.WIDTH, "columns": list(matroska_frames.COLUMNS),
                "tolerance": matroska_frames.MAX_RGB_ERROR,
                "targets": [{"ms": ms, "pts": pts, "rgb": base64.b64encode(reference[pts]).decode("ascii")}
                            for ms, pts in target_frames],
            }), encoding="ascii")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                    helpers=("smoke_windows_transport.ps1",), timeout=150 if mode else 90)
        if (folder / "Barras.mkv").read_bytes() != expected_on_disk:
            raise RuntimeError("The local Matroska file was modified")
        if partial:
            saved = json.loads((session / "session.json").read_text())["torrents"]["0"]
            if saved["is_paused"] != item["is_paused"]:
                raise RuntimeError("Playback changed the transfer's pause state")
        if args.capture:
            args.capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "paused.png", args.capture)
        print((work / "result.txt").read_text(encoding="utf-8-sig").strip())
        if mode:
            report_frames(reference, work, targets, mode == "verify")
        if partial:
            report_resumed_frames(reference, work, targets[-1])
            state = "active" if args.downloading else "paused"
            print(f"The transfer stayed {state} and the file remained byte-identical with its seek index unavailable.")


if __name__ == "__main__":
    main()
