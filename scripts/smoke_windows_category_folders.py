"""Exercise category folders and one-off destinations in a private Windows session."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


def prepare(work):
    profile = work / "profile"
    coast = profile / "downloads" / "Litoral"
    expedition = work / "Expediciones"
    coast.mkdir(parents=True)
    expedition.mkdir()
    settings = {
        # The first start uses a category catalog from before destination folders existed.
        "categories": {"names": ["Archivo"], "assignments": {}},
        "recent-folders": [str(expedition)],
        "language": "es",
        "native-updates": {"check": False, "install": False},
        "library-view": {"theme": "light", "desktop_notifications": False, "close_to_tray": False,
                         "use_last_folder": False},
    }
    for name, data in settings.items():
        (profile / (name + ".json")).write_text(json.dumps(data), encoding="utf-8")
    samples = []
    for title, root in (("Cuaderno de mareas", coast), ("Registro de boyas", expedition),
                        ("Perfil de costa", None)):
        name = title + ".txt"
        data = (title + "\n").encode("utf-8") * 24
        info = {b"name": name.encode(), b"private": 1, b"length": len(data),
                b"piece length": 16384, b"pieces": hashlib.sha1(data).digest()}
        digest = hashlib.sha1(bencode(info)).hexdigest()
        (work / (title + ".torrent")).write_bytes(bencode({b"info": info}))
        if root is not None:
            # Only the intended destination has the complete bytes. Reaching the
            # Completed filter proves that the native engine opened that location.
            (root / digest).mkdir()
            (root / digest / name).write_bytes(data)
        samples.append((name, root, digest, data))
    return samples


def check_result(work, samples):
    profile = work / "profile"
    catalog = json.loads((profile / "categories.json").read_text(encoding="utf-8"))
    coast = profile / "downloads" / "Litoral"
    if (set(catalog["names"]) != {"Archivo", "Litoral"}
            or {k: Path(v) for k, v in catalog["folders"].items()} != {"Litoral": coast}):
        raise RuntimeError("The created category folder or existing folderless category changed after restart")
    if catalog["assignments"] != {digest: "Litoral" for _, root, digest, _ in samples if root}:
        raise RuntimeError("The native library assigned a duplicate, cancelled or missing torrent")
    history = json.loads((profile / "recent-folders.json").read_text(encoding="utf-8"))
    if list(map(Path, history)) != [work / "Expediciones", coast]:
        raise RuntimeError("Cancelling a draft or importing a duplicate changed the successful destinations")
    rows = json.loads((profile / "session/session.json").read_text(encoding="utf-8"))["torrents"].values()
    observed = {r["info_hash"]: Path(r["output_folder"]) for r in rows}
    if observed != {digest: root / digest for _, root, digest, _ in samples if root}:
        raise RuntimeError("Persisted output directories do not match the confirmed destinations")
    roots = (coast, work / "Expediciones", profile / "downloads")
    for name, expected, digest, data in samples:
        for root in roots:
            folder = root / digest
            if root == expected:
                if (folder / name).read_bytes() != data:
                    raise RuntimeError(f"The original bytes of {name} changed")
            elif folder.exists():
                raise RuntimeError(f"An unexpected transfer directory was created for {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the native category selector and its choices")
    parser.add_argument("--long-names", action="store_true", help="check two long categories in attached and detached import dialogs")
    parser.add_argument("--capture-directory", type=Path, help="keep the screenshots and measurements for --long-names")
    parser.add_argument("--language", choices=("es", "en", "fr"), help="interface language for --long-names")
    parser.add_argument("--theme", choices=("light", "dark"), help="interface theme for --long-names")
    args = parser.parse_args()
    if (args.capture_directory or args.language or args.theme) and not args.long_names:
        parser.error("--capture-directory, --language and --theme require --long-names")
    if args.long_names and args.capture:
        parser.error("use --capture-directory to save the long category captures")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-categories-") as directory:
        work = Path(directory)
        samples = prepare(work)
        if args.long_names:
            # A two-file import adds both the search row and a selector beside the count.
            info = {b"name": b"Cartas", b"files": [{b"path": [name], b"length": 1} for name in (b"Norte.txt", b"Sur.txt")],
                    b"piece length": 16384, b"pieces": hashlib.sha1(b"ns").digest(), b"private": 1}
            (work / "Cartas.torrent").write_bytes(bencode({b"info": info}))
            prefix = "Campañas de cartografía histórica del litoral y seguimiento de las estaciones de observación · "
            names = [prefix + suffix for suffix in ("Costa Norte", "Costa Sur")]
            catalog = {"names": names, "assignments": {}, "folders": {}}
            for name, folder in zip(names, ("Norte", "Sur")):
                destination = work / folder
                destination.mkdir()
                catalog["folders"][name] = str(destination)
            (work / "profile/categories.json").write_text(json.dumps(catalog), encoding="utf-8")
            (work / "names.json").write_text(json.dumps(names), encoding="utf-8")
            language = args.language or "es"
            labels = {"caption": "Categoría", "category": "Categoría de la descarga", "folder": "Cambiar carpeta de destino", "options": "Opciones de destino",
                      "detach": "Separar diálogo en una ventana", "title": "Añadir torrent", "none": "Sin categoría",
                      "cancel": "Cancelar", "free": "{0} libres en el destino", "select": "Seleccionar {0}",
                      "filter": "Todos los archivos"}
            if language != "es":
                translations = dict(line.split("\t", 1) for file in (Path(__file__).resolve().parents[1] / "src-tauri/locales").glob(f"*.{language}.tsv")
                                    for line in file.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
                labels = {key: translations[value] for key, value in labels.items()}
            (work / "labels.json").write_text(json.dumps(labels), encoding="utf-8")
            (work / "profile/language.json").write_text(json.dumps(language), encoding="utf-8")
            prefs = work / "profile/library-view.json"
            prefs.write_text(json.dumps({**json.loads(prefs.read_text(encoding="utf-8")), "theme": args.theme or "light"}), encoding="utf-8")
            try:
                run_desktop(app, work, Path(__file__).with_name("smoke_windows_category_layout.ps1"), timeout=160)
                check_long_names(work)
                run_desktop(app, work, Path(__file__).with_name("smoke_windows_category_layout.ps1"), ["-MultipleFiles"], timeout=90)
            finally:
                if args.capture_directory:
                    args.capture_directory.mkdir(parents=True, exist_ok=True)
                    for path in (*work.glob("*.png"), work / "measurements.json", work / "two-files.json", work / "error.txt"):
                        if path.is_file():
                            shutil.copyfile(path, args.capture_directory / path.name)
            print("Verified long categories, their destinations, the fixed footer and both rows of a two-file Windows import.")
            return
        last_phase = None

        def report_phase():
            nonlocal last_phase
            marker = work / "phase"
            if marker.exists():
                phase = marker.read_text(encoding="utf-8")
                if phase and phase != last_phase:
                    print(phase, flush=True)
                    last_phase = phase

        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), ["-Capture"] if args.capture else [],
                    tick=report_phase, timeout=180)
        check_result(work, samples)
        if args.capture:
            shutil.copyfile(work / "categories.png", args.capture)
    print("Verified category creation, the Windows folder picker, automatic and manual import destinations, "
          "duplicate and cancellation handling, and both completed files after restart.")


def check_long_names(work):
    frames = json.loads((work / "measurements.json").read_text(encoding="utf-8-sig"))
    for mode in ("attached", "detached-default", "detached"):
        before, after, menu = (frames[f"{mode}-{key}"] for key in ("before", "selected", "menu"))
        def width(bounds):
            return bounds[2] - bounds[0]
        selector = after["selector"]
        folder = after["folder"]
        if any(abs(a - b) > 2 for a, b in zip(selector, before["selector"])):
            raise RuntimeError(f"{mode}: selected category moved the field from {before['selector']} to {selector}")
        field_height = selector[3] - selector[1]
        if width(folder) < 3.5 * field_height or after["options"][2] > after["width"] - 4:
            raise RuntimeError(f"{mode}: selected category displaced the destination controls: {folder}, {after['options']}")
        if mode == "attached" and not selector[2] < folder[0]:
            raise RuntimeError(f"{mode}: category and destination overlap")
        if (before["width"], before["height"]) != (after["width"], after["height"]):
            raise RuntimeError(f"{mode}: choosing a category resized the window")
        for closed in (before, after):
            free, footer = closed["free"], closed["footer"]
            if free is None or free[3] > footer[1] - 10 or free[1] < closed["folder"][3]:
                raise RuntimeError(f"{mode}: the disk-space line is clipped above the import footer: {free}, {footer}")
        for row in menu["choices"]:
            if (row[0] < 0 or row[2] > menu["width"] or row[1] < 0 or row[3] > menu["height"]
                    or row[3] - row[1] <= field_height):
                raise RuntimeError(f"{mode}: expected a full, wrapped category name inside the popup: {row}")


if __name__ == "__main__":
    main()
