"""Verify which file a library playback command starts on a private Windows desktop."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


def prepare(work, language, theme, case):
    if case.startswith("layout"):
        title = "Estudio de cine"
        prefix = "Colección de documentales/Archivo cinematográfico"
        suffix = "Edición restaurada/Material de archivo/Grabaciones originales/Episodio.avi"
        episodes = [f"{prefix}/Temporada {number}/{suffix}" for number in (1, 2)]
        files = [(episodes[0], solid_video((210, 145, 25))), (episodes[1], solid_video((45, 60, 205)))]
        extra = solid_video((35, 185, 55))
        files.extend((f"Plano {number:02d}.avi", extra) for number in range(1, 9))
        (work / "episodes.json").write_text(json.dumps(episodes), encoding="utf-8")
    elif case == "collection":
        title = "Estudio de cine"
        files = [
            ("Película.avi", solid_video((35, 185, 55))),
            ("Extras/Tráiler.avi", solid_video((215, 40, 35))),
            ("Temporada 2/Episodio.avi", solid_video((45, 60, 205))),
            ("Temporada 1/Episodio.avi", solid_video((210, 145, 25))),
            ("Notas.txt", b"Local media choice fixture"),
        ]
    else:
        title = "Sesión de tarde"
        files = [
            ("Corto.avi", solid_video((205, 45, 155))),
            ("Notas.txt", b"One playable file"),
        ]
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    digest = write_playlist(work, files, title)
    shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
    torrents = {"0": {"info_hash": digest, "output_folder": str(profile / "downloads" / digest),
                      "is_paused": False, "trackers": []}}
    (session / "session.json").write_text(json.dumps({"torrents": torrents}), encoding="utf-8")
    (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
    (profile / "library-view.json").write_text(json.dumps({"close_to_tray": False, "theme": theme}), encoding="utf-8")
    labels = {"completed": "Completadas", "play": "Reproducir {0}",
              "back": "Volver a transferencias (Esc)", "search": "Buscar por nombre o carpeta"}
    if case.startswith("layout"):
        labels.update(detach="Separar diálogo en una ventana", title="Elegir qué reproducir",
                      close="Cerrar", none="Ningún archivo coincide.")
    if language != "es":
        locales = Path(__file__).resolve().parents[1] / "src-tauri/locales"
        catalogue = dict(line.split("\t", 1) for source in locales.glob(f"*.{language}.tsv")
                         for line in source.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        labels = {key: catalogue[value] for key, value in labels.items()}
    (work / "labels.json").write_text(json.dumps(labels), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    parser.add_argument("--capture-directory", type=Path)
    parser.add_argument("--layout", action="store_true",
                        help="Check the attached, compact and minimum picker sizes on a private desktop")
    args = parser.parse_args()
    for case in (("layout", "layout-close") if args.layout else ("collection", "single")):
        with tempfile.TemporaryDirectory(prefix=f"rusttorrent-media-{case}-") as directory:
            work = Path(directory)
            prepare(work, args.language, args.theme, case)
            options = ["-Case", case]
            if args.capture_directory:
                options.append("-Capture")
            try:
                helpers = ["smoke_windows_transfer_rows.ps1"]
                if args.layout:
                    helpers.append("smoke_windows_media_choice_layout.ps1")
                run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                            options, timeout=220 if args.layout else 120, helpers=helpers)
            finally:
                if args.capture_directory:
                    args.capture_directory.mkdir(parents=True, exist_ok=True)
                    for artifact in [*work.glob("*.png"), *work.glob("geometry.json")]:
                        shutil.copyfile(artifact, args.capture_directory / f"{args.language}-{args.theme}-{artifact.name}")
    if args.layout:
        print("Verified picker bounds, deep folder labels and keyboard playback.")
    else:
        print("Decoded the chosen episode from season two and played a single-video transfer directly.")
