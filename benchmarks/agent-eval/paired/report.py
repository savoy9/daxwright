"""Audit the private event logs and emit only numeric results and known labels."""

import argparse
from collections import Counter
import csv
import json
from pathlib import Path
import sys

from pilot import ARMS, MODELS, TASKS, cell_path, partial_usage, usage


def audit(folder, row):
    events, = (folder / "home/session-state").glob("*/events.jsonl")
    expected = {"lab-" + tool for tool in ARMS[row["arm"]]}
    calls = Counter()
    baseline = None
    version = None
    with events.open(encoding="utf-8") as log:
        for line in log:
            event = json.loads(line)
            data = event["data"]
            if event["type"] == "session.start":
                version = data["copilotVersion"]
            elif event["type"] == "session.tool_baseline":
                if row["failure"] == "timeout" and baseline and not data["tools"]:
                    continue  # Teardown after the launcher stopped.
                baseline = {t["name"] for t in data["tools"]}
                if baseline != expected:
                    raise ValueError(f"{folder.name}: tool surface differs from assigned arm")
            elif event["type"] == "tool.execution_start":
                if data["toolName"] not in expected:
                    raise ValueError(f"{folder.name}: unassigned tool")
                calls[data["toolName"][4:]] += 1
    if not baseline or not version or not set(row["calls"]) <= set(ARMS[row["arm"]]):
        raise ValueError(f"{folder.name}: missing baseline or out-of-arm call")
    if calls != row["calls"]:
        if row["failure"] != "timeout":
            raise ValueError(f"{folder.name}: unmatched tool calls")
        # The event log can stop flushing before the MCP server receives the last call.
        print(f"{folder.name}: timeout; CLI starts {dict(calls)}, MCP receipts {row['calls']}",
              file=sys.stderr)
    path = folder / "usage.json"
    if path.exists():
        if any(row[key] != value for key, value in usage(path).items()):
            raise ValueError(f"{folder.name}: counters changed")
        if row["model"] not in row["reported_models"]:
            raise ValueError(f"{folder.name}: requested model absent")
        if json.loads(path.read_text(encoding="utf-8")).get("aiCreditsStatus") != "complete":
            raise ValueError(f"{folder.name}: incomplete AI credit counter")
    elif row["failure"] != "timeout" or any(
            row[key] != value for key, value in partial_usage(folder / "home").items()):
        raise ValueError(f"{folder.name}: missing usage")
    return version


def checked(output):
    rows = []
    versions = set()
    for task in TASKS:
        block = json.loads((output / f"{task}.json").read_text(encoding="utf-8"))
        cells = {(task, m, a) for m in MODELS for a in ARMS}
        for row in block:
            cell = row["task"], row["model"], row["arm"]
            cells.remove(cell)
            versions.add(audit(cell_path(output, *cell), row))
            rows.append(row)
        if cells:
            raise ValueError(f"{task}: incomplete block")
    print("CLI versions:", sorted(versions), file=sys.stderr)
    return rows


def write(rows, stream):
    tools = list(dict.fromkeys(tool for arm in ARMS.values() for tool in arm))
    writer = csv.writer(stream, lineterminator="\n")
    writer.writerow(["task", "model", "arm", "result", "status", "dependents", "seconds",
                     "input", "output", "nano_aiu", "partial", *tools])
    for r in rows:
        # Archived unsubmitted callers runs predate the explicit False field.
        dependents = r.get("dependents")
        if r["task"] == "callers" and r["failure"] in ("timeout", "no_submission"):
            dependents = False
        writer.writerow([r["task"], r["model"], r["arm"], r["failure"] or "pass",
                         r.get("status"), dependents, r["seconds"], r.get("input"),
                         r.get("output"), r.get("nano_aiu"), r.get("partial", False),
                         *(r["calls"].get(t, 0) for t in tools)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    write(checked(args.output), sys.stdout)
