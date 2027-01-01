"""Check that two private downloads cannot claim the same bytes on successive queue ticks."""

import argparse
import ctypes
from ctypes import wintypes
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_transfer_selection import NAMES


LABELS = {
    "running": "Esperando pares",
    "waiting": "Esperando espacio",
    "queued": "En cola",
    "short": "Faltan al menos {0} en la unidad de destino.",
    "paused": "En pausa",
    "held": "En pausa por espacio",
    "pause": "Pausar",
    "resume": "Reanudar",
    "cancel": "Cancelar espera",
    "remove": "Quitar transferencia…",
    "force": "Descargar ahora",
    "files": "Elegir archivos…",
    "caption": "Elegir archivos",
    "detach": "Separar diálogo en una ventana",
    "sort": "Ordenar por {0}",
    "filename": "Nombre",
    "all": "Todos los archivos",
    "select": "Seleccionar {0}",
    "fits": "Hay espacio para esta selección y las descargas activas.",
    "fits_alone": "La selección cabe en el destino.",
    "empty": "Elige al menos un archivo.",
    "discard": "Cancelar",
    "save": "Guardar",
    "free": "{0} libres en el destino",
    "shared": "Otras descargas necesitan {0}. Faltan {1} para completar todas.",
}


class FileInformation(ctypes.Structure):
    _fields_ = [
        ("attributes", wintypes.DWORD), ("created", wintypes.FILETIME),
        ("accessed", wintypes.FILETIME), ("written", wintypes.FILETIME),
        ("volume", wintypes.DWORD), ("size_high", wintypes.DWORD), ("size_low", wintypes.DWORD),
        ("links", wintypes.DWORD), ("index_high", wintypes.DWORD), ("index_low", wintypes.DWORD),
    ]


def identity(folder):
    """Use the same volume serial and file index as the Windows storage guard."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    open_dir = kernel.CreateFileW
    open_dir.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                         wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    open_dir.restype = wintypes.HANDLE
    info = FileInformation()
    kernel.GetFileInformationByHandle.argtypes = [wintypes.HANDLE, ctypes.POINTER(FileInformation)]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    handle = open_dir(str(folder), 0x80, 1 | 2 | 4, None, 3, 0x02000000 | 0x00200000, None)
    if handle == wintypes.HANDLE(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        if not kernel.GetFileInformationByHandle(handle, ctypes.byref(info)):
            raise ctypes.WinError(ctypes.get_last_error())
        return [info.volume, info.index_high << 32 | info.index_low]
    finally:
        kernel.CloseHandle(handle)


def available_bytes(folder):
    """Use the caller's quota, which can be smaller than total free space."""
    quota = ctypes.c_ulonglong()
    query = ctypes.WinDLL("kernel32", use_last_error=True).GetDiskFreeSpaceExW
    query.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_ulonglong),
                      wintypes.LPVOID, wintypes.LPVOID]
    if not query(str(folder), ctypes.byref(quota), None, None):
        raise ctypes.WinError(ctypes.get_last_error())
    return quota.value


def labels(language, length):
    # The first transfer has no verified pieces. Its outstanding cost must match
    # its entire payload even when the second transfer's selection is edited.
    power, unit = next((i, unit) for i, unit in enumerate(("MiB", "GiB", "TiB"), 2)
                       if length < 1024 ** (i + 1))
    number = f"{length / 1024**power:.1f}"
    if language != "en":
        number = number.replace(".", ",")
    if language == "es":
        result = LABELS.copy()
    else:
        locales = Path(__file__).resolve().parents[1] / "src-tauri" / "locales"
        catalog = dict(line.split("\t", 1) for path in locales.glob(f"*.{language}.tsv")
                       for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        result = {key: catalog[value] for key, value in LABELS.items()}
        unit = catalog[unit]
    result["shared"] = result["shared"].replace("{0}", f"{number} {unit}")
    return result


def prepare(work, args):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    # Size metadata only. No payload, peer, announce URL or preallocation.
    # Normally both selections fit individually but not together. In the
    # one-slot and live edit cases the second manifest alone exceeds the quota.
    free = available_bytes(work)
    piece = 8 * 1024**2
    length = min(free * 2 // 3, 2 * 1024**4 - piece)
    if not 64 * 1024**2 <= free < 2 * length:
        raise RuntimeError("Choose a temporary volume with between 64 MiB and 4 TiB free")
    rows = {}
    guards = {}
    for index, name in enumerate(NAMES[:2]):
        oversized = (args.full_queue or args.live_draft) and index == 1
        size = free + (1 << 30) if oversized else length
        # Leave enough selected to expose a double charge for the occupied
        # slot. The smaller selection fits by itself, never alongside row 0.
        sample = length if oversized else piece
        count = (size + piece - 1) // piece
        info = {
            b"name": name.encode(), b"private": 1, b"piece length": piece, b"pieces": bytes(count * 20),
            b"files": [
                {b"length": sample, b"path": [b"sample.bin"]},
                {b"length": size - sample, b"path": [b"payload.bin"]},
            ],
        }
        digest = hashlib.sha1(bencode(info)).hexdigest()
        (session / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
        folder = profile / "downloads" / digest
        folder.mkdir(parents=True)
        guards[digest] = identity(folder)
        rows[str(index)] = {"info_hash": digest, "output_folder": str(folder), "is_paused": True,
                            "paused_for_space": True, "trackers": []}
    order = list(guards)
    policy = {"limit": 2, "order": order, "active": order[:1], "space_guards": guards}
    if args.full_queue:
        # Simulate a failed promotion. The oversized row gets the first
        # attempt, then the ordinary transfer keeps the only available slot.
        rows["0"].update(is_paused=False, paused_for_space=False)
        policy = {"limit": 1, "order": order, "active": order[1:], "space_guards": {order[1]: guards[order[1]]}}
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    (session / "download-queue.json").write_text(json.dumps(policy), encoding="utf-8")
    (profile / "language.json").write_text(json.dumps(args.language), encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    (profile / "library-view.json").write_text(json.dumps({
        "theme": args.theme, "desktop_notifications": False, "close_to_tray": False,
    }), encoding="utf-8")
    case = {"labels": labels(args.language, length), "names": NAMES[:2],
            "cancel": args.cancel, "menu_cancel": args.menu_cancel,
            "toolbar_cancel": args.toolbar_cancel, "full": args.full_queue, "live": args.live_draft}
    if args.full_queue or args.live_draft:
        # In the live edit the saved selection exceeds the drive on its own.
        case["labels"]["fits"] = case["labels"]["fits_alone"]
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
    return rows


def check_saved(work, rows, cancel, full_queue):
    session = work / "profile" / "session"
    saved = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]
    queue = json.loads((session / "download-queue.json").read_text(encoding="utf-8"))
    expected = [] if cancel else [rows["1"]["info_hash"]]
    assert queue["limit"] == (1 if full_queue else 2)
    assert queue["order"] == expected and queue["active"] == expected
    if full_queue and not cancel:
        assert saved["1"]["only_files"] == [0]
    assert not queue.get("space_guards")
    assert set(saved) == set(rows)
    for index, row in saved.items():
        assert row["info_hash"] == rows[index]["info_hash"]
        assert row["is_paused"] == (index == "0" or cancel)
        assert bool(row.get("paused_for_space")) == (index == "1" and cancel)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    parser.add_argument("--cancel", action="store_true", help="Cancel in the inspector before releasing the first slot")
    methods = parser.add_mutually_exclusive_group()
    methods.add_argument("--menu-cancel", action="store_true", help="Cancel via Shift+F10 on the waiting row")
    methods.add_argument("--toolbar-cancel", action="store_true", help="Cancel with the main toolbar button")
    parser.add_argument("--full-queue", action="store_true", help="Keep a disk wait visible behind an occupied slot")
    parser.add_argument("--live-draft", action="store_true",
                        help="Pause and restart a sibling while editing an oversized download in a separate window")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    if args.live_draft and (args.full_queue or args.menu_cancel or args.toolbar_cancel or args.cancel):
        parser.error("--live-draft runs its own two-slot cancellation scenario")
    if args.live_draft or args.menu_cancel or args.toolbar_cancel:
        args.cancel = True
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-shared-space-") as temp:
        work = Path(temp)
        rows = prepare(work, args)

        def check_empty():
            for row in rows.values():
                for path in Path(row["output_folder"]).rglob("*"):
                    if path.is_file() and path.stat().st_size:
                        raise RuntimeError("The private fixture unexpectedly wrote a payload")

        try:
            helpers = ("smoke_windows_transfer_rows.ps1",)
            if args.menu_cancel:
                helpers += ("smoke_windows_transfer_queue_order.ps1",)
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), timeout=120, tick=check_empty, helpers=helpers)
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                variant = "cancel" if args.cancel else "resume"
                if args.menu_cancel:
                    variant = "menu-cancel"
                elif args.toolbar_cancel:
                    variant = "toolbar-cancel"
                if args.live_draft:
                    variant = "live"
                elif args.full_queue:
                    variant = "full-" + variant
                for source in work.glob("shared-*.png"):
                    name = f"{args.language}-{args.theme}-{variant}-{source.name}"
                    shutil.copyfile(source, args.capture_directory / name)
            check_empty()
        check_saved(work, rows, args.cancel, args.full_queue)
        if args.live_draft:
            saved = json.loads((work / "profile/session/session.json").read_bytes())["torrents"]["1"]
            if saved.get("only_files") is not None and sorted(saved["only_files"]) != [0, 1]:
                raise RuntimeError("Discarding the draft changed the saved file selection")
            times = json.loads((work / "estimate-ms.json").read_bytes())
            if not all(0 < times[key] < 10_000 for key in ("pause", "resume")):
                raise RuntimeError(f"Estimate failed to follow the other transfer before the next poll: {times}")
            print(f"Toolbar click to updated estimate in the detached picker, including UI Automation sampling: "
                  f"pause {times['pause']} ms, resume {times['resume']} ms.")
    print(f"Verified shared-volume admission, controls and saved intent ({args.language}, {args.theme}).")


if __name__ == "__main__":
    main()
