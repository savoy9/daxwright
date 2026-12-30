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
def windows_job(command, grace=10, **options):
    import ctypes as ct
    from ctypes.wintypes import DWORD, HANDLE, LARGE_INTEGER

    class Accounting(ct.Structure):
        _fields_ = [("times", LARGE_INTEGER * 4), ("page_faults", DWORD),
                    ("total", DWORD), ("active", DWORD), ("terminated", DWORD)]

    class BasicLimits(ct.Structure):
        _fields_ = [("times", LARGE_INTEGER * 2), ("flags", DWORD),
                    ("working_set", ct.c_size_t * 2), ("process_limit", DWORD),
                    ("affinity", ct.c_size_t), ("priority", DWORD), ("scheduling", DWORD)]

    class ExtendedLimits(ct.Structure):
        _fields_ = [("basic", BasicLimits), ("io", ct.c_ulonglong * 6),
                    ("memory", ct.c_size_t * 4)]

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
        limits = ExtendedLimits()
        limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not kernel.SetInformationJobObject(job, 9, ct.byref(limits), ct.sizeof(limits)):
            raise ct.WinError(ct.get_last_error())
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
                        wait_empty(process, active, grace)
                finally:
                    if active():
                        if not kernel.TerminateJobObject(job, 1):
                            raise ct.WinError(ct.get_last_error())
                        if not wait_empty(process, active, 10):
                            raise RuntimeError("CLI job shutdown unconfirmed")
    finally:
        kernel.CloseHandle(job)


@contextmanager
def adopt_orphans():
    # PID 1 in a container need not reap zombies. Temporarily adopt the
    # launcher's orphans so the runner can reap its own group after exit.
    if sys.platform != "linux":
        yield
        return
    import ctypes as ct

    prctl = ct.CDLL(None, use_errno=True).prctl
    previous = ct.c_int()
    get_subreaper, set_subreaper = 37, 36
    if prctl(get_subreaper, ct.byref(previous), 0, 0, 0) or prctl(set_subreaper, 1, 0, 0, 0):
        raise OSError(ct.get_errno(), "Cannot adopt CLI descendants")
    try:
        yield
    finally:
        if prctl(set_subreaper, previous.value, 0, 0, 0):
            raise OSError(ct.get_errno(), "Cannot restore child subreaper setting")


@contextmanager
def process_group(command, grace=10, **options):
    with adopt_orphans(), subprocess.Popen(
            command, start_new_session=True, stdin=subprocess.DEVNULL, **options) as process:
        def send(sig):
            try:
                os.killpg(process.pid, sig)
                return True
            except ProcessLookupError:
                return False

        def active():
            # wait_empty has already reaped the launcher. Never wait on a
            # child outside this trial's private process group.
            try:
                while os.waitpid(-process.pid, os.WNOHANG)[0]:
                    pass
            except ChildProcessError:
                pass
            return send(0)

        try:
            yield process
        finally:
            send(signal.SIGTERM)
            if not wait_empty(process, active, grace):
                send(signal.SIGKILL)
                if not wait_empty(process, active, 10):
                    raise RuntimeError("CLI process group shutdown unconfirmed")


launch = windows_job if os.name == "nt" else process_group
