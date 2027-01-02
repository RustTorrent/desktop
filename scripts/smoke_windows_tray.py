"""Exercise RustTorrent's native tray menu on an isolated Windows desktop."""

import argparse
import ctypes
from ctypes import wintypes as wt
from datetime import datetime, timedelta
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time
import traceback

from smoke_windows_desktop import run_desktop


DURATIONS = ((15, "15 minutos"), (60, "1 hora"), (120, "2 horas"))

user = ctypes.WinDLL("user32", use_last_error=True)
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
enum_proc = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
user.EnumWindows.argtypes = [enum_proc, wt.LPARAM]
user.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
user.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
user.GetWindowTextW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
user.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user.SendMessageTimeoutW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM, wt.UINT, wt.UINT,
                                     ctypes.POINTER(ctypes.c_size_t)]
user.GetMenuStringW.argtypes = [wt.HMENU, wt.UINT, wt.LPWSTR, ctypes.c_int, wt.UINT]
user.GetMenuItemCount.argtypes = [wt.HMENU]
user.GetMenuItemID.argtypes = [wt.HMENU, ctypes.c_int]
user.GetMenuItemID.restype = wt.UINT
user.GetMenuState.argtypes = [wt.HMENU, wt.UINT, wt.UINT]
user.GetMenuState.restype = wt.UINT
user.GetSubMenu.argtypes = [wt.HMENU, ctypes.c_int]
user.GetSubMenu.restype = wt.HMENU
user.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
user.WindowFromPoint.argtypes = [wt.POINT]
user.WindowFromPoint.restype = wt.HWND
user.GetMenuItemRect.argtypes = [wt.HWND, wt.HMENU, wt.UINT, ctypes.POINTER(wt.RECT)]
user.MenuItemFromPoint.argtypes = [wt.HWND, wt.HMENU, wt.POINT]
user.GetDpiForWindow.argtypes = [wt.HWND]
user.SetThreadDpiAwarenessContext.argtypes = [wt.HANDLE]
user.SetThreadDpiAwarenessContext.restype = wt.HANDLE
user.IsWindowVisible.argtypes = [wt.HWND]
user.RegisterWindowMessageW.argtypes = [wt.LPCWSTR]
user.GetThreadDesktop.argtypes = [wt.DWORD]
user.GetThreadDesktop.restype = wt.HANDLE
user.GetUserObjectInformationW.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD,
                                          ctypes.POINTER(wt.DWORD)]


def check_desktop():
    desktop = user.GetThreadDesktop(kernel.GetCurrentThreadId())
    name = ctypes.create_unicode_buffer(256)
    needed = wt.DWORD()
    if not user.GetUserObjectInformationW(desktop, 2, name, ctypes.sizeof(name), ctypes.byref(needed)):
        raise ctypes.WinError(ctypes.get_last_error())
    if not name.value.startswith("RustTorrentQA"):
        raise RuntimeError("The tray worker requires its isolated test desktop")


def packed_point(x, y):
    return (x & 0xffff) | ((y & 0xffff) << 16)


def start_test_notification_area(on_copy=None, *, icon_center=None):
    """Acknowledge shell icon registrations on the otherwise shell-less desktop."""
    ready = threading.Event()
    copies = threading.Event()
    errors = []

    def serve():
        proc_type = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)

        class CopyData(ctypes.Structure):
            _fields_ = [("tag", ctypes.c_size_t), ("length", wt.DWORD), ("data", ctypes.c_void_p)]

        class WindowClass(ctypes.Structure):
            _fields_ = [("style", wt.UINT), ("callback", proc_type), ("class_extra", ctypes.c_int),
                        ("window_extra", ctypes.c_int), ("instance", wt.HINSTANCE), ("icon", wt.HICON),
                        ("cursor", wt.HANDLE), ("background", wt.HBRUSH), ("menu", wt.LPCWSTR),
                        ("name", wt.LPCWSTR)]

        user.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
        user.DefWindowProcW.restype = ctypes.c_ssize_t
        user.RegisterClassW.argtypes = [ctypes.POINTER(WindowClass)]
        user.CreateWindowExW.argtypes = [wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD, ctypes.c_int,
                                         ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.HWND, wt.HMENU,
                                         wt.HINSTANCE, ctypes.c_void_p]
        user.CreateWindowExW.restype = wt.HWND

        @proc_type
        def receive(hwnd, message, wparam, lparam):
            if message == 0x4a:  # WM_COPYDATA from the shell notification API
                if lparam and (on_copy or icon_center):
                    packet = ctypes.cast(lparam, ctypes.POINTER(CopyData)).contents
                    # Shell_NotifyIconGetRect asks the tray for the icon origin
                    # and dimensions separately when invoked by keyboard.
                    if icon_center and packet.tag == 3 and packet.data and packet.length >= 8:
                        query = int.from_bytes(ctypes.string_at(packet.data, 8)[4:], "little")
                        size = user.GetSystemMetrics(49)  # SM_CXSMICON
                        if query == 1:
                            return packed_point(icon_center[0] - size // 2, icon_center[1] - size // 2)
                        if query == 2:
                            return packed_point(size, size)
                    if on_copy and packet.data and 0 < packet.length <= 65536:
                        if on_copy(ctypes.string_at(packet.data, packet.length)) is False:
                            return 0
                copies.set()
                return 1
            return user.DefWindowProcW(hwnd, message, wparam, lparam)

        try:
            window_class = WindowClass(name="Shell_TrayWnd", callback=receive)
            if not user.RegisterClassW(ctypes.byref(window_class)):
                raise ctypes.WinError(ctypes.get_last_error())
            hwnd = user.CreateWindowExW(0, window_class.name, "", 0, 0, 0, 32, 32, None, None, None, None)
            if not hwnd:
                raise ctypes.WinError(ctypes.get_last_error())
            ready.set()
            msg = wt.MSG()
            while user.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
                user.TranslateMessage(ctypes.byref(msg))
                user.DispatchMessageW(ctypes.byref(msg))
        except Exception as exc:
            errors.append(exc)
            ready.set()

    threading.Thread(target=serve, daemon=True).start()
    if not ready.wait(timeout=5) or errors:
        raise RuntimeError(f"Could not create the isolated notification area: {errors}")
    return copies


# The same fixtures also run against installers with the original unversioned caption.
MANAGER_TITLE = re.compile(r"RustTorrent · v[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.+-]+)?")


def windows(pid, *, title=None, class_name=None):
    found = []

    @enum_proc
    def visit(hwnd, unused):
        owner = wt.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            value = ctypes.create_unicode_buffer(128)
            user.GetClassNameW(hwnd, value, len(value))
            if class_name is None or value.value == class_name:
                user.GetWindowTextW(hwnd, value, len(value))
                if (title is None or value.value == title
                        or (title == "RustTorrent" and MANAGER_TITLE.fullmatch(value.value))):
                    found.append(hwnd)
        return True

    user.EnumWindows(visit, 0)
    return found


def wait_for(predicate, message, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(.04)
    raise TimeoutError(message)


def post(pid, hwnd, message, wparam=0, lparam=0):
    owner = wt.DWORD()
    user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
    if owner.value != pid:
        raise RuntimeError("The window no longer belongs to the test instance")
    if not user.PostMessageW(hwnd, message, wparam, lparam):
        raise ctypes.WinError(ctypes.get_last_error())


def menu_for(hwnd):
    handle = ctypes.c_size_t()
    # MN_GETHMENU identifies the HMENU displayed by this standard popup.
    if user.SendMessageTimeoutW(hwnd, 0x1e1, 0, 0, 2, 300, ctypes.byref(handle)):
        return handle.value


def labels(menu):
    result = []
    for index in range(user.GetMenuItemCount(menu)):
        value = ctypes.create_unicode_buffer(100)
        user.GetMenuStringW(menu, index, value, len(value), 0x400)  # MF_BYPOSITION
        result.append(value.value.replace("&", ""))
    return result


def open_menu(pid, manager, exit_label="Salir", profile_label="Perfil de velocidad", anchor=(1, 0), event=0x7b):
    callback = user.RegisterWindowMessageW("RustTorrent.TrayCallback")
    # NOTIFYICON_VERSION_4 packs two signed screen coordinates in WPARAM.
    point = packed_point(*anchor)

    def opened():
        for popup in windows(pid, class_name="#32768"):
            menu = menu_for(popup)
            if menu and exit_label in labels(menu):
                return popup, menu

    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        post(pid, manager, callback, point, (1 << 16) | event)
        popup, menu = wait_for(opened, "The native tray menu did not appear")
        if any(item.startswith(profile_label + "\t") for item in labels(menu)):
            return popup, menu
        # The icon is available before the engine finishes loading the library.
        post(pid, manager, 0x1f)  # WM_CANCELMODE dismisses this startup menu.
        wait_for(lambda: not windows(pid, class_name="#32768"), "Could not dismiss the startup menu")
        time.sleep(.1)
    raise TimeoutError("The engine did not attach its speed profiles to the tray")


def activate(pid, popup, index):
    # Use row indices in this standard popup. Its own TrackPopupMenu loop
    # handles the selection while the input desktop retains keyboard focus.
    post(pid, popup, 0x1ed, index)  # MN_BUTTONDOWN
    post(pid, popup, 0x1ef, index)  # MN_BUTTONUP


def screen_geometry():
    # Query the primary monitor on this isolated desktop. Never change its work area.
    area = wt.RECT()
    if not user.SystemParametersInfoW(0x30, 0, ctypes.byref(area), 0):  # SPI_GETWORKAREA
        raise ctypes.WinError(ctypes.get_last_error())
    screen = (0, 0, user.GetSystemMetrics(0), user.GetSystemMetrics(1))
    work = (area.left, area.top, area.right, area.bottom)
    return screen, work


def popup_geometry(popup, menu, anchor):
    bounds, row = wt.RECT(), wt.RECT()
    last = user.GetMenuItemCount(menu) - 1

    def visible_points():
        # Windows can publish the HMENU before the popup is fully visible.
        if not user.IsWindowVisible(popup) or not user.GetWindowRect(popup, ctypes.byref(bounds)):
            return
        if not user.GetMenuItemRect(None, menu, last, ctypes.byref(row)):
            return
        # GetMenuItemRect uses an exclusive bottom. Check every scanline,
        # including the very last one, at the left, centre and right of Quit.
        if row.right - row.left <= 18 or row.bottom <= row.top:
            return
        columns = (row.left + 8, (row.left + row.right) // 2, row.right - 9)
        points = [wt.POINT(x, y) for x in columns for y in range(row.top, row.bottom)]
        if all(user.WindowFromPoint(pt) == popup for pt in points):
            return points

    points = wait_for(visible_points, f"The last row never became visible at {anchor}", timeout=2)
    hits = [user.MenuItemFromPoint(None, menu, pt) for pt in points]
    return dict(anchor=anchor, dpi=user.GetDpiForWindow(popup),
                popup=(bounds.left, bounds.top, bounds.right, bounds.bottom),
                last_row=(row.left, row.top, row.right, row.bottom), last=last, hits=hits)


def enter_submenu(pid, popup, index, submenu):
    activate(pid, popup, index)
    return wait_for(lambda: next((hwnd for hwnd in windows(pid, class_name="#32768")
                                  if menu_for(hwnd) == submenu), None),
                    "The speed submenu did not open")


def check_menu_bounds(case, work, details):
    left, top, right, bottom = details["popup"]
    x1, y1, x2, y2 = details["last_row"]
    if not (work[0] <= left <= x1 < x2 <= right <= work[2]
            and work[1] <= top <= y1 < y2 <= bottom <= work[3]):
        raise AssertionError(f"{case}: menu or last row outside the work area {work}: {details}")
    if right == work[2] or bottom == work[3]:
        raise AssertionError(f"{case}: tray menu touches the work area edge {work}: {details}")
    if details["hits"] != [details["last"]] * (3 * (y2 - y1)):
        raise AssertionError(f"{case}: the last row cannot receive pointer input over its full height: {details}")


def check_placements(screen, work, placements, directory, language):
    if directory:
        directory.mkdir(parents=True, exist_ok=True)
        data = dict(screen=screen, work=work, placements=placements)
        (directory / f"{language}-tray-placement.json").write_text(json.dumps(data, indent=2), encoding="utf-8")
    for case, details in placements.items():
        check_menu_bounds(case, work, details)
    if placements["keyboard"]["popup"][2:] != placements["tray"]["popup"][2:]:
        raise AssertionError(f"The keyboard and pointer placed the menu at different corners: {placements}")
    # Both child menus have three rows. A clipped duration list must not
    # pass just because Windows scrolled the last item into the work area.
    for child in (False, True):
        heights = {p["popup"][3] - p["popup"][1] for case, p in placements.items()
                   if case.endswith(("-profiles", "-durations")) == child}
        if len(heights) != 1:
            raise AssertionError(f"Changing speed modes resized the menu vertically: {placements}")


def limits_item(menu, caption="Configurar límites…", profile="Perfil de velocidad"):
    commands = labels(menu)
    index = next(i for i, item in enumerate(commands) if item.startswith(profile + "\t")) + 1
    if (index != len(commands) - 3 or not commands[index].startswith(caption + "\t")
            or not commands[index].split("\t", 1)[1] or commands[index + 1]
            or user.GetMenuItemID(menu, index) != 7
            or user.GetMenuState(menu, index, 0x400) & 3  # MF_GRAYED | MF_DISABLED
            or not user.GetMenuState(menu, index + 1, 0x400) & 0x800):  # MF_SEPARATOR
        raise AssertionError("Expected an enabled speed limit command with live status before the Quit separator")
    return index


def deadline_clock(timestamp):
    local = datetime.fromtimestamp(timestamp)
    clock = local.strftime("%H:%M")
    if local.replace(fold=0).timestamp() != local.replace(fold=1).timestamp():
        offset = local.astimezone().strftime("%z")
        clock += f" (UTC{offset[:-2]}:{offset[-2:]})"
    return clock


def check_profile(menu, expected, translate, forecast, limits, scheduled_normal, temporary=None):
    commands = labels(menu)
    profile = translate("Perfil de velocidad")
    scheduled = expected == "Seguir horario"
    alternative = not scheduled_normal if scheduled else expected == "Alternativo"
    timer = translate("Usar Normal durante" if alternative else "Usar Alternativo durante")
    scheduled_label = "Horario · Normal" if scheduled_normal else "Horario · Alternativo"
    current = translate(scheduled_label if scheduled else expected)
    if temporary:
        timer = translate("Finalizar perfil temporal")
        alternative = not alternative
        template = translate("Alternativo hasta las {0}" if alternative else "Normal hasta las {0}")
        minutes, before = temporary
        # Bound the actual click. The local minute or day can roll over while
        # Windows delivers it. Apply elapsed time before converting to local time.
        deadlines = {template.format(deadline_clock(t + minutes * 60)) for t in (before, time.time())}
        current = next((text for text in deadlines if f"{profile}\t{text}" in commands), None)
        if current is None:
            raise AssertionError(f"Expected {deadlines} for {minutes} minutes, found {commands}")
    caption = f"{profile}\t{current}"
    info = forecast
    if not scheduled or temporary:
        down, up = ("alternativeDownloadKib", "alternativeUploadKib") if alternative else ("downloadKib", "uploadKib")
        unit = translate(" KiB/s")
        info = f"{translate('Bajada')} {limits[down]}{unit} · {translate('Subida')} {limits[up]}{unit}"
    command = translate("Configurar límites…")
    limits_item(menu, command, profile)
    wanted = [translate("Mostrar RustTorrent"), timer, caption, f"{command}\t{info}", "", translate("Salir")]
    if commands != wanted:
        raise AssertionError(f"Expected {wanted!r} in the native menu, found {commands}")
    index = commands.index(caption)
    durations = user.GetSubMenu(menu, index - 1)
    if user.GetMenuState(menu, index - 1, 0x400) & 3:
        raise AssertionError("The temporary profile command is disabled")
    if temporary:
        if durations:
            raise AssertionError("Ending a temporary profile must be a direct action")
    elif (not durations or labels(durations) != [translate(name) for _, name in DURATIONS]
          or any(user.GetMenuState(durations, i, 0x400) & 3 for i in range(len(DURATIONS)))):
        raise AssertionError("Expected three enabled durations in the temporary profile submenu")
    submenu = user.GetSubMenu(menu, index)
    choices = labels(submenu)
    checked = [label for i, label in enumerate(choices) if user.GetMenuState(submenu, i, 0x400) & 8]
    wanted = [translate(label) for label in ("Normal", "Alternativo", "Seguir horario")]
    if choices != wanted or checked != [translate(expected)]:
        raise AssertionError(f"Expected {wanted} with {translate(expected)!r} checked, found {choices}, {checked}")
    if any(user.GetMenuState(submenu, i, 0x400) & 3 for i in range(len(choices))):  # MF_GRAYED | MF_DISABLED
        raise AssertionError("All three profiles must remain selectable")
    return index, submenu, choices


def capture_menus(directory, language, popup, child):
    if directory is None:
        return
    directory.mkdir(parents=True, exist_ok=True)
    powershell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    worker = Path(__file__).with_name("smoke_windows_tray_capture.ps1")
    subprocess.run([str(powershell), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
                    "-File", str(worker), str(popup), str(menu_for(popup)), str(child), str(menu_for(child)),
                    str(directory), language],
                   check=True, timeout=30, creationflags=subprocess.CREATE_NO_WINDOW)


def check_editor(work, pid, manager, stage, translate, limits, capture, editor, scheduled_normal):
    # Distinct rates distinguish the active profile from the saved manual choice.
    scheduled = stage != "normal"
    alternative = scheduled and not scheduled_normal
    data = dict(settings=translate("Ajustes"), title=translate("Ajustes") + " · RustTorrent",
                profile=translate("Editar límites del perfil" if scheduled else "Perfil de velocidad"),
                detach=translate("Separar diálogo en una ventana"),
                download=translate("Bajada"), upload=translate("Subida"),
                cancel=translate("Cancelar"), save=translate("Guardar"),
                downloadRate=limits["alternativeDownloadKib" if alternative else "downloadKib"],
                uploadRate=limits["alternativeUploadKib" if alternative else "uploadKib"],
                draftDownload=73, capture=str(capture) if capture else None)
    if capture:
        capture.mkdir(parents=True, exist_ok=True)
    (work / "limits.json").write_text(json.dumps(data), encoding="utf-8")
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    worker = Path(__file__).with_name("smoke_windows_tray_limits.ps1")
    result = subprocess.run([str(shell), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
                             "-File", str(worker), str(pid), str(manager), str(editor), stage],
                            cwd=work, timeout=55, creationflags=subprocess.CREATE_NO_WINDOW, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"Checking speed limits ({stage}): {result.stderr.decode('utf-8', errors='replace')}")


def check_activity(pid, manager, activity):
    # One active download, four in its queue and one manually paused. The
    # test torrents are private with no trackers, peers or public endpoints.
    activity.manager = manager
    wait_for(lambda: ("MODIFY", activity.initial) in activity.events(),
             "No activity summary while the manager was hidden", 16)
    # The first status update was refused. Recover the current counts without
    # showing the library or waiting for an Explorer restart.
    wait_for(lambda: len(activity.events()) >= 3, "The lost tray icon was not restored after NIM_MODIFY failed")
    expected = [("ADD", "RustTorrent"), ("MODIFY", activity.initial), ("ADD", activity.initial)]
    if not activity.refused or activity.events()[:3] != expected or user.IsWindowVisible(manager):
        raise AssertionError("Recovering the icon lost its latest counts or unexpectedly opened the manager")
    # Deliver TaskbarCreated only to the test HWND. Its next ADD should
    # restore the current tooltip immediately, even before the next sample.
    created = user.RegisterWindowMessageW("TaskbarCreated")
    callback = user.RegisterWindowMessageW("RustTorrent.TrayCallback")
    if not created or not callback:
        raise ctypes.WinError(ctypes.get_last_error())

    def recreate(expected):
        before = len(activity.events())
        post(pid, manager, created)
        wait_for(lambda: len(activity.events()) > before, "Taskbar recreation did not restore the icon")
        if activity.events()[before] != ("ADD", expected):
            raise AssertionError("Restoring the taskbar lost the current activity summary")

    recreate(activity.initial)
    # Span two complete hidden-library sampling intervals.
    before = len(activity.events())
    time.sleep(7)
    if len(activity.events()) != before or user.IsWindowVisible(manager):
        raise AssertionError("An unchanged library refreshed the icon or opened the manager")
    for pause, expected in [(True, activity.paused), (False, activity.initial)]:
        post(pid, manager, callback, 0, (1 << 16) | 0x400)  # NIN_SELECT
        wait_for(lambda: user.IsWindowVisible(manager), "The icon did not open the library")
        before = len(activity.events())
        activity.toggle(pid, pause)
        post(pid, manager, 0x10)  # WM_CLOSE uses the disposable profile's close-to-tray preference.
        wait_for(lambda: not user.IsWindowVisible(manager), "The manager did not return to the tray")
        wait_for(lambda: ("MODIFY", expected) in activity.events()[before:],
                 "The tooltip did not reflect the new transfer state", 16)
        if pause:
            recreate(expected)


CRASH_REVIEW_PROBE = r"""
param([int]$ProcessId, [long]$Manager,
      [ValidateSet('limits-quit','limits-review','keep-logs','clear-logs','review','reopened','after-clear')][string]$Stage)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = Get-Process -Id $ProcessId
$windowHandle = [SmokeWindow]::Find($app.Id)
if ($windowHandle.ToInt64() -ne $Manager) { throw 'Unexpected manager for crash review' }
$labels = Get-Content -LiteralPath 'review.json' -Raw -Encoding UTF8 | ConvertFrom-Json
function Save-Frame([string]$Name = $Stage) {
    if (-not $labels.capture) { return }
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $labels.capture "$Name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}
function Assert-NoReview {
    foreach ($label in @($labels.heading, $labels.send, $labels.sending, $labels.sent, $labels.retry)) {
        if (Named $label) { throw "Unexpected crash review or delivery state during $Stage" }
    }
}
if ($Stage -in 'limits-quit','limits-review','keep-logs','clear-logs') {
    $null = Wait-Until 'speed limits opened directly from the tray' {
        (Named $labels.detach -Actionable).Current.IsEnabled -and
            (Named $labels.download -Actionable) -and (Named $labels.upload -Actionable) -and
            (Named $labels.cancel -Actionable).Current.IsEnabled
    } 20
    Start-Sleep -Milliseconds 350
    Assert-NoReview
    Save-Frame "$Stage-settings"
    if ($Stage -eq 'limits-quit') { exit 0 }
    if ($Stage -in 'keep-logs','clear-logs') {
        if ($Stage -eq 'clear-logs') {
            Invoke-Button $labels.detach
            $windowHandle = Wait-Until 'separate Settings editor' {
                $h = [SmokeWindow]::FindTitle($app.Id, ($labels.settings + ' · RustTorrent'))
                if ($h -ne [IntPtr]::Zero) { $h }
            }
            $null = Wait-Until 'detached Diagnostics tab' { Named $labels.diagnostics -Actionable }
        }
        Invoke-Button $labels.diagnostics
        $null = Wait-Until 'private diagnostics in the temporary profile' {
            (Named 'debug.log') -and (Named $labels.clear -Actionable).Current.IsEnabled
        }
        Assert-NoReview
        Invoke-Button $labels.clear
        $null = Wait-Until 'confirmation before clearing test history' {
            (Named $labels.warning) -and (Named $labels.keep -Actionable).Current.IsEnabled -and
                (Named $labels.confirm -Actionable).Current.IsEnabled
        }
        Assert-NoReview
        Start-Sleep -Milliseconds 300
        Save-Frame "$Stage-confirmation"
        if ($Stage -eq 'keep-logs') {
            Invoke-Button $labels.keep
            $null = Wait-Until 'history retained' {
                (Named $labels.clear -Actionable).Current.IsEnabled -and
                    -not (Named $labels.cleared) -and -not (Named $labels.warning)
            }
            Assert-NoReview
            exit 0
        }
        Invoke-Button $labels.confirm
        $null = Wait-Until 'confirmed erasure of test history' { Named $labels.cleared }
        Assert-NoReview
        Save-Frame 'history-cleared'
    }
    [TrackerText]::Press($windowHandle, 27)
    $windowHandle = [IntPtr]$Manager
}
if ($Stage -in 'review','limits-review') {
    $null = Wait-Until 'unseen crash after restoring from the tray' {
        (Named $labels.heading) -and (Named '0.212.0') -and (Named '5badce005badce00') -and
            (Named $labels.cancel -Actionable) -and (Named $labels.send -Actionable)
    } 20
    Start-Sleep -Milliseconds 350
    Save-Frame
    # Never invoke a report action. Escape is the only input to this prompt.
    [TrackerText]::Press($windowHandle, 27)
}
$null = Wait-Until 'active library with no pending report' {
    (Named $labels.settings -Actionable).Current.IsEnabled -and
        (Named $labels.open -Actionable).Current.IsEnabled -and
        -not (Named $labels.heading) -and -not (Named $labels.send -Actionable)
} 20
Start-Sleep -Milliseconds 350
Assert-NoReview
if ($Stage -in 'reopened','after-clear') { Save-Frame }
"""


def check_pending_crash(app, work, translate, copies, tray, capture):
    profile = work / "profile"
    marker = profile / "diagnostics/session.active"
    pending = marker.with_name("crash.pending")
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("RUSTTORRENT_")}
    env.update(RUSTTORRENT_DATA_DIR=str(profile), RUSTTORRENT_QA="1", RUSTTORRENT_DISABLE_USAGE="1")
    (profile / "usage-consent.json").write_text("null", encoding="ascii")
    if capture:
        capture.mkdir(parents=True, exist_ok=True)
    names = dict(heading=translate("RustTorrent se cerró de forma inesperada"), cancel=translate("Cancelar"),
                 send=translate("Enviar informe"), sending=translate("Enviando el informe…"),
                 sent=translate("Informe enviado"), retry=translate("Reintentar envío"),
                 detach=translate("Separar diálogo en una ventana"), download=translate("Bajada"),
                 upload=translate("Subida"), diagnostics=translate("Diagnóstico"), clear=translate("Borrar registros…"),
                 keep=translate("Conservar registros"), confirm=translate("Borrar registros"),
                 warning=translate("Se vaciará debug.log y se borrarán su copia anterior y cualquier informe de fallo pendiente de revisión. Los fallos futuros seguirán registrándose."),
                 cleared=translate("Historial borrado."),
                 settings=translate("Ajustes"), open=translate("Abrir torrent"), capture=str(capture) if capture else None)
    (work / "review.json").write_text(json.dumps(names), encoding="utf-8")
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    worker = work / "inspect-review.ps1"
    worker.write_text(CRASH_REVIEW_PROBE, encoding="utf-8-sig")
    helper = Path(__file__).with_name("smoke_windows_ui.ps1")
    (work / helper.name).write_text(helper.read_text(encoding="utf-8-sig"), encoding="utf-8-sig")

    def session(stage):
        copies.clear()
        with subprocess.Popen([str(app), "--startup-tray"], cwd=app.parent, env=env,
                              creationflags=subprocess.CREATE_NO_WINDOW) as process:
            try:
                pid = process.pid
                manager = wait_for(lambda: next(iter(windows(pid, title="RustTorrent")), None),
                                   f"{stage}: manager did not start", 25)
                if not copies.wait(timeout=8):
                    raise RuntimeError(f"{stage}: tray icon was not registered")

                def menu():
                    return open_menu(pid, manager, translate("Salir"), translate("Perfil de velocidad"), tray)

                popup, handle = menu()
                if user.IsWindowVisible(manager) or not marker.is_file() or pending.exists():
                    raise AssertionError(f"{stage}: expected a hidden manager with a fresh private session")
                limits = stage in ("limits-quit", "limits-review", "keep-logs", "clear-logs")
                if limits or stage in ("review", "reopened", "after-clear"):
                    if stage == "clear-logs":
                        # The test may clear only its own disposable log after a known second incident.
                        log = marker.with_name("debug.log")
                        if (not work.is_absolute() or not work.name.startswith("rusttorrent-tray-menu-")
                                or log.resolve() != work.resolve() / "profile/diagnostics/debug.log"
                                or not log.is_file() or log.read_bytes().count(b" previous_rust_panic\n") != 2):
                            raise AssertionError("Missing private crash history for erasure test")
                    command = (limits_item(handle, translate("Configurar límites…"), translate("Perfil de velocidad"))
                               if limits else labels(handle).index(translate("Mostrar RustTorrent")))
                    activate(pid, popup, command)
                    wait_for(lambda: not windows(pid, class_name="#32768") and user.IsWindowVisible(manager),
                             f"{stage}: could not reveal the library")
                    result = subprocess.run([str(shell), "-NoProfile", "-NonInteractive", "-ExecutionPolicy",
                                             "RemoteSigned", "-File", str(worker), str(pid), str(manager), stage],
                                            cwd=work, timeout=85, creationflags=subprocess.CREATE_NO_WINDOW,
                                            capture_output=True)
                    if result.returncode:
                        raise RuntimeError(f"{stage}: {result.stderr.decode('utf-8', errors='replace')}")
                    if stage == "clear-logs" and b" previous_rust_panic\n" in log.read_bytes():
                        raise AssertionError("The private incident history was not cleared")
                    popup, handle = menu()
                activate(pid, popup, labels(handle).index(translate("Salir")))
                if process.wait(timeout=15) != 0 or marker.exists():
                    raise RuntimeError(f"{stage}: Quit did not end the diagnostic session cleanly")
            finally:
                if process.poll() is None:
                    process.kill()

    def inject(site):
        # Backdate a synthetic incident so a rewritten timestamp cannot look valid.
        recorded = time.time_ns() - 86_400_000_000_000
        started = recorded // 1_000_000_000 - 94
        with marker.open("xb") as stream:
            stream.write(f"panic_report\nrt1 0.212.0 {started}\nengine {site}\n".encode("ascii"))
        os.utime(marker, ns=(recorded, recorded))
        return marker.stat().st_mtime_ns

    session("prepare")  # Let the application create the protected directory.
    stamp = inject("5badce005badce00")
    expected = f"review1 {stamp} 0.212.0 panic engine 5badce005badce00 1m_to_10m\n".encode("ascii")
    for stage in ("first-quit", "second-quit", "limits-quit", "keep-logs"):
        session(stage)
        if not pending.is_file():
            log = marker.with_name("debug.log")
            codes = log.read_bytes().splitlines() if log.is_file() else []
            previous = sum(line.endswith(b" previous_rust_panic") for line in codes)
            raise AssertionError(f"{stage}: no deferred review after Quit, recorded {previous} previous panic(s)")
        data = pending.read_bytes()
        if data != expected:
            stamp_match = re.fullmatch(rb"review1 (\d+) 0\.212\.0 panic engine 5badce005badce00 1m_to_10m\n", data)
            if stamp_match:
                raise AssertionError(f"{stage}: incident timestamp changed by {int(stamp_match[1]) - stamp} ns")
            raise AssertionError(f"{stage}: unexpected deferred fields or extra identifiers ({len(data)} bytes)")
    for stage in ("limits-review", "reopened", "clear-logs", "after-clear", "review"):
        if stage == "clear-logs":
            inject("5badce005badce01")
        elif stage == "review":
            # A new incident after erasure must remain eligible for review.
            inject("5badce005badce00")
        session(stage)
        if pending.exists():
            raise AssertionError(f"{stage}: dismissed report returned after Quit")


def verify(app, work, language, capture_directory, with_activity=False, scheduled_normal=False, pending_crash=False):
    check_desktop()
    if not user.SetThreadDpiAwarenessContext(-4):  # Match RustTorrent's per-monitor physical pixels.
        raise ctypes.WinError(ctypes.get_last_error())
    screen, area = screen_geometry()
    icon_size = user.GetSystemMetrics(49)
    tray = (screen[2] - icon_size - 8, min((area[3] + screen[3] - 1) // 2, screen[3] - icon_size // 2))
    profile = work / "profile"
    session = profile / "session"
    translations = {}
    if language != "es":
        catalogue = Path(__file__).resolve().parents[1] / "src-tauri" / "locales" / f"desktop.{language}.tsv"
        translations = dict(line.split("\t", 1) for line in catalogue.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)

    def translate(label):
        return translations[label] if translations else label

    activity = None
    if with_activity:
        from smoke_windows_tray_activity import TrayActivity
        activity = TrayActivity(work, translate)
    else:
        session.mkdir(parents=True)
    copies = start_test_notification_area(activity.observe if activity else None, icon_center=tray)

    now = datetime.now()
    minute = now.hour * 60 + now.minute
    end = now + timedelta(hours=2)
    start = minute + 120 if scheduled_normal else minute - 120
    schedule = {"enabled": True, "days": 127, "startMinute": start % 1440, "endMinute": (start + 240) % 1440}
    config = session / "bandwidth.json"
    limits = {"downloadKib": 32, "uploadKib": 16, "alternativeDownloadKib": 8, "alternativeUploadKib": 4}
    config.write_text(json.dumps(dict(limits, alternative=False, schedule=schedule)), encoding="utf-8")
    for name, value in [("language", language), ("native-updates", {"check": False, "install": False}),
                        ("library-view", {"close_to_tray": True, "desktop_notifications": False})]:
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")

    if pending_crash:
        capture = capture_directory / f"{language}-pending-crash" if capture_directory else None
        return check_pending_crash(app, work, translate, copies, tray, capture)

    env = {**os.environ, "RUSTTORRENT_DATA_DIR": str(profile)}
    with subprocess.Popen([str(app), "--startup-tray"], cwd=app.parent, env=env,
                          creationflags=subprocess.CREATE_NO_WINDOW) as process:
        try:
            pid = process.pid
            manager = wait_for(lambda: next(iter(windows(pid, title="RustTorrent")), None),
                               "The private RustTorrent manager did not start", 20)
            if not copies.wait(timeout=8):
                raise RuntimeError("The shell notification API did not register a test icon")
            wait_for(lambda: not user.IsWindowVisible(manager), "The test manager remained visible")
            if activity:
                check_activity(pid, manager, activity)
            previous = "Seguir horario"

            placements = {}

            def profile_menu(case, anchor, event=0x7b, temporary=None):
                def current_menu():
                    popup, menu = open_menu(pid, manager, translate("Salir"), translate("Perfil de velocidad"),
                                            anchor, event)
                    if (translate("Finalizar perfil temporal") in labels(menu)) == bool(temporary):
                        return popup, menu
                    # The command runs on a worker. Reopen a stale native
                    # menu instead of waiting for its static labels to update.
                    post(pid, manager, 0x1f)  # WM_CANCELMODE
                    wait_for(lambda: not windows(pid, class_name="#32768"), "Could not dismiss the stale menu")

                popup, menu = wait_for(current_menu, f"{case}: temporary speed mode did not update")
                placements[case] = popup_geometry(popup, menu, anchor)
                if temporary:
                    placements[case]["labels"] = labels(menu)
                tomorrow = end.date() > datetime.now().date()
                change = "Cambiará a {0} mañana a las {1}" if tomorrow else "Cambiará a {0} hoy a las {1}"
                transition = translate(change).format(translate("Alternativo" if scheduled_normal else "Normal"),
                                                      end.strftime("%H:%M"))
                return popup, menu, check_profile(menu, previous, translate, transition, limits, scheduled_normal,
                                                  temporary)

            def shortcut(stage, editor=0):
                popup, menu, _ = profile_menu(stage, tray)
                check_menu_bounds(stage, area, placements[stage])
                index = limits_item(menu, translate("Configurar límites…"), translate("Perfil de velocidad"))
                row = wt.RECT()
                if not user.GetMenuItemRect(None, menu, index, ctypes.byref(row)):
                    raise ctypes.WinError(ctypes.get_last_error())
                # Both the action and its right-aligned rate summary must be clickable.
                for quarter in (1, 3):
                    point = wt.POINT(row.left + (row.right - row.left) * quarter // 4, (row.top + row.bottom) // 2)
                    if user.WindowFromPoint(point) != popup or user.MenuItemFromPoint(None, menu, point) != index:
                        raise AssertionError("The full speed limit row should open Settings")
                activate(pid, popup, index)
                wait_for(lambda: not windows(pid, class_name="#32768") and user.IsWindowVisible(manager),
                         "The limits shortcut did not reveal the manager")
                capture = capture_directory / f"{language}-limits" if capture_directory else None
                check_editor(work, pid, manager, stage, translate, limits, capture, editor, scheduled_normal)
                post(pid, manager, 0x10)  # WM_CLOSE returns this profile to the tray.
                wait_for(lambda: not user.IsWindowVisible(manager), "The manager stayed open after closing to tray")

            def check_unchanged():
                if user.IsWindowVisible(manager) or config.read_bytes() != saved or config.stat().st_mtime_ns != modified:
                    raise AssertionError("Temporary speed showed the library or rewrote the saved profile")

            def select_profile(target, case, anchor, temporary=None):
                nonlocal previous
                popup, menu, (index, submenu, choices) = profile_menu(case, anchor, temporary=temporary)
                child = enter_submenu(pid, popup, index, submenu)
                placements[case + "-profiles"] = popup_geometry(child, submenu, anchor)
                if capture_directory and case != "restore-schedule":
                    mode = {"Seguir horario": "", "Alternativo": "alternative", "Normal": "normal"}[previous]
                    if temporary:
                        mode = "temporary"
                    capture_menus(capture_directory / mode, language, popup, child)
                if temporary:
                    check_unchanged()
                activate(pid, child, choices.index(translate(target)))
                wait_for(lambda: not windows(pid, class_name="#32768"), "The menu did not dismiss")

                def persisted():
                    try:
                        state = json.loads(config.read_text(encoding="utf-8"))
                    except (PermissionError, FileNotFoundError):
                        return False
                    if any(state.get(k) != v for k, v in limits.items()):
                        raise RuntimeError(f"The menu changed saved rates: {state}")
                    expected = dict(schedule, enabled=target == "Seguir horario")
                    manual_matches = expected["enabled"] or state["alternative"] == (target == "Alternativo")
                    return state["schedule"] == expected and manual_matches

                wait_for(persisted, f"The engine did not save the {target} selection")
                if user.IsWindowVisible(manager):
                    raise RuntimeError(f"{target} unexpectedly showed the library")
                previous = target

            select_profile("Alternativo", "tray", tray)
            select_profile("Normal", "keyboard", (-1, -1))
            shortcut("normal")
            select_profile("Seguir horario", "overflow", (area[2] - 96, area[3] - 12))
            saved = config.read_bytes()
            modified = config.stat().st_mtime_ns

            for minutes, label in DURATIONS:
                case = f"timer-{minutes}"
                popup, menu, (index, _, _) = profile_menu(case, tray)
                check_unchanged()
                durations = user.GetSubMenu(menu, index - 1)
                child = enter_submenu(pid, popup, index - 1, durations)
                placements[case + "-durations"] = popup_geometry(child, durations, tray)
                if capture_directory and minutes == 15:
                    capture_menus(capture_directory / "durations", language, popup, child)
                option = labels(durations).index(translate(label))
                temporary = (minutes, time.time())
                activate(pid, child, option)
                wait_for(lambda: not windows(pid, class_name="#32768"), "Choosing a duration left the menu open")
                if minutes == 120:
                    # Permanently switching modes must also remove the timer.
                    select_profile("Normal", "cancel-timer", tray, temporary)
                    select_profile("Seguir horario", "restore-schedule", tray)
                    if config.read_bytes() != saved:
                        raise AssertionError("Returning to the schedule after a permanent choice lost settings")
                else:
                    popup, menu, (index, _, _) = profile_menu(case + "-active", tray, temporary=temporary)
                    check_unchanged()
                    activate(pid, popup, index - 1)
                    wait_for(lambda: not windows(pid, class_name="#32768"), "Ending the timer left the menu open")
                    check_unchanged()

            shortcut("draft")
            title = translate("Ajustes") + " · RustTorrent"
            editors = windows(pid, title=title)
            if len(editors) != 1 or user.IsWindowVisible(editors[0]):
                raise AssertionError("Closing to tray should also hide the one detached settings window")
            shortcut("reuse", editors[0])
            shortcut("restored")
            if config.read_bytes() != saved:
                raise AssertionError("Discarding a draft changed the saved rates or schedule")
            popup, menu, _ = profile_menu("corner", (screen[2] - 1, screen[3] - 1), 0x205)  # WM_RBUTTONUP
            check_placements(screen, area, placements, capture_directory, language)
            activate(pid, popup, placements["corner"]["hits"][-1])
            wait_for(lambda: not windows(pid, class_name="#32768"), "Invoking Salir did not close the menu")
            if process.wait(timeout=12) != 0:
                raise RuntimeError("RustTorrent did not exit cleanly after Salir")
            if activity and activity.events()[-1] != ("DELETE", ""):
                raise AssertionError("Exiting left a stale notification icon")
        finally:
            if process.poll() is None:
                process.kill()
            if activity and capture_directory and activity.manager:
                activity.save(capture_directory, language)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--activity", action="store_true", help="Check private transfer counts and live shell tooltips.")
    parser.add_argument("--pending-crash", action="store_true",
                        help="Preserve one unseen synthetic review through two tray exits and dismiss with Escape.")
    parser.add_argument("--scheduled-normal", action="store_true", help="Run outside the scheduled Alternative period.")
    parser.add_argument("--capture-directory", type=Path, help="Capture the native parent and profile menus.")
    args = parser.parse_args()
    if args.pending_crash and (args.activity or args.scheduled_normal):
        parser.error("--pending-crash runs independently of activity and schedule checks")
    if args.worker:
        try:
            verify(args.app, args.worker, args.language, args.capture_directory, args.activity, args.scheduled_normal,
                   args.pending_crash)
        except Exception:
            (args.worker / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            raise
    else:
        with tempfile.TemporaryDirectory(prefix="rusttorrent-tray-menu-") as directory:
            options = ["--language", args.language]
            if args.activity:
                options.append("--activity")
            if args.pending_crash:
                options.append("--pending-crash")
            if args.scheduled_normal:
                options.append("--scheduled-normal")
            if args.capture_directory:
                options.extend(["--capture-directory", str(args.capture_directory.resolve())])
            run_desktop(args.app.resolve(), Path(directory), Path(__file__), options=options,
                        timeout=360 if args.pending_crash else 260 if args.activity else 180)
        if args.pending_crash:
            print("Verified two tray-only exits, a third exit from Settings, Escape after closing speed limits, "
                  "private history erasure, a clean restart and review of a subsequent incident.")
            raise SystemExit(0)
        if args.activity:
            print("Verified private tray activity, rejected tooltip recovery, taskbar restoration and pause/resume.")
        print("Verified native tray and profile menu bounds, keyboard and pointer placement, all three temporary "
              "durations, ending and replacing overrides, saved schedule and speed modes, "
              "the speed limit shortcut, retained detached draft, discard and exit through the bottom of Quit.")
