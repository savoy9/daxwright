"""Exercise all three real MCP routes, then grade privately. No Copilot process."""

import argparse
from collections import Counter
from contextlib import ExitStack
import csv
import json
import os
from pathlib import Path
import shutil
import tempfile

import grading
from lab import ARMS, Channel, server, workspace
from service import connect, fixture
from tasks import CELLS, MEASURES, stage, visual


CELL = {"resultSet": 0, "row": {}, "column": "[v]"}
ADMIN = 'CALCULATE(SUM(Dispatch[Fee]), Dispatch[Units]=0)'
POLICY = "SUMX(DISTINCT(Dispatch[Ticket]), ROUND([Goods] * 7 / 100, 0))"


def from_file(task, text):
    # Hand arithmetic a reader could do on the published rows, not the grading oracle.
    rows = []
    for line in text.splitlines():
        if line.strip().startswith('{ "'):
            d, s, *values = next(csv.reader([line.strip().strip("{}, ")], skipinitialspace=True))
            rows.append((d, s, *map(int, values)))
    north = [r for r in rows if r[:2] == ("North", "Kit")]
    if task == "invoice":
        return [[sum(r[i] for r in north) for i in (5, 6)] +
                [sum(len({r[i] for r in north if r[2] == t}) > 1
                     for t in {r[2] for r in north}) for i in (5, 6)]]
    if task == "rewrite":
        result = []
        for d, s in CELLS:
            tickets = Counter()
            for depot, sku, t, units, rate, *_ in rows:
                if (depot, sku) == (d, s):
                    tickets[t] += units * rate
            result.append([d, s, (sum(tickets.values()) * 7 + 50) // 100
                           - sum((v * 7 + 50) // 100 for v in tickets.values())])
        return result
    if task == "contract":
        goods = sum(r[3] * r[4] for r in north)
        return [[sum(r[i] for r in rows if r[:2] == ("East", "Kit")) for i in (5, 6)]
                + [max(0, goods - 500) * .2 + goods * .03]]
    return [[len({r[i] for r in north}) for i in (7, 8)]
            + [sum(r[5] for r in north if not r[3])]]


def investigation(task):
    if task == "rewrite":
        return ('EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],Dispatch[Sku],'
                f'"delta",[Reserve] - {POLICY})')
    if task == "contract":
        return ('EVALUATE ROW("a",CALCULATE(SUM(Dispatch[Fee]),Dispatch[Depot]="East",Dispatch[Sku]="Kit"),'
                '"b",CALCULATE(SUM(Dispatch[Levy]),Dispatch[Depot]="East",Dispatch[Sku]="Kit"),'
                '"old",CALCULATE([Transfer],Dispatch[Depot]="North",Dispatch[Sku]="Kit"))')
    if task == "invoice":
        fields = ('"a",[Charge A],"b",[Charge B],"x",SUMX(VALUES(Dispatch[Ticket]),'
                  'IF(CALCULATE(DISTINCTCOUNT(Dispatch[Fee]))>1,1,0)),'
                  '"y",SUMX(VALUES(Dispatch[Ticket]),IF(CALCULATE(DISTINCTCOUNT(Dispatch[Levy]))>1,1,0))')
    elif task == "blank":
        fields = f'"b",DISTINCTCOUNT(Dispatch[Band]),"z",DISTINCTCOUNT(Dispatch[Zone]),"fees",{ADMIN}'
    else:
        return 'EVALUATE ROW("old",[Handling Fees],"total",SUM(Dispatch[Fee]))'
    return visual("Payout").replace('"keep",1,"v",[Payout]', fields)


def inspect(client, arm, task, text):
    if arm == "files":
        return from_file(task, text) if task != "easy" else []
    dax = investigation(task)
    if arm == "query":
        result = json.loads(client.call("query", query=dax))
        if result["truncated"]:
            raise ValueError("Incomplete query evidence")
        return result["results"][0]["rows"]
    result = json.loads(client.call("run", query=dax))
    if result["truncated"]:
        raise ValueError("Incomplete run evidence")
    rows = result["engine"]["queries"][0]["resultSets"][0]["rows"]
    return [[x["value"] if x["kind"] == "string" else float(x["value"]) for x in row] for row in rows]


def solve(task, facts):
    if task == "easy":
        return {"Handling Fees": "SUMX(Dispatch, Dispatch[Fee])"}, {}
    if task == "invoice":
        a, b, x, y = facts[0]
        if not (x > 0 and y == 0):
            raise ValueError("Expected only B constant within tickets")
        patch = {"Charge B": "SUMX(DISTINCT(Dispatch[Ticket]), CALCULATE(MIN(Dispatch[Levy])))"}
        evidence = {"observed": b, "explanation": "Only B repeats per ticket. Count it once."}
    elif task == "rewrite":
        d, s, delta = max(facts, key=lambda row: abs(row[2]))
        patch = {"Reserve": POLICY}
        evidence = {"observed": delta, "location": f"{d}/{s}",
                    "explanation": "Rounding the aggregate hides ticket rounding differences."}
    elif task == "contract":
        a, b, old = facts[0]
        if not (a == 113 and b != 113):
            raise ValueError("Cleared stream no longer reconciles")
        patch = {"Recognized": "SUMX(Dispatch, Dispatch[Units]*Dispatch[Rate]+Dispatch[Fee])",
                 "License Base": "[Goods]"}
        evidence = {"observed": old, "explanation": "Fee reconciles. Isolate the old license base."}
    else:
        bands, zones, fees = facts[0]
        if not (bands > 1 and zones == 1):
            raise ValueError("Expected an ambiguous band")
        patch = {"Band Factor": "CALCULATE(SELECTEDVALUE(Dispatch[Band]), FILTER(Dispatch, Dispatch[Units]>0))"}
        evidence = {"observed": fees, "explanation": "Admin rows introduce a second band, not zone."}
    return patch, evidence


def debug(client, task, evidence):
    def engine(tool, **args):
        return json.loads(client.call(tool, **args))["engine"]

    if task in ("invoice", "blank"):
        args = {"query": visual("Invoice" if task == "invoice" else "Payout"), "cell": CELL}
        engine("run", query=args["query"])
        if task == "blank":
            finding = engine("why_blank", **args)["finding"]
            return finding["kind"]
        nodes = engine("explain", **args)["nodes"]
        step = next(node for node in nodes if node["expression"] == "[Charge B]")
        probe = engine("probe", **args, node=step["path"])
        return probe["queries"][-1]["resultSets"][0]["rows"][0][-1]["value"]
    if task in ("rewrite", "contract"):
        pair = ({"left": "[Reserve]", "right": POLICY} if task == "rewrite"
                else {"left": "[Transfer]", "edits": True})
        d, s = evidence.get("location", "North/Kit").split("/")
        pair["filters"] = [f'Dispatch[Depot]="{d}"', f'Dispatch[Sku]="{s}"']
        if engine("equiv", **pair)["comparison"]["verdict"] != "different":
            raise ValueError("Expected a counterexample")
        return engine("diverge", **pair)["finding"]["kind"]


def route(folder, target, arm, task, label):
    env = {k: v for k, v in os.environ.items() if not k.startswith("EVAL_")}
    if arm != "files":
        env.update(EVAL_MODEL=target, EVAL_WORKSPACE=os.environ["EVAL_WORKSPACE"])
    if arm == "daxwright":
        env.update(EVAL_BINARY=os.environ["EVAL_BINARY"])
    with workspace() as work, ExitStack() as stack:
        shutil.copytree(folder, work / "definition")
        client = Channel(stack, server(arm, task), cwd=work, env=env)
        if {t["name"] for t in client.tools} != set(ARMS[arm]):
            raise RuntimeError("Wrong tool surface")
        text = client.call("read", file="tables/Dispatch.tmdl")
        patch, evidence = solve(task, inspect(client, arm, task, text))
        finding = None
        if label != "correct":
            patch = grading.cases(task)[label]
        for name, body in patch.items():
            client.call("draft", measure=name, body=body)
            if label == "correct" and arm == "daxwright" and name != "License Base":
                finding = debug(client, task, evidence)
        client.call("submit", status="done", **evidence)
        answer = json.loads((work / "answer.json").read_text(encoding="utf-8"))
        events = [json.loads(line) for line in (work / "calls.jsonl").read_text().splitlines()]
        calls = Counter(e["name"] for e in events if "name" in e)
        if answer != {"edits": patch, "status": "done", **evidence} or any(e.get("error") for e in events):
            raise RuntimeError("Round trip failed")
        return answer, dict(calls), finding


def record_task(task):
    record = {"fixtures": [], "calls": {}}
    answers = {}
    for shifted in (False, True):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp) / "definition"
            stage(folder, task, shifted)
            with fixture(folder) as target:
                if not shifted:
                    for arm in ARMS:
                        record["calls"][arm] = {}
                        for label in grading.cases(task):
                            answer, calls, finding = route(folder, target, arm, task, label)
                            answers[arm, label] = answer
                            record["calls"][arm][label] = calls
                            if finding is not None:
                                record["debug"] = finding
                with connect(target) as execute:
                    values = {k: grading.evaluate(execute, task, v) for k, v in grading.cases(task).items()}
                    if any(isinstance(v, str) for v in values.values()):
                        raise RuntimeError(f"{task}: bad control or shape")
                    record["fixtures"].append(values)
                    if not shifted:
                        if task == "blank":
                            query = visual("Payout").replace("[Payout]", ADMIN)
                            record["admin"] = execute(query)["results"][0]["rows"][0][-1]
                        record["evidence"] = grading.witness(
                            task, values["unchanged"], values["correct"], record.get("admin"))
                    for (arm, label), answer in answers.items():
                        actual = grading.evaluate(execute, task, answer["edits"])
                        errors = grading.differences(task, values["correct"], actual)
                        verdict = grading.score(task, answer, record["evidence"], errors)
                        if (grading.differences(task, values[label], actual)
                                or verdict["passed"] != (label == "correct")):
                            raise RuntimeError(f"{task}/{arm}/{label}: {verdict}")
        print(task, "shifted" if shifted else "visible", "deleted and confirmed", flush=True)
    print(task, record.get("debug"), {a: sum(c["correct"].values()) for a, c in record["calls"].items()})
    return record


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--record", required=True, action="store_true", help="create/delete live fixtures")
    parser.parse_args()
    data = {"inputs": grading.fingerprint(), "tasks": {t: record_task(t) for t in MEASURES}}
    grading.verify(data)
    grading.RECORD.write_text(json.dumps(data, separators=(",", ":")) + "\n", encoding="utf-8")
