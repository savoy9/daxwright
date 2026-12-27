"""One explicitly authorized paid stage. No automatic retries or stage advancement."""

import argparse
from collections import Counter
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
from statistics import median
import subprocess
import time

from cases import ROOT, prompt, stage
from boundary import ARMS, server
from lab import workspace
from oracle import grade, model
import pilot
from trials import MODEL, summarize


STAGES = {"files": [0], "compare": [0], "repeat": [1, 2, 3, 4]}


def blocks(phase):
    for index in STAGES[phase]:
        for task in (["easy"] if not index else []) + ["speed", "ledger"]:
            arms = ["query", "daxwright"]
            if (index + int(task == "ledger")) % 2:
                arms.reverse()
            yield index, task, ["files"] if phase == "files" else arms


def advance(phase, rows):
    if any(not r["passed"] for r in rows if r["task"] == "easy"):
        return False
    hard = [r for r in rows if r["task"] != "easy"]
    if phase == "files":
        return not any(r.get("patch_passed") or "failure" in r for r in hard)
    if phase == "compare":
        return all(any(r["passed"] for r in hard if r["task"] == t) for t in ("speed", "ledger"))
    return False


def report(rows):
    result = {}
    for task in ("easy", "speed", "ledger"):
        cells = {(r["index"], r["arm"]): r for r in rows if r["task"] == task}
        if not cells:
            continue
        arms = sorted({a for _, a in cells})
        entry = result[task] = {}
        for arm in arms:
            runs = [r for (_, a), r in cells.items() if a == arm]
            entry[arm] = summarize(runs)
            entry[arm]["evidence_passed"] = sum(bool(r.get("evidence_passed")) for r in runs)
        if "query" not in arms:
            continue
        pairs = []
        for index in sorted({i for i, _ in cells}):
            q, d = cells[index, "query"], cells[index, "daxwright"]
            outcome = ("both" if d["passed"] else "query") if q["passed"] else (
                "daxwright" if d["passed"] else "neither")
            pair = {"index": index, "outcome": outcome}
            if outcome == "both":
                for key in ("seconds", "input", "output"):
                    if q.get(key) and d.get(key) is not None:
                        pair[key] = {"delta": d[key] - q[key], "ratio": d[key] / q[key]}
            pairs.append(pair)
        entry["pairs"] = pairs
        entry["joint_median_ratios"] = {
            key: median(p[key]["ratio"] for p in pairs if key in p)
            for key in ("seconds", "input", "output") if any(key in p for p in pairs)}
    return result


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write(path, value):
    with path.open("x", encoding="utf-8") as out:
        json.dump(value, out, indent=2)


def run_until_answer(command, work, timeout, **options):
    group = ({"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if os.name == "nt"
             else {"start_new_session": True})
    answer = work / "answer.json"
    start = time.monotonic()
    with subprocess.Popen(command, cwd=work, **options, **group) as process:
        while process.poll() is None and not answer.exists() and time.monotonic() - start < timeout:
            time.sleep(.02)
        elapsed = time.monotonic() - start
        accepted = answer.exists() and elapsed < timeout
        if process.poll() is None:
            if os.name == "nt":
                process.send_signal(signal.CTRL_BREAK_EVENT)
            else:
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
                raise RuntimeError("CLI group shutdown unconfirmed")
        elif process.returncode and not accepted:
            raise RuntimeError("CLI failed; inspect private logs")
        failure = None if accepted else "timeout" if elapsed >= timeout else "no_submission"
        return elapsed, failure


def metrics(output, arm):
    home = output / "home"
    events, = (home / "session-state").glob("*/events.jsonl")
    allowed = {"lab-" + name for name in ARMS[arm]}
    client, calls, failed = Counter(), Counter(), Counter()
    durations, finished, sizes = [], [], []
    baseline = False
    for line in events.read_text(encoding="utf-8").splitlines():
        event = json.loads(line)
        data = event["data"]
        if event["type"] == "session.tool_baseline" and data["tools"]:
            if {t["name"] for t in data["tools"]} != allowed:
                raise RuntimeError("Wrong CLI tool surface")
            baseline = True
        if event["type"] == "tool.execution_start":
            if data["toolName"] not in allowed:
                raise RuntimeError("Out-of-arm call")
            client[data["toolName"][4:]] += 1
        if event["type"] == "session.usage_record":
            if data["usage"]["model"] != MODEL:
                raise RuntimeError("Wrong model")
            durations.append(data["usage"]["duration"])
    if not baseline or not durations:
        raise RuntimeError("Missing CLI baseline or usage; stop for audit")
    receipts = output / "calls.jsonl"
    if receipts.exists():
        for line in receipts.read_text(encoding="utf-8").splitlines():
            record = json.loads(line)
            if "name" in record:
                name, start = record["name"], record["start_ns"]
                calls[name] += 1
            else:
                finished.append(record["end_ns"] - start)
                sizes.append(record["bytes"])
                if record["error"]:
                    failed[name] += 1
    if calls.keys() - set(ARMS[arm]):
        raise RuntimeError("Out-of-arm receipt")
    counts = output / "usage.json"
    if counts.exists():
        usage = pilot.usage(counts)
        total = read(counts)
        usage.update(partial=total.get("aiCreditsStatus") != "complete",
                     model_ms=total["totalApiDurationMs"])
    else:
        usage = pilot.partial_usage(home)
        usage["model_ms"] = sum(durations)
    return dict(usage, calls=dict(calls | client), failures=dict(failed),
                client_only=dict(client - calls), server_only=dict(calls - client),
                interrupted=calls.total() - len(finished), bytes=sum(sizes), tool_ms=sum(finished)/1e6)


def agent(task, arm, output, target, source):
    output.mkdir()  # A partial start is never repeated.
    home = output / "home"
    home.mkdir()
    write(home / "settings.json", {"extensions": {"enabled": False}, "disableAllHooks": True,
                                   "memory": False})
    env = {k: v for k, v in os.environ.items() if not k.startswith("EVAL_")}
    env.update(COPILOT_HOME=str(home), COPILOT_MCP_TOOL_CACHE="false", PYTHONUTF8="1",
               EVAL_STOP_ON_SUBMIT="1")
    if target:
        env.update(EVAL_MODEL=target, EVAL_WORKSPACE=os.environ["EVAL_WORKSPACE"])
    if arm == "daxwright":
        env.update(EVAL_BINARY=os.environ["EVAL_BINARY"], EVAL_SOURCE=str(source))
    with workspace() as work:
        stage(work / "definition", task)
        cmd, *args = server(arm, task)
        write(work / "mcp.json", {"mcpServers": {"lab": {
            "type": "local", "command": cmd, "args": args, "tools": ARMS[arm], "disableToolCache": True}}})
        command = ["copilot", "--model", MODEL, "--silent", "--stream", "off",
                   "--no-custom-instructions", "--disable-builtin-mcps", "--no-ask-user",
                   "--sync-session=off", "--usage-output-file", str(output / "usage.json"),
                   f"--additional-mcp-config=@{work / 'mcp.json'}", "--allow-tool=lab",
                   "--available-tools=" + ",".join("lab-" + n for n in ARMS[arm]), "-p", prompt(task)]
        with (output / "stdout").open("wb") as out, (output / "stderr").open("wb") as err:
            seconds, failure = run_until_answer(command, work, 180, env=env, stdin=subprocess.DEVNULL,
                                                stdout=out, stderr=err)
        if not (work / "ready").exists():
            raise RuntimeError("Lab did not start")
        for name in ("calls.jsonl", "answer.json"):
            if (work / name).exists():
                shutil.copyfile(work / name, output / name)
        row = dict(arm=arm, model=MODEL, task=task, seconds=seconds, **metrics(output, arm))
        if failure:
            row.update(failure=failure, passed=False)
        write(output / "run.json", row)


def block(root, phase, index, task, arms, seed):
    rows = []
    for arm in arms:
        output = root / phase / f"{index}-{task}-{arm}"
        if not output.exists():
            context = nullcontext((None, None)) if arm == "files" else model(task, seed)
            with context as (target, source):
                agent(task, arm, output, target, source)
        score = output / "score.json"
        if not score.exists():
            row = read(output / "run.json")
            if "failure" not in row:
                answer = read(output / "answer.json")
                row.update(grade(task, seed, {arm: answer})[arm])
            write(score, dict(row, index=index))
        rows.append(read(score))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--spend", choices=STAGES, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    root, phase = args.out.resolve(), args.spend
    binary = Path(os.environ["EVAL_BINARY"])
    if root.is_relative_to(ROOT.parents[2]) or not binary.is_absolute():
        parser.error("Use private output outside the repo and an absolute EVAL_BINARY")
    root.mkdir(exist_ok=True, parents=True)
    previous = {"compare": "files", "repeat": "compare"}.get(phase)
    if previous:
        path = root / previous / "summary.json"
        if not path.is_file() or not read(path)["eligible"]:
            parser.error("Previous stage incomplete or stopped")
    pin = {"binary": hashlib.sha256(binary.read_bytes()).hexdigest(),
           "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
           "cli": subprocess.check_output(["copilot", "--version"], text=True).splitlines()[0]}
    lock = root / "manifest.json"
    if not lock.exists():
        write(lock, {"pin": pin, "seeds": [{t: secrets.randbits(128) for t in ("easy", "speed", "ledger")}
                                           for _ in range(5)]})
    manifest = read(lock)
    if manifest["pin"] != pin:
        raise RuntimeError("Build or input pins changed")
    output = root / phase
    output.mkdir(exist_ok=True)
    rows, blind = [], []
    for index, task, arms in blocks(phase):
        runs = block(root, phase, index, task, arms, manifest["seeds"][index][task])
        rows.extend(runs)
        for row in runs:
            if "failure" not in row:
                cell = f"{index}-{task}-{row['arm']}"
                blind.append((cell, {"task": task, "edits": read(output / cell / "answer.json")["edits"]}))
        print(index, task, sum(r["passed"] for r in runs), "of", len(runs), flush=True)
        if task == "easy" and not all(r["passed"] for r in runs):
            raise RuntimeError("Broken easy control; stop")
    secrets.SystemRandom().shuffle(blind)
    write(output / "blind.json", [patch for _, patch in blind])
    write(output / "key.json", [key for key, _ in blind])
    if phase == "repeat":
        rows.extend(read(root / "compare" / f"{index}-{task}-{arm}" / "score.json")
                    for index, task, arms in blocks("compare") for arm in arms)
    write(output / "summary.json", {"tasks": report(rows), "eligible": advance(phase, rows)})


if __name__ == "__main__":
    main()
