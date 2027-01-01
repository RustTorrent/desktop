"""Measure the Windows file selection menu and exercise its scrollable command list."""

import argparse
from io import BytesIO
import json
from pathlib import Path
import shutil
import tempfile
import time
import wave

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


def labels(language):
    captions = {
        "anchor": "Seleccionar", "all": "Marcar todos", "none": "Desmarcar todos",
        "video": "Solo vídeos", "audio": "Solo audio", "paired": "Seleccionar solo este vídeo y {0} subtítulos",
        "initial": "Restaurar selección inicial", "low": "Baja", "normal": "Normal", "high": "Alta",
        "scope": "Seleccionar todos los archivos", "levels": "Prioridad de todos los archivos",
        "counter": "{0} de {1} archivos seleccionados", "checkbox": "Seleccionar {0}",
        "priority": "Prioridad alta", "search": "Buscar en los archivos",
        "pause": "Añadir en pausa", "add": "Añadir", "save": "Guardar", "cancel": "Cancelar", "files": "Archivos",
        "choose": "Elegir archivos…", "editor": "Elegir archivos", "detach": "Separar diálogo en una ventana",
    }
    if language != "es":
        table = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
        catalog = dict(line.split("\t", 1) for line in table.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        captions = {key: catalog[value] for key, value in captions.items()}
    captions["paired"] = captions["paired"].format(2)
    return captions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "fr"), default="es")
    parser.add_argument("--theme", choices=("light", "dark"), default="light")
    parser.add_argument("--capture-directory", type=Path)
    parser.add_argument("--baseline", action="store_true", help="measure the shorter command rows in 0.120.0")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    audio = BytesIO()
    with wave.open(audio, "wb") as wav:
        wav.setparams((1, 2, 8000, 0, "NONE", "not compressed"))
        wav.writeframes(bytes(160))
    files = [
        ("Sitio.url", b"[InternetShortcut]\nURL=https://example.invalid/\n"),
        ("Faro al norte.es.srt", b"1\n00:00:00,000 --> 00:00:01,000\nLuz\n"),
        ("Faro al norte.avi", solid_video((40, 100, 140), seconds=3)),
        ("Faro al norte.en.vtt", b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nLight\n"),
        ("Comentario.wav", audio.getvalue()),
    ]
    with tempfile.TemporaryDirectory(prefix="rusttorrent-picker-menu-") as directory:
        work = Path(directory)
        digest = write_playlist(work, files, "Faro al norte")
        profile = work / "profile"
        (profile / "language.json").write_text(json.dumps(args.language), encoding="utf-8")
        (profile / "library-view.json").write_text(json.dumps({
            "theme": args.theme, "close_to_tray": False, "desktop_notifications": False,
        }), encoding="utf-8")
        (work / "menu-case.json").write_text(json.dumps({
            "language": args.language, "theme": args.theme, "labels": labels(args.language),
            "paths": [path for path, _ in files],
        }), encoding="utf-8")
        try:
            for phase in ("Import", "Edit"):
                options = ["-Phase", phase]
                if args.capture_directory:
                    options.append("-Capture")
                if args.baseline:
                    options.append("-Baseline")
                started = time.monotonic()
                try:
                    run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                                timeout=300, helpers=("smoke_windows_transfer_rows.ps1",))
                except TimeoutError as error:
                    log = work / f"menu-progress-{phase}.txt"
                    steps = log.read_text(encoding="utf-8-sig").splitlines() if log.is_file() else []
                    last_step = steps[-1] if steps else "opening the desktop"
                    raise TimeoutError(f"{phase} exceeded 300 seconds. Last step: {last_step}") from error
                duration = time.monotonic() - started
                item, = json.loads((profile / "session/session.json").read_bytes())["torrents"].values()
                if item["info_hash"] != digest or sorted(item["only_files"]) != [1, 2, 3] or not item["is_paused"]:
                    raise AssertionError(f"{phase} saved the wrong paused transfer or file selection")
                if phase == "Edit" and not args.baseline:
                    if item.get("file_priorities") != {str(i): "high" for i in range(len(files))}:
                        raise AssertionError("The priority chosen from the compact menu did not survive closing")
                print(f"{phase}: verified the selection menu ({args.language}, {args.theme}) in {duration:.1f}s.", flush=True)
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                for path in work.glob("menu-*"):
                    if path.name != "menu-case.json":
                        shutil.copyfile(path, args.capture_directory / path.name)


if __name__ == "__main__":
    main()
