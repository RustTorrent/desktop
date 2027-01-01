"""Optional Windows tray check. Keep this machine awake for one real 15-minute interval."""

import argparse
import ctypes
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import traceback

import smoke_windows_tray as tray
from smoke_windows_desktop import run_desktop


def verify(app, work, capture):
    tray.check_desktop()
    if not tray.user.SetThreadDpiAwarenessContext(-4):
        raise ctypes.WinError(ctypes.get_last_error())
    screen, area = tray.screen_geometry()
    anchor = (screen[2] - 1, screen[3] - 1)
    registered = tray.start_test_notification_area(icon_center=anchor)
    profile = work / "profile"
    config = profile / "session" / "bandwidth.json"
    config.parent.mkdir(parents=True)
    limits = dict(downloadKib=32, uploadKib=16, alternativeDownloadKib=8, alternativeUploadKib=4)
    schedule = dict(enabled=False, days=31, startMinute=540, endMinute=1080)
    config.write_text(json.dumps(dict(limits, alternative=False, schedule=schedule)), encoding="utf-8")
    original, modified = config.read_bytes(), config.stat().st_mtime_ns
    for name, value in [("language", "es"), ("native-updates", {"check": False, "install": False}),
                        ("library-view", {"close_to_tray": True, "desktop_notifications": False})]:
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")

    with app.open("rb") as file:
        evidence = dict(sha256=hashlib.file_digest(file, "sha256").hexdigest(), work=area, samples=[])
    if capture:
        capture.mkdir(parents=True, exist_ok=True)

    def unchanged():
        if config.stat().st_mtime_ns != modified or config.read_bytes() != original:
            raise AssertionError("Using a temporary profile rewrote the saved speed settings")

    def record(stage, **details):
        elapsed = round(time.monotonic() - started, 3) if started is not None else None
        local = datetime.now().astimezone().isoformat(timespec="milliseconds")
        evidence["samples"].append(dict(stage=stage, elapsed=elapsed, local=local, **details))
        if capture:
            report = capture / "tray-expiry.json"
            report.write_text(json.dumps(evidence, indent=2, ensure_ascii=False), encoding="utf-8")

    env = dict(os.environ, RUSTTORRENT_DATA_DIR=str(profile))
    with subprocess.Popen([str(app), "--startup-tray"], cwd=app.parent, env=env,
                          creationflags=subprocess.CREATE_NO_WINDOW) as process:
        try:
            pid = process.pid
            manager = tray.wait_for(lambda: next(iter(tray.windows(pid, title="RustTorrent")), None),
                                    "The test manager did not start", 20)
            if not registered.wait(8):
                raise RuntimeError("The test notification area did not receive an icon")
            tray.wait_for(lambda: not tray.user.IsWindowVisible(manager), "The manager did not hide")
            started = None
            temporary = None

            def hidden():
                if process.poll() is not None or tray.user.IsWindowVisible(manager):
                    raise AssertionError("The manager exited or appeared during the temporary profile")
                unchanged()

            def wait_until(seconds):
                # The engine should wake by itself. Keep every popup closed between samples.
                while (remaining := started + seconds - time.monotonic()) > 0:
                    hidden()
                    time.sleep(min(.5, remaining))
                hidden()

            def dismissed():
                tray.wait_for(lambda: not tray.windows(pid, class_name="#32768"), "The menu stayed open")
                hidden()

            def dismiss():
                tray.post(pid, manager, 0x1f)  # WM_CANCELMODE
                dismissed()

            def sample(stage, *, active=False, settle=False, show_child=True):
                def open_current():
                    hidden()
                    popup, menu = tray.open_menu(pid, manager, anchor=anchor)
                    labels = tray.labels(menu)
                    if settle and ("Finalizar perfil temporal" in labels) != active:
                        # The tray takes a snapshot. Only retry at the two async transitions.
                        dismiss()
                        return
                    return popup, menu, labels

                popup, menu, labels = tray.wait_for(open_current, f"{stage}: profile did not change", 3)
                bounds = tray.popup_geometry(popup, menu, anchor)
                tray.check_menu_bounds(stage, area, bounds)
                index, _, _ = tray.check_profile(menu, "Normal", str, "", limits, False,
                                                 temporary if active else None)
                child = None
                details = dict(menu=bounds, labels=labels)
                if show_child:
                    # Inspect the duration list before starting, then the saved Normal selection.
                    if stage == "before":
                        index -= 1
                    submenu = tray.user.GetSubMenu(menu, index)
                    child = tray.enter_submenu(pid, popup, index, submenu)
                    details["submenu"] = tray.popup_geometry(child, submenu, anchor)
                    tray.check_menu_bounds(stage + "-submenu", area, details["submenu"])
                record(stage, **details)
                if capture and child:
                    tray.capture_menus(capture / stage, "es", popup, child)
                hidden()
                return popup, child, labels

            _, child, normal = sample("before")
            option = tray.labels(tray.menu_for(child)).index("15 minutos")
            temporary = (15, time.time())
            started = time.monotonic()
            tray.activate(pid, child, option)
            dismissed()
            _, _, active = sample("active", active=True, settle=True)
            dismiss()
            # Leave time for the optional PowerShell capture before the last-second probe.
            wait_until(855)
            _, _, near = sample("near-expiry", active=True)
            dismiss()
            wait_until(899)
            _, _, last = sample("last-second", active=True, show_child=False)
            dismiss()
            if near != active or last != active:
                raise AssertionError("The deadline or active limits changed during the interval")
            wait_until(900.1)
            _, _, expired = sample("expired", settle=True)
            dismiss()
            popup, _, restored = sample("restored", show_child=False)
            if expired != normal or restored != normal:
                raise AssertionError("The original manual profile did not return automatically")
            tray.activate(pid, popup, restored.index("Salir"))
            if process.wait(timeout=12):
                raise RuntimeError("RustTorrent did not exit cleanly")
            unchanged()
            record("clean-exit")
        finally:
            if process.poll() is None:
                process.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--capture-directory", type=Path, help="Save native menus, timestamps and executable hash.")
    args = parser.parse_args()
    if args.worker:
        try:
            verify(args.app, args.worker, args.capture_directory)
        except Exception:
            (args.worker / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            raise
    else:
        options = ["--capture-directory", str(args.capture_directory.resolve())] if args.capture_directory else []
        print("Checking the 15-minute profile in real time on a private Windows desktop.", flush=True)
        with tempfile.TemporaryDirectory(prefix="rusttorrent-tray-expiry-") as folder:
            run_desktop(args.app.resolve(strict=True), Path(folder), Path(__file__), options=options, timeout=1020)
        print("The temporary limits expired with the manager hidden and the saved profile untouched.")
