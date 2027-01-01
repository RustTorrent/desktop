"""Save, seek, rename and remove personal scenes in the actual Windows player."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_seek_fixture import movie
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


TITLE = "Cuaderno de mareas"
CHART = "02 - El estuario.avi"
OTHER = "01 - La costa.avi"


def check_library_scenes(app, capture, baseline, theme="dark", detached=False):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-library-scenes-") as directory:
        work = Path(directory)
        chart, _ = movie()
        piece = 16_384
        # The missing file cannot invalidate the last piece of either real video.
        short_film = solid_video((205, 50, 40), seconds=24, later_scene=(5, (35, 180, 70)))
        files = [("Puerto/Diario.avi", chart), ("Costa/Diario.avi", short_film),
                 ("Reserva/Diario.avi", solid_video((190, 45, 35), seconds=20))]
        files = [(name, video + bytes(-len(video) % piece)) for name, video in files]
        digest = write_playlist(work, files, TITLE, piece)
        profile = work / "profile"
        folder = profile / "downloads" / digest
        (folder / files[2][0]).unlink()
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        row = {"info_hash": digest, "output_folder": str(folder), "is_paused": True,
               "only_files": [0], "trackers": []}
        state = session / "session.json"
        state.write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
        sidecar = session / f"{digest}.scenes.json"
        scenes = {"0": [{"at_ms": 12_000, "name": ""}, {"at_ms": 49_000, "name": "Marea alta"}],
                  "1": [{"at_ms": 5_000, "name": "Marea alta"}],
                  "2": [{"at_ms": 8_000, "name": "Faro viejo"}]}
        original_scenes = json.dumps(scenes).encode("utf-8")
        sidecar.write_bytes(original_scenes)
        view = {"theme": theme, "desktop_notifications": False, "close_to_tray": False}
        (profile / "library-view.json").write_text(json.dumps(view), encoding="utf-8")
        (profile / "viewing.json").write_text('{"autoplay":false,"reopen":"ask"}', encoding="utf-8")
        worker = Path(__file__).with_name("smoke_windows_library_scenes.ps1")
        options = ["-Baseline"] if baseline else []
        if detached:
            options.append("-Detached")
        if capture:
            options.append("-Capture")
        try:
            run_desktop(app, work, worker, options, helpers=("smoke_windows_transport.ps1",), timeout=150)
        finally:
            if capture:
                capture.parent.mkdir(parents=True, exist_ok=True)
                for name in ("scenes", "filtered", "review", "checked", "waiting", "error"):
                    source = work / f"{name}.png"
                    if source.is_file():
                        shutil.copyfile(source, capture if name == "scenes" else capture.with_suffix(f".{name}.png"))
        entry, = json.loads(state.read_text(encoding="utf-8"))["torrents"].values()
        expected = [0] if baseline else [0, 2]
        if not entry["is_paused"] or sorted(entry.get("only_files") or []) != expected or entry["info_hash"] != digest:
            raise RuntimeError(f"Expected a paused transfer with only files {expected} selected")
        if sidecar.read_bytes() != original_scenes:
            raise RuntimeError("Browsing or playing a scene changed the saved collection")
        if not baseline:
            before, after = (json.loads(path.read_bytes()) if path.exists() else {}
                             for path in (work / "before.json", profile / "reproductor.json"))
            if any(before.get(key, []) != after.get(key, []) for key in ("files", "finished")):
                raise RuntimeError("Waiting for the missing scene changed the playback history")
        for log in profile.rglob("*.log"):
            contents = log.read_bytes()
            if any(name in contents for name in (b"Marea alta", b"Faro viejo", b"marea puerto")):
                raise RuntimeError("A personal scene name or search term appeared in the diagnostics log")
        if baseline:
            print("0.71 exposed the saved scenes inside the player only. The library had no scene command or resume history.")
        else:
            mode = "detached" if detached else "attached"
            print(f"Verified the {mode} file picker in the {theme} theme. "
                  "The library opened the saved scenes without a resume position. Identically named scenes and files "
                  "opened at their own times with the expected decoded colours. Cancel kept the original selection. "
                  "Save and continue added only the missing file and waited at 0:08 with the download paused.")


def prepare(work, theme=None):
    chart, _ = movie()
    digest = write_playlist(work, [(OTHER, solid_video((35, 180, 70))), (CHART, chart)], TITLE)
    profile = work / "profile"
    session = profile / "session"
    session.mkdir()
    shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
    row = {"info_hash": digest, "output_folder": str(profile / "downloads" / digest),
           "is_paused": False, "trackers": []}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
    (profile / "viewing.json").write_text('{"autoplay":false,"reopen":"beginning"}', encoding="utf-8")
    view = {"close_to_tray": False}
    if theme:
        view["theme"] = theme
    (profile / "library-view.json").write_text(json.dumps(view), encoding="utf-8")
    (work / "fixture.json").write_text(json.dumps({"title": TITLE, "chart": CHART, "other": OTHER}),
                                       encoding="utf-8")
    return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the scene list and, with --library, the file review and waiting player")
    parser.add_argument("--theme", choices=("light", "dark"), help="set the test profile theme (default dark with --library)")
    parser.add_argument("--library", action="store_true", help="open scenes of different files directly from the library")
    parser.add_argument("--baseline", action="store_true", help="expect the 0.71 player-only route with --library")
    parser.add_argument("--detached", action="store_true", help="review the skipped file in a separate window with --library")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    if args.baseline and not args.library:
        parser.error("--baseline requires --library")
    if args.detached and (not args.library or args.baseline):
        parser.error("--detached needs the saved scene file picker available with --library and without --baseline")
    if args.library:
        check_library_scenes(app, args.capture, args.baseline, args.theme or "dark", args.detached)
        return
    worker = Path(__file__).with_suffix(".ps1")
    helpers = ("smoke_windows_transport.ps1", "smoke_windows_transfer_rows.ps1")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-scenes-") as directory:
        work = Path(directory)
        digest = prepare(work, args.theme)
        profile = work / "profile"
        sidecar = profile / "session" / f"{digest}.scenes.json"
        phase_file = work / "phase.txt"
        previous = ""

        def show_phase():
            nonlocal previous
            try:
                phase = phase_file.read_text(encoding="utf-8")
            except (FileNotFoundError, PermissionError):
                return
            if phase and phase != previous:
                print(phase, flush=True)
                previous = phase

        for reopen in (False, True):
            options = ["-Reopen"] if reopen else []
            if args.capture and not reopen:
                options.append("-Capture")
            try:
                run_desktop(app, work, worker, options, tick=show_phase, timeout=180, helpers=helpers)
            except TimeoutError as error:
                report = work / "error.txt"
                if report.is_file():
                    raise RuntimeError(report.read_text(encoding="utf-8-sig")) from error
                if phase_file.is_file():
                    raise TimeoutError(f"Windows scene test timed out at {phase_file.read_text(encoding='utf-8')}") from error
                raise
            if reopen:
                if sidecar.exists():
                    raise RuntimeError("Deleting the last personal scene left a file behind")
            else:
                scenes = json.loads(sidecar.read_text(encoding="utf-8"))
                if set(scenes) != {"1"} or [(s["at_ms"] // 1000, s["name"]) for s in scenes["1"]] != [
                        (12, "Salida del puerto"), (49, "Marea alta")]:
                    raise RuntimeError("The two named scenes were not saved in time order against the chart's file index")
        row, = json.loads((profile / "session/session.json").read_text(encoding="utf-8"))["torrents"].values()
        if row["info_hash"] != digest or row.get("only_files") not in (None, [0, 1]):
            raise RuntimeError("Managing scenes altered the original transfer")
        if args.capture:
            shutil.copyfile(work / "scenes.png", args.capture)
    print("Verified two named scene times, Ctrl+B, paused native frames, detached playback, "
          "file isolation, relaunch and removal.")


if __name__ == "__main__":
    main()
