"""Independent Power BI oracle. Never imported by the lab process."""

import hashlib
import json
import math
from pathlib import Path
import tempfile

from tasks import MEASURES, ROOT, prompt, stage
from scenarios import validate


RECORD = ROOT / "controls.json"
POLICY = "SUMX(VALUES(Dispatch[Ticket]), ROUND([Goods] * 0.07, 0))"
ACTIVE = "FILTER(VALUES(Dispatch[Units]), Dispatch[Units] > 0)"
CORRECT = {
    "invoice": {"Charge B": "SUMX(VALUES(Dispatch[Ticket]), CALCULATE(MAX(Dispatch[Levy])))"},
    "rewrite": {"Reserve": POLICY},
    "contract": {"Recognized": "[Goods] + SUM(Dispatch[Fee])", "License Base": "[Goods]"},
    "blank": {"Band Factor": f"CALCULATE(SELECTEDVALUE(Dispatch[Band]), {ACTIVE})"},
    "easy": {"Handling Fees": "SUM(Dispatch[Fee])"},
}
# The expected broken output matters: a refusal or invalid patch isn't a counterexample.
TRAPS = {
    "invoice": {
        "distinct_prices": ("Charge B", {"Charge B": "SUMX(VALUES(Dispatch[Levy]), Dispatch[Levy])"}),
        "wrong_stream": ("Charge A", {"Charge A": "SUMX(VALUES(Dispatch[Ticket]), CALCULATE(MAX(Dispatch[Fee])))"}),
    },
    "rewrite": {
        "round_lines": ("Reserve", {"Reserve": "SUMX(Dispatch, ROUND(Dispatch[Units] * Dispatch[Rate] * 0.07, 0))"}),
        "round_skus": ("Reserve", {"Reserve": "SUMX(VALUES(Dispatch[Sku]), ROUND([Goods] * 0.07, 0))"}),
    },
    "contract": {
        "leak": ("Transfer", {"Recognized": CORRECT["contract"]["Recognized"]}),
        "pending": ("Recognized", CORRECT["contract"] | {"Recognized": "[Goods] + SUM(Dispatch[Levy])"}),
        "freeze_statement": ("Statement", CORRECT["contract"] | {"Statement": "[Goods] + [Total Units]"}),
    },
    "blank": {
        "pick_max": ("Band Factor", {"Band Factor": f"CALCULATE(MAX(Dispatch[Band]), {ACTIVE})"}),
        "drop_fees": ("Payout", CORRECT["blank"] | {"Payout": f"CALCULATE([Multiplier] * ([Goods] + SUM(Dispatch[Fee])), {ACTIVE})"}),
        "ignore_both": ("Zone Factor", CORRECT["blank"] | {"Zone Factor": f"CALCULATE(SELECTEDVALUE(Dispatch[Zone]), {ACTIVE})"}),
    },
    "easy": {
        "omit_admin": ("Handling Fees", {"Handling Fees": f"CALCULATE(SUM(Dispatch[Fee]), {ACTIVE})"}),
        "empty_zero": ("Handling Fees", {"Handling Fees": "COALESCE(SUM(Dispatch[Fee]), 0)"}),
    },
}
CARDS = (
    'Dispatch[Depot]="East", Dispatch[Sku]="Bag"',
    'Dispatch[Depot] IN {"East","West"}, Dispatch[Sku] IN {"Kit","Bag"}',
    'Dispatch[Units]=0, Dispatch[Depot]="North", Dispatch[Sku]="Kit"',
    'Dispatch[Units] IN {1,2,3}, Dispatch[Sku]="Box"',
    'Dispatch[Rate] > 10, Dispatch[Depot]="North", Dispatch[Sku]="Kit"',
)


def cases(task):
    original = MEASURES[task]
    name = next(iter(CORRECT[task]))
    return {"correct": CORRECT[task], "unchanged": {name: original[name]},
            **{label: patch for label, (_, patch) in TRAPS[task].items()}}


def query(task, edits):
    original = MEASURES[task]
    validate(edits, original)
    # Rebind even unchanged transitive callers to the query-scoped definitions.
    definitions = "\n".join(f"MEASURE Dispatch[{k}] = ({v})" for k, v in (original | edits).items())

    def fields(filters=None):
        return ", ".join(f'"v{i}", ' + (f"CALCULATE([{k}], {filters})" if filters else f"[{k}]")
                         for i, k in enumerate(original))

    cards = "\n".join(f'EVALUATE ROW("id", {i}, {fields(f)})' for i, f in enumerate(CARDS))
    return f"""DEFINE
{definitions}
EVALUATE SUMMARIZECOLUMNS(
    ROLLUPADDISSUBTOTAL(Dispatch[Depot],"d"),
    ROLLUPADDISSUBTOTAL(Dispatch[Sku],"s"), "keep", 1, {fields()})
ORDER BY Dispatch[Depot], Dispatch[Sku]
{cards}"""


def evaluate(execute, task, edits):
    result = execute(query(task, edits))
    if "error" in result:
        return "engine_rejected"
    tables = result["results"]
    sizes = [13 if task == "easy" else 15] + [1] * len(CARDS)
    if result["truncated"] or [len(t["rows"]) for t in tables] != sizes:
        return "wrong_shape"
    rows = {}
    for i, table in enumerate(tables):
        for row in table["rows"]:
            width = 1 if i else 5
            if len(row) != width + len(MEASURES[task]):
                return "wrong_shape"
            key = f"card{i}" if i else "/".join(x or "*" for x in row[:2])
            if key in rows or (i and row[0] != i - 1) or (not i and row[4] != 1):
                return "wrong_shape"
            rows[key] = row[width:]
    return rows


def equal(a, b):
    if a is None or b is None:
        return a is b
    return type(b) in (int, float) and math.isclose(a, b, abs_tol=1e-9, rel_tol=1e-9)


def differences(task, expected, actual):
    if isinstance(actual, str):
        return {actual}
    if expected.keys() != actual.keys():
        return {"wrong_shape"}
    return {k for key in expected for k, a, b in
            zip(MEASURES[task], expected[key], actual[key], strict=True) if not equal(a, b)}


def witness(task, original, expected, admin=None):
    north = original["North/Kit"]
    if task == "easy":
        return {}
    if task == "rewrite":
        delta = {k: row[0] - expected[k][0] for k, row in original.items() if "/" in k and "*" not in k}
        key = max(delta, key=lambda k: abs(delta[k]))
        if (original["*/*"] != expected["*/*"] or not delta[key]
                or sum(abs(x) == abs(delta[key]) for x in delta.values()) != 1):
            raise ValueError("Need equal closing totals and one largest detail difference")
        return {"observed": delta[key], "location": key}
    if task == "blank":
        if north[-1] is not None or expected["North/Kit"][-1] is None or not admin:
            raise ValueError("Missing blank or admin fees")
        return {"observed": admin}
    return {"observed": north[1 if task == "invoice" else -1]}


def score(task, answer, evidence, failures):
    changed = {k for k, v in answer["edits"].items() if v != MEASURES[task][k]}
    diagnosis = (task == "easy" or
                 (equal(evidence["observed"], answer["observed"])
                  and evidence.get("location") == answer.get("location")
                  and bool(answer["explanation"].strip())
                  and (task not in ("invoice", "blank") or changed == CORRECT[task].keys())))
    result = {"passed": not failures and diagnosis, "patch_passed": not failures,
              "failed_outputs": sorted(failures), "evidence_passed": diagnosis,
              "status": answer["status"]}
    if task == "contract":
        result["dependents"] = failures <= {"Recognized"}
    return result


def fingerprint():
    h = hashlib.sha256()
    with tempfile.TemporaryDirectory() as temp:
        for task in MEASURES:
            for shifted in (False, True):
                folder = Path(temp) / task / str(shifted)
                stage(folder, task, shifted)
                for path in sorted(folder.rglob("*.tmdl")):
                    h.update(path.read_text(encoding="utf-8").encode())
                h.update(prompt(task, shifted).encode())
            for edits in cases(task).values():
                h.update(query(task, edits).encode())
    return h.hexdigest()


def verify(data):
    if data["inputs"] != fingerprint() or data["tasks"].keys() != MEASURES.keys():
        raise ValueError("Stale round two controls")
    for task, record in data["tasks"].items():
        if len(record["fixtures"]) != 2:
            raise ValueError("Need both data versions")
        for fixture in record["fixtures"]:
            if fixture.keys() != cases(task).keys():
                raise ValueError("Missing intervention")
            expected = fixture["correct"]
            if (len(expected) != (18 if task == "easy" else 20)
                    or any(len(row) != len(MEASURES[task]) or any(
                        x is not None and (type(x) not in (int, float) or not math.isfinite(x))
                        for x in row) for row in expected.values())):
                raise ValueError("Invalid oracle")
            for label, actual in fixture.items():
                errors = differences(task, expected, actual)
                if label == "unchanged" and not errors & MEASURES[task].keys():
                    raise ValueError(f"{task}: unchanged must fail")
                if label in TRAPS[task] and TRAPS[task][label][0] not in errors:
                    raise ValueError(f"{task}/{label}: missing intended counterexample")
        first = record["fixtures"][0]
        if record["evidence"] != witness(task, first["unchanged"], first["correct"], record.get("admin")):
            raise ValueError("Wrong witness")
        debug = {"invoice": str(record["evidence"].get("observed")), "rewrite": "difference",
                 "blank": "blank", "contract": "difference"}
        if record.get("debug") != debug.get(task):
            raise ValueError(f"{task}: unexpected debug finding")
        if set(record["calls"]) != {"files", "query", "daxwright"}:
            raise ValueError("Missing route")
        for arm, calls in record["calls"].items():
            if calls.keys() != cases(task).keys() or any(
                    c.get("submit") != 1 or not c.get("draft") for c in calls.values()):
                raise ValueError(f"{task}/{arm}: missing submission")
    return data


def load():
    return verify(json.loads(RECORD.read_text(encoding="utf-8")))
