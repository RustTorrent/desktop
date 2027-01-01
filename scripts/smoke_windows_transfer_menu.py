"""Open native transfer menus in a private, tracker-free Windows library."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_transfer_selection import check_files, check_session


ATLAS = {
    "es": ("Atlas del litoral", "Bahía de los faros", "Cuaderno de mareas", "Delta de la sal", "Estuario norte"),
    "en": ("Atlas of the coast", "Beacon Bay", "Coastal tides", "Delta salt marshes", "Estuary survey"),
    "fr": ("Atlas du littoral", "Baie des phares", "Carnet des marées", "Delta du sel", "Estuaire du nord"),
}
LAYERS = {
    "es": ("Batimetría", "Corrientes", "Estaciones", "Relieve"),
    "en": ("Bathymetry", "Currents", "Monitoring stations", "Terrain"),
    "fr": ("Bathymétrie", "Courants", "Stations de mesure", "Relief"),
}
ALIASES = {"es": "Brújula costera", "en": "Breakwater survey", "fr": "Balises côtières"}
SHARED_NAME = {"es": "Estudio del litoral", "en": "Coastal survey", "fr": "Étude du littoral"}
MENU = {
    "resume": "Reanudar", "play": "Reproducir", "scenes": "Escenas guardadas…",
    "category": "Categoría", "verify": "Verificar datos locales",
    "details": "Ver detalles", "advanced": "Opciones avanzadas",
    "files": "Archivos", "peers": "Pares", "trackers": "Trackers", "pieces": "Piezas",
    "choose": "Elegir archivos…", "open": "Abrir carpeta de descarga", "move": "Mover descarga…",
    "recover": "Recuperar desde otra carpeta…",
    "add": "Añadir trackers…", "edit": "Editar trackers…", "path": "Copiar ubicación",
    "name": "Copiar nombre", "hash": "Copiar info hash", "names": "Copiar nombres", "hashes": "Copiar hashes",
    "link": "Copiar enlace magnet", "links": "Copiar enlaces magnet",
    "share": "Compartir transferencia…", "shareTitle": "Compartir transferencia", "close": "Cerrar",
    "saveTorrent": "Guardar .torrent…", "privateHint": "Añade un tracker para compartir este torrent privado.",
    "noLinks": "No se copió ningún enlace. Para un torrent privado, usa «Compartir transferencia…» por separado.",
    "remove": "Quitar transferencia…", "removeMany": "Quitar transferencias…",
    "removeTitle": "Quitar transferencia", "removeManyTitle": "Quitar transferencias",
    "selected": "{0} transferencias seleccionadas", "limits": "Límites de velocidad…",
    "limitTitle": "Límites de velocidad", "editTitle": "Editar trackers", "chooseTitle": "Elegir archivos",
    "addresses": "Direcciones de trackers", "apply": "Aplicar a la lista", "back": "Volver a la lista",
    "detach": "Separar diálogo en una ventana", "cancel": "Cancelar",
    "rename": "Cambiar nombre en la biblioteca…", "renameTitle": "Cambiar nombre en la biblioteca",
    "libraryName": "Nombre en la biblioteca", "original": "Usar nombre original", "save": "Guardar",
    "search": "Buscar transferencia", "clear": "Borrar búsqueda",
}


def prepare(work, language, theme, *, alias_actions=False):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    rows, files, states, aliases = {}, {}, {}, {}
    # Complete a different number of local pieces in each atlas. Every file
    # starts on a piece boundary. No URL, peer or external payload is needed.
    size = 16 * 1024
    entries = []
    for index, name in enumerate(ATLAS[language]):
        counts = (9 + index, 3, 2, 6 + index)
        complete = (14, 9, 24, 19, 4)[index]
        data = []
        lengths = []
        for stem, suffix, count in zip(LAYERS[language], ("csv", "geojson", "csv", "xyz"), counts, strict=True):
            leaf = f"{stem} {index + 1:02d}.{suffix}"
            lengths.append({b"path": [leaf.encode()], b"length": count * size})
            blocks = [bytes([index * 32 + len(data) + j + 1]) * size for j in range(count)]
            data.extend(blocks)
        # Two different payloads share a metainfo title. Only their local
        # names distinguish them in a review opened from the library.
        original = SHARED_NAME[language] if alias_actions and index < 2 else name
        info = {
            b"name": original.encode(), b"private": 1, b"files": lengths, b"piece length": size,
            b"pieces": b"".join(hashlib.sha1(piece).digest() for piece in data),
        }
        digest = hashlib.sha1(bencode(info)).hexdigest()
        if original != name:
            aliases[digest] = name
        (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
        folder = profile / "downloads" / digest
        folder.mkdir(parents=True)
        start = 0
        for item, count in zip(lengths, counts, strict=True):
            path = folder / item[b"path"][0].decode()
            # Keep missing pieces at zero so the file lengths are stable
            # across loading, closing the editors and exiting the library.
            payload = b"".join(data[i] if i < complete else bytes(size) for i in range(start, start + count))
            files[path] = payload
            path.write_bytes(payload)
            start += count
        states[digest] = index not in (2, 3)
        rows[str(index)] = {
            "info_hash": digest, "output_folder": str(folder), "is_paused": states[digest], "trackers": [],
        }
        entries.append({"name": name, "original": original, "hash": digest, "folder": str(folder),
                        "file": lengths[0][b"path"][0].decode(),
                        "files": [item[b"path"][0].decode() for item in lengths]})
    if aliases:
        (profile / "categories.json").write_text(json.dumps({"aliases": aliases}), encoding="utf-8")
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    (profile / "library-view.json").write_text(json.dumps({
        "theme": theme, "desktop_notifications": False, "close_to_tray": False,
    }), encoding="utf-8")
    labels = MENU
    if language != "es":
        source = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
        catalog = dict(line.split("\t", 1) for line in source.read_text(encoding="utf-8-sig").splitlines()
                       if "\t" in line)
        labels = {key: catalog[text] for key, text in MENU.items()}
    fixture = {"rows": entries, "labels": labels, "alias": ALIASES[language]}
    (work / "menu.json").write_text(json.dumps(fixture), encoding="utf-8")
    return states, files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=ATLAS, default="es")
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    parser.add_argument("--capture-directory", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--rename", action="store_true",
                      help="Rename a transfer, restart, search both names and restore the original with F2.")
    mode.add_argument("--alias-actions", action="store_true",
                      help="Review two transfers with identical original names and cancel every action.")
    mode.add_argument("--magnet-actions", action="store_true",
                      help="Check sharing and blocked magnet copies using only private, tracker-free transfers.")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-menu-") as temp:
        work = Path(temp)
        use_aliases = args.alias_actions or args.magnet_actions
        states, files = prepare(work, args.language, args.theme, alias_actions=use_aliases)
        options = ["-Capture"] if args.capture_directory else []
        if args.rename or use_aliases:
            if args.rename:
                options.append("-Rename")
            else:
                options.append("-MagnetActions" if args.magnet_actions else "-AliasActions")
            for path in (work / "profile/session").glob("*.torrent"):
                files[path] = path.read_bytes()
        try:
            # The full two-size route captures 30 windows and restarts the
            # editor. Keep the per-action UI timeouts in the PowerShell test.
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                        helpers=("smoke_windows_transfer_rows.ps1", "smoke_windows_transfer_queue_order.ps1"),
                        timeout=240 if use_aliases else 160 if args.rename else 300)
            check_session(work, states)
            check_files(files, set())
            if use_aliases:
                catalog = json.loads((work / "profile/categories.json").read_bytes())
                expected = dict(zip(list(states)[:2], ATLAS[args.language][:2], strict=True))
                if catalog.get("aliases") != expected:
                    raise RuntimeError("Cancelling an action changed the local transfer names")
            saved = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
            if any(row.get("trackers") for row in saved.values()):
                raise RuntimeError("A cancelled editor changed the tracker list")
        finally:
            if args.capture_directory:
                folder = args.capture_directory / f"{args.language}-{args.theme}"
                folder.mkdir(parents=True, exist_ok=True)
                for path in work.glob("*.png"):
                    shutil.copyfile(path, folder / path.name)
    scope = ("library rename, search, persistence and F2" if args.rename else
             "download folder targets, direct file selection, submenus and group scope by pointer and Shift+F10")
    if args.alias_actions:
        scope = "local names in attached and detached editors and removal reviews"
    if args.magnet_actions:
        scope = "private magnet refusal for single and grouped transfers and both share window modes"
    print(f"Verified {scope} at 1120 and 680 px ({args.language}, {args.theme}).")


if __name__ == "__main__":
    main()
