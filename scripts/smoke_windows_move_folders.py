"""Browse nested on-disk folder sizes, then move the complete paused transfer on restart."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


def prepare(work, theme, file_location=False, keyboard=False, reference_row=False):
    region = "Registros de las estaciones de seguimiento de la campaña del litoral"
    tail = "/Edición de mapas para consulta en el archivo/Mapas" if file_location else ""
    north = f"Cartas/{region} Norte{tail}"
    south = f"Cartas/{region} Sur{tail}"
    files = {f"{north}/Costa.txt": 131072, f"{south}/Costa.txt": 65536,
             "Cartas/Leyenda.txt": 1024, "Sonido/Costa.flac": 98304, "Notas.txt": 512}
    if file_location:
        files.update({f"{north}/Canal norte.txt": 1024, f"{south}/Canal sur.txt": 2048})
    if keyboard:
        files["Mapas/Sector 01/Notas.txt"] = files.pop("Notas.txt")
        files.update({f"Mapas/Sector {number:02}/Curva.txt": number * 1024 for number in range(1, 33)})
    omitted = "Borradores/Apuntes.txt"
    if reference_row:
        files = {"Apendice.txt": 128 * 1024, "Resumen.txt": 384 * 1024,
                 "Mapas/Costa.txt": 0, "Mapas/Estuario.txt": 0}
        omitted = "Mapas/Reserva.txt"
    sizes = {**files, omitted: 16384}
    if reference_row:
        sizes = {name: 384 * 1024 for name in sizes}
    data = {name: bytes([index + 1]) * size for index, (name, size) in enumerate(sizes.items())}
    contents = b"".join(data.values())
    info = {b"name": b"Atlas de costa", b"private": 1, b"piece length": 16384,
            b"pieces": b"".join(hashlib.sha1(contents[i:i+16384]).digest() for i in range(0, len(contents), 16384)),
            b"files": [{b"path": [part.encode() for part in name.split("/")], b"length": size}
                       for name, size in sizes.items()]}
    digest = hashlib.sha1(bencode(info)).hexdigest()
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    (session / (digest + ".torrent")).write_bytes(bencode({b"info": info}))
    source = profile / "downloads" / digest
    target = source.parent / "Archivo"
    target.mkdir(parents=True)
    for name in files:
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data[name][:files[name]])
    empty = source / omitted
    empty.parent.mkdir(exist_ok=True)
    empty.touch()
    transfer = {"info_hash": digest, "output_folder": str(source), "is_paused": True,
                "only_files": list(range(len(files))), "trackers": [], "use_saved_trackers": True}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": transfer}}), encoding="utf-8")
    for name, value in (("language", "es"), ("native-updates", {"check": False, "install": False}),
                        ("library-view", {"theme": theme, "close_to_tray": False, "desktop_notifications": False})):
        (profile / (name + ".json")).write_text(json.dumps(value), encoding="utf-8")
    (work / "review.json").write_text(json.dumps({"old": str(source), "root": str(target), "hash": digest,
                                                  "north": region + " Norte", "south": region + " Sur",
                                                  "north_path": str(Path(north)), "south_path": str(Path(south))}), encoding="utf-8")
    physical_kib = f"{sum(files.values()) / 1024:.1f}".replace(".", ",")
    total = f"{len(sizes)} archivos en disco · {physical_kib} KiB"
    (work / "physical.txt").write_text(total, encoding="utf-8")
    return source, target / digest, {**{name: data[name][:files[name]] for name in files}, omitted: b""}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture-directory", type=Path)
    parser.add_argument("--theme", choices=("light", "dark"), default="light")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--file-location", action="store_true", help="open same-named files in their own folders and return to the original view")
    mode.add_argument("--keyboard", action="store_true", help="navigate a long filtered inventory by keyboard and cancel the move")
    mode.add_argument("--zoom", action="store_true", help="measure the painted inventory row at several application zoom levels")
    mode.add_argument("--reference-row", action="store_true", help="measure the five-file, 512 KiB inventory before cancelling the move")
    args = parser.parse_args()
    worker = Path(__file__).with_name("smoke_windows_storage.ps1")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-move-folders-") as temp:
        work = Path(temp)
        source, destination, expected = prepare(work, args.theme, args.file_location, args.keyboard, args.reference_row)
        if args.keyboard:
            scenario = "-KeyboardInventory"
            helpers = ("smoke_windows_move_keyboard.ps1", "smoke_windows_transfer_rows.ps1")
        elif args.file_location:
            scenario = "-FileLocation"
            helpers = ("smoke_windows_move_folders.ps1", "smoke_windows_move_file_location.ps1",
                       "smoke_windows_transfer_rows.ps1")
        else:
            scenario = "-BrowseFolders"
            helpers = ("smoke_windows_move_folders.ps1",)
            if args.zoom:
                helpers += ("smoke_windows_move_zoom.ps1", "smoke_windows_transfer_rows.ps1")
                (work / "measure-zoom").touch()
            if args.reference_row:
                (work / "measure-reference-row").touch()
        options = [scenario, *(["-Capture"] if args.capture_directory else [])]
        try:
            # Zoom adds ten native resize-and-repaint cycles before the folder checks.
            run_desktop(args.application.resolve(strict=True), work, worker, options,
                        helpers=helpers, timeout=300 if args.zoom else 180)
        except TimeoutError as error:
            phase = work / "phase.txt"
            stage = phase.read_text(encoding="utf-8") if phase.exists() else "opening the library"
            raise TimeoutError(f"The Windows folder test timed out while {stage}") from error
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                for path in work.glob("inventory-*.png"):
                    shutil.copyfile(path, args.capture_directory / path.name)
                for metrics in work.glob("inventory-*.jsonl"):
                    shutil.copyfile(metrics, args.capture_directory / metrics.name)
                issues = work / "inventory-layout-problems.txt"
                if issues.is_file():
                    shutil.copyfile(issues, args.capture_directory / issues.name)
        saved_folder, unused_folder = (source, destination) if args.keyboard or args.reference_row else (destination, source)
        actual = {path.relative_to(saved_folder).as_posix(): path.read_bytes()
                  for path in saved_folder.rglob("*") if path.is_file()}
        if unused_folder.exists() or actual != expected:
            raise RuntimeError("The files on disk did not match the expected folder and contents")
        if args.file_location or args.keyboard or args.reference_row:
            library = json.loads((work / "profile" / "session" / "session.json").read_text(encoding="utf-8"))
            transfer, = library["torrents"].values()
            if (Path(transfer["output_folder"]).resolve() != saved_folder.resolve()
                    or not transfer["is_paused"] or sorted(transfer["only_files"]) != list(range(len(expected) - 1))):
                raise RuntimeError("Opening a file location changed the saved destination, pause state or selected file set")
            issues = work / "inventory-layout-problems.txt"
            if issues.is_file():
                raise RuntimeError(issues.read_text(encoding="utf-8-sig").strip())
    if args.reference_row:
        print("Verified the five-file, 512 KiB inventory in both windows and kept the paused transfer in its original folder.")
    elif args.keyboard:
        print("Verified keyboard navigation among 32 results, return to the focused file and all 38 files in place after cancellation.")
    elif args.file_location:
        print("Verified the exact folder of each duplicate filename, query, count, order and keyboard focus after returning, "
              "then compared all eight files byte for byte after restart.")
    else:
        print("Verified folder counts, nested sizes, sorting, scoped search, keyboard return and all six files after restart.")


if __name__ == "__main__":
    main()
