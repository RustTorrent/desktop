"""Verify that detached native dialogs keep the manager and other drafts usable."""
import argparse
import json
from pathlib import Path
import shutil
import tempfile
import time
from urllib.request import Request, urlopen

from smoke_windows_desktop import run_desktop


def version_precedence(version):
    core, _, pre = version.split("+", 1)[0].partition("-")
    identifiers = tuple((0, int(part)) if part.isdecimal() else (1, part) for part in pre.split(".") if part)
    return tuple(map(int, core.split("."))), not pre, identifiers


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--live-updates", action="store_true",
                        help="Also request the published Windows metadata from the Updates settings page.")
    parser.add_argument("--keyboard-search", action="store_true",
                        help="Also type a Settings query on a desktop that delivers posted keyboard input.")
    parser.add_argument("--capture-windows", type=Path, help="Save the Windows settings page from the native editor.")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-windows-editors-") as work:
        workspace = Path(work)
        if args.live_updates:
            started = int(time.time())
            request = Request("https://rusttorrent.com/versiones/windows.json",
                              headers={"Accept": "application/json", "User-Agent": "RustTorrent release check"})
            with urlopen(request, timeout=15) as response:
                release = response.read(64 * 1024 + 1)
            if len(release) > 64 * 1024:
                raise ValueError("The published Windows catalogue exceeds the client's size limit")
            (workspace / "expected.json").write_bytes(release)
        options = []
        if args.live_updates:
            options.append("-LiveUpdates")
        if args.keyboard_search:
            options.append("-KeyboardSearch")
        if args.capture_windows:
            options.append("-CaptureWindows")
        run_desktop(args.application.resolve(strict=True), workspace, Path(__file__).with_suffix(".ps1"), options=options)
        if args.live_updates:
            edition = json.loads(release)
            record = json.loads((workspace / "profile" / "release-catalogue-es.json").read_bytes())
            if record != {"schema": 1, "language": "es", "checked_at": record["checked_at"],
                          "edition": {key: edition[key] for key in ("platform", "version", "channel", "notes")}}:
                raise ValueError("Saved Spanish notes differ from the published edition")
            if not started <= record["checked_at"] <= time.time():
                raise ValueError("Saved date falls outside the manual check")
            status = json.loads((workspace / "live-status.json").read_text(encoding="utf-8-sig"))
            current = version_precedence(status["installed"])
            published = version_precedence(edition["version"])
            expected = "newer" if published > current else "older" if published < current else "equal"
            if status["comparison"] != expected or status["releaseLink"] != (published > current):
                raise ValueError(f"Unexpected live status for {edition['version']} on {status['installed']}: {status}")
        if args.capture_windows:
            shutil.copyfile(workspace / "windows-settings.png", args.capture_windows)
    print("Verified two independent editor windows, unsaved Settings changes, active manager, accessible footers, manual update access with automatic checks off and redocking.")
    if args.keyboard_search:
        print("Verified typed Settings search remains intact across window changes.")
    if args.live_updates:
        print("Verified the published edition, version comparison, saved notes and check date after restart.")
