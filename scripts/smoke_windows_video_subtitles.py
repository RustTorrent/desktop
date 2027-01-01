"""Save the video and subtitle preference and verify the resulting Windows import after restart."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


def labels(language):
    captions = {
        "settings": "Ajustes", "downloads": "Descargas", "section": "Sección de ajustes",
        "policy": "Archivos seleccionados al añadir", "allFiles": "Todos los archivos",
        "paired": "Vídeos y subtítulos",
        "help": ("Incluye los subtítulos que coinciden con un solo vídeo. "
                 "Si no hay vídeos, se seleccionan todos los archivos."),
        "save": "Guardar", "cancel": "Cancelar", "detach": "Separar diálogo en una ventana",
        "importTitle": "Añadir torrent", "search": "Buscar en los archivos",
        "checkbox": "Seleccionar {0}", "counter": "{0} de {1} archivos seleccionados",
        "menu": "Seleccionar", "all": "Marcar todos", "none": "Desmarcar todos",
        "restore": "Restaurar selección inicial",
        "pause": "Añadir en pausa", "add": "Añadir",
    }
    if language == "es":
        return captions
    path = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
    catalog = dict(line.split("\t", 1) for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    return {key: catalog[value] for key, value in captions.items()}


def verify(app, work, language, theme, capture):
    # Manifest order deliberately differs from display order. A subtitle for
    # the missing third episode must not join the two complete pairs.
    srt = b"1\n00:00:00,000 --> 00:00:01,000\nCosta\n"
    files = [
        ("Litoral S01E02.en.vtt", b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nCoast\n", True),
        ("Enlace.url", b"[InternetShortcut]\nURL=https://example.invalid/\n", False),
        ("Litoral S01E01.avi", solid_video((15, 84, 155), seconds=8), True),
        ("Litoral S01E03.es.srt", srt, False),
        ("Litoral S01E02.avi", solid_video((25, 126, 93), seconds=8), True),
        ("Ficha.txt", b"Litoral\n", False),
        ("Litoral S01E01.es.srt", srt, True),
    ]
    title = "Litoral"
    digest = write_playlist(work, [(path, data) for path, data, _ in files], title)
    wanted = [i for i, (_, _, include) in enumerate(files) if include]
    profile = work / "profile"
    prefs = profile / "library-view.json"
    prefs.write_text(json.dumps({"theme": theme, "close_to_tray": False, "desktop_notifications": False}), encoding="utf-8")
    (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
    (work / "case.json").write_text(json.dumps({
        "title": title, "labels": labels(language), "wanted": wanted,
        "paths": [path for path, _, _ in files],
    }), encoding="utf-8")
    for phase in ("Settings", "Import"):
        options = ["-Phase", phase]
        if capture:
            options.append("-Capture")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                    timeout=180, helpers=("smoke_windows_transfer_rows.ps1",))
        if json.loads(prefs.read_bytes()).get("initial_content") != "video_subtitles":
            raise AssertionError(f"{phase} did not preserve the video_subtitles setting")
    item, = json.loads((profile / "session/session.json").read_bytes())["torrents"].values()
    if item["info_hash"] != digest or sorted(item["only_files"]) != wanted or not item["is_paused"]:
        raise AssertionError("The paused import did not save exactly the two episodes and their subtitles")
    print(f"Verified the saved preference, initial selection, restore and paused import ({language}, {theme}).")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-subtitles-") as directory:
        work = Path(directory)
        try:
            verify(args.application.resolve(strict=True), work, args.language, args.theme, args.capture_directory)
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                for path in work.glob("video-subtitles-*.png"):
                    shutil.copyfile(path, args.capture_directory / f"{args.language}-{args.theme}-{path.name}")


if __name__ == "__main__":
    main()
