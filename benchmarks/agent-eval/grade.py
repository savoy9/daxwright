"""Hidden controls and read-only Desktop queries. No agent dependencies."""

import hashlib
import json
import math
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parent
MODEL = ROOT / "DispatchLab.SemanticModel" / "definition"
HOLDOUT = ROOT / "holdout"
SNAPSHOT = HOLDOUT / "desktop.json"
ENGINE = ROOT / "engine" / "bin" / "Debug" / "net9.0" / "Desktop.dll"
TASKS = json.loads((ROOT / "tasks.json").read_text(encoding="utf-8"))
CONTROLS = json.loads((HOLDOUT / "controls.json").read_text(encoding="utf-8"))
CELLS = (HOLDOUT / "cells.dax").read_text(encoding="utf-8")


def candidate(expression):
    # Keep the answer inside one scalar position. Desktop parses the expression;
    # quoted names, strings and comments cannot close the enclosing parentheses.
    depth = 0
    for token in re.finditer(
            r'''"(?:[^"]|"")*"|'(?:[^']|'')*'|\[(?:[^\]]|\]\])*\]|'''
            r'''//[^\r\n]*|--[^\r\n]*|/\*.*?\*/|/\*|["'\[()]|'''
            r'''\b(?:DEFINE|MEASURE|COLUMN|TABLE|FUNCTION|EVALUATE)\b''', expression, re.I | re.S):
        text = token[0]
        if text == "(":
            depth += 1
        elif text == ")" and depth:
            depth -= 1
        elif len(text) == 1 or text == "/*" or text[0].isalpha():
            return None
    if depth:
        return None
    return f"(\n{expression}\n)"


def query(task, expression):
    name = task["measure"]
    return f"DEFINE MEASURE Dispatch[{name}] =\n{expression}\n" + CELLS.replace("@measure", name)


def desktop(port, dax=None):
    command = ["dotnet", ENGINE, str(port)]
    if dax is None:
        command.append("--check")
    run = subprocess.run(command, cwd=ROOT, input=dax, stdout=subprocess.PIPE,
                         encoding="utf-8", timeout=30, check=True)
    if dax is not None:
        return json.loads(run.stdout)


def values(results, keys):
    if results == {"error": "engine_rejected"}:
        return "engine_rejected"
    if [[row[:-1] for row in table] for table in results] != keys:
        return "wrong_shape"
    return [row[-1] for table in results for row in table]


def grade(expected, actual):
    if isinstance(actual, str):
        return actual
    for want, got in zip(expected, actual, strict=True):
        if want is None or got is None:
            if want is not got:
                return "wrong_blank"
        elif type(got) not in (int, float) or not math.isclose(want, got, abs_tol=1e-9):
            return "wrong_value"
    return None


def controls():
    if CONTROLS.keys() != TASKS.keys():
        raise ValueError("Each task needs both controls")
    cases = {}
    for name, task in TASKS.items():
        fix = CONTROLS[name]
        if fix["good"] == fix["alternative"]:
            raise ValueError(f"{name}: expected two different fixes")
        cases[name] = {"good": fix["good"], "alternative": fix["alternative"], "broken": task["broken"]}
    return cases


def fingerprint(cases):
    # Include the exact queries and model text, normalizing checkout line endings.
    inputs = [p.read_text(encoding="utf-8") for p in sorted(MODEL.rglob("*.tmdl"))]
    inputs.extend(query(TASKS[name], expression) for name, case in cases.items()
                  for expression in case.values())
    return hashlib.sha256(json.dumps(inputs).encode()).hexdigest()


def record(port, cases):
    rows = {}
    keys = None
    for name, case in cases.items():
        rows[name] = {}
        for kind, expression in case.items():
            result = desktop(port, query(TASKS[name], expression))
            if keys is None:
                if not isinstance(result, list):
                    raise ValueError(f"{name}: Desktop rejected oracle")
                keys = [[row[:-1] for row in table] for table in result]
            rows[name][kind] = values(result, keys)
    return {"inputs": fingerprint(cases), "keys": keys, "responses": rows}


def verify(snapshot, cases):
    if snapshot["inputs"] != fingerprint(cases) or snapshot["responses"].keys() != cases.keys():
        raise ValueError("Stale Desktop recording; run --record")
    sizes = [len(table) for table in snapshot["keys"]]
    if sizes != [13, 3, 1]:
        raise ValueError(f"Unexpected matrix sizes: {sizes}")
    for name, responses in snapshot["responses"].items():
        expected = responses["good"]
        if not isinstance(expected, list) or len(expected) != sum(sizes) or not any(expected):
            raise ValueError(f"{name}: invalid oracle")
        failure = grade(expected, responses["broken"])
        if not failure or failure != CONTROLS[name]["failure"]:
            raise ValueError(f"{name}: broken control did not fail as intended: {failure}")
        for kind in ("good", "alternative"):
            failure = grade(expected, responses[kind])
            if failure:
                raise ValueError(f"{name}: {kind} failed: {failure}")


def load(port=None):
    cases = controls()
    snapshot = json.loads(SNAPSHOT.read_text(encoding="utf-8"))
    verify(snapshot, cases)
    if port is not None:
        desktop(port)
        # Check that the local model is calculated before paying for an agent.
        name = next(iter(cases))
        actual = values(desktop(port, query(TASKS[name], cases[name]["good"])), snapshot["keys"])
        if grade(snapshot["responses"][name]["good"], actual):
            raise ValueError("Desktop does not match the recording; refresh the synthetic project")
    return snapshot
