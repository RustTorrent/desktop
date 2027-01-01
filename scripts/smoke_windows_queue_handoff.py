"""Keep a real disk-space wait across a denied queue replacement on Windows."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_import_space import FILES, SMALL, prepare, saved_transfer


def exercise(app, work, cancel):
    # Only the private, trackerless manifest describes the oversized movie.
    # Its pieces are separate from the two tiny text files. No seed or disk
    # reservation is needed to turn a shortfall into a fit.
    large = shutil.disk_usage(work).free + (1 << 30)
    if large > 2 << 40:
        raise ValueError("Choose a temporary volume with less than 2 TiB free")
    digest = prepare(work, large)
    session = work / "profile/session"
    session.mkdir()
    queue = session / "download-queue.json"
    queue.write_text(json.dumps({"limit": 1, "order": [], "active": []}), encoding="utf-8")
    action = "cancel" if cancel else "resume"
    run_desktop(app, work, Path(__file__).with_suffix(".ps1"), [digest, action], timeout=180)

    folder = work / "profile/downloads" / digest
    row = saved_transfer(work, digest, folder)
    if row["only_files"] != [1] or row["is_paused"] != cancel or bool(row.get("paused_for_space")) != cancel:
        raise RuntimeError("Unexpected selection or paused state after closing the application")
    policy = json.loads(queue.read_bytes())
    expected = [] if cancel else [digest]
    if policy["limit"] != 1 or policy["order"] != expected or policy["active"] != expected:
        raise RuntimeError("The saved slots did not match the final wait decision")
    for name, maximum in zip(FILES, (0, SMALL, 8192)):
        file = folder / "Catalogo" / name
        if file.exists() and file.stat().st_size > maximum:
            raise RuntimeError(f"Unexpected allocation for {name}")
    if cancel:
        print("Cancelling while the queue was locked left the transfer paused after the next check.")
    else:
        print("A blocked queue save preserved the cancellable wait. Releasing the reader "
              "started one transfer with only Indice.txt selected and no manual resume.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--cancel", action="store_true", help="cancel the wait before the queue unlocks")
    parser.add_argument("--temp-root", type=Path, help="existing directory on the volume to exercise")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    root = args.temp_root.resolve(strict=True) if args.temp_root else None
    with tempfile.TemporaryDirectory(prefix="rusttorrent-queue-handoff-", dir=root) as directory:
        exercise(app, Path(directory), args.cancel)
