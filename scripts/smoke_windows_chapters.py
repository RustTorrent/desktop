"""Seek between embedded Matroska chapters in a real, paused Windows player."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist
from smoke_windows_track_languages import episode, picture


TITLE = "Cartas de navegación"
VIDEO = "Atlas de la costa.mkv"
NAMES = (
    "Prólogo", "El embarcadero", "Ensenada", "La baliza", "Estuario", "Bancos de arena",
    "El canal", "Corrientes", "Marea baja", "Puerto norte", "Muelles", "Rompeolas",
    "Costa abierta", "El fondeadero", "Bajo la niebla", "Piedra blanca", "Norte",
    "Acantilados", "La travesía", "El islote", "Cabo de Gata", "Bahía azul",
    "Viento de levante", "La última boya", "Marea alta", "Cartografía", "La vuelta", "Epílogo",
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--keyboard", action="store_true", help="also seek in one-second steps and jump between chapter boundaries")
    parser.add_argument("--capture", type=Path, help="save the native chapter list at the current chapter")
    parser.add_argument("--capture-timeline", type=Path, help="save the native timeline with chapter and personal scene marks")
    parser.add_argument("--capture-guide", type=Path, help="check the compact player guide and save its chapter shortcuts")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    chapters = [(index * 3000, name) for index, name in enumerate(NAMES)]
    red, blue = [picture(320, 180, rgb) for rgb in ((190, 28, 20), (19, 35, 194))]
    media = episode((), 2, seconds=84, chapters=chapters, frame_at=lambda second: blue if second >= 63 else red)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-chapters-") as directory:
        work = Path(directory)
        digest = write_playlist(work, [(VIDEO, media)], TITLE)
        profile = work / "profile"
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        folder = profile / "downloads" / digest
        row = {"info_hash": digest, "output_folder": str(folder), "is_paused": False, "trackers": []}
        (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
        bookmarks = {"0": [{"at_ms": 24_000, "name": "Dársena"}]}
        if args.keyboard:
            bookmarks["0"].append({"at_ms": 24_070, "name": "Canal de entrada"})
        scene_file = session / f"{digest}.scenes.json"
        scene_file.write_text(json.dumps(bookmarks), encoding="utf-8")
        (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
        (work / "fixture.json").write_text(json.dumps({"title": TITLE, "video": VIDEO}), encoding="utf-8")
        options = (["-Capture"] if args.capture else []) + (["-CaptureTimeline"] if args.capture_timeline else [])
        if args.keyboard:
            options.append("-Keyboard")
        if args.capture_guide:
            options.append("-CaptureGuide")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                        helpers=("smoke_windows_transport.ps1", "smoke_windows_transfer_rows.ps1"), timeout=160)
        finally:
            for name, dest in [("chapters.png", args.capture), ("timeline.png", args.capture_timeline),
                               ("guide.png", args.capture_guide)]:
                if dest and (work / name).is_file():
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(work / name, dest)
        if (folder / VIDEO).read_bytes() != media:
            raise AssertionError("Chapter navigation changed the local movie")
        if json.loads(scene_file.read_text(encoding="utf-8")) != bookmarks:
            raise AssertionError("Chapter navigation changed the user's saved scene")
    print("Verified current and adjacent rows in a 28-chapter movie, paused red and blue decoded "
          "frames after chapter and bookmark selection, and both native marks at one timestamp.")


if __name__ == "__main__":
    main()
