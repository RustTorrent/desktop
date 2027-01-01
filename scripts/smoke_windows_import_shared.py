"""Import a peerless private torrent that fits by itself but competes with a running one."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_shared_space import available_bytes
from smoke_windows_transfer_selection import NAMES


LABELS = {
    "shared": "Otras descargas necesitan {0}. Faltan {1} para completar todas.",
    "help": "{0} libres. Elige menos archivos o cambia de unidad.",
    "fits": "{0} libres en el destino · {1} pendientes en otras descargas",
    "free": "{0} libres en el destino",
    "pauseAdd": "Añadir en pausa",
    "wait": "Añadir y esperar espacio",
    "add": "Añadir",
    "play": "Añadir y reproducir",
    "cancel": "Cancelar",
    "detach": "Separar diálogo en una ventana",
    "caption": "Añadir torrent",
    "select": "Seleccionar {0}",
    "sort": "Ordenar por {0}",
    "filename": "Nombre",
    "all": "Todos los archivos",
    "folder": "Cambiar carpeta de destino",
    "count": "{0} de {1} archivos seleccionados",
    "pause": "Pausar",
    "resume": "Reanudar",
    "paused": "En pausa",
    "running": "Esperando pares",
    "waiting": "Esperando espacio",
    "held": "En pausa por espacio",
    "cancelWait": "Cancelar espera",
}


def labels(language, length):
    catalog = {}
    if language != "es":
        folder = Path(__file__).resolve().parents[1] / "src-tauri/locales"
        catalog = dict(line.split("\t", 1) for path in folder.glob(f"*.{language}.tsv")
                       for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    text = {key: catalog.get(value, value) for key, value in LABELS.items()}
    power, unit = next((i, unit) for i, unit in enumerate(("MiB", "GiB", "TiB"), 2)
                       if length < 1024 ** (i + 1))
    number = f"{length / 1024**power:.1f}"
    if language != "en":
        number = number.replace(".", ",")
    active = f"{number} {catalog.get(unit, unit)}"
    text["shared"] = text["shared"].format(active, "*")
    text["fits"] = text["fits"].format("*", active)
    for key in ("free", "help"):
        text[key] = text[key].format("*")
    return text


def prepare(work, args):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    for name, value in {
        "language": args.language,
        "native-updates": {"check": False, "install": False},
        "library-view": {"theme": args.theme, "desktop_notifications": False,
                         "close_to_tray": False, "use_last_folder": args.late},
    }.items():
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")
    free = available_bytes(profile)
    piece = 8 * 1024**2
    length = min(free * 2 // 3, 2 * 1024**4 - piece)
    if not 64 * 1024**2 <= free < 2 * length:
        raise RuntimeError("Use a test volume with between 64 MiB and 4 TiB free")

    hashes = []
    # Exact piece boundary so selecting only the video always costs one piece.
    for index, name in enumerate(NAMES[:2]):
        info = {
            b"name": name.encode(), b"private": 1, b"piece length": piece,
            b"pieces": bytes(20 * ((length + piece - 1) // piece)),
            b"files": [
                {b"length": piece, b"path": [b"sample.mkv" if index else b"sample.bin"]},
                {b"length": length - piece, b"path": [b"payload.bin"]},
            ],
        }
        digest = hashlib.sha1(bencode(info)).hexdigest()
        hashes.append(digest)
        target = work / "import.torrent" if index else session / f"{digest}.torrent"
        target.write_bytes(bencode({b"info": info}))
    folder = profile / "downloads" / hashes[0]
    folder.mkdir(parents=True)
    # Initialize paused to avoid even logical sparse lengths. Start A with the
    # native Resume button before handing B to the running Windows manager.
    first = {"info_hash": hashes[0], "output_folder": str(folder), "is_paused": True, "trackers": []}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": first}}), encoding="utf-8")
    case = {"names": NAMES[:2], "labels": labels(args.language, length),
            "paused": args.paused, "late": args.late}
    if args.late:
        # A spare queue slot allows immediate admission. The queue also ensures
        # newly added rows start paused before scheduling, avoiding preallocation
        # even if a broken client accidentally admits the second transfer.
        queue = {"limit": 2, "order": [], "active": []}
        (session / "download-queue.json").write_text(json.dumps(queue), encoding="utf-8")
        destination = profile / "downloads/review"
        destination.mkdir()
        case["destination"] = str(destination)
        (profile / "recent-folders.json").write_text(json.dumps([str(destination)]), encoding="utf-8")
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
    if not length + piece <= available_bytes(profile) < length * 2:
        raise RuntimeError("The available capacity changed while preparing the metadata")
    return hashes


def check_saved(work, hashes, args):
    profile = work / "profile"
    saved = json.loads((profile / "session/session.json").read_bytes())["torrents"]
    by_hash = {row["info_hash"]: row for row in saved.values()}
    if args.late:
        assert set(by_hash) == {hashes[0]} and not by_hash[hashes[0]]["is_paused"]
        queue = json.loads((profile / "session/download-queue.json").read_bytes())
        assert queue["order"] == hashes[:1] and queue["active"] == hashes[:1]
        assert not any((profile / "downloads/review").iterdir())
        return
    assert len(saved) == 2 and set(by_hash) == set(hashes)
    for index, digest in enumerate(hashes):
        row = by_hash[digest]
        assert not row.get("trackers")
        assert Path(row["output_folder"]).samefile(profile / "downloads" / digest)
        assert row["is_paused"] == (index == 0 or args.paused)
        assert bool(row.get("paused_for_space")) == (index == 1 and args.paused)
        assert row.get("only_files") in (None, [0, 1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--paused", action="store_true", help="Add paused and verify it stays held after restart")
    mode.add_argument("--late", action="store_true", help="Start the first transfer after the second review opens")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-import-shared-") as temp:
        work = Path(temp)
        hashes = prepare(work, args)

        def check_empty():
            profile = work / "profile"
            for path in (profile / "downloads").rglob("*"):
                if path.is_file() and path.stat().st_size:
                    raise RuntimeError(f"Unexpected content in {path.name} ({path.stat().st_size} bytes)")
            if args.late:
                for record in ("session.json", "download-queue.json"):
                    if hashes[1].encode() in (profile / "session" / record).read_bytes():
                        raise RuntimeError("The stale draft registered the second transfer")
                if any((profile / "downloads/review").iterdir()):
                    raise RuntimeError("The stale draft created a download folder")

        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), timeout=140, tick=check_empty)
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                mode = "late" if args.late else "paused" if args.paused else "wait"
                for source in work.glob("import-*.png"):
                    name = f"{args.language}-{args.theme}-{mode}-{source.name}"
                    shutil.copyfile(source, args.capture_directory / name)
            check_empty()
        check_saved(work, hashes, args)
    print(f"Verified shared-space import ({args.language}, {args.theme}, paused={args.paused}, late={args.late}).")


if __name__ == "__main__":
    main()
