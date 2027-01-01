"""Observe paused-to-live picture order in the packaged player using visible frame IDs."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from fixtures import frame_counter
from fixtures.partial_matroska import partial_movie
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist


# The last two seeks before each Resume include small forward changes, backward
# changes and different distances from keyframes. All lie in the verified prefix.
SEQUENCES = [(2090, 2300), (6300, 4650), (1450, 2300), (4000, 1110)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--complete", action="store_true", help="use the complete source with its original seek index")
    parser.add_argument("--trace", type=Path, help="keep the sampled millisecond and visible ID for each trial")
    args = parser.parse_args()
    exe = args.application.resolve(strict=True)
    clip = frame_counter.CLIP.read_bytes()
    if not args.complete:
        clip, _, cues = partial_movie(clip, repeats=1, duration=15916, padding_at_ms=9417)
    piece = 16384
    total = (len(clip) + piece - 1) // piece
    verified = total if args.complete else 32
    if not args.complete and not verified * piece < cues < len(clip):
        raise ValueError("The trailing Cues must be in the missing part of the fixture")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-frame-handoff-") as temp:
        work = Path(temp)
        digest = write_playlist(work, [("Contador.mkv", clip)], "Contador", piece=piece)
        profile = work / "profile"
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        folder = profile / "downloads" / digest
        partial = clip if args.complete else clip[:verified * piece] + bytes(len(clip) - verified * piece)
        movie = folder / "Contador.mkv"
        movie.write_bytes(partial)
        item = {"info_hash": digest, "output_folder": str(folder), "is_paused": True, "trackers": []}
        (session / "session.json").write_text(json.dumps({"torrents": {"0": item}}), encoding="utf-8")
        (profile / "library-view.json").write_text(
            '{"theme":"dark","desktop_notifications":false,"close_to_tray":false}', encoding="utf-8")
        sequences = []
        for pair in SEQUENCES:
            sequence = []
            for ms in pair:
                number = frame_counter.frame_at(ms)
                sequence.append({"ms": ms, "id": number, "pts": frame_counter.pts(number)})
            sequences.append(sequence)
        setup = {"sequences": sequences, "piece_label": f"{verified} de {total} piezas verificadas"}
        (work / "counter.json").write_text(json.dumps(setup), encoding="ascii")
        trace = work / "frames.tsv"
        try:
            run_desktop(exe, work, Path(__file__).with_suffix(".ps1"), timeout=210)
        finally:
            if args.trace and trace.is_file():
                args.trace.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(trace, args.trace)
        if movie.read_bytes() != partial or not json.loads((session / "session.json").read_text())["torrents"]["0"]["is_paused"]:
            raise RuntimeError("Playback changed the incomplete file or unpaused its transfer")
        rows = [tuple(map(int, row.split())) for row in trace.read_text(encoding="ascii").splitlines()]
        errors = []
        for trial, (_, target) in enumerate(SEQUENCES):
            samples = [(elapsed, number) for i, elapsed, number in rows if i == trial]
            expected = frame_counter.frame_at(target)
            if not samples or samples[0] != (-1, expected):
                raise RuntimeError(f"Trial {trial} did not start with a verified paused frame {expected}")
            changed = [(t, n) for i, (t, n) in enumerate(samples) if i == 0 or samples[i - 1][1] != n]
            print(f"Resume at {target} ms ({len(samples)} screenshots): " +
                  ", ".join(f"{number}@{ms}ms" for ms, number in changed))
            for (before_ms, before), (after_ms, after) in zip(changed, changed[1:]):
                if after < before or after % 5 == 1 or after >= frame_counter.COUNT:
                    errors.append(f"trial {trial}: {before}@{before_ms} -> {after}@{after_ms}")
            if len(changed) < 4 or changed[-1][1] < expected + 8:
                errors.append(f"trial {trial}: playback never advanced eight source IDs")
        if errors:
            raise RuntimeError("Presentation order failed: " + "; ".join(errors))


if __name__ == "__main__":
    main()
