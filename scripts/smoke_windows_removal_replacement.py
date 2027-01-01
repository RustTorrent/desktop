"""Replace a paused file after Windows shows its removal review. Reconfirm only after restart."""

import argparse
import json
from pathlib import Path
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_transfer_selection import check_files, check_session, prepare


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-removal-replacement-") as directory:
        work = Path(directory)
        rows, files = prepare(work, with_files=True)
        item = json.loads((work / "removal.json").read_bytes())["inventory"][0]
        target, = (row for row in rows.values() if row["output_folder"] == item["folder"])
        path = Path(item["folder"]) / item["name"]
        saved = path.with_suffix(".saved")
        expected = {row["info_hash"]: row["is_paused"] for row in rows.values()}
        if not target["is_paused"]:
            raise RuntimeError("The replacement test needs a paused transfer")

        def verify(deleted=False):
            check_session(work, expected)
            check_files(files, {path} if deleted else set())
            if any((work / "profile/session/removals").glob("*.json")) or any(path.parent.glob(".rusttorrent-*")):
                raise RuntimeError("The replacement test left an unfinished removal")

        def on_review():
            ready = work / "review.ready"
            ack = work / "review.checked"
            if ack.exists() or not ready.exists():
                return
            verify()
            # Preserve the original object so that its file ID cannot be reused.
            original = files[path]
            path.rename(saved)
            files[saved] = original
            files[path] = bytes(value ^ 0xff for value in original)
            with path.open("xb") as replacement:
                replacement.write(files[path])
            if path.samefile(saved) or path.stat().st_size != saved.stat().st_size:
                raise RuntimeError("Expected distinct files with equal length")
            verify()
            ack.touch()

        def on_restart():
            if (work / "restart.ready").exists() and not (work / "restart.checked").exists():
                verify()
                (work / "restart.checked").touch()

        worker = Path(__file__).with_suffix(".ps1")
        helpers = ("smoke_windows_transfer_rows.ps1",)
        run_desktop(app, work, worker, tick=on_review, helpers=helpers)
        if not (work / "review.checked").exists():
            raise RuntimeError("The stale review ran without substituting the file")
        verify()
        print("The stale confirmation was refused. The paused transfer and both files survived.", flush=True)
        run_desktop(app, work, worker, ["-Fresh"], tick=on_restart, helpers=helpers)
        if not (work / "restart.checked").exists():
            raise RuntimeError("The fresh review skipped the post-restart checks")
        del expected[target["info_hash"]]
        verify(deleted=True)
        print("After restart, a new confirmation removed only the replacement and its library row.")


if __name__ == "__main__":
    main()
