"""Keep a trial's CLI and its descendants inside one shutdown boundary."""

from contextlib import contextmanager
import os
import signal
import subprocess
import sys
import time


def wait_empty(process, active, seconds):
    deadline = time.monotonic() + seconds
    while process.poll() is None or active():
        if time.monotonic() >= deadline:
            return False
        time.sleep(.02)
    return True


@contextmanager
def windows_job(command, **options):
    import ctypes as ct
    from ctypes.wintypes import DWORD, HANDLE, LARGE_INTEGER

    class Accounting(ct.Structure):
        _fields_ = [("times", LARGE_INTEGER * 4), ("page_faults", DWORD),
                    ("total", DWORD), ("active", DWORD), ("terminated", DWORD)]

    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = HANDLE
    job = HANDLE(kernel.CreateJobObjectW(None, None))
    if not job:
        raise ct.WinError(ct.get_last_error())

    def active():
        info = Accounting()
        if not kernel.QueryInformationJobObject(job, 1, ct.byref(info), ct.sizeof(info), None):
            raise ct.WinError(ct.get_last_error())
        return info.active

    # Block before spawning the CLI: assigning an already-running CLI to the
    # job would miss descendants it launched in the meantime.
    gate = ("import subprocess, sys\n"
            "if sys.stdin.buffer.read(1) == b'x':\n"
            "    sys.exit(subprocess.call(sys.argv[1:], stdin=subprocess.DEVNULL))")
    try:
        with subprocess.Popen([sys.executable, "-c", gate, *command], stdin=subprocess.PIPE,
                              creationflags=subprocess.CREATE_NEW_PROCESS_GROUP, **options) as process:
            if not kernel.AssignProcessToJobObject(job, HANDLE(process._handle)):
                raise ct.WinError(ct.get_last_error())
            try:
                process.stdin.write(b"x")
                process.stdin.close()
                yield process
            finally:
                try:
                    if process.poll() is None:
                        process.send_signal(signal.CTRL_BREAK_EVENT)
                        wait_empty(process, active, 1)
                finally:
                    if active():
                        if not kernel.TerminateJobObject(job, 1):
                            raise ct.WinError(ct.get_last_error())
                        if not wait_empty(process, active, 10):
                            raise RuntimeError("CLI job shutdown unconfirmed")
    finally:
        kernel.CloseHandle(job)


@contextmanager
def process_group(command, **options):
    with subprocess.Popen(command, start_new_session=True, stdin=subprocess.DEVNULL, **options) as process:
        def send(sig):
            try:
                os.killpg(process.pid, sig)
                return True
            except ProcessLookupError:
                return False

        try:
            yield process
        finally:
            send(signal.SIGTERM)
            if not wait_empty(process, lambda: send(0), 1):
                send(signal.SIGKILL)
                if not wait_empty(process, lambda: send(0), 10):
                    raise RuntimeError("CLI process group shutdown unconfirmed")


launch = windows_job if os.name == "nt" else process_group
