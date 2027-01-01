"""Remove transfers from a disposable Windows library while a local film is playing."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile
import time

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


def prepare(work):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    records = {}
    contents = {}
    for index, (name, colour) in enumerate([("Film A", (205, 45, 32)), ("Film B", (32, 45, 205))]):
        second_scene = (140, (45, 190, 35)) if index == 0 else None
        files = [("Scene.avi", solid_video(colour, seconds=180, later_scene=second_scene)), ("Credits.txt", name.encode())]
        digest = write_playlist(work, files, name)
        folder = profile / "downloads" / digest
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        records[str(index)] = {"info_hash": digest, "output_folder": str(folder), "is_paused": False, "trackers": []}
        sentinel = folder / "unlisted.txt"
        sentinel.write_bytes(f"Outside the torrent: {name}".encode())
        contents[digest] = ({folder / filename: data for filename, data in files}, sentinel, sentinel.read_bytes())
    (session / "session.json").write_text(json.dumps({"torrents": records}), encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
    return contents


def verify_storage(work, contents, phase, policy):
    playing, other = contents
    removed = {"cancelled": set(), "other": {other}, "active": {playing, other}}[phase]
    deleted = {other} & removed
    if phase == "active" and policy == "delete":
        deleted.add(playing)
    state = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))
    if {item["info_hash"] for item in state["torrents"].values()} != set(contents) - removed:
        raise AssertionError(f"Unexpected session membership after {phase}")
    for digest, (files, sentinel, sentinel_data) in contents.items():
        if sentinel.read_bytes() != sentinel_data:
            raise AssertionError(f"Unlisted file changed after {phase}")
        for path, data in files.items():
            if digest in deleted:
                if path.exists():
                    raise AssertionError(f"Torrent file still exists after {phase}: {path.name}")
            elif path.read_bytes() != data:
                raise AssertionError(f"Retained file changed after {phase}: {path.name}")


def run_case(app, mode, policy, captures):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-remove-playing-") as directory:
        work = Path(directory)
        contents = prepare(work)
        pending = {}

        def verify_checkpoints():
            for phase in ("cancelled", "other", "active"):
                ack = work / f"{phase}.verified"
                if not (work / f"{phase}.ready").exists() or ack.exists():
                    continue
                try:
                    verify_storage(work, contents, phase, policy)
                except (AssertionError, FileNotFoundError, PermissionError, json.JSONDecodeError):
                    since = pending.setdefault(phase, time.monotonic())
                    if time.monotonic() - since >= 8:
                        raise
                    return
                ack.touch()

        options = ["-PlayerMode", mode, "-Policy", policy]
        if captures:
            options.append("-Capture")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=verify_checkpoints,
                        timeout=210, helpers=("smoke_windows_transport.ps1", "smoke_windows_transfer_rows.ps1"))
            if not all((work / f"{phase}.verified").exists() for phase in ("cancelled", "other", "active")):
                raise AssertionError("A file inventory checkpoint was skipped")
            print(f"{mode}/{policy}: " + (work / "result.json").read_text(encoding="utf-8-sig").strip(), flush=True)
        except TimeoutError as error:
            phase = work / "phase.txt"
            raise TimeoutError(f"{mode}/{policy}: timed out during {phase.read_text() if phase.exists() else 'startup'}") from error
        finally:
            if captures:
                output = captures / f"{mode}-{policy}"
                output.mkdir(parents=True, exist_ok=True)
                for artifact in [*work.glob("*.png"), *work.glob("*.verified"), work / "result.json", work / "error.txt"]:
                    if artifact.is_file():
                        shutil.copyfile(artifact, output / artifact.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--player", choices=("embedded", "detached"))
    parser.add_argument("--policy", choices=("keep", "delete"))
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    executable = args.application.resolve(strict=True)
    for mode in (args.player,) if args.player else ("embedded", "detached"):
        for policy in (args.policy,) if args.policy else ("keep", "delete"):
            run_case(executable, mode, policy, args.capture_directory)
