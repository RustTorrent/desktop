"""Check a duplicate review and its waiting documents in a compact native window."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_duplicate import prepare, check_session


def run(application, language, theme, captures):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-queue-", ignore_cleanup_errors=True) as directory:
        work = Path(directory)
        rows, _ = prepare(work, 1)
        profile = work / "profile"
        (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
        view = profile / "library-view.json"
        prefs = json.loads(view.read_text(encoding="utf-8"))
        prefs["theme"] = theme
        view.write_text(json.dumps(prefs), encoding="utf-8")
        for name in ("Coast", "Lake"):
            folder = work / name
            folder.mkdir()
            shutil.copyfile(work / "0.torrent", folder / "Map.torrent")
        translations = {"title": "La transferencia ya está en la biblioteca", "short": "Torrent duplicado", "show": "Ver transferencia",
                        "cancel": "Cancelar", "merge": "Añadir trackers", "count": "{0} en espera",
                        "waiting": "Pendientes de revisión", "skip": "Omitir {0}",
                        "selected": "Añadirás {0} de {1}",
                        "detach": "Separar diálogo en una ventana", "dock": "Acoplar diálogo a la biblioteca"}
        if language != "es":
            catalogue = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
            texts = dict(line.split("\t", 1) for line in catalogue.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
            translations = {key: texts[value] for key, value in translations.items()}
        (work / "labels.json").write_text(json.dumps({**translations, "dark": theme == "dark"}), encoding="utf-8")
        reported = 0
        def report_progress():
            nonlocal reported
            trace = work / "progress.txt"
            if trace.is_file():
                lines = trace.read_text(encoding="utf-8-sig").splitlines()
                for message in lines[reported:]:
                    print(f"{language}/{theme}: {message}", flush=True)
                reported = len(lines)
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), options=("-Capture",) if captures else (),
                        tick=report_progress, timeout=125)
        finally:
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                for source in (*work.glob("*.png"), work / "bounds.json", work / "paint.json", work / "minimum.json", work / "error.txt"):
                    if source.is_file():
                        shutil.copyfile(source, captures / f"{language}-{theme}-{source.name}")
        check_session(work, rows, rows["0"]["trackers"])
        assert not any((profile / "open-requests").iterdir()), "A skipped or closed review survived"
        print(f"Passed duplicate review, queue updates, same-name folders and 340 px client layout ({language}/{theme}).", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture-directory", type=Path)
    parser.add_argument("--language", choices=("es", "fr"), help="Run only this language and its assigned theme.")
    args = parser.parse_args()
    for language, theme in (("es", "dark"), ("fr", "light")):
        if args.language is None or language == args.language:
            run(args.application.resolve(strict=True), language, theme, args.capture_directory)
