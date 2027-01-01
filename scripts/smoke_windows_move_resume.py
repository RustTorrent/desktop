"""Interrupt the Windows client's copy-mode folder move, then inspect the recovered transfer."""

import argparse
from contextlib import ExitStack
import ctypes
from ctypes import wintypes
import hashlib
import json
import msvcrt
import os
from pathlib import Path
import subprocess
import tempfile
import time
import traceback
import uuid

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_tray import check_desktop, post, wait_for, windows


def file_bytes(index):
    pattern = hashlib.sha256(str(index).encode("ascii")).digest()
    return pattern * (24576 if index in (1, 2) else 128)


def protect_prefix(stack, path, length):
    # A shared Windows byte-range lock permits comparison but prevents writes
    # to already correct bytes. Closing the handle releases the lock.
    handle = stack.enter_context(path.open("rb", buffering=0))
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.LockFileEx.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.DWORD,
                                  wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
    overlapped = ctypes.create_string_buffer(32)  # zero file offset and event, Win32 and Win64
    if not kernel.LockFileEx(msvcrt.get_osfhandle(handle.fileno()), 1, 0, length, 0, overlapped):
        raise ctypes.WinError(ctypes.get_last_error())


def staged_hashes(folder):
    return {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in (folder / "survey").iterdir()}


def create_transfer(work, destination_root):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    names = [f"survey/{index:04}.bin" for index in range(256)]
    contents = b"".join(file_bytes(index) for index in range(len(names)))
    info = {
        b"name": b"Coastal survey", b"private": 1, b"piece length": 65536,
        b"files": [{b"path": name.encode("ascii").split(b"/"), b"length": len(file_bytes(i))}
                   for i, name in enumerate(names)],
        b"pieces": b"".join(hashlib.sha1(contents[i:i + 65536]).digest() for i in range(0, len(contents), 65536)),
    }
    digest = hashlib.sha1(bencode(info)).hexdigest()
    token = str(uuid.uuid4())
    source = work / "source" / digest
    destination = destination_root / digest
    source.mkdir(parents=True)
    (source / "survey").mkdir()
    for index, name in enumerate(names[:-1]):
        (source / name).write_bytes(file_bytes(index))
    row = {"info_hash": digest, "output_folder": str(source), "is_paused": True,
           "trackers": [], "only_files": [0, 1, 2], "file_priorities": {"0": "high", "2": "low"}}
    request = {"source": str(source), "destination": str(destination), "cross_volume": True, "token": token}
    (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
    (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
    (session / "folders.json").write_text(json.dumps({"moves": {digest: request}}), encoding="utf-8")
    (profile / "language.json").write_text('"es"', encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":false,"desktop_notifications":false}', encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    return session, source, destination, names, token, row


def worker(application, work, destination_root, missing_source, hold_marker=False):
    check_desktop()
    session, source, destination, names, token, row = create_transfer(work, destination_root)
    stage = destination.parent / (".rusttorrent-copy-" + token)
    stage_receipt = session / "move-copies" / (token + ".json")
    env = {**os.environ, "RUSTTORRENT_DATA_DIR": str(work / "profile")}

    # The files are copied in path order. Seeing file 6 proves files 0–2 have
    # been closed. Only terminate the exact process created inside this private job.
    with subprocess.Popen([application], cwd=application.parent, env=env) as first:
        try:
            deadline = time.monotonic() + 45
            while not (stage / names[6]).exists():
                if first.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("The test copy did not reach its seventh staged file")
                time.sleep(.002)
        finally:
            if first.poll() is None:
                first.kill()
            first.wait(timeout=12)
    if not stage_receipt.is_file() or destination.exists() or not source.is_dir():
        raise RuntimeError("The first launch was not interrupted during an unpublished copy")
    saved = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]["0"]
    if saved["output_folder"] != str(source):
        raise RuntimeError("The interrupted copy committed a new session path")
    completed = sum(1 for _ in (stage / "survey").iterdir())
    if completed + 2 >= len(names) - 1:
        raise RuntimeError("The copy had already staged nearly all files before the first interruption")
    for i in range(3):
        if (stage / names[i]).read_bytes() != file_bytes(i):
            raise RuntimeError(f"Unexpected initial staged bytes in file {i}")
    if missing_source:
        # Simulate the owner moving one source file away while the app is closed.
        (source / names[0]).rename(work / "saved-original.bin")
        recovery = stage if hold_marker else destination.parent / f"RustTorrent-recovered-{token}"
        (work / "protected.json").write_text(json.dumps({
            "recovery": str(recovery), "source": str(source), "destination": str(destination), "file": names[0],
            "staged": staged_hashes(stage), "token": token, "holdMarker": hold_marker,
        }), encoding="utf-8")
        return f"Interrupted a real Windows copy after {completed} files and removed the first source from view."

    # File 0 is intact. Give its staged copy a distinct mtime so rewriting the
    # same bytes in the same file also fails. Files 1 and 2 exercise repair.
    complete = stage / names[0]
    os.utime(complete, ns=(1_600_000_000_000_000_000,) * 2)
    initial = complete.stat()
    with (stage / names[1]).open("r+b") as output:
        output.seek(-7, os.SEEK_END)
        output.write(b"changed")
    with (stage / names[2]).open("r+b") as output:
        output.truncate(525733)
    partial_id = (stage / names[2]).stat().st_ino
    with ExitStack() as guards:
        protect_prefix(guards, stage / names[1], 512 * 1024)
        protect_prefix(guards, stage / names[2], 525733)
        closing = guards.enter_context(subprocess.Popen([application], cwd=application.parent, env=env))
        try:
            def copying_window():
                if destination.exists() or closing.poll() is not None:
                    raise RuntimeError("The test did not reach the window during the second copy")
                if not (stage / names[completed + 2]).exists():
                    return None
                return next(iter(windows(closing.pid, title="RustTorrent")), None)

            hwnd = wait_for(copying_window, "No startup window while resuming with protected prefixes", timeout=40)
            post(closing.pid, hwnd, 0x10)
            if closing.wait(timeout=20):
                raise RuntimeError("Closing the startup window did not exit normally")
        finally:
            if closing.poll() is None:
                closing.kill()
                closing.wait(timeout=12)
    if destination.exists() or not stage_receipt.is_file() or not source.is_dir():
        raise RuntimeError("Closing during startup did not preserve the pending move")
    if not complete.is_file() or complete.stat().st_ino != initial.st_ino:
        raise RuntimeError("Closing during the second copy discarded a complete staged file")
    after_close = sum(1 for _ in (stage / "survey").iterdir())
    if not completed < after_close < len(names) - 1:
        raise RuntimeError(f"The normal close did not interrupt an active copy ({completed} to {after_close} files)")
    with subprocess.Popen([application], cwd=application.parent, env=env) as second:
        try:
            wait_for(lambda: destination.is_dir() and not stage_receipt.exists(),
                     "The second launch did not finish the pending copy", timeout=60)
            hwnd = wait_for(lambda: next(iter(windows(second.pid, title="RustTorrent")), None),
                            "The recovered library window did not open", timeout=30)
            post(second.pid, hwnd, 0x10)
            if second.wait(timeout=20):
                raise RuntimeError("The recovered test library did not close normally")
        finally:
            if second.poll() is None:
                second.kill()
                second.wait(timeout=12)

    for index, name in enumerate(names[:-1]):
        if (destination / name).read_bytes() != file_bytes(index):
            raise RuntimeError(f"Recovered bytes differ in {name}")
    if list(source.parent.iterdir()) or stage.exists():
        raise RuntimeError(f"Unexpected source or staging paths after recovery (source={list(source.parent.iterdir())}, stage={stage.exists()})")
    excluded = destination / names[-1]
    if excluded.exists() and any(excluded.read_bytes()):
        raise RuntimeError("The engine filled a previously absent, unselected file")
    if json.loads((session / "folders.json").read_text(encoding="utf-8")).get("moves"):
        raise RuntimeError("Completed move still present in the journal")
    final = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]["0"]
    if not destination.samefile(final["output_folder"]) or any(final.get(key) != row[key]
            for key in ("info_hash", "is_paused", "only_files", "file_priorities", "trackers")):
        raise RuntimeError("The return to the library changed the transfer metadata")
    retained = (destination / names[0]).stat()
    if not initial.st_ino or retained.st_ino != initial.st_ino or retained.st_mtime_ns != initial.st_mtime_ns:
        raise RuntimeError(f"The restart replaced or rewrote a complete, matching staged file after interrupting at {completed} files")
    if not partial_id or (destination / names[2]).stat().st_ino != partial_id:
        raise RuntimeError("The restart replaced the partially copied file instead of continuing it")
    volumes = "distinct filesystems" if source.parent.stat().st_dev != destination.parent.stat().st_dev else "one filesystem"
    return (f"Copy mode on {volumes}: interrupted after {completed} staged files, then closed normally with "
            f"{after_close} staged files. Verified {len(names) - 1} payloads, two write-protected matching prefixes, "
            "the intact file's identity and mtime, the repaired suffix and the paused selection.")


def recover_with_open_marker(app, work, case):
    stage = Path(case["recovery"])
    token = case["token"]
    identity = stage.stat()
    marker = stage / f".rusttorrent-move-{token}"
    protected = stage / f".rusttorrent-recovery-{token}"
    receipt = work / "profile/session/move-copies" / f"{token}.json"
    renamed = stage.parent / f"RustTorrent-recovered-{token}"

    def check_protected_copy():
        if not os.path.samestat(identity, stage.stat()) or renamed.exists() or Path(case["destination"]).exists():
            raise RuntimeError("The protected stage was moved, replaced or published")
        if not receipt.is_file() or protected.read_bytes() != token.encode("ascii"):
            raise RuntimeError("The protected stage lost its receipt or recovery marker")
        if staged_hashes(stage) != case["staged"]:
            raise RuntimeError("The staged payloads changed while protecting the last copy")

    # A regular Windows reader permits inspection but denies delete sharing.
    # Arm it before startup and release only after UI Automation finds the
    # enabled recovery action pointing to this exact, still protected directory.
    with marker.open("rb") as reader:
        if reader.read() != token.encode("ascii") or protected.exists() or renamed.exists():
            raise RuntimeError("The interrupted copy did not start with just its original move marker")

        def release_after_action():
            if not reader.closed and (work / "recovery-visible").exists():
                check_protected_copy()
                reader.close()
                (work / "marker-released").touch()

        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), tick=release_after_action, timeout=120)
        if not reader.closed:
            raise RuntimeError("The native recovery action was never verified with the marker open")
    check_protected_copy()
    print("Verified the original staging directory, recovery marker and receipt before release and after relaunch.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--missing-source", action="store_true",
                        help="verify a staging-only file survives cancelling the move and reopening the native library")
    parser.add_argument("--hold-marker", action="store_true",
                        help="keep the move marker open until the library offers recovery in the original stage")
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--destination-root", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.hold_marker and not args.missing_source:
        parser.error("--hold-marker requires --missing-source")
    app = args.application.resolve(strict=True)
    if args.worker:
        try:
            result = worker(app, args.worker, args.destination_root, args.missing_source, args.hold_marker)
            (args.worker / "result.txt").write_text(result, encoding="utf-8")
        except Exception:
            (args.worker / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            raise
        return
    second_volume = os.getenv("RUSTTORRENT_TEST_SECOND_VOLUME")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-copy-resume-") as directory, tempfile.TemporaryDirectory(
        prefix="rusttorrent-copy-target-", dir=second_volume
    ) as destination:
        work = Path(directory)
        options = ["--destination-root", destination]
        if args.missing_source:
            options.append("--missing-source")
        if args.hold_marker:
            options.append("--hold-marker")
        run_desktop(app, work, Path(__file__), options=options, timeout=150)
        print((work / "result.txt").read_text(encoding="utf-8"))
        if args.missing_source:
            case = json.loads((work / "protected.json").read_text(encoding="utf-8"))
            if args.hold_marker:
                recover_with_open_marker(app, work, case)
            else:
                run_desktop(app, work, Path(__file__).with_suffix(".ps1"), timeout=120)
            protected = Path(case["recovery"]) / case["file"]
            if protected.read_bytes() != (work / "saved-original.bin").read_bytes() or Path(case["destination"]).exists():
                raise RuntimeError("The staging-only content was lost or published after cancellation")
            if staged_hashes(Path(case["recovery"])) != case["staged"]:
                raise RuntimeError("The recovered directory changed across cancellation and relaunch")
            session = work / "profile/session"
            final = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]["0"]
            if not Path(case["source"]).samefile(final["output_folder"]) or not final["is_paused"]:
                raise RuntimeError("Cancelling changed the transfer's location or pause state")
            if json.loads((session / "folders.json").read_text(encoding="utf-8")).get("moves"):
                raise RuntimeError("Cancellation left a move scheduled")
            print("Verified the native recovery-folder action before cancellation and after relaunch. "
                  "The protected file matched the saved original.")


if __name__ == "__main__":
    main()
