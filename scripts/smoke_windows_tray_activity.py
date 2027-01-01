"""Inspect the shell's tooltip payload on the isolated RustTorrent test desktop."""

import json
import os
from pathlib import Path
import struct
import subprocess

from smoke_windows_transfer_selection import QUEUE_NAMES, prepare


# The 64-bit shell still marshals HWND and HICON as DWORDs in WM_COPYDATA.
# Two enclosing DWORDs (signature and command) precede NOTIFYICONDATAW.
SIGNATURE = struct.pack("<I", 0x34753423)
TIP_OFFSET = 32
TIP_END = TIP_OFFSET + 128 * 2
NIF_TIP, NIF_INFO, NIF_SHOWTIP = 0x04, 0x10, 0x80


def decode_tray_tip(packet, manager, *, muted=False):
    """Return an ADD, MODIFY or DELETE for this manager, ignoring unrelated shell traffic."""
    if not packet.startswith(SIGNATURE):
        return None
    _, command, size, owner, icon, flags = struct.unpack_from("<6I", packet)
    if owner != (manager & 0xffffffff) or icon != 1:
        return None
    if command == 2:
        return "DELETE", ""
    if command not in (0, 1):  # SETVERSION and SETFOCUS also carry an icon header.
        return None
    if muted and flags & NIF_INFO:
        raise AssertionError("A balloon was sent with desktop notifications disabled")
    if not flags & NIF_TIP:
        return None
    if not flags & NIF_SHOWTIP:
        raise AssertionError("The version 4 notification icon does not show its tooltip")
    if size < TIP_END - 8 or len(packet) < TIP_END:
        raise AssertionError("Incomplete Windows tooltip buffer")
    field = packet[TIP_OFFSET:TIP_END].decode("utf-16le")
    tip, nul, tail = field.partition("\0")
    if not nul or tail.strip("\0"):
        raise AssertionError("Unterminated tooltip or stale data after the terminator")
    return ("ADD" if command == 0 else "MODIFY"), tip


class TrayActivity:
    def __init__(self, work, translate):
        prepare(work, queue_order=True)
        self.translate = translate
        self.packets = []
        self.refused = False
        self.manager = None
        self.initial = self.summary(1, 4, 1)
        self.paused = self.summary(1, 3, 2)
        self.allowed = {"RustTorrent", self.initial, self.paused}

    def summary(self, active, queued, paused):
        tr = self.translate
        unit = tr(" B/s")
        speeds = f"{tr('Bajada')} 0{unit} · {tr('Subida')} 0{unit}"
        counts = f"{tr('En curso')} {active} · {tr('En cola')} {queued} · {tr('En pausa')} {paused}"
        return f"RustTorrent\n{speeds}\n{counts}"

    def observe(self, packet):
        # Keep only the header and szTip. Validate outside the window procedure.
        if packet.startswith(SIGNATURE):
            self.packets.append(packet[:TIP_END])
            # Simulate a shell that lost the icon. Reject exactly the first
            # NIM_MODIFY carrying the fixture's counts, never its registration.
            if not self.refused and len(packet) >= TIP_END:
                _, command, _, _, _, flags = struct.unpack_from("<6I", packet)
                expected = (self.initial + "\0").encode("utf-16le")
                if command == 1 and flags & NIF_TIP and packet.startswith(expected, TIP_OFFSET):
                    self.refused = True
                    return False

    def events(self):
        result = []
        for packet in tuple(self.packets):
            event = decode_tray_tip(packet, self.manager, muted=True)
            if not event:
                continue
            command, tip = event
            # Never log or export unrecognised text.
            if command != "DELETE" and tip not in self.allowed:
                raise AssertionError("Unexpected or private content in the tray tooltip (redacted)")
            if command == "MODIFY" and result and result[-1][1] == tip:
                raise AssertionError("An unchanged sample triggered a redundant tooltip update")
            result.append(event)
        return result

    def save(self, directory, language):
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / f"{language}-tray-activity.json"
        entries = [dict(operation=operation, tooltip=tip) for operation, tip in self.events()]
        path.write_text(json.dumps(entries, indent=2, ensure_ascii=False), encoding="utf-8")

    def toggle(self, pid, pause):
        # Use the ordinary library toolbar, scoped to the same private process.
        # The existing worker helpers do not send input to the default desktop.
        shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        env = dict(os.environ, TRAY_TEST_PID=str(pid), TRAY_TEST_WINDOW=str(self.manager),
                   TRAY_TEST_ROW=QUEUE_NAMES[0], TRAY_TEST_ACTION=self.translate("Pausar" if pause else "Reanudar"),
                   TRAY_TEST_STATE=self.translate("En pausa" if pause else "En cola"))
        script = r"""
            $ErrorActionPreference = 'Stop'
            . ./smoke_windows_ui.ps1
            . ./smoke_windows_transfer_rows.ps1
            $app = Get-Process -Id ([int]$env:TRAY_TEST_PID)
            $windowHandle = [SmokeWindow]::Find($app.Id)
            if ($windowHandle.ToInt64() -ne [long]$env:TRAY_TEST_WINDOW) { throw 'Wrong test library' }
            Invoke-Control 'test transfer' { Transfer-Row $env:TRAY_TEST_ROW }
            $null = Wait-Until 'selected test transfer' {
                $row = Transfer-Row $env:TRAY_TEST_ROW
                $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
                    [Windows.Automation.ToggleState]::On
            }
            Invoke-Button $env:TRAY_TEST_ACTION
            $null = Wait-Until 'changed transfer state' {
                (Get-UiDescription $windowHandle $env:TRAY_TEST_ROW -Focusable).StartsWith($env:TRAY_TEST_STATE)
            }
        """
        subprocess.run([str(shell), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
                        "-Command", script],
                       cwd=Path(__file__).resolve().parent, env=env, check=True, timeout=40,
                       creationflags=subprocess.CREATE_NO_WINDOW)
