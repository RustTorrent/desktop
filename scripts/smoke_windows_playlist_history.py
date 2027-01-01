"""Finish a local episode and verify playlist history in a new Windows process."""

import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist
from smoke_windows_transfer_selection import read_shared_json
from smoke_seek_fixture import SECONDS, TARGET, movie


TITLE = "Cartas del estuario"
EPISODES = ("03 - Isla dormida.avi", "01 - La luz del puerto.avi",
            "04 - Mar de invierno.avi", "02 - Camino de sal.avi")
UNSTARTED, FINISHED, CURRENT, BOOKMARK = range(4)


def prepare(work, chart=None):
    # Metadata indices differ from the natural order shown in the player.
    # A moving test chart distinguishes the current video from the other three.
    if chart is None:
        chart, _ = movie()
    videos = [solid_video((35, 65, 190)), solid_video((205, 50, 40), seconds=12),
              chart, solid_video((55, 165, 70))]
    digest = write_playlist(work, list(zip(EPISODES, videos, strict=True)), TITLE)
    profile = work / "profile"
    session = profile / "session"
    session.mkdir()
    shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
    item = {"info_hash": digest, "output_folder": str(profile / "downloads" / digest),
            "is_paused": False, "trackers": []}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": item}}), encoding="utf-8")
    (profile / "viewing.json").write_text('{"autoplay":false,"reopen":"ask"}', encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
    # This is the pre-history format. In particular it contains no "finished" field.
    (profile / "reproductor.json").write_text(json.dumps({"speed": 1.0, "volume": 85, "muted": True,
        "files": [[f"{digest}/{BOOKMARK}", 37_000]]}), encoding="utf-8")
    names = dict(zip(("unstarted", "finished", "current", "bookmark"), EPISODES, strict=True))
    (work / "fixture.json").write_text(json.dumps({"title": TITLE, **names}), encoding="utf-8")
    return digest


def check_disk(work, digest, resumed, forgotten=False):
    profile = work / "profile"
    data = json.loads((profile / "reproductor.json").read_text(encoding="utf-8"))
    expected = [] if forgotten else [f"{digest}/{FINISHED}"]
    if data.get("finished", []) != expected:
        raise RuntimeError("Completed episode markers on disk do not match the playback and forget actions")
    positions = dict(data["files"])
    legacy = positions.get(f"{digest}/{BOOKMARK}", -1)
    valid_time = 37_000 <= legacy < 75_000 if resumed else legacy == 37_000
    if not valid_time:
        raise RuntimeError("The legacy position did not survive or resume at the expected time")
    if f"{digest}/{FINISHED}" in positions or f"{digest}/{UNSTARTED}" in positions:
        raise RuntimeError("The watched or never-started episode acquired a resume position")
    item, = json.loads((profile / "session/session.json").read_text(encoding="utf-8"))["torrents"].values()
    included = item.get("only_files")
    if item["info_hash"] != digest or (included is not None and sorted(included) != list(range(4))):
        raise RuntimeError("Watching an episode changed the torrent identity or included files")


def check_skipped_bookmarks(app, worker, capture):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-skipped-bookmarks-") as directory:
        work = Path(directory)
        digest = prepare(work)
        profile = work / "profile"
        session = profile / "session/session.json"
        settings = json.loads(session.read_text(encoding="utf-8"))
        item = settings["torrents"]["0"]
        item.update(is_paused=True, only_files=[CURRENT])
        session.write_text(json.dumps(settings), encoding="utf-8")
        # The first excluded episode has no data. The last remains complete on disk.
        (Path(item["output_folder"]) / EPISODES[UNSTARTED]).write_bytes(b"")
        history = profile / "reproductor.json"
        data = json.loads(history.read_text(encoding="utf-8"))
        data["files"].extend([[f"{digest}/{UNSTARTED}", 22_000], [f"{digest}/{CURRENT}", 30_000]])
        history.write_text(json.dumps(data), encoding="utf-8")

        options = ["-Skipped", "-Capture"] if capture else ["-Skipped"]
        run_desktop(app, work, worker, options, timeout=100)
        positions = dict(json.loads(history.read_text(encoding="utf-8"))["files"])
        if (f"{digest}/{UNSTARTED}" in positions or positions.get(f"{digest}/{CURRENT}") != 30_000
                or not 37_000 <= positions.get(f"{digest}/{BOOKMARK}", -1) < 75_000):
            raise RuntimeError("Forgetting the missing episode or playing the complete one changed the wrong bookmark")
        item, = json.loads(session.read_text(encoding="utf-8"))["torrents"].values()
        if not item["is_paused"] or item["only_files"] != [CURRENT] or item["info_hash"] != digest:
            raise RuntimeError("The library changed the download selection or resumed the paused torrent")
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "skipped.png", capture)
    print("An incomplete skipped bookmark could be forgotten. A complete skipped episode played at its "
          "saved time, and the paused transfer kept its file selection.")


def check_recover_skipped(app, worker, capture, *, action="save", theme="dark"):
    # The two bookmarks have the same basename, different colours and different priorities.
    other = "Temporadas/Verano/Piloto.avi"
    target = "Temporadas/Invierno/Piloto.avi"
    priorities = {"0": "low", "2": "high"}
    already_open = action in ("open-waiting", "open-scene")
    waiting = action in ("waiting", "open-waiting")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-recover-bookmark-") as directory:
        work = Path(directory)
        if already_open:
            target_video = solid_video((205, 50, 40), seconds=SECONDS, width=64, height=48, fps=8,
                                       later_scene=(TARGET, (35, 65, 190)))
        else:
            target_video, _ = movie()  # Blue only during the four seconds at the bookmark.
        other_video = solid_video((55, 165, 70))
        files = [(other, other_video), ("Temporadas/Invierno/Notas.txt", b"notes"), (target, target_video)]
        digest = write_playlist(work, files, TITLE)
        profile = work / "profile"
        folder = profile / "downloads" / digest
        # Damage a later frame, leaving both the bookmarked scene and its AVI index on disk.
        # The paused transfer has no tracker or peer to deliver the missing piece.
        damaged_at = len(target_video) * 9 // 10
        damaged_byte = bytes([target_video[damaged_at] ^ 0xff])
        with (folder / target).open("r+b") as stream:
            stream.seek(damaged_at)
            stream.write(damaged_byte)
            if waiting:
                # The paused transfer cannot supply the header to the player.
                stream.seek(0)
                stream.write(bytes(128 * 1024))
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        row = {"info_hash": digest, "output_folder": str(folder), "is_paused": True,
               "only_files": [0, 2] if already_open else [0], "file_priorities": priorities, "trackers": []}
        notebook = work / "notebook"
        notes_hash = write_playlist(notebook, [("Mareas.txt", b"low tide"), ("Fechas.txt", b"spring")], "Diario de costa")
        shutil.copyfile(notebook / "Season.torrent", session / f"{notes_hash}.torrent")
        notes_row = {"info_hash": notes_hash, "output_folder": str(notebook / "profile/downloads" / notes_hash),
                     "is_paused": True, "trackers": []}
        session_file = session / "session.json"
        session_file.write_text(json.dumps({"torrents": {"0": row, "1": notes_row}}), encoding="utf-8")
        (profile / "library-view.json").write_text(json.dumps({"theme": theme, "close_to_tray": False}), encoding="utf-8")
        if already_open:
            # Keep the native playback clock readable while driving the manager.
            (profile / "viewing.json").write_text('{"reopen":"beginning","autoplay":false,"keep_controls_visible":true}',
                                                   encoding="utf-8")
        marks = [[f"{digest}/0", 37_000], [f"{digest}/2", TARGET * 1000]]
        history = profile / "reproductor.json"
        history.write_text(json.dumps({"speed": 1.0, "volume": 85, "muted": True, "files": marks}), encoding="utf-8")
        case = {"title": TITLE, "other": other, "target": target, "at": TARGET, "duration": SECONDS, "action": action}
        (work / "fixture.json").write_text(json.dumps(case), encoding="utf-8")
        options = ["-RecoverSkipped"]
        if capture:
            options.append("-Capture")
        started = time.monotonic()
        try:
            run_desktop(app, work, worker, options, timeout=180 if action == "save" else 300)
        except TimeoutError as error:
            stage = work / "bookmark-step.txt"
            message = stage.read_text(encoding="utf-8-sig").strip() if stage.exists() else "opening the library"
            raise TimeoutError(f"The {action} bookmark test timed out while {message}") from error
        finally:
            if capture:
                capture.parent.mkdir(parents=True, exist_ok=True)
                for file, suffix in (("focused", ""), ("checked", "-checked"), ("editor", "-editor"),
                                     ("original", "-original"), ("excluded", "-excluded"),
                                     ("player", "-player"), ("failure", "-failure")):
                    if (work / f"{file}.png").is_file():
                        shutil.copyfile(work / f"{file}.png", capture.with_stem(f"{capture.stem}{suffix}"))
        rows = {row["info_hash"]: row for row in json.loads(session_file.read_text(encoding="utf-8"))["torrents"].values()}
        row = rows[digest]
        if (set(rows) != {notes_hash, digest} or not rows[notes_hash]["is_paused"] or not row["is_paused"]
                or sorted(rows[notes_hash].get("only_files") or []) not in ([], [0, 1])
                or sorted(row["only_files"]) != [0, 2]
                or row["file_priorities"] != priorities or (folder / other).read_bytes() != other_video
                or (folder / files[1][0]).read_bytes() != files[1][1]):
            raise RuntimeError("Recovering an episode changed the paused transfer, its priorities or another file")
        with (folder / target).open("rb") as stream:
            if waiting and stream.read(128 * 1024) != bytes(128 * 1024):
                raise RuntimeError("The missing opening pieces were replaced during the paused test")
            stream.seek(damaged_at)
            if stream.read(1) != damaged_byte:
                raise RuntimeError("The scene was not played with the later piece still missing")
        saved = json.loads(history.read_text(encoding="utf-8"))
        positions = dict(saved["files"])
        if (len(saved["files"]) != len(marks) or saved.get("finished") or positions.get(f"{digest}/0") != 37_000
                or not TARGET * 1000 <= positions.get(f"{digest}/2", -1) < 70_000):
            raise RuntimeError("Re-including the episode lost its saved position or overwrote the other season")
        if waiting and positions[f"{digest}/2"] != TARGET * 1000:
            raise RuntimeError("Waiting for the first pieces changed the original bookmark")
    if action == "save":
        print("Cancel discarded the draft. Save included only the bookmarked episode and kept its transfer paused. "
              "The still-incomplete video decoded the saved scene from disk. The other season kept its bytes and bookmark.")
    else:
        result = "waited for the paused download" if waiting else "decoded the bookmarked winter scene"
        print(f"Save and continue ({action}) {result}. File selection, both bookmarks and transfer pause verified in {time.monotonic()-started:.1f}s.")


def check_episode_start(app, worker, capture):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-episode-start-") as directory:
        work = Path(directory)
        digest = prepare(work, solid_video((205, 50, 40), later_scene=(TARGET, (35, 65, 190))))
        profile = work / "profile"
        (profile / "viewing.json").write_text('{"reopen":"continue","autoplay":false}', encoding="utf-8")
        session = profile / "session/session.json"
        settings = json.loads(session.read_text(encoding="utf-8"))
        row = settings["torrents"]["0"]
        row["is_paused"] = True
        session.write_text(json.dumps(settings), encoding="utf-8")
        # With no peer and no opening pieces the first file cannot begin playback.
        (Path(row["output_folder"]) / EPISODES[UNSTARTED]).write_bytes(b"")
        history = profile / "reproductor.json"
        data = json.loads(history.read_text(encoding="utf-8"))
        data["files"].extend([[f"{digest}/{CURRENT}", TARGET * 1000], [f"{digest}/{UNSTARTED}", 22_000]])
        history.write_text(json.dumps(data), encoding="utf-8")
        run_desktop(app, work, worker, ["-EpisodeStart", "-Capture"] if capture else ["-EpisodeStart"], timeout=115)
        marks = dict(json.loads(history.read_text(encoding="utf-8"))["files"])
        if (marks.get(f"{digest}/{UNSTARTED}") != 22_000 or marks.get(f"{digest}/{CURRENT}", 0) >= TARGET * 1000
                or not 37_000 <= marks.get(f"{digest}/{BOOKMARK}", -1) < 75_000
                or json.loads((profile / "viewing.json").read_text(encoding="utf-8"))["reopen"] != "continue"
                or not json.loads(session.read_text(encoding="utf-8"))["torrents"]["0"]["is_paused"]):
            raise RuntimeError("Restarting an episode changed another bookmark, the reopen policy, or the paused download")
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "episode-start.png", capture)
    print("Restarted the bookmarked chart in its opening red scene. A missing episode kept its bookmark "
          "after cancellation and the next ordinary choice resumed the green video at its saved time.")


def green_position(data, key, other_only):
    positions = data.get("files") if isinstance(data, dict) else None
    if not isinstance(positions, list) or len(positions) != 2:
        return None
    if not all(isinstance(row, list) and len(row) == 2 for row in positions):
        return None
    if {**data, "files": [row for row in positions if row[0] != key]} != other_only:
        return None
    position = next(at for name, at in positions if name == key)
    return position if isinstance(position, int) and 37_000 <= position < 75_000 else None


def hold_history_reader(work, history, key, other_only, final):
    # The desktop supervisor normally checks in every 100 ms. Stay in this
    # callback from the UI handshake through the short Windows rename retry.
    with history.open("rb") as reader:  # Intentionally deny delete sharing.
        before = green_position(json.load(reader), key, other_only)
        if before is None:
            raise RuntimeError("Expected the active green video and one untouched bookmark before the reader test")
        existing = set(history.parent.glob(".tmp*"))
        if final:
            (work / "history-before").write_text(str(before // 1000), encoding="ascii")
        (work / "history-reader.ready").touch()
        staged = None
        deadline = time.monotonic() + 10
        while staged is None:
            # Ignore concurrent decoder checkpoints and unrelated profile
            # writes. Only a closed stage with this exact edit can unlock it.
            for path in history.parent.glob(".tmp*"):
                if path in existing:
                    continue
                try:
                    candidate = read_shared_json(path, require_closed_writer=True)
                    if final:
                        at = green_position(candidate, key, other_only)
                        if at is None:
                            continue
                        closing = work / "history-closing"
                        if not closing.exists():
                            raise RuntimeError("A periodic decoder checkpoint intervened before leaving the player")
                        paused = int(closing.read_text(encoding="ascii"))
                        if at // 1000 <= before // 1000 or abs(at // 1000 - paused) > 1:
                            raise RuntimeError("The final checkpoint did not advance to the paused scene")
                    elif candidate != other_only:
                        continue
                    staged = path.stat()
                    expected = candidate
                    break
                except (FileNotFoundError, PermissionError, json.JSONDecodeError, UnicodeDecodeError):
                    continue
            if staged is None:
                if (work / "error.txt").exists():
                    raise RuntimeError((work / "error.txt").read_text(encoding="utf-8-sig"))
                if time.monotonic() >= deadline:
                    action = "Closing the player" if final else "The single Forget command"
                    raise TimeoutError(f"{action} never staged the expected playback history")
                time.sleep(.002)

    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            if os.path.samestat(staged, history.stat()) and read_shared_json(history) == expected:
                if final:
                    clock = "{}:{:02}".format(*divmod(at // 1000, 60))
                    (work / "history-position").write_text(clock, encoding="ascii")
                    print(f"Final save advanced from {before} to {at} ms, paused at {paused} s.", flush=True)
                (work / "history-reader.checked").touch()
                return expected
        except (FileNotFoundError, PermissionError):
            pass
        time.sleep(.01)
    raise RuntimeError("The original staged history was not committed after releasing its reader")


def cleanup_history_reader(directory, failure):
    # After the desktop job stops, Windows can briefly keep session.active
    # open. Preserve a failed playback assertion even if cleanup also fails.
    deadline = time.monotonic() + 2
    while True:
        try:
            directory.cleanup()
            return
        except OSError as error:
            if isinstance(error, PermissionError) and time.monotonic() < deadline:
                time.sleep(.05)
                continue
            if failure is None:
                raise
            failure.add_note(f"Temporary playback profile cleanup also failed: {error}")
            return


def check_history_reader(app, worker, work, theme, capture, *, final=False):
    digest = prepare(work, solid_video((35, 65, 190)))
    profile = work / "profile"
    (profile / "viewing.json").write_text('{"reopen":"continue","autoplay":false}', encoding="utf-8")
    (profile / "library-view.json").write_text(json.dumps({
        "theme": theme, "close_to_tray": False, "desktop_notifications": False,
    }), encoding="utf-8")
    session = profile / "session/session.json"
    settings = json.loads(session.read_bytes())
    settings["torrents"]["0"]["is_paused"] = True
    session.write_text(json.dumps(settings), encoding="utf-8")
    history = profile / "reproductor.json"
    initial = json.loads(history.read_bytes())
    other = [f"{digest}/{CURRENT}", TARGET * 1000]
    initial["files"].append(other)
    history.write_text(json.dumps(initial), encoding="utf-8")
    forgotten = {**initial, "files": [other]}
    after_close = None if final else {**forgotten, "muted": False}
    committed = work / "history-reader.checked"
    checkpoint = work / "history-mute.checked"

    def observe_history():
        nonlocal after_close
        if not committed.exists() and (work / "history-reader.request").exists():
            saved = hold_history_reader(work, history, f"{digest}/{BOOKMARK}", forgotten, final)
            if final:
                after_close = saved
        if not final and committed.exists() and not checkpoint.exists():
            try:
                saved = read_shared_json(history)
            except (FileNotFoundError, PermissionError):
                return
            if saved == after_close:
                checkpoint.touch()
            elif saved != forgotten:
                raise RuntimeError("A late decoder save changed the remaining bookmark or restored the forgotten one")

    for reopen in (False, True):
        options = ["-HoldFinalReader" if final else "-HoldReader"]
        if reopen:
            options.append("-Reopen")
        if capture:
            options.append("-Capture")
        run_desktop(app, work, worker, options, tick=None if reopen else observe_history, timeout=120)
        if not committed.exists() or (not final and not checkpoint.exists()):
            raise RuntimeError("A required history checkpoint was skipped")
        if json.loads(history.read_bytes()) != after_close:
            raise RuntimeError("The checked playback history changed on exit or relaunch")
        transfer, = json.loads(session.read_bytes())["torrents"].values()
        if transfer["info_hash"] != digest or not transfer["is_paused"]:
            raise RuntimeError("Forgetting playback progress changed the paused transfer")
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            target = capture.with_stem(capture.stem + "-reopened") if reopen else capture
            first = "history-closing.png" if final else "history-forgotten.png"
            shutil.copyfile(work / ("history-reopened.png" if reopen else first), target)
    if final:
        print("The final paused scene and the untouched 0:48 bookmark both survived relaunch.")
    else:
        print("One Forget command survived a brief Windows reader. A decoder save and relaunch kept only the 0:48 bookmark.")


def check_history_search(app, worker, work, theme, capture):
    title = "Crónicas del estuario"
    prefix = "Colección de películas"
    autumn = f"{prefix}/Otoño/Material restaurado/Piloto.avi"
    summer = f"{prefix}/Verano/Material restaurado/Piloto.avi"
    at = 37
    # Both rows have the same basename, parent, torrent and resume time. The
    # first has a red opening and only turns blue at the requested position.
    target = solid_video((190, 40, 30), later_scene=(at, (30, 45, 195)))
    digest = write_playlist(work, [(summer, solid_video((35, 170, 60))), (autumn, target)], title)
    profile = work / "profile"
    destination = work / "Cine local" / digest
    destination.parent.mkdir()
    (profile / "downloads" / digest).rename(destination)
    archive = work / "archive"
    extra = solid_video((170, 85, 45), width=12, height=8)
    files = [(f"Plano {n:02}.avi", extra) for n in range(10)]
    archive_hash = write_playlist(archive, files, "Cuaderno de planos")
    session = profile / "session"
    session.mkdir()
    rows = {}
    for source, location, key in ((work, destination, digest),
                                  (archive, archive / "profile/downloads" / archive_hash, archive_hash)):
        shutil.copyfile(source / "Season.torrent", session / f"{key}.torrent")
        rows[str(len(rows))] = {"info_hash": key, "output_folder": str(location), "is_paused": True, "trackers": []}
    rows["0"]["file_priorities"] = {"0": "low", "1": "high"}
    session_file = session / "session.json"
    session_file.write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    (profile / "library-view.json").write_text(json.dumps({"theme": theme, "close_to_tray": False}), encoding="utf-8")
    (profile / "viewing.json").write_text('{"reopen":"ask","autoplay":false}', encoding="utf-8")
    marks = {f"{digest}/0": at * 1000, f"{digest}/1": at * 1000}
    marks.update({f"{archive_hash}/{n}": 15_000 + n * 1000 for n in range(len(files))})
    history = profile / "reproductor.json"
    history.write_text(json.dumps({"volume": 65, "muted": True, "files": list(marks.items())}), encoding="utf-8")
    case = {"title": title, "target": autumn, "other": summer, "at": at}
    fixture = work / "fixture.json"
    fixture.write_text(json.dumps(case), encoding="utf-8")
    for reopened in (False, True):
        options = ["-SearchHistory"]
        if reopened:
            options.append("-Reopen")
        elif capture:
            options.append("-Capture")
        try:
            run_desktop(app, work, worker, options, timeout=180, helpers=("smoke_windows_history_search.ps1",))
        finally:
            if capture and not reopened and (work / "history-search.png").is_file():
                capture.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "history-search.png", capture)
                if (work / "history-search-window.png").is_file():
                    shutil.copyfile(work / "history-search-window.png", capture.with_stem(f"{capture.stem}-window"))
        stored = dict(json.loads(history.read_bytes())["files"])
        target_key = f"{digest}/1"
        resumed = stored.pop(target_key, -1)
        if (stored != {key: value for key, value in marks.items() if key != target_key}
                or resumed < at * 1000 or resumed >= (at + 20) * 1000):
            raise RuntimeError("Resuming the selected season changed the wrong position in the viewing history")
        loaded = {row["info_hash"]: row for row in json.loads(session_file.read_bytes())["torrents"].values()}
        for row in rows.values():
            item = loaded[row["info_hash"]]
            included = item.get("only_files")
            file_count = 2 if row["info_hash"] == digest else len(files)
            if (not item["is_paused"] or not Path(item["output_folder"]).samefile(row["output_folder"])
                    or (included is not None and sorted(included) != list(range(file_count)))
                    or (item.get("file_priorities") or {}) != row.get("file_priorities", {})):
                raise RuntimeError("Playback changed the pause, destination, selection or saved priorities")
        case["at"] = resumed // 1000
        fixture.write_text(json.dumps(case), encoding="utf-8")
    print("Filtered 12 bookmarks by file, season and transfer, distinguished both pilots on screen, "
          "then decoded the selected episode at its saved time before and after relaunch.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the playlist, bookmark menu or focused file editor")
    parser.add_argument("--capture-next", type=Path, help="save the next-episode action after genuine EOF")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--skipped", action="store_true", help="check library bookmarks for skipped episodes")
    modes.add_argument("--recover-skipped", action="store_true", help="include a bookmarked episode from its library row")
    modes.add_argument("--save-and-continue", nargs="?", const="all",
                       choices=("all", "attached", "detached", "waiting", "open-waiting", "open-scene"),
                       help="recover skipped bookmarks, including a video already open in a separate player")
    modes.add_argument("--episode-start", action="store_true", help="restart one episode under the automatic resume policy")
    modes.add_argument("--hold-reader", action="store_true",
                       help="forget the playing episode while a reader briefly blocks the history file replacement")
    modes.add_argument("--hold-final-reader", action="store_true",
                       help="briefly block the final save when leaving the player and check both bookmarks on relaunch")
    modes.add_argument("--search", action="store_true", help="find and resume same-named episodes in a long viewing history")
    parser.add_argument("--theme", choices=("light", "dark"), default="dark", help="theme for history search and bookmark recovery")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    worker = Path(__file__).with_suffix(".ps1")
    if args.hold_reader or args.hold_final_reader:
        directory = tempfile.TemporaryDirectory(prefix="rusttorrent-history-reader-")
        try:
            check_history_reader(app, worker, Path(directory.name), args.theme, args.capture,
                                 final=args.hold_final_reader)
        finally:
            cleanup_history_reader(directory, sys.exception())
        return
    if args.search:
        with tempfile.TemporaryDirectory(prefix="rusttorrent-history-search-") as directory:
            check_history_search(app, worker, Path(directory), args.theme, args.capture)
        return
    if args.episode_start:
        check_episode_start(app, worker, args.capture)
        return
    if args.skipped:
        check_skipped_bookmarks(app, worker, args.capture)
        return
    if args.recover_skipped:
        check_recover_skipped(app, worker, args.capture, theme=args.theme)
        return
    if args.save_and_continue:
        cases = (("attached", "detached", "waiting", "open-waiting", "open-scene")
                 if args.save_and_continue == "all" else (args.save_and_continue,))
        for case in cases:
            capture = args.capture
            if capture and len(cases) > 1:
                capture = capture.with_stem(f"{capture.stem}-{case}")
            check_recover_skipped(app, worker, capture, action=case, theme=args.theme)
        return
    with tempfile.TemporaryDirectory(prefix="rusttorrent-playlist-history-") as directory:
        work = Path(directory)
        digest = prepare(work)
        print("Playing the 12-second local episode to natural EOF.", flush=True)
        run_desktop(app, work, worker, ["-Capture"] if args.capture_next else [], timeout=120)
        check_disk(work, digest, resumed=False)
        if args.capture_next:
            shutil.copyfile(work / "next.png", args.capture_next)
        print("Relaunching the same profile and checking all episode states.", flush=True)
        options = ["-Reopen", "-Capture"] if args.capture else ["-Reopen"]
        run_desktop(app, work, worker, options, timeout=110)
        check_disk(work, digest, resumed=True, forgotten=True)
        if args.capture:
            shutil.copyfile(work / "episodes.png", args.capture)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-playlist-autoplay-") as directory:
        work = Path(directory)
        digest = prepare(work)
        (work / "profile/viewing.json").write_text('{"autoplay":true,"reopen":"ask"}', encoding="utf-8")
        print("Checking automatic advance and the existing resume preference in a separate profile.", flush=True)
        run_desktop(app, work, worker, ["-Autoplay"], timeout=120)
        check_disk(work, digest, resumed=True)
    print("Verified natural completion, a legacy 0:37 resume point, and an unstarted episode "
          "across relaunch. Direct resume decoded the saved second without prompting. "
          "Automatic advance respected the preference to ask before resuming.")


if __name__ == "__main__":
    main()
