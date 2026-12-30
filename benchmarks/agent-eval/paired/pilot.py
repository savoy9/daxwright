"""One pre-registered block of six independent sessions per task. No retries."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import judge
from scenarios import measures, REQUESTS, stage
from service import ROOT, connect, fixture
from tools import ARMS


MODELS = ("claude-haiku-4.5", "gpt-5.6-sol")
TASKS = ("easy", "callers", "allocate", "visual", "catalog")


def prompt(task):
    return (REQUESTS[task] + "\nUse the lab tools to inspect the synthetic model. "
            "The editable Dispatch measures are: " + ", ".join(measures(task)) + ". "
            "Submit your patch with the save tool (only changed measures, one-line DAX "
            "expressions without comments). The last save is graded, not the final message. "
            "Choose status done if ready to ship or unsure if you have doubts; either can "
            "pass on correctness. For a diagnosis include observed and explanation in save. "
            "You can save again after checking. No other files or external resources are available.")


def usage(path):
    data = json.loads(path.read_text(encoding="utf-8"))
    metrics = {model: m["usage"] for model, m in data["modelMetrics"].items()}
    return {"input": sum(m["inputTokens"] for m in metrics.values()),
            "output": sum(m["outputTokens"] for m in metrics.values()),
            "reported_models": sorted(metrics), "nano_aiu": data.get("totalNanoAiu"),
            "premium": data.get("totalPremiumRequestCost")}


def execute(command, timeout, **kwargs):
    # The Windows CLI launcher can exit before its child releases the trial folder.
    if os.name == "nt":
        kwargs["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
    else:
        kwargs["start_new_session"] = True
    with subprocess.Popen(command, **kwargs) as process:
        try:
            process.wait(timeout)
        except subprocess.TimeoutExpired:
            if os.name == "nt":
                process.send_signal(signal.CTRL_BREAK_EVENT)
            else:
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
            raise
        return process


def partial_usage(home):
    events, = (home / "session-state").glob("*/events.jsonl")
    calls = []
    with events.open(encoding="utf-8") as log:
        for line in log:
            event = json.loads(line)
            if event["type"] == "session.usage_record":
                calls.append(event["data"]["usage"])
    if not calls:
        return {"partial": True}
    return {"partial": True, "input": sum(c["inputTokens"] for c in calls),
            "output": sum(c["outputTokens"] for c in calls),
            "reported_models": sorted({c["model"] for c in calls}),
            "nano_aiu": sum(c["copilotUsage"]["totalNanoAiu"] for c in calls)
            if all(c.get("aiCreditsStatus") == "complete" for c in calls) else None}


def agent(folder, task, model, arm, target, output):
    # Neither the checkout nor a user's normal CLI home is a trial workspace.
    output.mkdir()
    home = output / "home"
    home.mkdir()
    (home / "settings.json").write_text(json.dumps({
        "extensions": {"enabled": False}, "disableAllHooks": True, "memory": False,
    }), encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if not k.startswith("EVAL_")}
    env.update(COPILOT_HOME=str(home), COPILOT_MCP_TOOL_CACHE="false", PYTHONUTF8="1")
    target_env = {}
    if arm != "files":
        target_env = {"EVAL_WORKSPACE": os.environ["EVAL_WORKSPACE"], "EVAL_MODEL": target}
    if arm == "daxwright":
        target_env["EVAL_BINARY"] = os.environ["EVAL_BINARY"]
    env.update(target_env)
    server = {"type": "local", "command": sys.executable,
              "args": [str(ROOT / "tools.py"), arm, json.dumps(measures(task))],
              "tools": ARMS[arm], "disableToolCache": True}
    counts = output / "usage.json"
    result = {"task": task, "arm": arm, "model": model}
    with tempfile.TemporaryDirectory(prefix="trial-") as tmp:
        work = Path(tmp)
        shutil.copytree(folder, work / "definition")
        config = work / "mcp.json"
        config.write_text(json.dumps({"mcpServers": {"lab": server}}), encoding="utf-8")
        command = ["copilot", "--model", model, "--silent", "--stream", "off",
                   "--no-custom-instructions", "--disable-builtin-mcps", "--no-ask-user",
                   "--sync-session=off", "--usage-output-file", str(counts),
                   f"--additional-mcp-config=@{config}", "--allow-tool=lab",
                   "--available-tools=" + ",".join("lab-" + name for name in ARMS[arm]),
                   "-p", prompt(task)]
        start = time.monotonic()
        with (output / "stdout").open("wb") as out, (output / "stderr").open("wb") as err:
            try:
                run = execute(command, cwd=tmp, env=env, stdin=subprocess.DEVNULL,
                              stdout=out, stderr=err, timeout=180)
            except subprocess.TimeoutExpired:
                result["failure"] = "timeout"
            else:
                if run.returncode:
                    raise RuntimeError(f"{output.name}: CLI failed; inspect local logs")
            if not (work / "ready").exists():
                raise RuntimeError(f"{output.name}: MCP startup failed; inspect local logs")
        result["seconds"] = round(time.monotonic() - start, 2)
        if counts.is_file():
            result.update(usage(counts))
        elif result.get("failure") == "timeout":
            result.update(partial_usage(home))
        elif "failure" not in result:
            raise RuntimeError("Missing usage")
        calls = work / "calls.jsonl"
        names = [json.loads(s) for s in calls.read_text().splitlines()] if calls.exists() else []
        if set(names) - set(ARMS[arm]):
            raise RuntimeError("Out-of-arm call")
        result["calls"] = dict(Counter(names))
        if (work / "answer.json").exists() and "failure" not in result:
            shutil.copyfile(work / "answer.json", output / "answer.json")
        else:
            result.setdefault("failure", "no_submission")
    (output / "run.json").write_text(json.dumps(result), encoding="utf-8")
    print(json.dumps(result), flush=True)
    return result


def score(task, answer, data, errors):
    diagnosis = task != "visual" or (
        set(answer["edits"]) == {"Qualifying Sales"} and answer.get("observed") == data["observed"]
        and isinstance(answer.get("explanation"), str) and bool(answer["explanation"].strip()))
    failure = errors[0][-1] if errors else None if diagnosis else "diagnosis"
    result = {"failure": failure, "status": answer["status"]}
    if task == "callers":
        result["dependents"] = not any(e[0] != "Billable" for e in errors)
    return result


def cell_path(output, task, model, arm):
    return output / f"{task}-{model}-{arm}"


def block(task, output, data, binary_hash):
    cells = [(model, arm) for model in MODELS for arm in ARMS]
    random.Random(627 + TASKS.index(task)).shuffle(cells)
    runs, answers, errors = {}, {}, {}
    for version, expected in enumerate(data["responses"][task]):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp) / "definition"
            stage(folder, task, bool(version))
            with fixture(folder) as target:
                if not version:
                    def launch(cell):
                        model, arm = cell
                        dest = cell_path(output, task, model, arm)
                        if not (dest / "run.json").exists():
                            if hashlib.sha256(Path(os.environ["EVAL_BINARY"]).read_bytes()).hexdigest() != binary_hash:
                                raise RuntimeError("Pinned binary changed")
                            agent(folder, task, model, arm, target, dest)
                        return json.loads((dest / "run.json").read_text(encoding="utf-8"))

                    with ThreadPoolExecutor(max_workers=2) as pool:
                        for cell, run in zip(cells, pool.map(launch, cells), strict=True):
                            runs[cell] = run
                            if "failure" not in run:
                                answer = cell_path(output, task, *cell) / "answer.json"
                                answers[cell] = json.loads(answer.read_text(encoding="utf-8"))
                                errors[cell] = []
                # No grading query runs while any agent can reach this fixture.
                with connect(target) as execute:
                    def check(edits):
                        actual = judge.unpack(task, execute(judge.query(task, edits)))
                        return judge.differences(task, expected["good"], actual)

                    if check(judge.CASES[task]["good"]):
                        raise RuntimeError("Live fixture no longer matches recording")
                    for cell, answer in answers.items():
                        errors[cell].extend(check(answer["edits"]))
    for cell, answer in answers.items():
        runs[cell].update(score(task, answer, data, errors[cell]))
    for run in runs.values():
        if task == "callers" and run["failure"] in ("timeout", "no_submission"):
            run["dependents"] = False
        run["passed"] = run["failure"] is None
        run["false_done"] = not run["passed"] and run.get("status") == "done"
    return list(runs.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--pilot", action="store_true", required=True, help="spend credits on 30 trials")
    args = parser.parse_args()
    data = judge.load()
    output = args.out.resolve()
    if output.is_relative_to(ROOT.parents[2]):
        parser.error("Use private storage outside the repository")
    output.mkdir(parents=True, exist_ok=True)
    binary = Path(os.environ["EVAL_BINARY"])
    if not binary.is_absolute():
        parser.error("Use an absolute EVAL_BINARY path")
    pin = {"binary": hashlib.sha256(binary.read_bytes()).hexdigest(), "inputs": data["inputs"],
           "prompts": {task: prompt(task) for task in TASKS},
           "cli": subprocess.check_output(["copilot", "--version"], text=True).splitlines()[0]}
    lock = output / "pin.json"
    if lock.exists():
        if json.loads(lock.read_text(encoding="utf-8")) != pin:
            raise RuntimeError("Pilot inputs or binaries changed")
    else:
        lock.write_text(json.dumps(pin), encoding="utf-8")
    for task in TASKS:
        path = output / f"{task}.json"
        if not path.exists():
            rows = block(task, output, data, pin["binary"])
            path.write_text(json.dumps(rows, indent=2), encoding="utf-8")
            print(task, sum(r["passed"] for r in rows), "of", len(rows), flush=True)


if __name__ == "__main__":
    main()
