"""External correctness and timing oracles. No access from the trial server."""

from contextlib import contextmanager
from decimal import Decimal
import json
import os
from statistics import median
import subprocess

from cases import MEASURES, REPORT, ROWS, assignment, holdout_names, stage
from lab import workspace
from scenarios import validate
from service import connect, fixture


@contextmanager
def model(task, seed, shifted=False):
    with workspace() as tmp:
        source = tmp / "source"
        stage(source, task, seed, shifted)
        with fixture(source) as target:
            with connect(target) as execute:
                result = execute("EVALUATE {COUNTROWS(Dispatch)}")
                if result["results"][0]["rows"] != [[ROWS[task]]]:
                    raise RuntimeError("Unexpected Import size")
            yield target, source


def define(task, edits):
    validate(edits, MEASURES[task])
    name, = edits
    return f"DEFINE MEASURE Dispatch[{name}] = ({edits[name]})\n"


def reference(task, seed):
    if task == "ledger":
        codes = ", ".join(map(str, assignment(task, seed)))
        return {"Balance": "SUM(Dispatch[Amount]) - 2 * CALCULATE(SUM(Dispatch[Amount]), "
                           f"KEEPFILTERS(Dispatch[Code] IN {{{codes}}}))"}
    if task == "easy":
        return {"Volume": "SUMX(Dispatch, Dispatch[Units])"}
    return {}


def hidden(task, seed, shifted=False):
    groups = ["Lane"]
    filters = ["Dispatch[Lane]=99", "Dispatch[Lane] IN {2,4,5}, Dispatch[Units] IN {1,3,7}",
               "Dispatch[Units]=0"]
    key = assignment(task, seed)
    if task == "speed":
        col = f"Dispatch[{key}]"
        filters += [f"{col}={v}" for v in (499499, 499500, 499501)]
        filters += [f"{col} IN {{0,499499,499500,500000}}", f"{col}>700000, Dispatch[Lane]=4"]
    elif task == "ledger":
        groups += ["Code", "Period"]
        filters += [f"Dispatch[Code]={key[0]}, Dispatch[Period]>1",
                    "Dispatch[Period] IN {3,6}, Dispatch[Amount]<0",
                    "Dispatch[Code] IN {1,4,9,17,23}, Dispatch[Lane]=2"]
    values = ", ".join(f'"v{i}", [{m}]' for i, m in enumerate(MEASURES[task]))
    queries = [f'EVALUATE SUMMARIZECOLUMNS(Dispatch[{g}], "keep", 1, {values}) '
               f'ORDER BY Dispatch[{g}]' for g in groups]
    cards = [f'ROW("card",0,{values})'] + [
        f'CALCULATETABLE(ROW("card",{i},{values}),{f})' for i, f in enumerate(filters, 1)]
    queries.append("EVALUATE UNION(" + ", ".join(cards) + ") ORDER BY [card]")
    if task == "speed":
        queries.append(REPORT + " ORDER BY Dispatch[Lane]")
    query = "\n".join(queries)
    for name, renamed in holdout_names(task, shifted).items():
        query = query.replace(f"Dispatch[{name}]", f"Dispatch[{renamed}]")
    return query


def equal(expected, actual):
    if "error" in actual:
        return "engine_rejected"
    if actual["truncated"] or len(expected) != len(actual["results"]):
        return "shape"
    for a, b in zip(expected, actual["results"]):
        if a["columns"] != b["columns"] or len(a["rows"]) != len(b["rows"]):
            return "shape"
        for left, right in zip(a["rows"], b["rows"]):
            if len(left) != len(right):
                return "shape"
            for x, y in zip(left, right):
                if x != y or isinstance(y, bool):
                    return "value"
    return None


def timings(before, after):
    if len(before) != 7 or len(after) != 7 or min(before + after) <= 0:
        raise RuntimeError("Need seven positive warm runs per side")
    a, b = median(before), median(after)
    noise = sum(median(abs(v - center) for v in sample)
                for sample, center in ((before, a), (after, b)))
    wins = sum(x > y for x, y in zip(before, after))
    return dict(before_ms=before, after_ms=after, ratio=a/b, mad_ms=noise, wins=wins,
                fast=a >= 2*b and a-b > max(17, 3*noise) and wins >= 6)


def measure(target, edits):
    # Full MCP reports can fall back to compact, losing individual samples.
    proc = subprocess.run([os.environ["EVAL_BINARY"], "profile", "--service",
                           os.environ["EVAL_WORKSPACE"], target, "--query", REPORT,
                           "--compare", "-", "--runs", "7"], input=define("speed", edits) + REPORT,
                          capture_output=True, encoding="utf-8", timeout=180)
    reply = json.loads(proc.stdout)
    # `truncated` also covers omitted scan columns or operators, not just
    # missing samples. Require all 14 measured timings directly instead.
    if proc.returncode or reply["status"] != "ok":
        raise RuntimeError("Incomplete timing trace")
    profile = reply["engine"]["profile"]
    if not profile["cachePolicy"].startswith("Warm:"):
        raise RuntimeError("Expected warm cache")
    return timings(*[[r["timings"]["totalMs"] for r in profile[side]["runs"]
                      if r["status"] == "measured" and r["cache"] == "warm"]
                     for side in ("baseline", "candidate")])


def grade(task, seed, answers):
    """Fresh models, never an agent's cache. Share results only for identical scripted patches."""
    scores = {}
    for label, answer in answers.items():
        evidence = task != "ledger" or sorted(map(Decimal, answer["codes"].split(","))) == assignment(task, seed)
        scores[label] = dict(status=answer["status"], evidence_passed=evidence, errors=[], timing=[])
    for shifted in (False, True):
        cache = {}
        with model(task, seed, shifted) as (target, _), connect(target) as execute:
            query = hidden(task, seed, shifted)
            ref = reference(task, seed)
            expected = execute((define(task, ref) if ref else "") + query)
            if "error" in expected or expected["truncated"] or not all(t["rows"] for t in expected["results"]):
                raise RuntimeError("Incomplete reference")
            for label, answer in answers.items():
                edits = answer["edits"]
                code = define(task, edits)
                if code not in cache:
                    error = equal(expected["results"], execute(code + query))
                    name, = edits
                    timing = None
                    if not error and task == "speed":
                        timing = measure(target, edits)
                        if not timing["fast"]:
                            error = "speed"
                    if edits[name].strip() == MEASURES[task][name]:
                        error = error or "unchanged"
                    cache[code] = error, timing
                error, timing = cache[code]
                scores[label]["errors"].append(error)
                if timing:
                    scores[label]["timing"].append(timing)
    for score in scores.values():
        score["patch_passed"] = not any(score["errors"])
        score["passed"] = score["patch_passed"] and score["evidence_passed"]
    return scores
