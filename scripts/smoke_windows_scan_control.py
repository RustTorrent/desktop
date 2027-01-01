"""Pause and continue a real manual verification through the Windows library.

python scripts/smoke_windows_scan_control.py path/to/rusttorrent.exe [--player] [--capture paused.png]
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video


PIECE = 64 * 1024
SAMPLE_SIZE = 1024
SAMPLE_COUNT = 2048
SAMPLES_PER_PIECE = PIECE // SAMPLE_SIZE


def sample_path(index):
    return Path("Campaña", "Cuadernos", f"Serie {index // SAMPLES_PER_PIECE:03}", f"Muestra {index:04}.bin")


def video_scene():
    blue, red = (40, 65, 210), (205, 45, 40)
    video = solid_video(blue, seconds=90, width=32, height=24, fps=2)
    blue_frame = bytes(reversed(blue)) * (32 * 24)
    if video.count(blue_frame) != 180:
        raise RuntimeError("Unexpected AVI frame layout")
    return video.replace(blue_frame, bytes(reversed(red)) * (32 * 24), 12)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--player", action="store_true", help="continue the check in a detached player paused on a known frame")
    parser.add_argument("--capture", type=Path, help="save the suspended verification inspector as a PNG")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-scan-control-") as directory:
        work = Path(directory)
        profile = work / "profile"
        # A scan must open and validate thousands of real files, while the whole
        # manifest has only 2 MiB of sample data. No large allocation is needed.
        paths = [sample_path(index) for index in range(SAMPLE_COUNT)]
        files = [{b"path": [part.encode() for part in path.parts], b"length": SAMPLE_SIZE} for path in paths]
        hashes = hashlib.sha1(bytes(PIECE)).digest() * (SAMPLE_COUNT // SAMPLES_PER_PIECE)
        if args.player:
            video = video_scene()
            files.append({b"path": [b"Escena.avi"], b"length": len(video)})
            hashes += b"".join(hashlib.sha1(video[i:i + PIECE]).digest() for i in range(0, len(video), PIECE))
        count = len(hashes) // 20
        info = {b"name": b"Archivo de campo", b"private": 1, b"piece length": PIECE, b"files": files, b"pieces": hashes}
        digest = hashlib.sha1(bencode(info)).hexdigest()
        folder = profile / "downloads" / digest
        folder.mkdir(parents=True)
        sample = bytes(SAMPLE_SIZE)
        for i, path in enumerate(paths):
            filename = folder / path
            if i % SAMPLES_PER_PIECE == 0:
                filename.parent.mkdir(parents=True)
            filename.write_bytes(sample)
        first = folder / paths[0]
        changed = folder / paths[SAMPLES_PER_PIECE]
        if args.player:
            (folder / "Escena.avi").write_bytes(video)
        else:
            first.write_bytes(b"A" + sample[1:])
        session = profile / "session"
        session.mkdir()
        (session / (digest + ".torrent")).write_bytes(bencode({b"info": info}))
        row = {"info_hash": digest, "output_folder": str(folder), "is_paused": not args.player, "trackers": []}
        state = session / "session.json"
        state.write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
        (profile / "language.json").write_text('"es"', encoding="utf-8")
        (profile / "library-view.json").write_text(
            '{"theme":"light","desktop_notifications":false,"close_to_tray":false}', encoding="utf-8")
        (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")

        last_phase = None

        def tick():
            nonlocal last_phase
            receipt = work / "phase.txt"
            if receipt.exists():
                phase = receipt.read_text(encoding="utf-8")
                if phase and phase != last_phase:
                    last_phase = phase
                    print(phase, flush=True)
            if (work / "ready").exists() and not (work / "changed").exists():
                with changed.open("r+b") as stream:
                    stream.write(b"B")
                    stream.flush()
                    os.fsync(stream.fileno())
                (work / "changed").touch()

        options = ["-PieceCount", str(count)]
        if args.player:
            options.append("-PlayerMode")
        if args.capture:
            options.append("-Capture")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=tick, timeout=270)
        saved, = json.loads(state.read_text(encoding="utf-8"))["torrents"].values()
        if saved["is_paused"] != row["is_paused"] or saved["info_hash"] != digest or not Path(saved["output_folder"]).samefile(folder):
            raise RuntimeError("The original torrent, download state or destination changed")
        if changed.read_bytes() != b"B" + sample[1:] or first.read_bytes() != (sample if args.player else b"A" + sample[1:]):
            raise RuntimeError("Verification modified a sample file")
        if args.player and (folder / "Escena.avi").read_bytes() != video:
            raise RuntimeError("Verification modified the video")
        if args.capture:
            shutil.copyfile(work / "paused.png", args.capture)
        print((work / "result.txt").read_text(encoding="utf-8-sig").strip())
        print(f"The recheck found exactly one additional bad 64 KiB piece ({count - (1 if args.player else 2)}/{count} verified). "
              "The original transfer state and the on-disk samples were preserved.")


if __name__ == "__main__":
    main()
