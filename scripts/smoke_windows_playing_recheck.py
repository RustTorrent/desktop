"""Verify local data while a detached Windows player is paused on a known scene."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--single-entry", action="store_true", help="use a multi-file manifest containing only the AVI")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-playing-recheck-") as directory:
        work = Path(directory)
        # The initial six seconds are red. Returning to frame zero or drawing
        # an empty surface after verification cannot pass the blue-scene check.
        blue = (40, 65, 210)
        red = (205, 45, 40)
        video = solid_video(blue, seconds=90, width=32, height=24, fps=2)
        frame = bytes(reversed(blue)) * (32 * 24)
        if video.count(frame) != 180:
            raise RuntimeError("Unexpected frame layout in the generated AVI")
        video = video.replace(frame, bytes(reversed(red)) * (32 * 24), 12)
        files = [("Escena.avi", video)]
        if not args.single_entry:
            files.append(("Notas.txt", b"Fixture notes\n"))
        digest = write_playlist(work, files, "Estudio del estuario")
        profile = work / "profile"
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        record = {"info_hash": digest, "output_folder": str(profile / "downloads" / digest),
                  "is_paused": False, "trackers": []}
        (session / "session.json").write_text(json.dumps({"torrents": {"0": record}}), encoding="utf-8")
        (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), timeout=150)
        report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
        print(f"Detached player paused on blue at {report['paused']} s, held at {report['restored']} s "
              f"after verifying the local AVI, and advanced to {report['playing']} s after Play.")


if __name__ == "__main__":
    main()
