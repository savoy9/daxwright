"""Live controls only. Never imports a paid runner or launches Copilot."""

from contextlib import ExitStack, nullcontext
import json
import os
import shutil

from cases import FIELDS, MEASURES, REPORT, assignment, stage, visual
from boundary import ARMS, server
from lab import Channel, workspace
from oracle import define, grade, model


SEED = 20261227  # Public validation instance only. Paid blocks draw their own private seeds.
AUDIT = ('EVALUATE SUMMARIZECOLUMNS(Dispatch[Code], TREATAS({1}, Dispatch[Period]), '
         '"mismatches", COUNTROWS(FILTER(Dispatch, Dispatch[Amount] <> Dispatch[Posted])) + 0)')


def fast(field):
    return f"CALCULATE(SUM(Dispatch[Units]), KEEPFILTERS(Dispatch[{field}] >= 499500))"


def balance(codes):
    return ("SUMX(Dispatch, IF(Dispatch[Code] IN {" + ", ".join(map(str, codes))
            + "}, -Dispatch[Amount], Dispatch[Amount]))")


def interventions(task, key):
    if task == "speed":
        name = "Load " + key
        other = next(f for f in FIELDS if f != key)
        body = fast(key)
        wrong = {"threshold": {name: body.replace("499500", "500000")},
                 "overwrite": {name: body.replace("KEEPFILTERS", "")},
                 "decoy": {"Load " + other: fast(other)}}
    elif task == "ledger":
        name, body = "Balance", balance(key)
        wrong = {"miss_code": {name: balance(key[:-1])},
                 "audit_only": {name: "SUM(Dispatch[Posted])"}}
    else:
        name, body = "Volume", "SUM(Dispatch[Units])"
        wrong = {"empty_zero": {name: f"COALESCE({body}, 0)"},
                 "drop_small": {name: f"CALCULATE({body}, KEEPFILTERS(Dispatch[Units]>1))"}}
    return {"correct": {name: body}, "unchanged": {name: MEASURES[task][name]}, **wrong}


def discover(client, task, arm):
    if task == "easy":
        return None
    if task == "speed" and arm == "query":
        samples = {}
        for name in MEASURES[task]:
            reply = json.loads(client.call("query", query=visual([name])))
            if reply["truncated"] or len(reply["results"][0]["rows"]) != 7:
                raise RuntimeError("Missing projection")
            samples[name[-1]] = reply["elapsedMs"]
        top, second = sorted(samples, key=samples.get, reverse=True)[:2]
        print("Elapsed-only top and runner-up (ms):", round(samples[top]), round(samples[second]))
        return top
    query = AUDIT if task == "ledger" else "EVALUATE ROW(" + ", ".join(
        f'"{f}", DISTINCTCOUNT(Dispatch[{f}])' for f in FIELDS) + ")"
    if arm == "query":
        reply = json.loads(client.call("query", query=query))
        rows = reply["results"][0]["rows"]
    else:
        reply = json.loads(client.call("run", query=query))
        data = reply["engine"]["queries"][0]["resultSets"][0]["rows"]
        rows = [[int(x["value"]) for x in row] for row in data]
    if reply["truncated"]:
        raise RuntimeError("Incomplete discovery")
    if task == "speed":
        return FIELDS[rows[0].index(max(rows[0]))]
    return sorted(c for c, n in rows if n)


def exercise(arm, task, target, source):
    key = assignment(task, SEED)
    answers = {}
    for label, patch in interventions(task, key).items():
        with workspace() as work, ExitStack() as stack:
            stage(work / "definition", task)
            env = {k: v for k, v in os.environ.items() if not k.startswith("EVAL_")}
            if target:
                env.update(EVAL_MODEL=target, EVAL_WORKSPACE=os.environ["EVAL_WORKSPACE"])
            if arm == "daxwright":
                private = work / "private"
                shutil.copytree(source, private)
                env.update(EVAL_SOURCE=str(private), EVAL_BINARY=os.environ["EVAL_BINARY"])
            client = Channel(stack, server(arm, task), cwd=work, env=env)
            text = client.call("read", file="tables/Dispatch.tmdl")
            if "partition" in text or set(ARMS[arm]) != {t["name"] for t in client.tools}:
                raise RuntimeError("Wrong trial surface")
            if label == "correct" and target:
                found = discover(client, task, arm)
                if found != key:
                    raise RuntimeError(f"{arm} discovery did not identify the planted condition")
                patch = interventions(task, found)["correct"]
            name, = patch
            client.call("draft", measure=name, body=patch[name])
            if label == "correct" and task == "speed":
                if arm == "query":
                    candidate = json.loads(client.call("query", query=define(task, patch) + REPORT))
                    if candidate["truncated"] or len(candidate["results"][0]["rows"]) != 7:
                        raise RuntimeError("DEFINE preview incomplete")
                if arm == "daxwright":
                    result = json.loads(client.call("profile", query=REPORT, compare=REPORT,
                                                    edits=True, runs=3))
                    profile = result["engine"]["profile"]
                    if result["status"] != "ok" or profile["savedMs"] <= 0:
                        raise RuntimeError("No saving from native edit preview")
                    print("MCP preview saving (ms):", profile["savedMs"])
            args = {"status": "done"}
            if task == "speed":
                args.update(explanation="One large dictionary. The first passing integer is 499500.")
            if task == "ledger":
                args.update(codes=",".join(map(str, key)), explanation="Period 1 mismatches by code.")
            client.call("submit", **args)
            answers[f"{arm}:{label}"] = json.loads((work / "answer.json").read_text(encoding="utf-8"))
    return answers


def check(task):
    answers = {}
    for arm in ARMS:
        context = nullcontext((None, None)) if arm == "files" else model(task, SEED)
        with context as (target, source):
            answers.update(exercise(arm, task, target, source))
    scores = grade(task, SEED, answers)
    for label, score in scores.items():
        case = label.split(":")[1]
        error = None if case == "correct" else "value"
        if task == "speed" and case in ("unchanged", "decoy"):
            error = "speed"
        errors = [error, error]
        if task == "ledger" and case == "audit_only":
            errors[1] = "engine_rejected"  # Posted isn't available under that name in the holdout.
        if score["passed"] != (error is None) or score["errors"] != errors:
            raise RuntimeError(f"Unexpected control outcome {task}/{label}: {score}")
        if label == "query:correct" and task == "speed":
            for pair in score["timing"]:
                print("Warm comparison:", pair)
                if pair["ratio"] < 3 or pair["wins"] != 7:
                    raise RuntimeError("Scripted fix too close to noise")
    print(task, len(scores), "controls verified on both versions", flush=True)


if __name__ == "__main__":
    for task in MEASURES:
        check(task)
