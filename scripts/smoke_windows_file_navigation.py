"""Exercise file navigation, rendered status and peer sorting in the native library."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


LABELS = {
    "sort": "Ordenar por {0}",
    "filename": "Nombre",
    "profile": "Perfil normal",
    "selection": "Selección de archivos",
    "single": "1 elemento seleccionado",
    "group": "{0} elementos seleccionados",
    "selected": "Fila seleccionada",
    "resume": "Reanudar",
    "waiting": "Esperando pares",
    "status": "Estado",
    "files": "Archivos",
    "add": "Añadir tracker…",
    "title": "Falta un tracker para encontrar pares",
    "help": "Coloca el tracker del distribuidor en el primer puesto de la lista.",
    "addresses": "Direcciones de trackers",
    "cancel": "Cancelar",
}

SORT_LABELS = {
    "paused": "En pausa",
    "seeders": "Seeders",
    "leechers": "Leechers",
    "view": "Vista",
    "sort_by": "Ordenar por",
    "upload": "Subida",
    "download": "Bajada",
    "size": "Tamaño",
    "remaining": "Restante",
    "ascending": "Orden ascendente",
    "descending": "Orden descendente",
}


def labels(language, sort=False):
    needed = {**LABELS, **SORT_LABELS} if sort else LABELS
    if language == "es":
        return needed
    source = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
    catalog = dict(line.split("\t", 1) for line in source.read_text(encoding="utf-8-sig").splitlines()
                   if "\t" in line)
    return {key: catalog[value] for key, value in needed.items()}


def prepare(work, theme, language, active, count, transfers, status, sort):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    # The original keyboard scenario uses complete local files. The active
    # fixture has no pieces, no trackers and no peers. Resume it from the UI.
    size = 16 * 1024
    files = {f"Mapa {i:02}.txt": bytes([i]) * size for i in range(1, count + 1)}
    info = {
        b"name": b"Mapas de prueba", b"private": 1, b"piece length": size,
        b"files": [{b"path": [name.encode()], b"length": size} for name in files],
        b"pieces": b"".join(hashlib.sha1(data).digest() for data in files.values()),
    }
    strings = labels(language, sort)
    rows = {}
    for index in range(transfers):
        if sort:
            # ID 0 has no live counters. IDs 1 and 2 have real zeroes, in
            # reverse alphabetical order so a stable ID tie-break is observable.
            info[b"name"] = (b"Delta", b"Mapas de prueba", b"Litoral")[index]
        elif index:
            # The full status fits in the Name column and uses the same font.
            # A reference is needed even at wide sizes, where a fixed-width
            # status column could otherwise truncate both samples identically.
            info[b"name"] = strings["waiting"].encode() if status else b"Reserva"
        digest = hashlib.sha1(bencode(info)).hexdigest()
        (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
        folder = profile / "downloads" / digest
        folder.mkdir(parents=True)
        if not (active or status or sort):
            for name, data in files.items():
                (folder / name).write_bytes(data)
        paused = not (sort and index == 2)  # Resume ID 1 in the UI after selecting it.
        rows[str(index)] = dict(info_hash=digest, output_folder=str(folder), is_paused=paused, trackers=[])
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    view = dict(theme=theme, desktop_notifications=False, close_to_tray=False)
    if sort:
        view.update(compact=True, peer_columns=True)
    (profile / "library-view.json").write_text(json.dumps(view), encoding="utf-8")
    (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    case = dict(active=active, status=status, sort=sort, count=count, transfers=transfers, labels=strings)
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    parser.add_argument("--language", choices=("es", "fr", "en"), default="es")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--active", action="store_true",
                      help="Test compact, trackerless transfers with 2 and 41 files in one- and two-transfer libraries")
    mode.add_argument("--status", action="store_true",
                      help="Compare the painted waiting status with the full text at 680 and 1120 pixels")
    mode.add_argument("--sort", action="store_true",
                      help="Sort real zeroes and unavailable peer counts in both directions across window sizes")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    app = args.app.resolve(strict=True)
    cases = [(680, 470, 41, 1), (1120, 720, 41, 1)]
    if args.active:
        cases = [(680, 470, count, transfers) for transfers in (1, 2) for count in (2, 41)]
    elif args.status:
        cases = [(680, 470, 2, 2)]
    elif args.sort:
        cases = [(1120, 720, 2, 3)]
    for width, height, count, transfers in cases:
        scenario = f"{width}x{height}"
        if args.active:
            scenario += f"-{args.language}-{args.theme}-{transfers}t-{count}f"
        elif args.status:
            scenario = f"status-{args.language}-{args.theme}"
        elif args.sort:
            scenario = f"sort-{args.language}-{args.theme}"
        with tempfile.TemporaryDirectory(prefix="rusttorrent-file-navigation-") as directory:
            work = Path(directory)
            prepare(work, args.theme, args.language, args.active, count, transfers, args.status, args.sort)
            options = [str(width), str(height)]
            helpers = ["smoke_windows_transfer_rows.ps1"]
            if args.sort:
                helpers.append("smoke_windows_transfer_view.ps1")
            if args.capture_directory:
                options.append("-Capture")
            try:
                run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, helpers=helpers)
            finally:
                if args.capture_directory:
                    destination = args.capture_directory / scenario
                    destination.mkdir(parents=True, exist_ok=True)
                    for shot in work.glob("files-*.png"):
                        shutil.copyfile(shot, destination / shot.name)
            check = "transfer status" if args.status else "file visibility and navigation"
            if args.sort:
                check = "peer sorting"
            print(f"Verified native {check} at {scenario}.", flush=True)


if __name__ == "__main__":
    main()
