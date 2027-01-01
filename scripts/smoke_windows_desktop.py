"""Run a native UI Automation test on an unshown Windows desktop and contain its children in a job."""

import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import subprocess
import sys
import time
import uuid


class Startup(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD), ("reserved", wintypes.LPWSTR),
        ("desktop", wintypes.LPWSTR), ("title", wintypes.LPWSTR),
        ("x", wintypes.DWORD), ("y", wintypes.DWORD), ("width", wintypes.DWORD),
        ("height", wintypes.DWORD), ("chars_x", wintypes.DWORD), ("chars_y", wintypes.DWORD),
        ("fill", wintypes.DWORD), ("flags", wintypes.DWORD), ("show", wintypes.WORD),
        ("reserved_len", wintypes.WORD), ("reserved_ptr", ctypes.c_void_p),
        ("stdin", wintypes.HANDLE), ("stdout", wintypes.HANDLE), ("stderr", wintypes.HANDLE),
    ]


class ProcessInfo(ctypes.Structure):
    _fields_ = [("process", wintypes.HANDLE), ("thread", wintypes.HANDLE),
                ("pid", wintypes.DWORD), ("tid", wintypes.DWORD)]


class Limits(ctypes.Structure):
    _fields_ = [
        ("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64), ("flags", wintypes.DWORD),
        ("min_working_set", ctypes.c_size_t), ("max_working_set", ctypes.c_size_t),
        ("active", wintypes.DWORD), ("affinity", ctypes.c_size_t), ("priority", wintypes.DWORD),
        ("scheduling", wintypes.DWORD),
    ]


class ExtendedLimits(ctypes.Structure):
    _fields_ = [("basic", Limits), ("io_counters", ctypes.c_uint64 * 6),
                ("memory_limits_and_peaks", ctypes.c_size_t * 4)]


class Accounting(ctypes.Structure):
    _fields_ = [("times", ctypes.c_int64 * 4), ("faults", wintypes.DWORD),
                ("total", wintypes.DWORD), ("active", wintypes.DWORD), ("terminated", wintypes.DWORD)]


def powershell_command(app, work, worker, options=(), helpers=()):
    executable = str(Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe")
    # Windows PowerShell 5.1 needs a BOM for the Spanish UI labels.
    for source in (worker.with_name("smoke_windows_ui.ps1"), *(worker.with_name(name) for name in helpers), worker):
        (work / source.name).write_text(source.read_text(encoding="utf-8-sig"), encoding="utf-8-sig")
    return [executable, "-NoProfile", "-ExecutionPolicy", "RemoteSigned",
            "-File", str(work / worker.name), str(app), str(work), *options]


def run_desktop(app, work, worker, options=(), tick=None, timeout=120, helpers=()):
    # Create an unshown desktop, keeping the interactive user's window and focus intact.
    user = ctypes.WinDLL("user32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    user.CreateDesktopW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, ctypes.c_void_p,
                                    wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
    user.CreateDesktopW.restype = wintypes.HANDLE
    user.CloseDesktop.argtypes = [wintypes.HANDLE]
    user.GetProcessWindowStation.restype = wintypes.HANDLE
    user.GetUserObjectInformationW.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                               wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    kernel.CreateProcessW.argtypes = [
        wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p, ctypes.c_void_p,
        wintypes.BOOL, wintypes.DWORD, ctypes.c_void_p, wintypes.LPCWSTR,
        ctypes.POINTER(Startup), ctypes.POINTER(ProcessInfo),
    ]
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    kernel.CreateJobObjectW.restype = wintypes.HANDLE
    kernel.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    kernel.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    kernel.TerminateJobObject.argtypes = [wintypes.HANDLE, wintypes.UINT]
    kernel.ResumeThread.argtypes = [wintypes.HANDLE]
    kernel.ResumeThread.restype = wintypes.DWORD
    kernel.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    kernel.QueryInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                                wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    if worker.suffix == ".py":
        executable = sys.executable
        args = [executable, str(worker.resolve()), str(app), "--worker", str(work), *options]
    else:
        args = powershell_command(app, work, worker, options, helpers)
        executable = args[0]
    cmd = ctypes.create_unicode_buffer(subprocess.list2cmdline(args))
    station = ctypes.create_unicode_buffer(256)
    needed = wintypes.DWORD()
    if not user.GetUserObjectInformationW(user.GetProcessWindowStation(), 2, station,
                                          ctypes.sizeof(station), ctypes.byref(needed)):
        raise ctypes.WinError(ctypes.get_last_error())
    name = "RustTorrentQA" + uuid.uuid4().hex
    desktop = user.CreateDesktopW(name, None, None, 0, 0x1ff, None)
    if not desktop:
        raise ctypes.WinError(ctypes.get_last_error())
    start = Startup()
    start.cb = ctypes.sizeof(start)
    start.desktop = station.value + "\\" + name
    process = ProcessInfo()
    job = None
    assigned = False
    try:
        job = kernel.CreateJobObjectW(None, None)
        if not job:
            raise ctypes.WinError(ctypes.get_last_error())
        limits = ExtendedLimits()
        limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not kernel.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
            raise ctypes.WinError(ctypes.get_last_error())
        # Assign the suspended worker before it has a chance to launch the GUI.
        if not kernel.CreateProcessW(executable, cmd, None, None, False, 0x08000004,
                                     None, str(work), ctypes.byref(start), ctypes.byref(process)):
            raise ctypes.WinError(ctypes.get_last_error())
        assigned = bool(kernel.AssignProcessToJobObject(job, process.process))
        if not assigned or kernel.ResumeThread(process.thread) == 0xffffffff:
            raise ctypes.WinError(ctypes.get_last_error())
        deadline = time.monotonic() + timeout
        while kernel.WaitForSingleObject(process.process, 100) == 258:
            if time.monotonic() >= deadline:
                raise TimeoutError("The isolated Windows test did not finish in time")
            if tick is not None:
                tick()
        code = wintypes.DWORD()
        if not kernel.GetExitCodeProcess(process.process, ctypes.byref(code)):
            raise ctypes.WinError(ctypes.get_last_error())
        if code.value != 0:
            report = work / "error.txt"
            diagnosis = report.read_text(encoding="utf-8-sig") if report.exists() else f"Windows test process exited with {code.value}"
            raise RuntimeError(diagnosis)
    finally:
        if process.process:
            if assigned:
                # This includes RustTorrent if UI Automation ever stops responding.
                kernel.TerminateJobObject(job, 1)
                counts = Accounting()
                deadline = time.monotonic() + 8
                while kernel.QueryInformationJobObject(job, 1, ctypes.byref(counts), ctypes.sizeof(counts), None):
                    if not counts.active or time.monotonic() >= deadline:
                        break
                    time.sleep(.05)
            else:
                kernel.TerminateProcess(process.process, 1)
            kernel.WaitForSingleObject(process.process, 5000)
            kernel.CloseHandle(process.thread)
            kernel.CloseHandle(process.process)
        if job:
            kernel.CloseHandle(job)
        user.CloseDesktop(desktop)
