"""Open notifications and speed limits during playback and check what receives clicks."""

import argparse
import ctypes
from ctypes import wintypes as wt
import json
import os
from pathlib import Path
import subprocess
import tempfile
import traceback

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist
from smoke_windows_tray import (activate, check_desktop, labels, limits_item, open_menu, screen_geometry,
                                start_test_notification_area, user, wait_for, windows)


def prepare(work):
    # Windows PowerShell 5.1 needs the BOM to read translated labels and the playback clock.
    for name in ("smoke_windows_ui.ps1", "smoke_windows_transport.ps1", "smoke_windows_transfer_rows.ps1"):
        source = Path(__file__).with_name(name)
        (work / name).write_text(source.read_text(encoding="utf-8-sig"), encoding="utf-8-sig")
    digest = write_playlist(work, [("Tray.avi", solid_video((20, 40, 210)))], "Tray study")
    profile = work / "profile"
    session = profile / "session"
    session.mkdir()
    (session / f"{digest}.torrent").write_bytes((work / "Season.torrent").read_bytes())
    # The second entry has no metainfo. Its recovery notice is available before playback.
    torrents = {str(i): dict(info_hash=key, output_folder=str(profile / "downloads" / key),
                             is_paused=True, trackers=[]) for i, key in enumerate((digest, "ab" * 20))}
    (session / "session.json").write_text(json.dumps(dict(torrents=torrents)), encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":true,"desktop_notifications":false}')
    (profile / "viewing.json").write_text('{"reopen":"beginning","keep_controls_visible":true}')
    return profile


def controls(work, pid, manager, stage, pinned):
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    env = dict(os.environ, TRAY_PLAYER_PID=str(pid), TRAY_MANAGER=str(manager),
               TRAY_STAGE=stage, TRAY_PIN=str(int(pinned)))
    script = r"""
        $ErrorActionPreference = 'Stop'
        . ./smoke_windows_ui.ps1
        . ./smoke_windows_transport.ps1
        $app = Get-Process -Id ([int]$env:TRAY_PLAYER_PID)
        $windowHandle = [SmokeWindow]::Find($app.Id)
        if ($windowHandle.ToInt64() -ne [long]$env:TRAY_MANAGER) { throw 'Wrong manager' }
        $playerTitle = 'Tray.avi · RustTorrent'
        if ($env:TRAY_STAGE -eq 'dismiss-limits') {
            # The test desktop has no foreground shell. Activate the verified
            # manager only after checking the native hit targets under the player.
            . ./smoke_windows_transfer_rows.ps1
            $Work = (Get-Location).Path
            Invoke-Modified 0 -Activate {
                $null = Wait-Until 'download field focused' { (Named 'Bajada' -Actionable).Current.HasKeyboardFocus }
            }
            Invoke-Button 'Cancelar'
            $null = Wait-Until 'settings closed' { -not (Named 'Cancelar') }
        } elseif ($env:TRAY_STAGE -eq 'dismiss') {
            if ($env:TRAY_PIN -eq '1') { Invoke-Button 'Cerrar notificaciones' }
            else { [TrackerText]::Press($windowHandle, 27) }
            $null = Wait-Until 'history closed' { -not (Named 'Marcar todo como leído') }
        } elseif ($env:TRAY_STAGE -eq 'start') {
            Invoke-Button 'Tray study'
            Invoke-Button 'Archivos'
            Play-FileRow 'Tray.avi'
            $null = Wait-Until 'embedded playback' { (Named 'Pausar (Espacio)') -and (Playback-Time) -ge 1 }
            if ($env:TRAY_PIN -eq '1') {
                Invoke-Button 'Reproducir en una ventana separada'
                $null = Wait-Until 'player window' { [SmokeWindow]::FindTitle($app.Id,$playerTitle) -ne [IntPtr]::Zero }
                $windowHandle = [SmokeWindow]::FindTitle($app.Id,$playerTitle)
                Invoke-Button 'Mantener encima'
            }
        } else {
            if ($env:TRAY_STAGE -eq 'limits') {
                $null = Wait-Until 'speed limit editor' { (Named 'Bajada' -Actionable) -and (Named 'Cancelar') }
                $targets = 'Bajada','Subida','Cancelar'
            } else {
                $null = Wait-Until 'tray history' { Named 'Ver transferencias afectadas' }
                $targets = 'Todos','Pendientes','Ver transferencias afectadas','Marcar todo como leído',
                           'Cerrar notificaciones','Siguiente sin leer'
            }
            $points = foreach ($label in $targets) {
                $rect = (Named $label -Actionable).Current.BoundingRectangle
                if (!$rect -or $rect.IsEmpty) { throw "Missing bounds for $label" }
                if ($rect.Height -lt 31) { throw "Short tray destination control: $label" }
                [pscustomobject]@{x=[int]($rect.X+$rect.Width/2); y=[int]($rect.Y+$rect.Height/2)}
            }
            $windowHandle = [SmokeWindow]::FindTitle($app.Id,$playerTitle)
            $start = Playback-Time
            $null = Wait-Until 'video still advancing' { (Named 'Pausar (Espacio)') -and (Playback-Time) -gt $start }
            $points | ConvertTo-Json -Compress
        }
    """
    result = subprocess.run([str(shell), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
                             "-Command", script], cwd=work, env=env, timeout=55,
                            creationflags=subprocess.CREATE_NO_WINDOW, capture_output=True)
    if result.returncode:
        raise RuntimeError(result.stderr.decode("utf-8", errors="replace"))
    return result.stdout


def verify(app, work, pinned, limits):
    check_desktop()
    if not user.SetThreadDpiAwarenessContext(-4):
        raise ctypes.WinError(ctypes.get_last_error())
    user.GetWindowLongW.argtypes = [wt.HWND, ctypes.c_int]
    screen, _ = screen_geometry()
    anchor = (screen[2] - 1, screen[3] - 1)
    ready = start_test_notification_area(icon_center=anchor)
    env = dict(os.environ, RUSTTORRENT_DATA_DIR=str(prepare(work)))
    with subprocess.Popen([str(app), "--startup-tray"], cwd=app.parent, env=env,
                          creationflags=subprocess.CREATE_NO_WINDOW) as process:
        try:
            pid = process.pid
            manager = wait_for(lambda: next(iter(windows(pid, title="RustTorrent")), None), "No manager", 25)
            if not ready.wait(10):
                raise RuntimeError("Tray icon not registered")

            def player():
                return next(iter(windows(pid, title="Tray.avi · RustTorrent")), None)

            def topmost():
                return bool(user.GetWindowLongW(player(), -20) & 8)  # WS_EX_TOPMOST

            popup, menu = open_menu(pid, manager, anchor=anchor)
            activate(pid, popup, labels(menu).index("Mostrar RustTorrent"))
            wait_for(lambda: user.IsWindowVisible(manager), "The library did not open")
            controls(work, pid, manager, "start", pinned)
            before = player()
            if pinned:
                wait_for(topmost, "The player did not accept the pin")
            elif before:
                raise AssertionError("Expected embedded playback")
            popup, menu = open_menu(pid, manager, anchor=anchor)
            shortcut = limits_item(menu)
            unread = "Notificaciones\t1 sin leer"
            if labels(menu)[1:shortcut - 1] != [unread, "Usar Alternativo durante"]:
                raise AssertionError("Expected notifications and temporary speed before the profile submenu")
            activate(pid, popup, shortcut if limits else labels(menu).index(unread))
            current = wait_for(player, "Playback did not detach")
            points = json.loads(controls(work, pid, manager, "limits" if limits else "history", pinned))
            if topmost() or (before and before != current):
                raise AssertionError("The player covered the requested controls or its window was replaced")
            for point in points:
                if user.WindowFromPoint(wt.POINT(**point)) != manager:
                    raise AssertionError(f"The control at {point} is covered")
            # Let the library consume Escape or the close action before opening another menu.
            controls(work, pid, manager, "dismiss-limits" if limits else "dismiss", pinned)
            if pinned:
                wait_for(topmost, "Closing the tray destination lost the pin")
                if player() != before:
                    raise AssertionError("Restoring the pin replaced the player window")
            popup, menu = open_menu(pid, manager, anchor=anchor)
            if (unread if limits else "Notificaciones") not in labels(menu):
                raise AssertionError("Only opening the history should mark the notification read")
            activate(pid, popup, labels(menu).index("Salir"))
            if process.wait(timeout=15):
                raise RuntimeError("The player did not exit cleanly")
        finally:
            if process.poll() is None:
                process.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--pinned", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--limits", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.worker:
        try:
            verify(args.app, args.worker, args.pinned, args.limits)
        except Exception:
            (args.worker / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            raise
    else:
        for target in ("notifications", "limits"):
            for mode in ("embedded", "pinned"):
                options = ["--pinned"] if mode == "pinned" else []
                if target == "limits":
                    options.append("--limits")
                with tempfile.TemporaryDirectory(prefix="rusttorrent-tray-player-") as directory:
                    run_desktop(args.app.resolve(strict=True), Path(directory), Path(__file__), options)
                print(f"Verified clickable {target} during {mode} playback.", flush=True)
