"""Exercise keyboard navigation across a virtualized Windows torrent file picker."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


def import_row_labels(language):
    keys = {
        "search": "Buscar en los archivos", "clear": "Borrar búsqueda", "check": "Seleccionar {0}",
        "action": "Añadir y reproducir este archivo", "count": "{0} de {1} archivos seleccionados",
        "onlyVideo": "Seleccionar solo este vídeo",
        "normal": "Prioridad normal", "high": "Prioridad alta", "highChoice": "Alta",
        "paused": "Añadir en pausa", "playMenu": "Añadir y reproducir…",
        "detach": "Separar diálogo en una ventana", "title": "Añadir torrent",
        "clock": "Ir a un momento (Ctrl+G) · {0}",
    }
    if language == "es":
        return keys
    catalog = {}
    directory = Path(__file__).resolve().parents[1] / "src-tauri" / "locales"
    for group in ("desktop", "player"):
        lines = (directory / f"{group}.{language}.tsv").read_text(encoding="utf-8-sig").splitlines()
        catalog.update(line.split("\t", 1) for line in lines if "\t" in line)
    return {name: catalog[source] for name, source in keys.items()}


def prepare(work, *, range_test=False):
    # Manifest indices run backwards across the folders and the filenames.
    folders = ["Costa" if range_test and lot == 7 else f"Lote {lot:02}" for lot in range(32, 0, -1)]
    paths = [f"{folder}/Ficha {sheet:03}.csv" for sheet in range(64, 0, -1) for folder in folders]
    info = {
        b"name": b"Atlas de campo", b"private": 1, b"piece length": 16_384,
        b"files": [{b"path": path.encode().split(b"/"), b"length": 1} for path in paths],
        b"pieces": hashlib.sha1(b"x" * len(paths)).digest(),
    }
    (work / "Season.torrent").write_bytes(bencode({b"info": info}))
    profile = work / "profile"
    profile.mkdir()
    for name, settings in {
        "language": "es", "native-updates": {"check": False, "install": False},
        "library-view": {"close_to_tray": False, "desktop_notifications": False},
    }.items():
        (profile / f"{name}.json").write_text(json.dumps(settings), encoding="utf-8")
    return hashlib.sha1(bencode(info)).hexdigest(), paths


def check_video_subtitles(app, work, theme, captures):
    from smoke_windows_storage import spanish_size

    first, second = "Turno.S01E01", "Turno.S01E02"
    # Neighbouring manifest indices are deliberately unrelated. Each video is
    # real and has a different colour, so the public playback action is testable.
    files = [
        (f"{second}.es.srt", b"1\n00:00:00,100 --> 00:00:01,900\nSegundo\n"),
        (f"Otra serie/{first}.es.srt", b"1\n00:00:00,100 --> 00:00:01,900\nOtra serie\n"),
        (f"{first}.avi", solid_video((30, 200, 55), seconds=32)),
        ("Turno.url", b"[InternetShortcut]\nURL=https://example.invalid/\n"),
        (f"{first}.en.vtt", b"WEBVTT\n\n00:00:00.100 --> 00:00:01.900\nFirst\n"),
        (f"{second}.avi", solid_video((210, 40, 20), seconds=18)),
        (f"{first}.es.srt", b"1\n00:00:00,100 --> 00:00:01,900\nPrimero\n"),
        ("Turno.Entrevista.avi", solid_video((90, 90, 90), seconds=2)),
    ]
    title = "Turno de noche"
    digest = write_playlist(work, files, title)
    selected_sets = ([2, 4, 6], [0, 5], [7])
    totals = {len(group): spanish_size(sum(len(files[i][1]) for i in group)) for group in selected_sets}
    (work / "episode.json").write_text(json.dumps({
        "title": title, "paths": [path for path, _ in files], "totals": totals,
    }), encoding="utf-8")
    profile = work / "profile"
    (profile / "library-view.json").write_text(json.dumps({
        "theme": theme, "close_to_tray": False, "desktop_notifications": False,
    }), encoding="utf-8")
    worker = Path(__file__).with_name("smoke_windows_picker_subtitles.ps1")
    try:
        for phase, expected in (("CancelImport", []), ("Import", [2, 4, 6]), ("Edit", [0, 5]), ("Reopen", [0, 5])):
            try:
                run_desktop(app, work, worker, ["-Phase", phase] + (["-Capture"] if captures else []),
                            timeout=210, helpers=("smoke_windows_transfer_rows.ps1",))
            except TimeoutError as error:
                step = work / "picker-step"
                raise TimeoutError(f"Picker timed out in {step.read_text() if step.exists() else phase}") from error
            session = profile / "session/session.json"
            entries = json.loads(session.read_bytes())["torrents"].values() if session.exists() else ()
            if phase == "CancelImport":
                if entries:
                    raise AssertionError("Cancelling the reviewed episode imported the transfer")
                continue
            row, = entries
            if row["info_hash"] != digest or sorted(row["only_files"]) != expected:
                raise AssertionError(f"{phase} persisted the wrong episode or sidecars: {row.get('only_files')}")
            print(f"{phase} preserved the expected {len(expected)} files in the session.", flush=True)
        if any((profile / "downloads" / digest / name).read_bytes() != data for name, data in files):
            raise AssertionError("Selecting an episode altered the fixture's original files")
        print(f"The Windows picker selected only each episode and its own subtitles. Cancel, "
              f"playback, Save and reopen preserved the expected files ({theme}).")
    finally:
        if captures:
            captures.mkdir(parents=True, exist_ok=True)
            for picture in work.glob("*.png"):
                shutil.copyfile(picture, captures / f"{theme}-{picture.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--play", action="store_true", help="search for one of 24 identically named video files before import")
    mode.add_argument("--play-row", action="store_true", help="play a checked video from its row in the import dialog")
    mode.add_argument("--ranges", action="store_true", help="check files between two rows with Shift")
    mode.add_argument("--video-subtitles", action="store_true", help="select one episode and its matching subtitles")
    parser.add_argument("--baseline", action="store_true", help="expect Shift to change just the destination on 0.75.0")
    parser.add_argument("--capture", type=Path, help="capture the playback menu or the import range and its Shift previews")
    parser.add_argument("--capture-folder", type=Path, help="capture the partially selected import folder")
    parser.add_argument("--capture-row", type=Path, help="save the attached and detached file-row menu captures")
    parser.add_argument("--theme", choices=("light", "dark"), help="theme for the episode/subtitle selection check")
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es", help="interface language for --play-row")
    args = parser.parse_args()
    if args.capture and not (args.play or args.ranges):
        parser.error("--capture requires --play or --ranges")
    if args.baseline and not args.ranges:
        parser.error("--baseline requires --ranges")
    if args.capture_folder and (not args.ranges or args.baseline):
        parser.error("--capture-folder requires --ranges on the current version")
    if args.capture_row and not (args.play_row or args.video_subtitles):
        parser.error("--capture-row requires --play-row or --video-subtitles")
    if args.theme and not args.video_subtitles:
        parser.error("--theme requires --video-subtitles")
    if args.language != "es" and not args.play_row:
        parser.error("--language requires --play-row")
    app = args.application.resolve(strict=True)
    worker = Path(__file__).with_suffix(".ps1")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-native-picker-") as directory:
        work = Path(directory)
        if args.video_subtitles:
            check_video_subtitles(app, work, args.theme or "light", args.capture_row)
            return
        if args.play or args.play_row:
            # A matching name and an advancing clock alone could identify the wrong file.
            red = solid_video((210, 40, 20), seconds=32)
            green = solid_video((35, 200, 50), seconds=32)
            lots = [*range(12, 0, -1), *range(24, 12, -1)]
            files = [(f"{'Costa' if lot >= 20 else 'Campo'}/Lote {lot:02}/Entrada.avi",
                      green if lot == 24 else red) for lot in lots]
            digest = write_playlist(work, files, "Cuadernos de viaje")
            options = ["-Phase", "Play"]
            if args.capture:
                options.append("-Capture")
            if args.play_row:
                worker = worker.with_name("smoke_windows_import_play_row.ps1")
                (work / "labels.json").write_text(json.dumps(import_row_labels(args.language)), encoding="utf-8")
                (work / "profile/language.json").write_text(json.dumps(args.language), encoding="utf-8")
                view = {"theme": "light" if args.language == "fr" else "dark", "close_to_tray": False}
                (work / "profile/library-view.json").write_text(json.dumps(view), encoding="utf-8")
                try:
                    run_desktop(app, work, worker, ["-Capture"] if args.capture_row else [],
                                helpers=("smoke_windows_transfer_rows.ps1",), timeout=220)
                finally:
                    if args.capture_row:
                        args.capture_row.mkdir(parents=True, exist_ok=True)
                        for picture in work.glob("*.png"):
                            shutil.copyfile(picture, args.capture_row / picture.name)
            else:
                run_desktop(app, work, worker, options)
            if any((work / "profile/downloads" / digest / path).read_bytes() != data for path, data in files):
                raise RuntimeError("Opening an episode changed the fixture's video files")
            session = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))
            row, = session["torrents"].values()
            if row["info_hash"] != digest or sorted(row["only_files"]) != [i for i, lot in enumerate(lots) if lot != 20]:
                raise RuntimeError("Choosing the first episode changed the selected download files")
            if args.play_row:
                if row.get("file_priorities") != {str(lots.index(21)): "high"} or row["is_paused"]:
                    raise RuntimeError("Playing a selected row changed another file's priority or left the torrent paused")
                print("The checked row opened the green episode. Its 23 selected files and the other priority survived.")
                return
            if args.capture:
                args.capture.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "play.png", args.capture)
            print("The import playback search found the last of 24 same-named videos by folder and extension. "
                  "The native player presented its green frame and the clock advanced.")
            return

        digest, paths = prepare(work, range_test=args.ranges)
        if args.ranges:
            worker = worker.with_name("smoke_windows_picker_ranges.ps1")
            other_folder = {i for i, path in enumerate(paths) if path.startswith("Lote 01/")}
            filtered = {i for i, path in enumerate(paths) if path.startswith("Costa/")}
            import_sheets = (2, 5) if args.baseline else (2,)
            chosen = {paths.index(f"Costa/Ficha {number:03}.csv") for number in import_sheets}
            phases = [("Import", other_folder | chosen)]
            if args.baseline:
                phases.append(("Edit", other_folder | chosen | {paths.index(f"Costa/Ficha {n:03}.csv") for n in (1, 64)}))
            else:
                removed = {paths.index(f"Costa/Ficha {n:03}.csv") for n in range(2, 6)}
                phases.append(("Edit", other_folder | (filtered - removed)))
            for phase, expected in phases:
                options = ["-Phase", phase]
                if args.baseline:
                    options.append("-Baseline")
                if args.capture:
                    options.append("-Capture")
                if phase == "Import" and args.capture_folder:
                    options.append("-CaptureFolder")
                try:
                    run_desktop(app, work, worker, options, timeout=160, helpers=("smoke_windows_transfer_rows.ps1",))
                finally:
                    if args.capture:
                        args.capture.parent.mkdir(parents=True, exist_ok=True)
                        for frame in work.glob(f"preview-{phase.lower()}-*.png"):
                            name = frame.name.removeprefix("preview-")
                            shutil.copyfile(frame, args.capture.with_name(f"{args.capture.stem}-{name}"))
                row, = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"].values()
                if (row["info_hash"] != digest or not row["is_paused"] or row.get("trackers")
                        or sorted(row["only_files"]) != sorted(expected)):
                    raise AssertionError(f"{phase} saved the wrong selection: {row}")
                print(f"{phase} saved the expected {len(expected)} manifest indices in the paused transfer.", flush=True)
            if args.capture:
                shutil.copyfile(work / "range.png", args.capture)
            if args.capture_folder:
                args.capture_folder.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "folder.png", args.capture_folder)
            return
        first, previous, last = "Lote 01/Ficha 001.csv", "Lote 31/Ficha 064.csv", "Lote 32/Ficha 064.csv"
        for phase, selected in (("Import", [first, last]), ("Edit", [previous, last])):
            run_desktop(app, work, worker, ["-Phase", phase], timeout=150)
            session = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))
            row, = session["torrents"].values()
            if (row["info_hash"] != digest or not row["is_paused"] or row.get("trackers")
                    or sorted(row["only_files"]) != sorted(paths.index(path) for path in selected)):
                raise AssertionError(f"{phase} saved the wrong manifest indices: {row}")
            print(f"{phase} saved exactly {', '.join(selected)} in the paused 2,048-file transfer.", flush=True)


if __name__ == "__main__":
    main()
