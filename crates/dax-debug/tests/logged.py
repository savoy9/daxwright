"""Opt-in CLI differential test. Only use a disposable Desktop DispatchLab."""
import argparse
from collections import Counter
from dataclasses import dataclass
import json
from pathlib import Path
import random
import re
import subprocess


DEPOT, SKU, RATE = ("Dispatch[Depot]", "Dispatch[Sku]", "Dispatch[Rate]")


@dataclass
class Case:
    pattern: str
    source: str
    cell: dict
    depth: int = 0

    def render(self, logged):
        # Annotations delimit occurrences, not expression text: the same
        # expression can occur elsewhere in the query under another filter.
        def marker(m):
            if not logged:
                return ""
            return "EVALUATEANDLOG(" if m[1] else f',"{m[2]}",100)'

        return re.sub(r"<(\w+)>|</(\w+)>", marker, self.source)

    def span(self):
        prefix, rest = self.source.split("<step>")
        start = len(re.sub(r"</?\w+>", "", prefix))
        return start, start + len(rest.split("</step>")[0])


def generate(rng):
    pick = rng.choice
    depot = pick(["West", "East", "North"])
    k = rng.randrange(1, 100)

    def scalar(depth):
        if not depth:
            return pick(["[Total Units]", "SUM(Dispatch[Units])", "MAX(Dispatch[Rate])",
                         "COUNTROWS(Dispatch)", "[Billed]"])
        x = scalar(depth - 1)
        return pick([f"({x})+{k}", f"COALESCE({x},0)", f"CALCULATE({x},REMOVEFILTERS({SKU}))",
                     f"IF(ISBLANK([Total Units]),0,{x})", f"VAR n{depth}={x} RETURN n{depth}*2"])

    def frame(expr, depth):
        for level in range(depth):
            expr = pick([f"({expr})*{pick([0, 1, 3])}", f"CALCULATE({expr},REMOVEFILTERS({DEPOT}))",
                         f'CALCULATE({expr},KEEPFILTERS({DEPOT}="{depot}"))',
                         f"VAR x{level}={expr} RETURN x{level}+{k}",
                         f"IF([Total Units]>{k % 7},{expr},0)"])
        return expr

    def domain(cols, depth):
        if len(cols) == 1:
            table = f"{pick(['VALUES', 'DISTINCT', 'ALL'])}({cols[0]})"
        else:
            table = pick([f"SUMMARIZE(Dispatch,{','.join(cols)})", f"ALL({','.join(cols)})"])
        for _ in range(depth):
            table = pick([f"TOPN({rng.randint(1, 3)},{table},{cols[0]},ASC)",
                          f"FILTER({table},[Total Units]>={k % 4})",
                          f"CALCULATETABLE({table},REMOVEFILTERS({RATE}))"])
        return table

    kind = pick(["scalar", "scalar", "table", "row", "row", "nested", "nested", "deep", "duplicate"])
    depth = {"scalar": 0, "table": 0, "nested": 2, "deep": 3}.get(kind, 1)
    step = scalar(rng.randrange(3))
    body = f"<step>{step}</step>"
    if kind == "table":
        table = pick(["Dispatch", f"FILTER(Dispatch,Dispatch[Units]>={k % 5})",
                      domain([SKU], 2), domain([DEPOT, SKU], 1)])
        body = f"COUNTROWS(<step>{table}</step>)"
    elif kind != "scalar":
        if kind == "duplicate":
            inner = "Dispatch"
        else:
            inner = domain([RATE], rng.randrange(2))
        op = pick(["SUMX", "MAXX", "AVERAGEX", "MINX"])
        if kind in ("nested", "deep"):
            # Integral parent bodies let the trace establish exact types.
            op = pick(["SUMX", "MAXX"])
        body = f"{op}(<domain>{inner}</domain>,{frame(body, rng.randrange(2))})"
        if kind in ("nested", "deep"):
            cols = pick([[DEPOT], [SKU], [DEPOT, SKU]])
            outer = domain(cols, rng.randrange(3))
            body = f"SUMX(<outer>{outer}</outer>,<body>CALCULATE({body})</body>)"
            if kind == "deep":
                body = f"MAXX(VALUES(Dispatch[Units]),CALCULATE({body}))"
            elif len(cols) == 2:
                kind = "multi-key"
            elif not outer.startswith(("VALUES(", "DISTINCT(")):
                kind = "derived"
        elif op == "MINX":
            kind = "minx"
    body = frame(body, rng.randrange(3))
    define = f"DEFINE MEASURE Dispatch[Generated]={body}\n"
    cell = {"resultSet": 0, "column": "[v]", "row": {}}
    visual = pick(["card", "card", "card", "group", "window", "padded", "tuple", "matrix", "constructor"])
    filt = pick(["", f'TREATAS({{"{depot}"}},{DEPOT}),', f"TREATAS({{1,2,3,4,7}},Dispatch[Units]),"])
    if visual == "card":
        q = pick(['ROW("v",[Generated])', f'SUMMARIZECOLUMNS({filt}"v",IGNORE([Generated]))'])
    elif visual == "constructor":
        q = "{[Generated],0}"
        cell["column"] = "[Value]"
    else:
        cell["row"][DEPOT] = {"kind": "string", "value": depot}
        if visual == "tuple":
            filt = f'TREATAS({{("West","Box"),("North","Bag"),("East","Kit")}},{DEPOT},{SKU}),'
        else:
            filt = ""
        q = f'SUMMARIZECOLUMNS({DEPOT},{filt}"v",IGNORE([Generated]))'
        if visual == "window":
            q = f"TOPN(3,{q},{DEPOT},{pick(['ASC','DESC'])})"
        if visual == "padded":
            q = f"ADDMISSINGITEMS({DEPOT},{q},{DEPOT})"
        if visual == "matrix":
            order = pick(["", f"ORDER BY {SKU}"])
            if not order:
                visual = "unsorted"
            cell["resultSet"] = 1
            cell["row"][SKU] = {"kind": "string", "value": "Bag" if depot == "North" else "Box"}
            return Case(visual, define + f"""VAR CoreRows=SUMMARIZECOLUMNS({DEPOT},{SKU},"v",IGNORE([Generated]))
VAR Heads=SUMMARIZE(CoreRows,{SKU})
VAR AxisRows=SUMMARIZE(CoreRows,{DEPOT})
EVALUATE Heads {order}
EVALUATE NATURALLEFTOUTERJOIN(AxisRows,SUBSTITUTEWITHINDEX(CoreRows,"ColumnIndex",Heads,{SKU},ASC))
ORDER BY {DEPOT},[ColumnIndex]""", cell, depth)
        q += f" ORDER BY {DEPOT}"
    return Case(visual if visual in ("constructor", "tuple") else kind, define + "EVALUATE " + q, cell, depth)


def trace(port, pairs):
    project = Path(__file__).with_name("trace")
    proc = subprocess.run(["dotnet", "run", "--no-build", "--project", project, "--", str(port)],
                          input=json.dumps(pairs), stdout=subprocess.PIPE, text=True, check=True)
    for line in proc.stdout.splitlines():
        reply = json.loads(line)
        try:
            yield [json.loads(log) for log in reply] if reply else None
        except json.JSONDecodeError:
            yield None


class Unverified(Exception):
    pass


def require(test):
    if not test:
        raise Unverified


def typed(value):
    # All generated measures at the selection produce whole numbers. The
    # event has no type metadata and rounds floats. Never parse them as exact.
    if value is None:
        return ("blank", None)
    if type(value) is int:
        return ("integer", str(value))
    if type(value) is str:
        return ("string", value)
    raise Unverified


def native(value):
    return value["kind"], value.get("value")


def expected(case, logs):
    require(case.depth <= 2 and logs and all("data" in e and "inputs" in e and "notice" not in e for e in logs))
    by_label = {event["label"]: event for event in logs}
    require(len(by_label) == len(logs))
    context = {key: native(v) for key, v in case.cell["row"].items()}

    consumed = Counter()

    def lookup(label, keys):
        require(label in by_label)
        event = by_label[label]
        names = [name.replace("'", "") for name in event["inputs"]]
        require(len(names) == len(keys) and set(names) == keys.keys())
        found = []
        for entry in event["data"]:
            require(len(entry["input"]) == len(names))
            if all(typed(x) == keys[name] for name, x in zip(names, entry["input"])):
                found.append(entry)
        require(len(found) == 1 and "output" in found[0])
        consumed[label] += 1
        return found[0]

    def table(label, event):
        names = tuple(n.replace("'", "") for n in by_label[label]["outputs"])
        rows = event["output"]
        require(event.get("rowCount") == len(rows) and len(set(names)) == len(names))
        require(all(len(row) == len(names) for row in rows))
        return names, [tuple(map(typed, row)) for row in rows]

    def iteration(label, keys):
        names, rows = table(label, lookup(label, keys))
        # A cached evaluation for one key cannot prove another iteration.
        require(not keys.keys() & set(names) and len(set(rows)) == len(rows))
        bag = []
        for row in rows:
            at = keys | dict(zip(names, row))
            if label == "outer":
                body = typed(lookup("body", at)["output"])
                bag.append((row + (body,), iteration("domain", at)))
            else:
                bag.append((row + (typed(lookup("step", at)["output"]),), None))
        require(bag)
        return names, tuple(sorted(bag))

    if "<domain>" in case.source:
        result = iteration("outer" if "<outer>" in case.source else "domain", context)
        for label, event in by_label.items():
            names = [name.replace("'", "") for name in event["inputs"]]
            at_cell = sum(all(typed(entry["input"][names.index(k)]) == v for k, v in context.items())
                          for entry in event["data"])
            require(consumed[label] == at_cell)
        return result
    step = lookup("step", context)
    if "rowCount" in step:
        names, rows = table("step", step)
        return names, tuple(sorted((row, None) for row in rows))
    return typed(step["output"])


def actual(engine, replay):
    def bag(data, meta):
        rows = data["rows"]
        assert not meta["truncated"] and not meta.get("skipped")
        assert len(rows) == int(meta["rowCount"])
        children = meta.get("children", [None] * len(rows))
        names = [c["name"] for c in data["columns"]]
        if "column" in replay:
            assert names.pop() == replay["column"] + (".body" if "children" in meta else "")
        return tuple(names), tuple(sorted(
            (tuple(map(native, row)), None if child is None else bag(child["data"], child["rows"]))
            for row, child in zip(rows, children, strict=True)
        ))

    result = engine["queries"][replay["query"]]["resultSets"][replay["resultSet"]]
    if "rows" in replay:
        return bag(result, replay["rows"])
    row, = result["rows"]
    index, = [i for i, c in enumerate(result["columns"]) if c["name"] == replay["column"]]
    return native(row[index])


def check(args, case, logs):
    q = case.render(False)

    def command(name, node=None):
        path = [] if node is None else ["--node", node]
        result = subprocess.run([args.binary, name, "--desktop", str(args.port), "--query", q,
                                 "--cell", json.dumps(case.cell), *path],
                                capture_output=True, timeout=100)
        answer = json.loads(result.stdout)
        assert result.returncode == {"ok": 0, "degraded": 1, "refused": 2}[answer["status"]]
        return answer

    listing = command("probe", "list")
    if listing["status"] == "refused":
        explanation = command("explain")
        assert explanation["status"] == "refused"
        code = listing["diagnostics"][0]["code"]
        assert code == explanation["diagnostics"][0]["code"]
        return code
    node, = [n for n in listing["engine"]["nodes"]
             if n["span"]["source"]["kind"] == "dax" and (n["span"]["start"], n["span"]["end"]) == case.span()]
    assert node["expression"] == q[slice(*case.span())]
    try:
        oracle = expected(case, logs)
    except Unverified:
        oracle = None
    outcomes = []
    for name in ("probe", "explain"):
        answer = command(name, json.dumps(node["path"]))
        engine = answer["engine"]
        chosen = next((n for n in engine.get("nodes", []) if n["path"] == node["path"]), {})
        if name == "probe" and not chosen and answer["status"] != "refused":
            chosen = {"replay": {"query": len(engine["queries"]) - 1,
                                 "resultSet": case.cell["resultSet"], "column": case.cell["column"]}}
        if "replay" not in chosen:
            assert answer["status"] != "ok"
            refusal = chosen.get("refusal") or answer["diagnostics"][0]
            outcomes.append(refusal["code"])
        else:
            replay = chosen["replay"]
            if "rows" in replay:
                info = replay["rows"]
                data = engine["queries"][replay["query"]]["resultSets"][replay["resultSet"]]
                assert not info["truncated"]
                assert len(data["rows"]) + len(info.get("skipped", [])) == int(info["rowCount"])
            if oracle is None:
                outcomes.append("unverified")
                continue
            value = actual(engine, chosen["replay"])
            if value != oracle:
                print(name, answer["status"], "got", value, "expected", oracle, flush=True)
                outcomes.append("wrong")
            else:
                outcomes.append("match")
    if case.pattern == "tuple" and (case.depth or "COUNTROWS(<step>" in case.source):
        assert outcomes == ["probe-partial-group"] * 2
    return outcomes[0] if outcomes[0] == outcomes[1] else "/".join(outcomes)


def compare(args):
    rng = random.Random(args.seed)
    counts = Counter()
    totals = Counter()
    seen = {}
    for i in range(args.cases):
        case = generate(rng)
        seen.setdefault((case.source, json.dumps(case.cell)), (i, case))
    pairs = [(case.render(False), case.render(True)) for _, case in seen.values()]
    for (i, case), logs in zip(seen.values(), trace(args.port, pairs), strict=True):
        try:
            outcome = check(args, case, logs)
        except Exception:
            print(args.seed, i, case.source, flush=True)
            raise
        counts[case.pattern, outcome] += 1
        totals[outcome] += 1
        if "wrong" in outcome:
            print(args.seed, i, case.source, flush=True)
        if (i + 1) % 25 == 0:
            print(i + 1, "trials", flush=True)
    print("seed", args.seed, "unique", len(seen), "of", args.cases)
    print("outcomes", totals)
    for pair, n in sorted(counts.items()):
        print(*pair, n)
    assert totals["match"] and not any("wrong" in code for code in totals)


def regressions(args):
    step = "<step>[Total Units]+1</step>"
    leaf = f"MINX(<domain>VALUES({RATE})</domain>,{step})"
    cell = {"resultSet": 0, "column": "[v]", "row": {}}
    queries = [leaf]
    # The engine can optimize away the outer log on a plain group. Use
    # ranked groups here, including a tie across both SKUs at the first depot.
    for outer in [f"TOPN(2,ALL({DEPOT}),{DEPOT},DESC)",
                  f"TOPN(3,SUMMARIZE(Dispatch,{DEPOT},{SKU}),{DEPOT},ASC)",
                  f"TOPN(1,ALL({DEPOT},{SKU}),{DEPOT},ASC)",
                  f"CALCULATETABLE(TOPN(2,DISTINCT({DEPOT}),{DEPOT},ASC),REMOVEFILTERS({SKU}))"]:
        queries.append(f"SUMX(<outer>{outer}</outer>,<body>CALCULATE({leaf})</body>)")
    cases = [Case("control", f'DEFINE MEASURE Dispatch[Generated]={q} EVALUATE ROW("v",[Generated])',
                  cell, 2) for q in queries]
    pairs = [(case.render(False), case.render(True)) for case in cases]
    for case, logs in zip(cases, trace(args.port, pairs), strict=True):
        outcome = check(args, case, logs)
        assert outcome == "match", (case.source, outcome)


def calibrate(port):
    full = "COUNTROWS(<step>Dispatch</step>)"
    rows = "SUMX(<domain>VALUES(Dispatch[Depot])</domain>,<step>[Total Units]+1</step>)"
    cases = [Case("control", f'EVALUATE ROW("v",{body})', {"row": {}}) for body in [
        full, rows, "<step>BLANK()</step>", full, "<step>1/3</step>",
        "IF(FALSE(),<step>[Total Units]</step>,0)",
        "SUMX(<domain>Dispatch</domain>,<step>Dispatch[Units]+1</step>)"]]
    pairs = [(c.render(False), c.render(True).replace(",100)", ",2)") if i == 3 else c.render(True))
             for i, c in enumerate(cases)]
    pairs.append(('EVALUATE ROW("v",1)', 'EVALUATE ROW("v",2)'))
    results = list(trace(port, pairs))
    assert results.pop() is None
    samples = list(zip(cases, results, strict=True))
    _, bag = expected(*samples[0])
    assert len(bag) == 8 and len(set(bag)) == 7
    case, logs = samples[1]
    assert len(expected(case, logs)[1]) == 3
    assert expected(*samples[2]) == ("blank", None)
    step, = [e for e in logs if e["label"] == "step"]
    missing = [dict(e, data=e["data"][:-1]) if e is step else e for e in logs]
    repeated = [dict(e, data=e["data"] + e["data"][:1]) if e is step else e for e in logs]
    for sample in samples[3:] + [(case, logs + logs), (case, missing), (case, repeated)]:
        try:
            expected(*sample)
        except Unverified:
            continue
        raise AssertionError("ambiguous log counted")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", type=int)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/daxwright.exe"))
    parser.add_argument("--seed", type=int, default=4107)
    parser.add_argument("--cases", type=int, default=480)
    parser.add_argument("--calibrate", action="store_true")
    parser.add_argument("--regressions", action="store_true")
    args = parser.parse_args()
    calibrate(args.port)
    if args.regressions:
        regressions(args)
    elif not args.calibrate:
        compare(args)
