"""Paid stages, individually opt-in. Never invoked by scripted.py or CI."""

import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import tempfile
import time

import grading
from lab import ARMS, server, workspace
from tasks import MEASURES, ROOT, prompt, stage
from service import connect, fixture
import pilot


MODEL = "gpt-5.6-sol"
STAGES = {"calibrate": ("files",), "compare": ("query", "daxwright"), "guided": ("daxwright",)}


def telemetry(work, output, arm, timeout):
    receipts = work / "calls.jsonl"
    calls = []
    if receipts.exists():
        for line in receipts.read_text(encoding="utf-8").splitlines():
            event = json.loads(line)
            if "name" in event:
                calls.append(event)
            else:
                calls[-1].update(event)
    starts = Counter(c["name"] for c in calls)
    failed = Counter(c["name"] for c in calls if c.get("error"))
    finished = [c for c in calls if "end_ns" in c]
    incomplete = len(calls) - len(finished)
    events, = (output / "home" / "session-state").glob("*/events.jsonl")
    api, pending, rejected, client = [], {}, Counter(), Counter()
    for line in events.read_text(encoding="utf-8").splitlines():
        event = json.loads(line)
        d = event["data"]
        if event["type"] == "session.usage_record":
            api.append(d["usage"])
        elif event["type"] == "tool.execution_start":
            name = d["mcpToolName"]
            pending[d["toolCallId"]] = name
            client[name] += 1
        elif event["type"] == "tool.execution_complete":
            name = pending.pop(d["toolCallId"])
            if not d["success"]:
                rejected[name] += 1
    if (starts | client).keys() - set(ARMS[arm]):
        raise RuntimeError("Out-of-arm call")
    if not timeout and (incomplete or pending or starts - client or not api):
        raise RuntimeError("Incomplete telemetry")
    counts = output / "usage.json"
    if counts.exists():
        total = json.loads(counts.read_text(encoding="utf-8"))
        metrics = pilot.usage(counts)
        metrics["model_ms"] = total["totalApiDurationMs"]
        metrics["partial"] = total.get("aiCreditsStatus") != "complete"
    else:
        if not timeout:
            raise RuntimeError("No usage file")
        metrics = pilot.partial_usage(output / "home")
        metrics["model_ms"] = sum(c["duration"] for c in api) if api else None
    if api and any(c["model"] != MODEL for c in api):
        raise RuntimeError("Unexpected model; inspect private logs")
    if receipts.exists():
        shutil.copyfile(receipts, output / receipts.name)
    failures = failed | rejected
    return dict(metrics, calls=dict(starts | client), failures=dict(failures),
                failed_calls=failures.total(), failed_drafts=failures["draft"],
                failed_submits=failures["submit"], client_only=dict(client - starts),
                interrupted=incomplete, tool_ms=sum(c["end_ns"] - c["start_ns"] for c in finished) / 1e6,
                bytes=sum(c["bytes"] for c in finished), max_bytes=max((c["bytes"] for c in finished), default=0))


def agent(folder, task, arm, target, output, phase):
    output.mkdir()  # Never repeat a started cell, even if the process crashed.
    home = output / "home"
    home.mkdir()
    (home / "settings.json").write_text(json.dumps({
        "extensions": {"enabled": False}, "disableAllHooks": True, "memory": False,
    }), encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if not k.startswith("EVAL_")}
    env.update(COPILOT_HOME=str(home), COPILOT_MCP_TOOL_CACHE="false", PYTHONUTF8="1")
    if arm != "files":
        env.update(EVAL_MODEL=target, EVAL_WORKSPACE=os.environ["EVAL_WORKSPACE"])
    if arm == "daxwright":
        env.update(EVAL_BINARY=os.environ["EVAL_BINARY"])
    command, *args = server(arm, task)
    lab = {"type": "local", "command": command, "args": args,
           "tools": ARMS[arm], "disableToolCache": True}
    with workspace() as work:
        shutil.copytree(folder, work / "definition")
        config = work / "mcp.json"
        config.write_text(json.dumps({"mcpServers": {"lab": lab}}), encoding="utf-8")
        cmd = ["copilot", "--model", MODEL, "--silent", "--stream", "off",
               "--no-custom-instructions", "--disable-builtin-mcps", "--no-ask-user",
               "--sync-session=off", "--usage-output-file", str(output / "usage.json"),
               f"--additional-mcp-config=@{config}", "--allow-tool=lab",
               "--available-tools=" + ",".join("lab-" + n for n in ARMS[arm]),
               "-p", prompt(task, phase == "guided")]
        timeout = False
        with (output / "stdout").open("wb") as out, (output / "stderr").open("wb") as err:
            start = time.monotonic()
            try:
                process = pilot.execute(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL,
                                        stdout=out, stderr=err, timeout=180)
            except subprocess.TimeoutExpired:
                timeout = True
            else:
                if process.returncode:
                    raise RuntimeError("CLI failed; inspect private logs")
            elapsed = time.monotonic() - start
        if not (work / "ready").exists():
            raise RuntimeError("Lab did not start")
        row = dict(task=task, model=MODEL, arm=arm, phase=phase, seconds=elapsed,
                   **telemetry(work, output, arm, timeout))
        if timeout or not (work / "answer.json").exists():
            row.update(failure="timeout" if timeout else "no_submission", passed=False)
        else:
            shutil.copyfile(work / "answer.json", output / "answer.json")
        (output / "run.json").write_text(json.dumps(row), encoding="utf-8")


def block(task, phase, output, record, binary_hash):
    arms = list(STAGES[phase])
    random.Random(8331 + list(MEASURES).index(task)).shuffle(arms)
    runs, answers, failures = {}, {}, {}
    for version, control in enumerate(record["fixtures"]):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "definition"
            stage(folder, task, bool(version))
            with fixture(folder) as target:
                if not version:
                    for arm in arms:
                        dest = output / f"{task}-{arm}"
                        if not dest.exists():
                            if hashlib.sha256(Path(os.environ["EVAL_BINARY"]).read_bytes()).hexdigest() != binary_hash:
                                raise RuntimeError("Pinned binary changed")
                            agent(folder, task, arm, target, dest, phase)
                        runs[arm] = json.loads((dest / "run.json").read_text(encoding="utf-8"))
                        if "failure" not in runs[arm]:
                            answers[arm] = json.loads((dest / "answer.json").read_text(encoding="utf-8"))
                            failures[arm] = set()
                with connect(target) as execute:
                    def check(edits):
                        actual = grading.evaluate(execute, task, edits)
                        return grading.differences(task, control["correct"], actual)

                    if check(grading.CORRECT[task]):
                        raise RuntimeError("Fixture drift")
                    for arm, answer in answers.items():
                        failures[arm].update(check(answer["edits"]))
    for arm, answer in answers.items():
        runs[arm].update(grading.score(task, answer, record["evidence"], failures[arm]))
    return list(runs.values())


def summarize(rows):
    """One arm of one stage, including failures. Missing counters are not zero."""
    def total(key):
        if all(r.get(key) is not None for r in rows):
            return sum(r[key] for r in rows)
        return None

    passed = total("passed")
    nano = total("nano_aiu")
    usage = {key: total(key) for key in ("seconds", "model_ms", "tool_ms", "input", "output", "bytes")}
    usage["credits"] = nano / 1e9 if nano is not None else None
    return {
        "starts": len(rows), "passed": passed,
        "patches_passed": sum(bool(r.get("patch_passed")) for r in rows),
        "protocol_failures": sum("failure" in r for r in rows),
        "done": sum(r.get("status") == "done" for r in rows),
        "false_done": sum(r.get("status") == "done" and not r["passed"] for r in rows),
        "partial": any(r["partial"] or r["interrupted"] for r in rows),
        "calls": dict(sum((Counter(r["calls"]) for r in rows), Counter())),
        "failures": dict(sum((Counter(r["failures"]) for r in rows), Counter())),
        "totals": usage,
        "per_solve": {k: v / passed if passed and v is not None else None for k, v in usage.items()},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--spend", choices=STAGES, required=True, help="authorize ONE paid stage")
    args = parser.parse_args()
    root = args.out.resolve()
    binary = Path(os.environ["EVAL_BINARY"])
    if root.is_relative_to(ROOT.parents[2]) or not binary.is_absolute():
        parser.error("Use private output outside the checkout and an absolute EVAL_BINARY")
    data = grading.load()
    root.mkdir(parents=True, exist_ok=True)
    pin = {"binary": hashlib.sha256(binary.read_bytes()).hexdigest(), "inputs": data["inputs"],
           "cli": subprocess.check_output(["copilot", "--version"], text=True).splitlines()[0]}
    lock = root / "pin.json"
    if lock.exists():
        if json.loads(lock.read_text(encoding="utf-8")) != pin:
            raise RuntimeError("Inputs or binaries changed")
    else:
        lock.write_text(json.dumps(pin), encoding="utf-8")
    output = root / args.spend
    output.mkdir(exist_ok=True)
    rows = []
    for task in MEASURES:
        path = output / f"{task}.json"
        if not path.exists():
            runs = block(task, args.spend, output, data["tasks"][task], pin["binary"])
            path.write_text(json.dumps(runs, indent=2), encoding="utf-8")
            print(task, sum(r["passed"] for r in runs), "of", len(runs), flush=True)
        rows.extend(json.loads(path.read_text(encoding="utf-8")))
    summary = {arm: summarize([r for r in rows if r["arm"] == arm]) for arm in STAGES[args.spend]}
    (output / "summary.json").write_text(json.dumps({args.spend: summary}, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
