"""Reduce an oversized torrent in the native Windows import dialog and verify the saved selection."""

import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import tempfile
import threading
import time

from smoke_linux_playback import bencode
from smoke_seek_fixture import LocalServer, Seed, Tracker
from smoke_windows_desktop import run_desktop


FILES = ("Archivo.mkv", "Indice.txt", "Zeta.txt")
SMALL = 513


def prepare(work, large, *, theme="system", existing=None, peer=None, title="Estudio de archivo", align_large=True):
    profile = work / "profile"
    (profile / "downloads").mkdir(parents=True)
    for name, value in {
        "language": "es",
        "native-updates": {"check": False, "install": False},
        "library-view": {"theme": theme, "close_to_tray": False, "desktop_notifications": False, "use_last_folder": False},
    }.items():
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")
    # Bound the manifest size even on large volumes. The oversized file never
    # needs a payload; the optional loopback peer serves only the final piece.
    piece = 16384 if large <= 65536 else min(1 << 30, 1 << max(24, (large // 16384).bit_length()))
    # Keep the oversized file on its own pieces, including on volumes without
    # sparse files. The final piece still spans the selected index and Zeta.txt.
    if align_large:
        large = ((large + piece - 1) // piece) * piece
    lengths = [large, SMALL, 8192]
    if existing is None:
        count = (sum(lengths) + piece - 1) // piece
        hashes = hashlib.sha1(b"unavailable test piece").digest() * count
        if peer is not None:
            peer.count = count
            peer.advertised = {count - 1}
            hashes = hashes[:-20] + hashlib.sha1(peer.payload).digest()
    else:
        if [len(data) for data in existing] != lengths:
            raise ValueError("The existing payload must match the manifest lengths")
        payload = b"".join(existing)
        hashes = b"".join(hashlib.sha1(payload[i:i + piece]).digest() for i in range(0, len(payload), piece))
    info = {
        b"name": title.encode(), b"private": 1, b"piece length": piece,
        b"files": [{b"path": [b"Catalogo", name.encode()], b"length": length}
                   for name, length in zip(FILES, lengths)],
        b"pieces": hashes,
    }
    digest = hashlib.sha1(bencode(info)).hexdigest()
    meta = {b"info": info}
    if peer is not None:
        peer.digest = bytes.fromhex(digest)
        meta[b"announce"] = peer.announce.encode()
    (work / "import.torrent").write_bytes(bencode(meta))
    return digest


def exercise(app, work, large, *, short, review_only=False, capture=None):
    digest = prepare(work, large)
    folder = work / "profile/downloads" / digest

    options = (["-Short"] if short else []) + (["-ReviewOnly"] if review_only else [])
    if capture:
        options.append("-Capture")
    run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options)
    if capture:
        shutil.copyfile(work / "sorted.png", capture)
    if review_only:
        if folder.exists():
            raise RuntimeError("Cancelling the oversized preview created its destination")
        return
    row = saved_transfer(work, digest, folder)
    if row["only_files"] != [1] or not row["is_paused"] or row.get("paused_for_space", False):
        raise RuntimeError("The ordinary paused import did not preserve its selected file and pause")
    assert_empty_payload(folder)


class VolumeChanged(RuntimeError):
    """The measured free capacity no longer supports the fixture's expected state."""


def exercise_recheck(app, work, theme, capture):
    # Leave at least 7/8 of the test volume's current free space untouched.
    # Renaming this fixture makes already allocated bytes available for reuse.
    # Removing it then switches the same draft to an ordinary download.
    free = shutil.disk_usage(work).free
    amount = min(32 << 20, (free - (16 << 20)) // 8)
    if amount < 8 << 20:
        raise RuntimeError("The live capacity-change test needs 80 MiB free on its temporary volume")
    reserve = work / "reserve.bin"
    block_size = 1 << 20

    def reserve_space():
        if shutil.disk_usage(work).free < amount * 8:
            raise VolumeChanged("Free capacity changed before the bounded temporary reservation")
        with reserve.open("xb") as output:
            for _ in range(amount // block_size):
                output.write(os.urandom(block_size))
            output.flush()
            os.fsync(output.fileno())

    def repeat_reservation():
        ready = work / "space-reserved"
        if (work / "reserve-again").exists() and not ready.exists():
            reserve_space()
            ready.touch()

    reserve_space()
    allocated = allocated_bytes(reserve)
    if allocated < reserve.stat().st_size * 0.9:
        raise RuntimeError("The temporary file must occupy its own disk space")
    large = shutil.disk_usage(work).free + allocated // 2
    digest = prepare(work, large, theme=theme, align_large=False)
    (work / "capacity-demand.txt").write_text(str(large + SMALL + 8192), encoding="ascii")
    folder = work / "profile/downloads" / digest
    (folder / "Catalogo").mkdir(parents=True)
    options = ["-Short", "-Recheck", "-Destination", str(folder), *(["-Capture"] if capture else [])]
    try:
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=repeat_reservation,
                    helpers=("smoke_windows_import_recheck.ps1",))
    except RuntimeError as error:
        drift = work / "volume-changed.txt"
        if drift.is_file():
            raise VolumeChanged(drift.read_text(encoding="utf-8-sig")) from error
        raise
    finally:
        if capture:
            capture.mkdir(parents=True, exist_ok=True)
            for pattern in ("recheck-*.png", "recheck-*.jsonl"):
                for path in work.glob(pattern):
                    shutil.copyfile(path, capture / path.name)
    session = work / "profile/session/session.json"
    if ((session.is_file() and json.loads(session.read_bytes())["torrents"])
            or reserve.exists() or any(path.is_file() for path in folder.rglob("*"))):
        raise RuntimeError("Checking capacity or cancelling the draft imported a transfer or left a payload")
    print("The stale paused import preserved the replacement file. Restoring its folder kept the selection. "
          "Manual checks then detected reusable data, released space and a new shortfall before the periodic refresh. "
          "Cancelling left the library empty.")


def saved_transfer(work, digest, folder, tracker=None, *, total=1):
    rows = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
    if len(rows) != total:
        raise RuntimeError(f"Expected {total} transfer(s) in the isolated library")
    row = next((row for row in rows.values() if row["info_hash"] == digest), None)
    if row is None:
        raise RuntimeError("The saved library lost the expected transfer")
    unexpected_trackers = set(row.get("trackers") or ()) - ({tracker} if tracker else set())
    if unexpected_trackers or not Path(row["output_folder"]).samefile(folder):
        raise RuntimeError("The saved torrent identity, sources or destination changed")
    return row


def assert_empty_payload(folder):
    for name in FILES:
        payload = folder / "Catalogo" / name
        if payload.exists() and payload.stat().st_size != 0:
            raise RuntimeError(f"The paused engine reserved file content: {name}")


def allocated_bytes(path):
    import ctypes
    from ctypes import wintypes

    size = ctypes.WinDLL("kernel32", use_last_error=True).GetCompressedFileSizeW
    size.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(wintypes.DWORD)]
    size.restype = wintypes.DWORD
    high = wintypes.DWORD()
    ctypes.set_last_error(0)
    low = size(str(path), ctypes.byref(high))
    if low == 0xffffffff and ctypes.get_last_error():
        raise ctypes.WinError(ctypes.get_last_error())
    return (high.value << 32) | low


def exercise_existing_payload(app, work):
    lengths = (65536, SMALL, 8192)
    contents = [hashlib.shake_256(name.encode()).digest(size) for name, size in zip(FILES, lengths)]
    digest = prepare(work, lengths[0], existing=contents)
    folder = work / "profile/downloads" / digest
    source = folder / "Catalogo"
    source.mkdir(parents=True)
    for name, data in zip(FILES, contents):
        (source / name).write_bytes(data)
    if allocated_bytes(source / FILES[0]) < lengths[0]:
        raise RuntimeError("The positive fixture requires a fully allocated main file")
    run_desktop(app, work, Path(__file__).with_suffix(".ps1"), ["-ExistingPayload"])
    row = saved_transfer(work, digest, folder)
    if row.get("paused_for_space") or any((source / name).read_bytes() != data for name, data in zip(FILES, contents)):
        raise RuntimeError("The completed import changed its on-disk data or acquired a space hold")
    print("The private peerless import reached Completed using only its three existing, hash-matching files.")


def sparse_reservation(path, length):
    import ctypes
    from ctypes import wintypes
    import msvcrt

    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("r+b" if path.exists() else "xb") as stream:
        if path.stat().st_size:
            raise RuntimeError("The sparse test requires an empty fixture file")
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        control = kernel.DeviceIoControl
        control.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPVOID, wintypes.DWORD,
                            wintypes.LPVOID, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), wintypes.LPVOID]
        control.restype = wintypes.BOOL
        returned = wintypes.DWORD()
        # Mark the empty file sparse before extending it on NTFS.
        handle = msvcrt.get_osfhandle(stream.fileno())
        fsctl_set_sparse = 0x900C4
        if not control(handle, fsctl_set_sparse, None, 0, None, 0, ctypes.byref(returned), None):
            raise ctypes.WinError(ctypes.get_last_error())
        if not (path.stat().st_file_attributes & stat.FILE_ATTRIBUTE_SPARSE_FILE):
            raise RuntimeError("The temporary volume did not mark the fixture as a sparse file")
        stream.write(b"RustTorrent sparse test")
        stream.flush()
        # Windows' CRT truncate zero-fills an expansion; extend the logical EOF
        # through Win32 directly so this never writes into the unallocated hole.
        kernel.SetFilePointerEx.argtypes = [wintypes.HANDLE, ctypes.c_int64, ctypes.c_void_p, wintypes.DWORD]
        kernel.SetEndOfFile.argtypes = [wintypes.HANDLE]
        if not kernel.SetFilePointerEx(handle, length, None, 0) or not kernel.SetEndOfFile(handle):
            raise ctypes.WinError(ctypes.get_last_error())
    physical = allocated_bytes(path)
    if not 0 < physical <= 1 << 20 or path.stat().st_size != length:
        raise RuntimeError(f"Unexpected physical allocation {physical} for a {length}-byte fixture")
    return physical


def exercise_sparse_reservations(app, work, capture):
    large = shutil.disk_usage(work).free + (2 << 30)
    if large > 2 << 40:
        raise RuntimeError("Run the live sparse-file test on a volume with less than 2 TiB free")
    worker = Path(__file__).with_suffix(".ps1")
    preview = work / "preview"
    digest = prepare(preview, large)
    sparse = preview / "profile/downloads" / digest / "Catalogo" / FILES[0]
    physical = sparse_reservation(sparse, large)
    run_desktop(app, preview, worker, ["-Short", "-SparsePreview"])
    if sparse.stat().st_size != large or allocated_bytes(sparse) != physical:
        raise RuntimeError("Cancelling the oversized sparse-file preview changed the existing data")
    print(f"Import kept the shortfall visible with {large} logical bytes and {physical} allocated bytes.", flush=True)
    exercise_sparse_hold(app, work / "held", large, capture)


def exercise_sparse_hold(app, held, large, capture=None):
    worker = Path(__file__).with_suffix(".ps1")
    digest = prepare(held, large)
    folder = held / "profile/downloads" / digest
    sparse = folder / "Catalogo" / FILES[0]
    run_desktop(app, held, worker, ["-Short", "-HeldPhase", "Save", "-Destination", str(folder)])
    original = saved_transfer(held, digest, folder)
    if not original["is_paused"] or not original.get("paused_for_space"):
        raise RuntimeError("The oversized selection was not saved with its disk-space hold")
    assert_empty_payload(folder)

    physical = None

    def reserve_after_initialization():
        nonlocal physical
        # The file is absent or empty during startup verification. Insert its holes
        # before the inspector's first space sample, while the transfer is paused.
        ready = held / "sparse-ready"
        if (held / "reserve-sparse").exists() and not ready.exists():
            physical = sparse_reservation(sparse, large)
            ready.touch()

    options = ["-HeldPhase", "Sparse", "-Destination", str(folder)] + (["-Capture"] if capture else [])
    run_desktop(app, held, worker, options, tick=reserve_after_initialization)
    if capture:
        shutil.copyfile(held / "space-review.png", capture)
    row = saved_transfer(held, digest, folder)
    with sparse.open("rb") as stream:
        marker = stream.read(len(b"RustTorrent sparse test"))
    if (not row["is_paused"] or not row.get("paused_for_space") or row.get("only_files") != original.get("only_files")
            or sparse.stat().st_size != large or allocated_bytes(sparse) != physical
            or marker != b"RustTorrent sparse test"):
        raise RuntimeError("A resume attempt changed the sparse data, selection or saved pause")
    print("The restored transfer retained its space hold after checking and attempting to resume.")


def exercise_held_transfer(app, work, large, capture):
    digest = prepare(work, large, theme="light")
    folder = work / "profile/downloads" / digest
    for phase in ("Save", "Block", "Resume"):
        options = ["-HeldPhase", phase, "-Destination", str(folder)]
        if phase == "Save":
            options.append("-Short")
            if capture:
                options.append("-Capture")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options)
        if phase == "Save" and capture:
            shutil.copyfile(work / "space-review.png", capture)
        row = saved_transfer(work, digest, folder)
        if phase == "Resume":
            if row["only_files"] != [1] or row["is_paused"] or row.get("paused_for_space", False):
                raise RuntimeError("The smaller transfer did not resume and clear its space hold")
        else:
            if not row["is_paused"] or not row.get("paused_for_space"):
                raise RuntimeError(f"The oversized transfer lost its pause after {phase}")
            assert_empty_payload(folder)


class FinalPieceSeed(Seed):
    def read_block(self, index, offset, size):
        # The only advertised piece contains the small selected file and the
        # neighbouring file. The oversized first file exists only in metainfo.
        return self.server.fixture.payload[offset:offset + size]


class SpaceWaitPeer:
    def __init__(self, cleanup):
        self.payload = hashlib.shake_256(b"RustTorrent space recovery").digest(SMALL + 8192)
        self.mutex = threading.Lock()
        self.gate = threading.Event()
        self.connected = threading.Event()
        self.requested = threading.Event()
        self.announced = threading.Event()
        self.served_pieces = set()
        self.sent_bytes = 0
        self.seed = cleanup.enter_context(LocalServer(("127.0.0.1", 0), FinalPieceSeed))
        tracker = cleanup.enter_context(LocalServer(("127.0.0.1", 0), Tracker))
        self.announce = f"http://127.0.0.1:{tracker.server_address[1]}/announce"
        for server in (self.seed, tracker):
            server.fixture = self
            threading.Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
        cleanup.callback(self.gate.set)


def exercise_wait(app, work, capture, recovered, selection_capture):
    large = shutil.disk_usage(work).free + (1 << 30)
    if large > 2 << 40:
        raise ValueError("The live held-transfer test requires at most 2 TiB of free test space")
    worker = Path(__file__).with_suffix(".ps1")
    with ExitStack() as cleanup:
        peer = SpaceWaitPeer(cleanup)
        digest = prepare(work, large, theme="light", peer=peer)
        folder = work / "profile/downloads" / digest
        timers = {}

        def advance():
            if not (work / "saving-smaller-selection").exists() and peer.connected.is_set():
                raise RuntimeError("The paused transfer opened a peer connection before the selection fit")
            for check in ("oversized", "cancelled", "draft"):
                started = work / check
                checked = work / (check + "-checked")
                if started.exists() and not checked.exists():
                    since = timers.setdefault(check, time.monotonic())
                    if time.monotonic() - since >= 13:
                        assert_empty_payload(folder)
                        checked.touch()
            if peer.requested.is_set() and not (work / "peer-request").exists():
                (work / "peer-request").touch()
            if (work / "release-piece").exists():
                peer.gate.set()

        options = ["-HeldPhase", "ImportWait", "-Short", "-Destination", str(folder)] + (["-Capture"] if capture else [])
        run_desktop(app, work, worker, options, tick=advance)
        held = saved_transfer(work, digest, folder, peer.announce)
        if not held["is_paused"] or not held.get("paused_for_space") or peer.requested.is_set():
            raise RuntimeError("Closing the app while waiting did not preserve the original paused import")
        assert_empty_payload(folder)
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "space-review.png", capture)

        other = prepare(work / "second", large, title="Segundo archivo")
        other_folder = folder.parent / other
        options = ["-HeldPhase", "WaitResume", "-Destination", str(folder), "-OtherDestination", str(other_folder)]
        if recovered:
            options.append("-CaptureRecovered")
        if selection_capture:
            options.append("-CaptureSelection")
        try:
            run_desktop(app, work, worker, options, tick=advance, timeout=210)
        finally:
            if selection_capture:
                selection_capture.mkdir(parents=True, exist_ok=True)
                for image in work.glob("selection-*.png"):
                    shutil.copyfile(image, selection_capture / image.name)
        other_row = saved_transfer(work, other, other_folder, total=2)
        if not other_row["is_paused"] or not other_row.get("paused_for_space"):
            raise RuntimeError("The second transfer lost its space hold while the first resumed")
        assert_empty_payload(other_folder)
        row = saved_transfer(work, digest, folder, peer.announce, total=2)
        if row["only_files"] != [1] or row.get("paused_for_space"):
            raise RuntimeError("The completed transfer lost its reduced selection or retained the space hold")
        if peer.sent_bytes != len(peer.payload) or peer.served_pieces != {peer.count - 1}:
            raise RuntimeError("The peer did not deliver exactly the one missing shared piece")
        content = folder / "Catalogo"
        if (content / FILES[1]).read_bytes() != peer.payload[:SMALL]:
            raise RuntimeError("The automatically resumed transfer did not save the selected bytes")
        big = content / FILES[0]
        if big.exists() and (big.stat().st_size or allocated_bytes(big)):
            raise RuntimeError("The omitted oversized file reserved disk space")
        if recovered:
            recovered.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "space-recovered.png", recovered)
        print(f"The disk review identified both destinations on the same volume. Cancelling the first "
              f"wait left the second armed. "
              f"The oversized import stayed paused without reserving payload. Restart cleared its wait. "
              f"Clicking a file at minimum window size updated the draft capacity in both directions. "
              f"The draft fit for a full monitor interval without contacting the peer; cancelling "
              f"restored the shortfall. Saving the smaller selection resumed exactly one shared "
              f"piece ({peer.sent_bytes} bytes) when the selection fit and verified the {SMALL}-byte file.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--temp-root", type=Path, help="existing directory on the volume to exercise (recheck defaults to the current volume)")
    parser.add_argument("--capture", type=Path, help="save the sorted file table without the download path")
    parser.add_argument("--capture-hold", type=Path, help="save the disk review from the light-theme transfer inspector")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--sparse-reservation", action="store_true", help="check NTFS sparse holes at import and resume")
    mode.add_argument("--wait-for-space", action="store_true", help="wait for a smaller selection and verify its payload")
    mode.add_argument("--recheck", action="store_true", help="remeasure an open import after actual changes on disk")
    parser.add_argument("--theme", choices=("light", "dark"), default="light", help="theme for the recheck scenario")
    parser.add_argument("--capture-recheck", type=Path, help="save recheck screenshots and timing measurements")
    parser.add_argument("--capture-complete", type=Path, help="save the recovered transfer in the wait-for-space test")
    parser.add_argument("--capture-selection", type=Path, help="save both native file chooser states during the wait-for-space test")
    args = parser.parse_args()
    if (args.capture_complete or args.capture_selection) and not args.wait_for_space:
        parser.error("--capture-complete and --capture-selection require --wait-for-space")
    if args.capture_recheck and not args.recheck:
        parser.error("--capture-recheck requires --recheck")
    app = args.application.resolve(strict=True)
    temp_root = args.temp_root.resolve(strict=True) if args.temp_root else None
    if args.recheck:
        for attempt in range(2):
            try:
                with tempfile.TemporaryDirectory(prefix="rusttorrent-import-space-", dir=temp_root or Path.cwd()) as directory:
                    exercise_recheck(app, Path(directory), args.theme, args.capture_recheck)
                return
            except VolumeChanged as error:
                if attempt:
                    raise
                print(f"{error}. Retrying once with a new temporary profile and capacity reading.", flush=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-import-space-", dir=temp_root) as directory:
        work = Path(directory)
        if args.wait_for_space:
            exercise_wait(app, work, args.capture_hold, args.capture_complete, args.capture_selection)
            return
        if args.sparse_reservation:
            exercise_sparse_reservations(app, work, args.capture_hold)
            return
        exercise_existing_payload(app, work / "complete")
        total = shutil.disk_usage(work).total
        # The live torrent has a chunk bitmap proportional to its logical size
        # even when almost everything is excluded. On a very large test disk,
        # inspect the full-size draft and exercise persistence on a small twin.
        review_only = total > 2 * (1 << 40)
        exercise(app, work / "oversized", total + (16 << 20), short=True, review_only=review_only, capture=args.capture)
        if review_only:
            exercise(app, work / "commit", 65536, short=False)
        print("Verified free-space warning, both size orders and recovery after deselection.")
        print(f"One paused transfer retained manifest index 1 ({SMALL} bytes) without reserving any payload.")
        # This profile commits the entire oversized selection. Size it from the
        # available capacity so large, mostly occupied test drives can run it too.
        large = shutil.disk_usage(work).free + (1 << 30)
        if large <= 2 * (1 << 40):
            exercise_held_transfer(app, work / "held", large, args.capture_hold)
            print("A space-limited transfer stayed paused across restart and a rejected resume; reducing the selection let it start.")
        elif args.capture_hold:
            raise RuntimeError("The full held-transfer test requires at most 2 TiB of free test space")
        else:
            print("Skipped the live held-transfer test on a volume with more than 2 TiB available.")


if __name__ == "__main__":
    main()
