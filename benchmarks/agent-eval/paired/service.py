"""Fixture lifetime and independent, read-only ADOMD.NET queries."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import subprocess
import time


ROOT = Path(__file__).resolve().parent
ENGINE = ROOT / "engine/bin/Release/net9.0/Service.dll"
HELPER = ROOT.parents[2] / "helper/bin/Release/net8.0/Daxwright.Helper.dll"


def send(proc, value):
    print(json.dumps(value), file=proc.stdin, flush=True)


def receive(proc):
    line = proc.stdout.readline()
    if not line:
        raise RuntimeError("Engine process exited without a response")
    return json.loads(line)


@contextmanager
def fixture(folder):
    with subprocess.Popen(["dotnet", HELPER, "fixture"], text=True, encoding="utf-8",
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        send(proc, {"folder": str(folder), "workspace": os.environ["EVAL_WORKSPACE"],
                    "tables": [], "timeoutMs": 2_700_000})
        ready = receive(proc)
        if "ready" not in ready:
            raise RuntimeError(ready)
        try:
            yield ready["ready"]["model"]
        finally:
            proc.stdin.close()
            done = receive(proc)
            if proc.wait() or done != {"done": True}:
                raise RuntimeError(f"Fixture cleanup unconfirmed: {done}")


_auth = None


def credentials():
    global _auth
    if not _auth or _auth["expires_on"] < time.time() + 300:
        _auth = json.loads(subprocess.check_output(
            ["az.cmd" if os.name == "nt" else "az", "account", "get-access-token",
             "--resource", "https://analysis.windows.net/powerbi/api", "-o", "json", "--only-show-errors"],
            stdin=subprocess.DEVNULL, timeout=90))
    return _auth


@contextmanager
def connect(model):
    auth = credentials()
    with subprocess.Popen(["dotnet", ENGINE, model], text=True, encoding="utf-8",
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        send(proc, auth)

        def query(dax):
            if not re.match(r"\s*(DEFINE|EVALUATE)\b", dax, re.I):
                raise ValueError("Start a DAX query with DEFINE or EVALUATE.")
            send(proc, dax)
            return receive(proc)

        yield query
        proc.stdin.close()
        if proc.wait():
            raise RuntimeError("ADOMD process failed")
