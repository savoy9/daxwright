"""Compare the three newly admitted shapes on an eight-row Desktop DispatchLab only."""
import argparse
from collections import Counter
import json
from pathlib import Path
import random
import re
import subprocess

import logged


def native_queries(case):
    # Only the fixed grammar in logged.generate. It has no shadow filters,
    # relationships, rollups or ALLSELECTED. Never generalize to report DAX.
    marked, visual = case.source.split("\n", 1)
    marked = marked.split("=", 1)[1]
    step = marked.split("<step>")[1].split("</step>")[0]
    filters = [f'TREATAS({{"{v["value"]}"}},{key})' for key, v in case.cell["row"].items()]
    if "TREATAS" in visual:
        assert not filters and case.pattern != "tuple"
        filters.append(visual[visual.index("TREATAS"):visual.index(',"v"')])

    def clean(text):
        return re.sub(r"</?\w+>", "", text)

    def wrap(expr, context):
        for f in reversed(context):
            expr = f"CALCULATETABLE({expr},{f})"
        return "EVALUATE " + expr

    def frames(text):
        context = []
        guards = []
        while text:
            if (m := re.fullmatch(r"CALCULATE\((.*),(REMOVEFILTERS\(Dispatch\[Depot\]\)|"
                                  r'KEEPFILTERS\(Dispatch\[Depot\]="\w+"\))\)', text)):
                context.append(m[2])
            elif (m := re.fullmatch(r"IF\(\[Total Units\]>(\d+),(.*),0\)", text)):
                guards.append((context.copy(), f"[Total Units]>{m[1]}"))
                text = m[2]
                continue
            elif not (m := re.fullmatch(r"\((.*)\)\*[013]|VAR x\d+=(.*) RETURN x\d+\+\d+", text)):
                break
            text = m[1] or m[2]
        return text, context, guards

    expr, context, guards = frames(marked)
    queries = [wrap(f'ROW("ran",{g})', filters + ctx) for ctx, g in guards]
    context = filters + context
    if not case.depth:
        if expr.startswith("COUNTROWS(<step>"):
            queries.append(wrap(step, context))
        else:
            assert expr == f"<step>{step}</step>"
            queries.append(wrap(f'ROW("selected",{step})', context))
        return queries, len(guards)

    parents = []
    if case.depth == 3:
        start = "MAXX(VALUES(Dispatch[Units]),"
        assert expr.startswith(start) and expr.endswith("))")
        body = expr[len(start):-1]
        parents.append(("VALUES(Dispatch[Units])", body))
        expr = body.removeprefix("CALCULATE(")[:-1]
    if case.depth >= 2:
        outer = expr.split("<outer>")[1].split("</outer>")[0]
        body = expr.split("<body>")[1].split("</body>")[0]
        parents.append((outer, body))
        expr = body.removeprefix("CALCULATE(")[:-1]
    domain = expr.split("<domain>")[1].split("</domain>")[0]
    body = expr.split("</domain>,")[1][:-1]
    selected, inner, guard = frames(body)
    assert selected == f"<step>{step}</step>" and len(inner) + len(guard) <= 1
    value = f"CALCULATE({step},{inner[0]})" if inner else step
    ran = guard[0][1] if guard else "TRUE()"
    tables = [f'ADDCOLUMNS({table},"body{i}",{clean(body)})'
              for i, (table, body) in enumerate(parents)]
    tables.append(f'ADDCOLUMNS({domain},"ran",{ran},"selected",IF({ran},{value}))')
    # A separate native result for every depth: GENERATE alone would erase
    # parents with no children. The two source boundaries are CALCULATEs.
    for i, table in enumerate(tables):
        for parent, _ in reversed(parents[:i]):
            table = f"GENERATE({parent},CALCULATETABLE({table}))"
        queries.append(wrap(table, context))
    return queries, len(guards)


def rows(data):
    return [tuple(map(logged.native, row)) for row in data["rows"]]


def native(args, case):
    queries, guards = native_queries(case)
    result = command(args, "run", "\n".join(queries), "--max-rows", "2000")
    assert result["status"] == "ok" and not result.get("truncated"), result.get("diagnostics")
    sets = result["engine"]["queries"][0]["resultSets"]
    assert len(sets) == len(queries)
    assert all(rows(s) == [(("boolean", True),)] for s in sets[:guards])
    sets = sets[guards:]
    if not case.depth and "COUNTROWS(<step>" not in case.source:
        ((value,),) = rows(sets[0])
        return value
    expected = Counter()
    for level, data in enumerate(sets):
        names = tuple(c["name"] for c in data["columns"])
        for row in rows(data):
            if not case.depth:
                expected[names, row, "table"] += 1
            elif level + 1 == case.depth:
                assert names[-2:] == ("[ran]", "[selected]")
                assert row[-2][0] == "boolean"
                expected[names[:-2], row[:-2], row[-1] if row[-2][1] else "skipped"] += 1
            else:
                expected[names[:-1], row[:-1], row[-1]] += 1
    return expected


def actual(engine, replay, depth):
    data = engine["queries"][replay["query"]]["resultSets"][replay["resultSet"]]
    if "rows" not in replay:
        return logged.actual(engine, replay)
    result = Counter()

    def visit(data, meta, levels, path=(), keys=()):
        names = tuple(c["name"] for c in data["columns"])
        assert not meta["truncated"]
        assert ("children" in meta) == (levels > 1)
        skipped = meta.get("skipped", [])
        assert len(data["rows"]) + len(skipped) == int(meta["rowCount"])
        scalar = levels > 0
        labels = keys + (names[:-1] if scalar else names)
        for row in skipped:
            result[labels, path + tuple(map(logged.native, row)), "skipped"] += 1
        children = meta.get("children", [None] * len(data["rows"]))
        for row, child in zip(rows(data), children, strict=True):
            at = path + (row[:-1] if scalar else row)
            result[labels, at, row[-1] if scalar else "table"] += 1
            if levels > 1:
                assert child["kind"] == "reached"
                visit(child["data"], child["rows"], levels - 1, at, labels)

    visit(data, replay["rows"], depth)
    return result


def command(args, name, query, *options):
    result = subprocess.run([args.binary, name, "--desktop", str(args.port), "--query", query,
                             *options], capture_output=True, timeout=100)
    answer = json.loads(result.stdout)
    assert result.returncode == {"ok": 0, "degraded": 1, "refused": 2}[answer["status"]]
    return answer


def compare(args, case, logs, keyed):
    query = case.render(False)
    cell = ["--cell", json.dumps(case.cell)]
    listing = command(args, "probe", query, *cell, "--node", "list")
    if listing["status"] == "refused":
        other = command(args, "explain", query, *cell)
        assert other["status"] == "refused"
        code = listing["diagnostics"][0]["code"]
        assert code == other["diagnostics"][0]["code"]
        return code
    node, = [n for n in listing["engine"]["nodes"] if n["span"]["source"]["kind"] == "dax"
             and (n["span"]["start"], n["span"]["end"]) == case.span()]
    assert node["expression"] == query[slice(*case.span())]
    try:
        observation = logged.expected(case, logs)
        evidence = "log"
    except logged.Unverified:
        try:
            observation = logged.keyed_expected(case, keyed)
            evidence = "keyed"
        except logged.Unverified:
            observation = None
            evidence = "native"
    expected = None
    outcomes = []
    for name in ("probe", "explain"):
        answer = command(args, name, query, *cell, "--node", json.dumps(node["path"]))
        engine = answer["engine"]
        chosen = next((n for n in engine.get("nodes", []) if n["path"] == node["path"]), {})
        replay = chosen.get("replay")
        if name == "probe" and not chosen and answer["status"] != "refused":
            replay = {"query": len(engine["queries"]) - 1, "resultSet": case.cell["resultSet"],
                      "column": case.cell["column"]}
        if not replay:
            assert answer["status"] != "ok"
            outcomes.append((chosen.get("refusal") or answer["diagnostics"][0])["code"])
            continue
        if name == "probe":
            assert answer["status"] == "ok"
        if expected is None:
            expected = native(args, case)
        got = actual(engine, replay, case.depth)
        assert got == expected, (name, got, expected)
        if observation is not None:
            assert logged.actual(engine, replay) == observation
        outcomes.append(evidence)
    assert outcomes[0] == outcomes[1], outcomes
    return outcomes[0]


def controls(args):
    cell = {"resultSet": 0, "column": "[Value]", "row": {}}
    for query, reason in [
        ('{[Total Units],"0"}', "probe-constructor"),
        ("{[Total Units],0.5}", "probe-constructor"),
        ("{[Total Units],21}", "probe-ambiguous"),
        ("{[Total Units],[Billed]}", "probe-constructor"),
    ]:
        listing = command(args, "probe", "EVALUATE " + query, "--cell", json.dumps(cell), "--node", "list")
        if listing["status"] == "ok":
            path = listing["engine"]["nodes"][0]["path"]
            listing = command(args, "probe", "EVALUATE " + query, "--cell", json.dumps(cell),
                              "--node", json.dumps(path))
        assert listing["status"] == "refused" and listing["diagnostics"][0]["code"] == reason


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", type=int)
    parser.add_argument("--binary", type=Path, default=Path(r"target\release\daxwright.exe"))
    parser.add_argument("--controls", action="store_true")
    parser.add_argument("--patterns", nargs="+", default=["unsorted", "deep", "constructor", "initializers"])
    args = parser.parse_args()
    logged.calibrate(args.port)
    if args.controls:
        controls(args)
    for seed in (4107, 17639):
        rng = random.Random(seed)
        cases = {}
        for i in range(480):
            case = logged.generate(rng)
            if (case.pattern in args.patterns
                    or ("deep" in args.patterns and case.pattern == "matrix" and case.depth == 3)
                    or ("initializers" in args.patterns and "VAR x" in case.source and case.pattern != "tuple"
                        and (case.depth or "COUNTROWS(<step>" in case.source))):
                cases.setdefault((case.source, json.dumps(case.cell)), (i, case))
        counts = Counter()
        for i, case, logs, keyed in logged.observations(args.port, cases.values()):
            try:
                counts[case.pattern, compare(args, case, logs, keyed)] += 1
            except Exception:
                print(seed, i, case.source, case.cell, flush=True)
                raise
        for key, count in sorted(counts.items()):
            print(seed, *key, count, flush=True)
