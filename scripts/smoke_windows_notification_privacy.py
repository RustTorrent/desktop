"""Check the text RustTorrent sends to an isolated Windows notification area."""

import argparse
from contextlib import ExitStack
import ctypes
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import traceback

from smoke_seek_fixture import PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import FILES, PIECES_PER_FILE, PriorityFixture
from smoke_windows_tray import (activate, check_desktop, check_menu_bounds, enter_submenu, labels, open_menu,
                                popup_geometry, post, screen_geometry, start_test_notification_area, user,
                                wait_for, windows)
from smoke_windows_tray_activity import TIP_END, decode_tray_tip


def open_history(pid, manager):
    """A completion is reachable from the tray even with Windows alerts turned off."""
    screen, work = screen_geometry()
    corner = (screen[2] - 1, screen[3] - 1)

    def dismiss():
        post(pid, manager, 0x1f)
        wait_for(lambda: not windows(pid, class_name="#32768"), "Tray menu did not close")

    def menu_with(caption):
        popup, menu = open_menu(pid, manager, anchor=corner)
        entries = labels(menu)
        if any("Atlas de costa" in text for text in entries):
            raise AssertionError("The menu exposed a transfer name")
        check_menu_bounds("history", work, popup_geometry(popup, menu, corner))
        if entries[-1] != "Salir":
            raise AssertionError("Quit is missing at the end of the menu")
        if caption in entries:
            return popup, menu, entries
        # An open native menu keeps its original labels until dismissed.
        dismiss()

    unread = "Notificaciones\t1 sin leer"
    popup, menu, entries = wait_for(lambda: menu_with(unread), "Missing unread count")
    # The unread entry moves the profile row down. Check the child at its new anchor.
    index = next(i for i, label in enumerate(entries) if label.startswith("Perfil de velocidad\t"))
    submenu = user.GetSubMenu(menu, index)
    child = enter_submenu(pid, popup, index, submenu)
    check_menu_bounds("history-profiles", work, popup_geometry(child, submenu, corner))
    dismiss()
    popup, _, entries = wait_for(lambda: menu_with(unread), "Opening profiles marked the notification read")
    activate(pid, popup, entries.index(unread))
    wait_for(lambda: user.IsWindowVisible(manager) and not windows(pid, class_name="#32768"),
             "The notification shortcut did not reveal the library")
    popup, _, entries = wait_for(lambda: menu_with("Notificaciones"), "The revealed notification stayed unread")
    activate(pid, popup, entries.index("Salir"))


def verify(app, work, mode):
    check_desktop()
    if not user.SetThreadDpiAwarenessContext(-4):
        raise ctypes.WinError(ctypes.get_last_error())
    completion = threading.Event()
    named = threading.Event()
    private = threading.Event()
    packets = []

    def observe(packet):
        packets.append(packet[:TIP_END])
        if "Atlas de costa".encode("utf-16le") in packet:
            named.set()
        if "Abre RustTorrent para ver la transferencia.".encode("utf-16le") in packet:
            private.set()
        if "Descarga completada".encode("utf-16le") in packet:
            completion.set()

    registered = start_test_notification_area(observe)
    with ExitStack() as cleanup:
        fixture = PriorityFixture(work, cleanup)
        session = json.loads(fixture.session.read_text(encoding="utf-8"))
        session["torrents"]["0"].update(is_paused=False, only_files=[0])
        fixture.session.write_text(json.dumps(session), encoding="utf-8")
        view = {"close_to_tray": True, "desktop_notifications": mode != "muted"}
        if mode != "default":
            view["notification_transfer_names"] = True
        (fixture.profile / "library-view.json").write_text(json.dumps(view), encoding="utf-8")
        env = {**os.environ, "RUSTTORRENT_DATA_DIR": str(fixture.profile)}
        with subprocess.Popen([str(app), "--startup-tray"], cwd=app.parent, env=env,
                              creationflags=subprocess.CREATE_NO_WINDOW) as process:
            try:
                manager = wait_for(lambda: next(iter(windows(process.pid, title="RustTorrent")), None),
                                   "The test manager did not start", 25)
                if not registered.wait(10) or not fixture.requested.wait(20):
                    raise RuntimeError("The test tray or local transfer did not start")
                # Keep the transfer active over an entire hidden-library sampling interval.
                time.sleep(4)
                fixture.gate.set()
                path = fixture.folder / FILES[0]
                expected = fixture.payload[:PIECES_PER_FILE * PIECE]
                wait_for(lambda: path.is_file() and path.read_bytes() == expected,
                         "The selected file did not match the local peer", 20)
                if mode == "muted":
                    if completion.wait(7) or named.is_set() or private.is_set():
                        raise RuntimeError("A muted transfer sent a Windows notification")
                else:
                    if not completion.wait(20):
                        raise RuntimeError("Windows did not receive a completion notification")
                    if named.is_set() != (mode == "named") or private.is_set() != (mode == "default"):
                        raise RuntimeError(f"Unexpected shell notification preview in {mode} mode")
                open_history(process.pid, manager)
                if process.wait(timeout=12):
                    raise RuntimeError("The test manager did not exit cleanly")
                tips = [event[1] for packet in packets
                        if (event := decode_tray_tip(packet, manager, muted=mode == "muted"))]
                if any("Atlas de costa" in tip or str(fixture.folder) in tip for tip in tips):
                    raise RuntimeError("Notification preferences exposed a name in the tooltip")
                if not any("Completadas 1" in tip for tip in tips):
                    raise RuntimeError("The tray did not report the completed transfer")
            finally:
                if process.poll() is None:
                    process.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--mode", choices=("default", "named", "muted"))
    args = parser.parse_args()
    if args.worker:
        try:
            verify(args.app, args.worker, args.mode)
        except Exception:
            (args.worker / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            raise
    else:
        for mode in ([args.mode] if args.mode else ("default", "named", "muted")):
            with tempfile.TemporaryDirectory(prefix="rusttorrent-notification-") as directory:
                run_desktop(args.app.resolve(strict=True), Path(directory), Path(__file__), ["--mode", mode])
            print(f"Verified {mode} Windows notification delivery.", flush=True)
