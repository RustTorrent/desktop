"""Open a search result in its torrent folder, edit a sibling, then return to the filtered list."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_file_editor import prepare, verify


NORTH = "Atlas/Norte/Tomas"
SOUTH = "Atlas/Sur/Tomas"
FILES = (
    f"{NORTH}/Piloto.mkv", f"{NORTH}/Piloto.srt", "Ficha.txt", f"{SOUTH}/Piloto.srt",
    *(f"{NORTH}/Ensayo {i:03}.txt" for i in range(200)),
    f"{SOUTH}/Piloto.mkv",
)
LABELS = {
    "search": "Buscar en los archivos", "select": "Seleccionar {0}",
    "showFolder": "Mostrar {0} en su carpeta", "back": "Volver a los resultados",
    "resultHeader": "Seleccionar resultados de búsqueda", "visibleHeader": "Seleccionar archivos visibles",
    "allHeader": "Seleccionar todos los archivos", "all": "Todos los archivos",
    "viewCount": "Selección en esta vista ({0} de {1})",
    "skippedOption": "Omitidos", "skipped": "Archivos omitidos",
    "normalPriority": "Prioridad normal", "highPriority": "Prioridad alta", "high": "Alta",
    "count": "{0} de {1} archivos seleccionados", "paused": "Añadir en pausa", "add": "Añadir",
    "import": "Añadir torrent", "destination": "Cambiar carpeta de destino", "free": "{0} libres en el destino",
    "files": "Archivos", "choose": "Elegir archivos…", "editor": "Elegir archivos", "save": "Guardar",
    "detach": "Separar diálogo en una ventana", "cancel": "Cancelar", "batch": "Seleccionar",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--capture-directory", type=Path, help="Keep native captures of the compact editor.")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    worker = Path(__file__).resolve().with_suffix(".ps1")
    labels = LABELS
    if args.language != "es":
        locales = worker.parents[1] / "src-tauri/locales"
        translated = dict(line.split("\t", 1) for path in locales.glob(f"*.{args.language}.tsv")
                          for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        labels = {key: translated[value] for key, value in LABELS.items()}
    with tempfile.TemporaryDirectory(prefix="rusttorrent-folder-result-") as directory:
        work = Path(directory)
        digest, folder, preserved = prepare(work, FILES, importing=True, language=args.language,
                                            theme="light" if args.language == "fr" else "dark")
        case = {"labels": labels, "north": FILES[0], "sibling": FILES[1], "south": FILES[-1],
                "otherSibling": FILES[3], "total": len(FILES)}
        (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
        for phase, omitted in (("Import", (0, 1, len(FILES) - 1)), ("Edit", (1, len(FILES) - 1))):
            options = ["-Phase", phase]
            if args.capture_directory and phase == "Edit":
                options.append("-Capture")
            try:
                run_desktop(app, work, worker, options, timeout=180, helpers=("smoke_windows_transfer_rows.ps1",))
            finally:
                if args.capture_directory:
                    args.capture_directory.mkdir(parents=True, exist_ok=True)
                    for path in work.glob("*.png"):
                        shutil.copyfile(path, args.capture_directory / f"{args.language}-{path.name}")
            selected = [index for index in range(len(FILES)) if index not in omitted]
            verify(work, digest, folder, preserved, {"1": "high"}, selected)
            print(f"{phase}: verified {len(selected)} included files and one high-priority subtitle on disk.", flush=True)
        print(f"Verified both folder actions, sibling edits, return focus and saved indices across restart "
              f"for {len(FILES)} files ({args.language}).")


if __name__ == "__main__":
    main()
