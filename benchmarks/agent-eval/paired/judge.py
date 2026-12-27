"""Grade the same query-scoped edit on visible and perturbed synthetic data."""

import hashlib
import json
import math
from pathlib import Path
import tempfile

from controls import CASES, FAILURES, OUTPUTS
from scenarios import REQUESTS, VISUAL, measures, stage, validate
from service import ROOT, connect, fixture


RECORD = ROOT / "responses.json"
CONTEXTS = ("matrix", "slicer", "empty")


def query(task, edits):
    originals = measures(task)
    validate(edits, originals)
    # DEFINE the unchanged callers too: deployed callers can retain deployed bindings.
    definitions = "\n".join(f"MEASURE Dispatch[{k}] = ({v})" for k, v in (originals | edits).items())
    fields = ", ".join(f'"v{i}", [{name}]' for i, name in enumerate(OUTPUTS[task]))
    empty = ", ".join(f'''"v{i}", CALCULATE([{name}], Dispatch[Depot]="East", Dispatch[Sku]="Bag")'''
                      for i, name in enumerate(OUTPUTS[task]))
    return f"""DEFINE
{definitions}
EVALUATE SUMMARIZECOLUMNS(
    ROLLUPADDISSUBTOTAL(Dispatch[Depot], "d"),
    ROLLUPADDISSUBTOTAL(Dispatch[Sku], "s"), "keep", 1, {fields})
ORDER BY Dispatch[Depot], Dispatch[Sku]
EVALUATE SUMMARIZECOLUMNS(
    ROLLUPADDISSUBTOTAL(Dispatch[Sku], "s"),
    TREATAS({{"East","West"}}, Dispatch[Depot]),
    TREATAS({{"Kit","Bag"}}, Dispatch[Sku]), "keep", 1, {fields})
ORDER BY Dispatch[Sku]
EVALUATE ROW("keep", 1, {empty})"""


def unpack(task, result):
    if "error" in result:
        return "engine_rejected"
    tables = result["results"]
    if result["truncated"] or [len(t["rows"]) for t in tables] != [13, 3, 1]:
        return "wrong_shape"
    n = len(OUTPUTS[task])
    keys = []
    values = [[] for _ in range(n)]
    for table, width in zip(tables, [5, 3, 1], strict=True):
        for row in table["rows"]:
            if len(row) != width + n or row[width-1] != 1:
                return "wrong_shape"
            keys.append(row[:width])
            for column, value in zip(values, row[width:], strict=True):
                column.append(value)
    return {"keys": keys, "values": values}


def differences(task, expected, actual):
    if isinstance(actual, str):
        return [("query", "all", actual)]
    if actual["keys"] != expected["keys"]:
        return [("query", "all", "wrong_shape")]
    errors = []
    for name, wants, gets in zip(OUTPUTS[task], expected["values"], actual["values"], strict=True):
        for i, (want, got) in enumerate(zip(wants, gets, strict=True)):
            context = CONTEXTS[0 if i < 13 else 1 if i < 16 else 2]
            if want is None or got is None:
                if want is not got:
                    errors.append((name, context, "wrong_blank"))
            elif type(got) not in (float, int) or not math.isclose(want, got, abs_tol=1e-9):
                errors.append((name, context, "wrong_value"))
    return errors


def fingerprint():
    digest = hashlib.sha256()
    with tempfile.TemporaryDirectory() as temp:
        for task in REQUESTS:
            for shifted in (False, True):
                folder = Path(temp) / task / str(shifted)
                stage(folder, task, shifted)
                for path in sorted(folder.rglob("*.tmdl")):
                    digest.update(path.read_text(encoding="utf-8").encode())
            for edits in CASES[task].values():
                digest.update(query(task, edits).encode())
    digest.update(VISUAL.encode())
    return digest.hexdigest()


def verify(data):
    if data["inputs"] != fingerprint() or data["responses"].keys() != REQUESTS.keys():
        raise ValueError("Stale inputs: record both fixtures again")
    for task, recordings in data["responses"].items():
        if len(recordings) != 2 or CASES[task]["good"] == CASES[task]["alternative"]:
            raise ValueError(f"{task}: require two fixtures and distinct positive controls")
        for recording in recordings:
            if recording.keys() != CASES[task].keys():
                raise ValueError(f"{task}: missing control")
            expected = recording["good"]
            if (not isinstance(expected, dict) or len(expected["keys"]) != 17 or
                    len(expected["values"]) != len(OUTPUTS[task]) or any(
                        len(col) != 17 or not any(col) or any(
                            x is not None and (type(x) not in (int, float) or not math.isfinite(x))
                            for x in col) for col in expected["values"])):
                raise ValueError(f"{task}: invalid oracle")
            for label, actual in recording.items():
                failures = differences(task, expected, actual)
                intended = None if label in ("good", "alternative") else FAILURES[label]
                if (failures[0] if failures else None) != intended:
                    raise ValueError(f"{task}/{label}: expected {intended}, got {failures[:3]}")
            if task == "visual":
                i = expected["keys"].index(["North", "Kit", False, False, 1])
                if (expected["values"][0][i] is not None or
                        recording["overwrite"]["values"][0][i] is None):
                    raise ValueError("Missing North Kit counterexample")
    if data["observed"] != 36:
        raise ValueError("Wrong visual witness")
    return data


def record():
    data = {"inputs": fingerprint(), "responses": {}}
    for task, cases in CASES.items():
        responses = data["responses"][task] = []
        for shifted in (False, True):
            print(task, shifted, flush=True)
            with tempfile.TemporaryDirectory() as temp:
                folder = Path(temp) / "definition"
                stage(folder, task, shifted)
                with fixture(folder) as model, connect(model) as execute:
                    if task == "visual" and not shifted:
                        probe = VISUAL.replace("[Invoice]", "[Qualifying Sales]")
                        data["observed"] = execute(probe)["results"][0]["rows"][0][0]
                    recording = {}
                    for label, edits in cases.items():
                        result = execute(query(task, edits))
                        if "error" in result:
                            raise RuntimeError(f"{task}/{label}: {result['error']}")
                        recording[label] = unpack(task, result)
                    responses.append(recording)
    verify(data)
    RECORD.write_text(json.dumps(data, separators=(",", ":")) + "\n", encoding="utf-8")


def load():
    return verify(json.loads(RECORD.read_text(encoding="utf-8")))


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--record", action="store_true", help="create and delete hosted fixture models")
    if parser.parse_args().record:
        record()
    else:
        load()
    print("Paired controls passed on both sets of rows.")
