"""Exercise the real stdio test tool after duckdb.py has primed the package cache."""
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

import hosted


def send(proc, method, params, **fields):
    message = {"jsonrpc": "2.0", "method": method, "params": params, **fields}
    proc.stdin.write(json.dumps(message) + "\n")
    proc.stdin.flush()


@contextmanager
def session(folder, **env):
    with subprocess.Popen([sys.argv[1], "mcp", folder], text=True, encoding="utf-8",
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env={**os.environ, **env}) as proc:
        try:
            send(proc, "initialize", {"protocolVersion": "2025-11-25"}, id=0)
            assert "result" in json.loads(proc.stdout.readline())
            send(proc, "notifications/initialized", {})
            yield proc
            proc.stdin.close()
            assert proc.wait(timeout=10) == 0
        finally:
            if proc.poll() is None:
                proc.kill()


def submit(proc, number, **args):
    inputs = {"target": {"duckdb": "data.json"}, "suite": "cases.json", **args}
    send(proc, "tools/call", {"name": "test", "arguments": inputs}, id=number)


def reply(proc, number, status="ok", semantics="import"):
    message = json.loads(proc.stdout.readline())
    assert message["id"] == number, message
    result = message["result"]
    body = result["structuredContent"]
    assert len(result["content"][0]["text"].encode()) <= 64 * 1024
    assert body == json.loads(result["content"][0]["text"])
    assert body["status"] == status and result["isError"] == (status == "refused"), body
    tests = body["tests"]
    assert tests["source"] == "localDuckDb" and tests["semantics"] == semantics, body
    return body


def fixtures(folder):
    hosted.stage(folder, False, False)
    (folder / "data.json").write_text(json.dumps({"tables": hosted.DATA}))
    orders = hosted.case("orders", 'EVALUATE ROW("v",[Orders])', 2)
    (folder / "cases.json").write_text(json.dumps({"cases": [orders]}))
    first, repeat = [], []
    for _ in range(3):
        with session(folder, DAXWRIGHT_DUCKDB_TIMINGS="1") as proc:
            for number, samples in enumerate([first] + [repeat] * 5, 1):
                start = time.perf_counter()
                submit(proc, number)
                assert reply(proc, number)["tests"]["passed"] == 1
                samples.append((time.perf_counter() - start) * 1000)
                timing = json.loads(proc.stderr.readline())
                assert ("node" in timing) == (number == 1) and "database" in timing, timing
    print(f"MCP cached, one case, median ms: first (n=3) {statistics.median(first):.2f}, "
          f"repeat (n=15) {statistics.median(repeat):.2f}", flush=True)

    with session(folder) as proc:
        submit(proc, 1)
        reply(proc, 1)
        changed = json.loads((folder / "data.json").read_text())
        changed["tables"][1]["rows"].pop()
        one = hosted.case("one", 'EVALUATE ROW("v",[Orders])', 1)
        submit(proc, 2, target={"duckdb": changed, "semantics": "directlake"},
               suite={"cases": [one, orders]}, select=["one"], full=True)
        assert reply(proc, 2, semantics="directlake")["tests"]["comparisons"] == 1
        submit(proc, 3)
        reply(proc, 3)

        lines = folder / "tables" / "Lines.tmdl"
        original = lines.read_text()
        lines.write_text(original.replace("DISTINCTCOUNT(Lines[OrderID])", "COUNTROWS(Lines)"))
        submit(proc, 4)
        assert reply(proc, 4, "degraded")["tests"]["failed"] == 1
        three = hosted.case("three", 'EVALUATE ROW("v",[Orders])', 3)
        submit(proc, 5, suite={"cases": [three]})
        reply(proc, 5)
        lines.write_text(original)
        submit(proc, 6)
        reply(proc, 6)
        clock = hosted.case("clock", 'EVALUATE ROW("v",TODAY())', 1)
        submit(proc, 7, suite={"cases": [clock]})
        tests = reply(proc, 7, "refused")["tests"]
        assert tests["passed"] == 0 and tests["notRun"] == 1 and tests["issues"][0]["message"]
        large = hosted.case("large", 'EVALUATE ROW("v",[Orders]) // ' + "x" * 70000, 2)
        submit(proc, 8, suite={"cases": [large]}, full=True)
        body = reply(proc, 8)
        assert body["truncated"] and body["tests"]["passed"] == 1
        controls, _, short = hosted.partial_control()
        submit(proc, 9, suite={"cases": controls}, target={"duckdb": short})
        hosted.check_partial(reply(proc, 9))


def cached_without_staging(folder):
    if os.name == "nt":
        return  # Windows directory chmod does not revoke write access.
    cache = Path(os.environ.get("DAXWRIGHT_DUCKDB_HOME") or Path.home() / ".daxwright" / "duckdb")
    # MCP rejects symlinks anywhere in the model tree, including unrelated subfolders.
    with tempfile.TemporaryDirectory() as root:
        primed = Path(root)
        for package in cache.glob("dax-sql-*"):
            (primed / package.name).symlink_to(package.resolve(), target_is_directory=True)
        primed.chmod(0o555)
        try:
            with session(folder, DAXWRIGHT_DUCKDB_HOME=root) as proc:
                submit(proc, 1)
                assert reply(proc, 1)["tests"]["passed"] == 1
        finally:
            primed.chmod(0o700)


def recovery(folder):
    # Fail at startup, before the worker can answer. No production fault-injection switches.
    hook = folder / "startup.mjs"
    hook.write_text("""
import { readFileSync } from 'node:fs';
import { spawn } from 'node:child_process';
const mode = readFileSync(new URL('mode', import.meta.url), 'utf8');
if (mode === 'exit') process.exit(1);
if (mode === 'hang') {
    const late = new URL('late', import.meta.url);
    spawn(process.execPath, ['-e', `
        const fs = require('node:fs');
        const late = new URL(process.argv[1]);
        fs.writeFileSync(new URL('started', late), 'started');
        setTimeout(() => fs.writeFileSync(late, 'late'), 3000)
    `, late.href], {env: {...process.env, NODE_OPTIONS: ''}, stdio: 'ignore'});
    console.error('waiting');
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 15000);
}
""")
    mode = folder / "mode"
    with session(folder, NODE_OPTIONS=f"--import={hook.as_uri()}") as proc:
        mode.write_text("exit")
        submit(proc, 1)
        assert reply(proc, 1, "refused")["tests"]["ran"] == 0
        mode.write_text("hang")
        submit(proc, 2, timeoutMs=2500)
        assert proc.stderr.readline().strip() == "waiting"
        assert reply(proc, 2, "refused")["tests"]["ran"] == 0
        submit(proc, 3, timeoutMs=10000)
        assert proc.stderr.readline().strip() == "waiting"
        submit(proc, 4, timeoutMs=100)
        assert reply(proc, 4, "refused")["tests"]["ran"] == 0
        mode.write_text("run")
        send(proc, "notifications/cancelled", {"requestId": 3})
        submit(proc, 5, timeoutMs=8000)
        assert reply(proc, 5)["tests"]["passed"] == 1
    assert (folder / "started").exists(), "the installer control did not start"
    time.sleep(3.1)
    assert not (folder / "late").exists(), "an installer survived the worker"
    print("MCP recovered after worker exit, timeout, queued timeout and cancellation")


def cancelled_install(folder):
    cache = folder / "cold"
    hook = folder / "installer.mjs"
    hook.write_text("""
import { basename } from 'node:path';
import { writeFileSync } from 'node:fs';
if (basename(process.cwd()).startsWith('install-')) {
    writeFileSync(new URL('installing', import.meta.url), 'started');
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10000);
    process.exit(1);
}
""")
    with session(folder, NODE_OPTIONS=f"--import={hook.as_uri()}", DAXWRIGHT_DUCKDB_HOME=str(cache)) as proc:
        submit(proc, 1, timeoutMs=4000)
        assert reply(proc, 1, "refused")["tests"]["ran"] == 0
        assert (folder / "installing").exists()
        assert not list(cache.glob("install-*")), "abandoned staging directory"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        fixtures(Path(root))
        cached_without_staging(Path(root))
        recovery(Path(root))
        cancelled_install(Path(root))
