"""Verify group pause, resume, removal, limits or download order in a disposable Windows library."""

import argparse
import ctypes
from ctypes import wintypes
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile
import time

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


NAMES = ("Atlas norte", "Bruma sur", "Costa este", "Delta oeste")
REMOVAL_NAMES = ("Delta oeste", "Bruma sur", "Costa este", "Atlas norte")
SCROLL_NAMES = (*REMOVAL_NAMES, "Estuario", "Faro verde", "Ría roja")
INITIAL = (False, True, False, True)
# The first transfer has non-integral KiB/s rates in both directions. A blank
# field must preserve every byte even if another rate changed in this edit.
INITIAL_LIMITS = ((32813, 997), (131072, 2048), (98304, 7168), (65536, 15360))
QUEUE_NAMES = (*NAMES, "Estuario", "Baliza manual")
QUEUE_INITIAL = (0, 3, 2, 1, 4)
QUEUE_RAISED = (3, 0, 1, 2, 4)
QUEUE_FINAL = (3, 0, 2, 4, 1)
# The guide shows the third download and one manually paused transfer.
# Sort their names above the splitter in the smallest Windows library.
QUEUE_PREVIEW_NAMES = ("Faro norte", "Bruma sur", "Costa este", "Baliza manual")
QUEUE_PREVIEW = (0, 2, 1)
QUEUE_PREVIEW_MOVED = (0, 1, 2)
QUEUE_MENU_LABELS = (
    "Puesto {0} de {1}", "En pausa",
    "Pausar selección", "Reanudar selección", "{0} transferencias seleccionadas", "Orden de descarga",
    "Mover al principio", "Subir un puesto", "Bajar un puesto", "Mover al final", "{0} de {1} con puesto en la cola",
)
REMOVAL_LABELS = (
    "Pausar selección", "{0} transferencias seleccionadas", "Quitar transferencias…", "Quitar", "Quitar transferencia",
    "Quitar transferencias", "Quitar de la biblioteca y conservar archivos", "Eliminar también los archivos del disco",
    "Los archivos permanecerán en su carpeta actual.", "Los archivos se eliminarán de forma permanente.",
    "Eliminar archivos", "Cancelar", "Separar diálogo en una ventana", "Ajustes",
)


def prepare(work, with_files=False, queue_order=False, preview_language=None, removal_theme="light", scroll=False,
            layout_language=None, limits=False):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    torrents = {}
    files = {}
    names = NAMES
    if queue_order:
        names = QUEUE_PREVIEW_NAMES if preview_language else QUEUE_NAMES
        (work / "queue-names.json").write_text(json.dumps(names), encoding="utf-8")
    elif with_files:
        names = SCROLL_NAMES if scroll else REMOVAL_NAMES
    paused_flags = tuple(i != 0 if queue_order else INITIAL[i % len(INITIAL)] for i in range(len(names)))
    for index, (name, paused) in enumerate(zip(names, paused_flags, strict=True)):
        kib = {3: 32, 6: 64}.get(index, 16) if with_files else 16
        payload = bytes([index + 1]) * (kib * 1024)
        info = {
            b"name": name.encode(), b"private": 1, b"length": len(payload),
            b"piece length": len(payload), b"pieces": hashlib.sha1(payload).digest(),
        }
        if queue_order or limits:
            # Each download has its own library name. Its file inspector should
            # never shadow that name when querying the library row via Windows UIA.
            del info[b"length"]
            info[b"files"] = [{b"length": len(payload) // 2, b"path": [leaf]} for leaf in (b"one.bin", b"two.bin")]
        digest = hashlib.sha1(bencode(info)).hexdigest()
        (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
        folder = profile / "downloads" / digest
        if with_files:
            folder = profile / "downloads" / ("Sur", "Oeste", "Este", "Norte", "Centro", "Costa", "Ría")[index] / "Archivo" / digest
        folder.mkdir(parents=True)
        if with_files:
            files[folder / name] = payload
            files[folder / "unlisted.txt"] = f"Unlisted sibling of {name}\n".encode()
        torrents[str(index)] = {
            "info_hash": digest, "output_folder": str(folder), "is_paused": paused, "trackers": [],
        }
        if limits:
            down, up = INITIAL_LIMITS[index]
            torrents[str(index)]["ratelimits"] = {"download_bps": down, "upload_bps": up}
    for path, data in files.items():
        path.write_bytes(data)
    language = preview_language or layout_language or "es"
    labels = {}
    if language != "es":
        locales = Path(__file__).resolve().parents[1] / "src-tauri/locales"
        labels = dict(line.split("\t", 1) for line in
                      (locales / f"desktop.{language}.tsv").read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    if with_files:
        def usage(count, kib):
            unit = labels.get("KiB", "KiB")
            value = f"{kib}{'.' if language == 'en' else ','}0 {unit}"
            source = "{0} archivo en disco · {1}" if count == 1 else "{0} archivos en disco · {1}"
            return labels.get(source, source).format(count, value)

        order = sorted(range(len(names)), key=names.__getitem__) if scroll else (3, 0)
        inventory = []
        kib_total = 0
        for i in order:
            folder = Path(torrents[str(i)]["output_folder"])
            kib = len(files[folder / names[i]]) // 1024
            inventory.append({"name": names[i], "folder": str(folder), "usage": usage(1, kib)})
            kib_total += kib
        (work / "removal.json").write_text(json.dumps({
            "names": names, "theme": removal_theme, "inventory": inventory,
            "total": usage(len(order), kib_total),
        }), encoding="utf-8")
    (session / "session.json").write_text(json.dumps({"torrents": torrents}), encoding="utf-8")
    if queue_order:
        policy = queue_policy(torrents, QUEUE_PREVIEW if preview_language else QUEUE_INITIAL)
        (session / "download-queue.json").write_text(json.dumps(policy), encoding="utf-8")
    (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    (profile / "library-view.json").write_text(json.dumps({
        "theme": "dark" if preview_language else removal_theme, "desktop_notifications": False, "close_to_tray": False,
    }), encoding="utf-8")
    if preview_language or layout_language:
        keys = QUEUE_MENU_LABELS if preview_language else REMOVAL_LABELS
        exported = {key: (key if language == "es" else labels[key]) for key in keys}
        (work / "labels.json").write_text(json.dumps(exported), encoding="utf-8")
    return torrents, files


def queue_policy(torrents, order):
    return {"limit": 1, "order": [torrents[str(i)]["info_hash"] for i in order],
            "active": [torrents["0"]["info_hash"]]}


def check_files(files, deleted):
    for path, data in files.items():
        if path in deleted:
            if path.exists():
                raise RuntimeError(f"Removed torrent file is still present: {path.name}")
        elif not path.is_file() or path.read_bytes() != data:
            raise RuntimeError(f"Missing or changed fixture file: {path.parent.name}/{path.name}")


def read_shared_json(path, *, require_closed_writer=False):
    # A normal Python reader on Windows denies FILE_SHARE_DELETE, which would
    # block the atomic replacement this observer is supposed to measure.
    import msvcrt
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    open_file = kernel.CreateFileW
    open_file.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                          wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    open_file.restype = wintypes.HANDLE
    # Omitting FILE_SHARE_WRITE rejects a stage that Rust is still writing.
    share = 1 | 4 if require_closed_writer else 1 | 2 | 4
    handle = open_file(str(path), 0x80000000, share, None, 3, 0x80, None)
    if handle == wintypes.HANDLE(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        fd = msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
    except OSError:
        kernel.CloseHandle(wintypes.HANDLE(handle))
        raise
    with os.fdopen(fd, "rb") as stream:
        return json.load(stream)


def wait_for_queue_stage(work, directory, existing, expected):
    # NamedTempFile uses a random name in the policy directory. A concurrent
    # session save or an old scratch file cannot stand in for this exact move.
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        for path in directory.glob(".tmp*"):
            if path in existing:
                continue
            try:
                if read_shared_json(path, require_closed_writer=True) == expected:
                    return path.stat()
            except (FileNotFoundError, PermissionError):
                continue  # Still open for writing, or another save already finished.
        if (work / "error.txt").exists():
            raise RuntimeError((work / "error.txt").read_text(encoding="utf-8-sig"))
        time.sleep(.002)
    raise TimeoutError("No closed staging file for the single Move up command while the reader was open")


def check_brief_queue_reader(work, policy, original):
    expected = queue_policy(original, QUEUE_RAISED)
    # Stay in this supervisor callback until the worker's one invocation has
    # staged the move. Returning to the normal 100 ms tick can miss a short retry.
    with policy.open("rb") as reader:  # Intentionally deny replacement.
        if json.load(reader) != queue_policy(original, QUEUE_INITIAL):
            raise RuntimeError("The accepted queue was not restored before the brief reader test")
        existing = set(policy.parent.glob(".tmp*"))
        (work / "queue-reader.ready").touch()
        staged = wait_for_queue_stage(work, policy.parent, existing, expected)

    # A later repair can rewrite the old policy. Require this very file and
    # its complete order, occupied slot and limit before the next shortcut.
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            if os.path.samestat(staged, policy.stat()) and read_shared_json(policy) == expected:
                (work / "queue-reader.checked").touch()
                print("Verified one Move up command committed the original staged queue after reader release.", flush=True)
                return
        except (FileNotFoundError, PermissionError):
            pass  # Windows may still be replacing the policy.
        time.sleep(.01)
    raise RuntimeError("The single Move up command did not commit its staged queue after the reader closed")


def check_session(work, expected):
    saved = read_shared_json(work / "profile/session/session.json")["torrents"]
    states = {row["info_hash"]: row["is_paused"] for row in saved.values()}
    if len(saved) != len(expected) or states != expected:
        raise RuntimeError("Persisted transfer identities or pause states differ from the expected library")


def limit_steps(theme, retry=False):
    # Each theme exercises a different direction while leaving the other mixed.
    rates = list(INITIAL_LIMITS)
    yield "cancelled", rates.copy()
    if retry:
        yield "failed", rates.copy()
    for index in (0, 3):
        down, up = rates[index]
        rates[index] = (72 * 1024, up) if theme == "light" else (down, 23 * 1024)
    yield "saved", rates.copy()
    yield "reopened", rates.copy()
    for index in (0, 3):
        rates[index] = (72 * 1024, 0) if theme == "light" else (0, 23 * 1024)
    yield "profile", rates.copy()
    rates[0] = rates[3] = (0, 0)
    yield "reset", rates
    yield "restarted", rates


def observe_limits(work, session_file, original, steps):
    # The UI worker waits at each checkpoint. Read by hash rather than row
    # number, which can change across a restart or a different table sort.
    if steps:
        stage = next(iter(steps))
        request = work / f"{stage}.request"
        if not request.exists():
            return
        expected = steps[stage]
        try:
            saved = read_shared_json(session_file)["torrents"]
        except (PermissionError, FileNotFoundError):
            return
        by_hash = {row["info_hash"]: row for row in saved.values()}
        if len(saved) != len(original) or set(by_hash) != {row["info_hash"] for row in original.values()}:
            raise RuntimeError(f"Transfer identities changed at {stage}")
        rates = []
        for index, row in original.items():
            transfer = by_hash[row["info_hash"]]
            if transfer["is_paused"] != row["is_paused"]:
                raise RuntimeError(f"Pause state changed for {NAMES[int(index)]} at {stage}")
            limits = transfer.get("ratelimits") or {}
            rates.append(tuple(limits.get(key) or 0 for key in ("download_bps", "upload_bps")))
        if rates != expected:
            if time.time() - request.stat().st_mtime < 4:
                return
            raise RuntimeError(f"At {stage} saved byte rates are {rates}, expected {expected}")
        with (work / "limits.jsonl").open("a", encoding="utf-8") as log:
            log.write(json.dumps({"stage": stage, "bytesPerSecond": dict(zip(NAMES, rates, strict=True))}) + "\n")
        del steps[stage]
        (work / f"{stage}.checked").touch()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--remove", choices=("keep", "delete"),
                      help="cancel group removal, then confirm while keeping or deleting the listed files")
    mode.add_argument("--removal-scroll", action="store_true", help="scroll a seven-transfer inventory, cancel and restart")
    mode.add_argument("--removal-layout", nargs="?", const="es", choices=("es", "en", "fr"),
                      help="measure Keep and Delete in attached and detached single and group confirmations")
    mode.add_argument("--queue-order", action="store_true",
                      help="reorder disjoint and mixed selections, then restart and check their queue positions")
    mode.add_argument("--limits", nargs="?", const="light", choices=("light", "dark"),
                      help="edit group limits, check saved rates, then restart the isolated library")
    parser.add_argument("--retry-save", action="store_true",
                        help="verify a blocked group limit draft or both persistent and brief queue file conflicts")
    mode.add_argument("--queue-menu-preview", choices=("es", "en", "fr"), metavar="LANG",
                      help="capture the compact toolbar and verify the guide's mixed selection in a test library")
    parser.add_argument("--capture", type=Path,
                        help="save the group and additional compact views for removal and queue order")
    parser.add_argument("--removal-theme", choices=("light", "dark"), help="theme for both removal confirmations")
    parser.add_argument("--hold-session-reader", action="store_true",
                        help="hold a reader without delete sharing until 30 ms after session.json.tmp appears")
    args = parser.parse_args()
    removing = bool(args.remove or args.removal_scroll or args.removal_layout)
    if args.removal_theme and not removing:
        parser.error("--removal-theme requires a removal scenario")
    if args.hold_session_reader and args.remove != "keep":
        parser.error("--hold-session-reader requires --remove keep")
    if args.retry_save and not (args.limits or args.queue_order):
        parser.error("--retry-save requires --limits or --queue-order")
    if args.capture:
        args.capture.parent.mkdir(parents=True, exist_ok=True)
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-transfer-selection-") as directory:
        work = Path(directory)
        queue = bool(args.queue_order or args.queue_menu_preview)
        original, files = prepare(work, with_files=removing, queue_order=queue, preview_language=args.queue_menu_preview,
                                  removal_theme=args.removal_theme or args.limits or "light", scroll=args.removal_scroll,
                                  layout_language=args.removal_layout, limits=bool(args.limits))
        initial = {row["info_hash"]: row["is_paused"] for row in original.values()}
        selected = (0, 3)
        survivors = {row["info_hash"] for i, row in original.items() if int(i) not in selected}
        selected_files = {Path(original[str(i)]["output_folder"]) / REMOVAL_NAMES[i] for i in selected}
        persisted_at = None
        blocked_reader = None
        reader_released = False
        reader_opened_at = None
        session_file = work / "profile/session/session.json"
        limit_checks = dict(limit_steps(args.limits, args.retry_save)) if args.limits else {}
        phase_file = work / "phase.txt"
        last_phase = None
        queue_file = work / "profile/session/download-queue.json"
        queue_revision = None
        check_queue_reader = args.queue_order and args.retry_save

        def copy_limit_frames():
            if args.limits and args.capture:
                for frame in work.glob("limits*.png"):
                    suffix = frame.stem.removeprefix("limits")
                    shutil.copyfile(frame, args.capture.with_stem(args.capture.stem + suffix))

        def report_phase():
            nonlocal last_phase, queue_revision, persisted_at, blocked_reader, reader_released, reader_opened_at
            if limit_checks:
                observe_limits(work, session_file, original, limit_checks)
            if args.hold_session_reader and not reader_released and (work / "arm-reader").is_file():
                pending = session_file.with_suffix(".json.tmp")
                if blocked_reader is None:
                    if pending.exists():
                        raise RuntimeError("Session already has a staged replacement before confirming")
                    # This particular reader deliberately denies delete sharing.
                    blocked_reader = session_file.open("rb")
                    reader_opened_at = time.monotonic()
                    (work / "reader-ready").touch()
                elif pending.exists():
                    time.sleep(.030)
                    blocked_reader.close()
                    blocked_reader = None
                    reader_released = True
                elif time.monotonic() - reader_opened_at > 15:
                    raise RuntimeError("No staged index observed while holding the temporary reader")
            if queue:
                if (check_queue_reader and (work / "queue-reader.request").exists()
                        and not (work / "queue-reader.checked").exists()):
                    check_brief_queue_reader(work, queue_file, original)
                # Reordering changes the policy on disk but must not displace a running transfer.
                try:
                    revision = queue_file.stat().st_mtime_ns
                    if revision != queue_revision:
                        policy = read_shared_json(queue_file)
                        if policy["active"] != [original["0"]["info_hash"]]:
                            raise RuntimeError(f"Reordering displaced the active slot during {last_phase}")
                        queue_revision = revision
                except (PermissionError, FileNotFoundError):
                    pass  # Retry while Windows replaces the file.
            if phase_file.is_file():
                phase = phase_file.read_text()
                if phase and phase != last_phase:
                    print(phase, flush=True)
                    last_phase = phase
                    copy_limit_frames()
            if args.remove and (work / "cancelled").is_file() and not (work / "cancel-checked").exists():
                check_files(files, set())
                check_session(work, initial)
                (work / "cancel-checked").touch()
            if args.remove and persisted_at is None and (work / "cancel-checked").is_file():
                # Sample the persisted session and the payload independently of UI Automation.
                try:
                    stored = read_shared_json(work / "profile/session/session.json")
                    hashes = {row["info_hash"] for row in stored["torrents"].values()}
                    if hashes == survivors and all(path.is_file() == (args.remove == "keep") for path in selected_files):
                        persisted_at = time.time_ns() // 1_000_000
                except (PermissionError, FileNotFoundError):
                    pass

        try:
            options = ["-Capture"] if args.capture else []
            if args.remove:
                options.extend(["-RemoveMode", args.remove])
            if args.hold_session_reader:
                options.append("-HoldSessionReader")
            helpers = ["smoke_windows_transfer_rows.ps1"]
            if args.limits:
                options.extend(["-Limits", args.limits])
                helpers.append("smoke_windows_group_limits.ps1")
            if args.retry_save:
                options.append("-RetrySave")
            if removing:
                helpers.append("smoke_windows_group_removal.ps1")
            if args.removal_scroll:
                options.append("-RemovalScroll")
            if args.removal_layout:
                options.extend(["-RemovalLayout", args.removal_layout])
                helpers.append("smoke_windows_removal_layout.ps1")
            if queue:
                options.append("-QueueOrder")
                helpers.append("smoke_windows_transfer_queue_order.ps1")
            if args.queue_menu_preview:
                options.append("-Preview")
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=report_phase,
                        timeout=220 if args.queue_order or args.removal_layout or args.limits else 150, helpers=helpers)
        except (TimeoutError, RuntimeError) as error:
            detail = ""
            if queue:
                policy = json.loads(queue_file.read_text(encoding="utf-8"))
                names = QUEUE_PREVIEW_NAMES if args.queue_menu_preview else QUEUE_NAMES
                by_hash = {row["info_hash"]: names[int(i)] for i, row in original.items()}
                detail = "\nPersisted queue: " + ", ".join(by_hash[h] for h in policy["order"])
                if args.capture and (work / "queue-failed.png").is_file():
                    shutil.copyfile(work / "queue-failed.png", args.capture.with_stem(args.capture.stem + "-failed"))
            if removing and args.capture and (work / "removal-failed.png").is_file():
                shutil.copyfile(work / "removal-failed.png", args.capture.with_stem(args.capture.stem + "-failed"))
                session = work / "profile/session"
                state = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]
                staged = session / "session.json.tmp"
                snapshot = {"rows": {i: row["info_hash"] for i, row in state.items()},
                            "files": {str(p.relative_to(work)): p.is_file() for p in files},
                            "remaining_file_contents_match": all(not p.is_file() or p.read_bytes() == content
                                                                 for p, content in files.items()),
                            "journals": [p.name for p in (session / "removals").glob("*.json")],
                            "temporary_session": staged.exists(),
                            "reader_released_after_staging": reader_released,
                            "details": (work / "error.txt").read_text(encoding="utf-8-sig").replace(str(work), "[profile]")}
                if staged.is_file():
                    try:
                        snapshot["staged_ids"] = sorted(json.loads(staged.read_bytes())["torrents"])
                    except (ValueError, KeyError):
                        snapshot["staged_index_readable"] = False
                args.capture.with_suffix(".failure.json").write_text(json.dumps(snapshot, indent=2, ensure_ascii=False),
                                                                    encoding="utf-8")
            if args.remove and (work / "removal-geometry.jsonl").is_file():
                detail += "\n" + (work / "removal-geometry.jsonl").read_text(encoding="utf-8-sig")
            raise RuntimeError(f"{error}\nLast phase: {last_phase or 'startup'}{detail}") from error
        finally:
            if blocked_reader is not None:
                blocked_reader.close()
            if args.limits and args.capture:
                copy_limit_frames()
                if (work / "limits.jsonl").is_file():
                    shutil.copyfile(work / "limits.jsonl", args.capture.with_suffix(".jsonl"))
                if (work / "limits-layout.jsonl").is_file():
                    shutil.copyfile(work / "limits-layout.jsonl", args.capture.with_suffix(".geometry.jsonl"))
            if args.removal_layout and args.capture:
                for frame in work.glob("layout-*.png"):
                    target = args.capture if frame.stem == "layout-single-attached-keep" else args.capture.with_stem(
                        args.capture.stem + frame.stem.removeprefix("layout"))
                    shutil.copyfile(frame, target)
                if (work / "layout.jsonl").is_file():
                    shutil.copyfile(work / "layout.jsonl", args.capture.with_suffix(".geometry.jsonl"))
        if args.remove:
            if args.hold_session_reader and not reader_released:
                raise RuntimeError("The reader never overlapped the session-index replacement")
            if args.hold_session_reader:
                print("Released the non-sharing session reader 30 ms after observing the staged index.")
            if not (work / "cancel-checked").exists():
                raise RuntimeError("The cancellation check was skipped")
            check_files(files, selected_files if args.remove == "delete" else set())
            for i in selected:
                del initial[original[str(i)]["info_hash"]]
            check_session(work, initial)
            started_at, interactive, rows_gone = map(int, (work / "removal-times.csv").read_text().strip().split(","))
            if persisted_at is None or persisted_at < started_at:
                raise RuntimeError("Could not time the persisted session and file result after confirmation")
            print(f"Observed manager available by {interactive} ms, selected rows gone by {rows_gone} ms, "
                  f"session and files committed by {persisted_at - started_at} ms (sampled every 100 ms).")
        elif args.limits:
            if not (work / "restarted.checked").exists():
                raise RuntimeError("The group limit restart check was skipped")
            check_session(work, initial)
        elif args.removal_scroll or args.removal_layout:
            check_files(files, set())
            check_session(work, initial)
        elif queue:
            if check_queue_reader and not (work / "queue-reader.checked").exists():
                raise RuntimeError("The brief queue reader check was skipped")
            check_session(work, initial)
            saved = json.loads(queue_file.read_text(encoding="utf-8"))
            if saved != queue_policy(original, QUEUE_PREVIEW_MOVED if args.queue_menu_preview else QUEUE_FINAL):
                raise RuntimeError("Restart changed the final download order or the occupied slot")
        else:
            check_session(work, {row["info_hash"]: paused for row, paused in
                                 zip(original.values(), (False, True, True, False), strict=True)})
        if args.capture and not (args.removal_layout or args.limits):
            shutil.copyfile(work / ("group-scroll-bottom.png" if args.removal_scroll else "group.png"), args.capture)
            views = ("compact", "context") if args.queue_order else ()
            if args.removal_scroll:
                views = ("scroll-top",)
            if args.remove:
                views = ("attached", "compact", "attached-rows", "compact-rows", "descending-rows")
                shutil.copyfile(work / "removal-geometry.jsonl", args.capture.with_suffix(".geometry.jsonl"))
            for view in views:
                shutil.copyfile(work / f"group-{view}.png", args.capture.with_stem(f"{args.capture.stem}-{view}"))
    if args.remove:
        print(f"Verified cancellation and group removal ({args.remove}). Checked all four torrent files, "
              "four unlisted siblings and the two surviving transfers by hash after restarting.")
    elif args.limits:
        print("Verified group limits, cancellation, mixed rates, profile inheritance and reset after restart.")
    elif args.removal_layout:
        print(f"Verified Keep, Delete and Keep again in four removal views ({args.removal_layout}). "
              "All fixture contents and saved transfer identities were preserved.")
    elif args.removal_scroll:
        print("Verified the last of seven rows in the compact inventory, its 64 KiB payload and folder, the fixed "
              "footer and all fourteen fixture files after cancelling and restarting.")
    elif args.queue_menu_preview:
        print(f"Verified the 680 px {args.queue_menu_preview} menu and moved only the ranked transfer from third to second.")
    elif args.queue_order:
        print("Verified the toolbar, context menu, all four queue shortcuts, and the restored order of "
              "five downloads. The active slot and the manually paused sixth transfer were preserved.")
    else:
        print("Verified Ctrl/Shift activation through UI Automation. Pausing and resuming the selected "
              "transfers preserved the states and identities of the other library entries.")


if __name__ == "__main__":
    main()
