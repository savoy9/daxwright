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
    instrumented: str | None = None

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

    def keyed(self):
        # Capture cell keys before any local transition can replace them.
        keys = list(self.cell["row"])
        values = [f"SELECTEDVALUE({key})" for key in keys]
        if self.pattern == "rollup":
            # A subtotal can have a single visible value, even a blank.
            assert keys == [DEPOT, SKU, "[d]", "[s]"]
            values = [f"IF(ISINSCOPE({k}),SELECTEDVALUE({k}))" for k in keys[:2]]
            values += [f"IF(ISINSCOPE({k}),0,1)" for k in keys[:2]]
        bindings = "".join(f"VAR __cell{i}={value} " for i, value in enumerate(values))
        fields = "".join(f'"__cell{i}",__cell{i},' for i in range(len(keys)))
        measure = self.instrumented.replace("@cell", fields)
        if bindings:
            measure = bindings + "RETURN " + measure
        return f"DEFINE MEASURE Dispatch[Generated]={measure}\n" + self.source.split("\n", 1)[1]


def logged_rows(table, fields, label="bag", tags=""):
    # One ROW per original input, even for indistinguishable duplicates.
    # The original iterator consumes the values from the logged table.
    # GENERATEALL emits one marked context even when there is no input.
    # Remove its blank sentinel before the original operation sees it.
    context = f'ROW(@cell{tags}"__{label}",1)'
    rows = f'GENERATE({table},ROW("__live",1{fields}))'
    return f'FILTER(EVALUATEANDLOG(GENERATEALL({context},{rows}),"{label}",100),[__live]=1)'


def parent_tags(count):
    return "".join(f'"__parent{i}",__parent{i},' for i in range(count))


def logged_parent(op, table, cols, child, label, offset):
    parents = "".join(f"VAR __parent{i}={col} " for i, col in enumerate(cols, offset))
    rows = logged_rows(table, f',"__body",{parents}RETURN CALCULATE({child})', label, parent_tags(offset))
    return f"{op}({rows},[__body])"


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
    instrumented = f'MAXX(EVALUATEANDLOG(ROW(@cell"__value",{step}),"bag",100),[__value])'
    if kind == "table":
        table = pick(["Dispatch", f"FILTER(Dispatch,Dispatch[Units]>={k % 5})",
                      domain([SKU], 2), domain([DEPOT, SKU], 1)])
        body = f"COUNTROWS(<step>{table}</step>)"
        instrumented = "COUNTROWS(" + logged_rows(table, "") + ")"
    elif kind != "scalar":
        if kind == "duplicate":
            inner = "Dispatch"
        else:
            inner = domain([RATE], rng.randrange(2))
        op = pick(["SUMX", "MAXX", "AVERAGEX", "MINX"])
        if kind in ("nested", "deep"):
            # Integral parent bodies let the trace establish exact types.
            op = pick(["SUMX", "MAXX"])
        marked = body
        leaf = frame(marked, rng.randrange(2))
        body = f"{op}(<domain>{inner}</domain>,{leaf})"
        # The grammar puts at most one frame between the iterator and
        # selection. Keep CALCULATE around it; log IF demand explicitly.
        reached = "1"
        value = step
        consume = leaf.replace(marked, "[__value]")
        if leaf.startswith(("CALCULATE(", "IF(")):
            value = leaf.replace(marked, step)
            consume = "[__value]"
            if leaf.startswith("IF("):
                reached = leaf.replace(marked, "1")
        fields = f',"__ran",{reached},"__value",{value}'
        tags = ""
        if kind in ("nested", "deep"):
            cols = pick([[DEPOT], [SKU], [DEPOT, SKU]])
            outer = domain(cols, rng.randrange(3))
            body = f"SUMX(<outer>{outer}</outer>,<body>CALCULATE({body})</body>)"
            offset = depth - 2
            tags = parent_tags(len(cols) + offset)
        instrumented = f"{op}({logged_rows(inner, fields, tags=tags)},{consume})"
        if kind in ("nested", "deep"):
            instrumented = logged_parent("SUMX", outer, cols, instrumented, "parents", offset)
            if kind == "deep":
                body = f"MAXX(VALUES(Dispatch[Units]),CALCULATE({body}))"
                instrumented = logged_parent("MAXX", "VALUES(Dispatch[Units])", ["Dispatch[Units]"],
                                             instrumented, "grand", 0)
            elif len(cols) == 2:
                kind = "multi-key"
            elif not outer.startswith(("VALUES(", "DISTINCT(")):
                kind = "derived"
        elif op == "MINX":
            kind = "minx"
    core = body
    body = frame(core, rng.randrange(3))
    instrumented = body.replace(core, instrumented)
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
ORDER BY {DEPOT},[ColumnIndex]""", cell, depth, instrumented)
        q += f" ORDER BY {DEPOT}"
    return Case(visual if visual in ("constructor", "tuple") else kind, define + "EVALUATE " + q,
                cell, depth, instrumented)


def trace(port, pairs, scalar_type=False):
    project = Path(__file__).with_name("trace")
    proc = subprocess.run(["dotnet", "run", "--no-build", "--project", project, "--", str(port)],
                          input=json.dumps(pairs), stdout=subprocess.PIPE, text=True, check=True)
    for line in proc.stdout.splitlines():
        reply = json.loads(line)
        try:
            logs = [json.loads(log) for log in reply["logs"]] if reply else None
        except json.JSONDecodeError:
            logs = None
        yield (reply["ScalarType"], logs) if scalar_type and reply else logs


class Unverified(Exception):
    pass


def require(test, reason="malformed"):
    if not test:
        raise Unverified(reason)


def typed(value):
    # All generated measures at the selection produce whole numbers. The
    # event has no type metadata and rounds floats. Never parse them as exact.
    if value is None:
        return ("blank", None)
    if type(value) is int:
        return ("integer", str(value))
    if type(value) is str:
        return ("string", value)
    raise Unverified("inexact type")


def native(value):
    return value["kind"], value.get("value")


def expected(case, logs):
    require(case.depth <= 2, "unsupported depth")
    require(logs, "changed or missing")
    notices = sorted(e["label"] for e in logs if "notice" in e)
    require(not notices, "notice: " + "+".join(notices))
    require(all("data" in e and "inputs" in e for e in logs))
    by_label = {event["label"]: event for event in logs}
    require(len(by_label) == len(logs))
    context = {key: native(v) for key, v in case.cell["row"].items()}

    consumed = Counter()

    def lookup(label, keys):
        require(label in by_label)
        event = by_label[label]
        names = [name.replace("'", "") for name in event["inputs"]]
        require(len(names) == len(keys) and set(names) == keys.keys(), "context keys")
        found = []
        for entry in event["data"]:
            require(len(entry["input"]) == len(names))
            if all(typed(x) == keys[name] for name, x in zip(names, entry["input"])):
                found.append(entry)
        require(found, "missing context")
        require(len(found) == 1 and "output" in found[0], "ambiguous context")
        consumed[label] += 1
        return found[0]

    def table(label, event):
        names = tuple(n.replace("'", "") for n in by_label[label]["outputs"])
        rows = event["output"]
        require(event.get("rowCount") == len(rows), "short table")
        require(len(set(names)) == len(names))
        require(all(len(row) == len(names) for row in rows))
        return names, [tuple(map(typed, row)) for row in rows]

    def iteration(label, keys):
        names, rows = table(label, lookup(label, keys))
        # A cached evaluation for one key cannot prove another iteration.
        require(not keys.keys() & set(names), "overlapping keys")
        require(len(set(rows)) == len(rows), "duplicate rows")
        bag = []
        for row in rows:
            at = keys | dict(zip(names, row))
            if label == "outer":
                body = typed(lookup("body", at)["output"])
                bag.append((row + (body,), iteration("domain", at)))
            else:
                bag.append((row + (typed(lookup("step", at)["output"]),), None))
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


def keyed_expected(case, logs):
    require(logs, "changed or missing")
    events = {}
    for event in logs:
        require("data" in event and "notice" not in event)
        label = event["label"]
        if label in events:
            # Each rollup grain emits its own event. Keep every record;
            # entries() still rejects repeated cell/parent addresses.
            prior = events[label]
            require(case.pattern == "rollup" and prior["outputs"] == event["outputs"]
                    and prior["expression"] == event["expression"], "ambiguous event")
            event = dict(event, data=prior["data"] + event["data"])
        events[label] = event
    labels = ["bag", "parents", "grand"][:max(1, case.depth)]
    require(set(events) == set(labels), "missing or ambiguous event")
    cell = tuple(typed(int(v["value"])) if v["kind"] == "boolean" else native(v)
                 for v in case.cell["row"].values())
    cell_names = tuple(f"[__cell{i}]" for i in range(len(cell)))

    def entries(label, tags):
        event = events[label]
        names = tuple(n.replace("'", "") for n in event["outputs"])
        require(names[:len(tags)] == tags and len(set(names)) == len(names))
        groups = {}
        for record in event["data"]:
            rows = record["output"]
            require(rows and record.get("rowCount") == len(rows), "short table")
            require(all(len(row) == len(names) for row in rows))
            keys = {tuple(map(typed, row[:len(tags)])) for row in rows}
            require(len(keys) == 1, "mixed context")
            key = keys.pop()
            if key[:len(cell)] == cell:
                parent = key[len(cell):]
                require(parent not in groups, "repeated context")
                groups[parent] = [row[len(tags):] for row in rows]
        return names[len(tags):], groups

    if not case.depth and "COUNTROWS(<step>" not in case.source:
        names, groups = entries("bag", cell_names)
        require(names == ("[__value]",) and () in groups and len(groups[()]) == 1, "missing scalar")
        return typed(groups[()][0][0])

    def tables(label, parent_names, fields):
        tags = cell_names + tuple(f"[__parent{i}]" for i in range(len(parent_names)))
        names, groups = entries(label, tags)
        tail = ("[__live]", *fields)
        require(names[:1] == (f"[__{label}]",) and names[-len(tail):] == tail)
        columns = names[1:-len(tail)]
        require(columns)
        result = {}
        for key, rows in groups.items():
            records = []
            for row in rows:
                require(row[0] == 1)
                live = row[-len(tail)]
                if live is None:
                    require(len(rows) == 1 and all(x is None for x in row[1:]))
                    continue
                require(live == 1)
                inputs = tuple(map(typed, row[1:-len(tail)]))
                if label != "bag":
                    inputs += (typed(row[-1]),)
                elif fields:
                    require(row[-2] in (0, 1))
                    if row[-2]:
                        inputs += (typed(row[-1]),)
                records.append(inputs)
            result[key] = records
        return columns, result

    levels = []
    parents = ()
    for label in reversed(labels):
        fields = ("[__body]",) if label != "bag" else ("[__ran]", "[__value]") if case.depth else ()
        columns, groups = tables(label, parents, fields)
        levels.append((columns, groups))
        parents += columns

    def bag(level, key):
        columns, groups = levels[level]
        require(key in groups, "missing iteration")
        rows = groups.pop(key)
        return columns, tuple(sorted(
            (row, bag(level + 1, key + row[:-1]) if level + 1 < len(levels) else None)
            for row in rows
        ))

    result = bag(0, ())
    require(not any(groups for _, groups in levels), "unpaired child")
    return result


def actual(engine, replay):
    def bag(data, meta):
        rows = data["rows"]
        skipped = meta.get("skipped", [])
        assert not meta["truncated"] and len(rows) + len(skipped) == int(meta["rowCount"])
        children = meta.get("children", [None] * len(rows))
        names = [c["name"] for c in data["columns"]]
        if "column" in replay:
            assert names.pop() == replay["column"] + (".body" if "children" in meta else "")
        # A skipped record lacks a scalar field, unlike a reached blank.
        records = [
            (tuple(map(native, row)), None if child is None else bag(child["data"], child["rows"]))
            for row, child in zip(rows, children, strict=True)
        ]
        records.extend((tuple(map(native, row)), None) for row in skipped)
        return tuple(names), tuple(sorted(records))

    result = engine["queries"][replay["query"]]["resultSets"][replay["resultSet"]]
    if "rows" in replay:
        return bag(result, replay["rows"])
    row, = result["rows"]
    index, = [i for i, c in enumerate(result["columns"]) if c["name"] == replay["column"]]
    return native(row[index])


def check_value(args, case, oracle):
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
        # Generated flat inputs are the whole fact table or a disjoint
        # Rate key. Explicit body filters and the nested Billed measure
        # are not simple scalar bodies. Outer frames are not body filters.
        body = case.source.split("</domain>,")[-1].split("</step>")[0]
        safe = not case.depth or (case.depth == 1 and "CALCULATE(" not in body and "[Billed]" not in body)
        if safe:
            assert outcomes[0] in ("match", "probe-unreached") and outcomes[0] == outcomes[1], outcomes
        else:
            assert outcomes == ["probe-partial-group"] * 2, outcomes
    return outcomes[0] if outcomes[0] == outcomes[1] else "/".join(outcomes)


def check(args, case, logs, keyed=None, reasons=None):
    direct_gap = keyed_gap = None
    try:
        oracle = expected(case, logs)
    except Unverified as problem:
        direct_gap = str(problem)
        oracle = None
    if case.instrumented:
        try:
            tagged = keyed_expected(case, keyed)
        except Unverified as problem:
            keyed_gap = str(problem)
        else:
            assert oracle is None or oracle == tagged, (oracle, tagged)
            oracle = tagged
    outcome = check_value(args, case, oracle)
    if reasons is not None and direct_gap and not outcome.startswith("probe-"):
        reasons[direct_gap] += 1
        if oracle is None:
            print("unverified:", keyed_gap or direct_gap)
    return outcome


def observations(port, cases):
    pairs = [(case.render(False), wrapped) for _, case in cases
             for wrapped in (case.render(True), case.keyed())]
    results = iter(trace(port, pairs))
    for (index, case), direct, keyed in zip(cases, results, results, strict=True):
        yield index, case, direct, keyed


def compare(args):
    rng = random.Random(args.seed)
    counts = Counter()
    totals = Counter()
    reasons = Counter()
    seen = {}
    for i in range(args.cases):
        case = generate(rng)
        seen.setdefault((case.source, json.dumps(case.cell)), (i, case))
    for i, case, logs, keyed in observations(args.port, seen.values()):
        try:
            outcome = check(args, case, logs, keyed, reasons)
        except Exception:
            print(args.seed, i, case.source, flush=True)
            raise
        counts[case.pattern, outcome] += 1
        totals[outcome] += 1
        if "wrong" in outcome or "unverified" in outcome:
            print(args.seed, i, case.source, flush=True)
        if (i + 1) % 25 == 0:
            print(i + 1, "trials", flush=True)
    print("seed", args.seed, "unique", len(seen), "of", args.cases)
    print("outcomes", totals)
    print("direct log gaps for returned values", reasons)
    for pair, n in sorted(counts.items()):
        print(*pair, n)
    assert totals["match"] and not any("wrong" in code or "unverified" in code or "/" in code for code in totals)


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
    medians(args, cell)
    rollups(args)
    split_children(args)


def split_children(args):
    # Log only the child, never the domain. Independent lists would
    # incorrectly include East/Box and West/Bag.
    visual = (f'EVALUATE SUMMARIZECOLUMNS({DEPOT},'
              f'TREATAS({{("East","Kit"),("North","Bag"),("North","Kit"),("West","Box")}},{DEPOT},{SKU}),'
              '"v",IGNORE([Generated])) ORDER BY Dispatch[Depot]')
    cell = {"resultSet": 0, "column": "[v]", "row": {DEPOT: {"kind": "string", "value": "North"}}}
    for domain, keys in [(f"SUMMARIZE(Dispatch,{DEPOT},{SKU})", (DEPOT, SKU)),
                         (f"VALUES({RATE})", (RATE,))]:
        source = f"DEFINE MEASURE Dispatch[Generated]=MAXX({domain},<step>[Total Units]</step>)\n{visual}"
        rows = logged_rows(domain, ',"__ran",1,"__value",[Total Units]')
        case = Case("split", source, cell, 1, f"MAXX({rows},[__value])")
        _, _, direct, keyed = next(observations(args.port, [(0, case)]))
        event, = direct
        inputs = tuple(name.replace("'", "") for name in event["inputs"])
        assert inputs == (DEPOT, keys[-1])
        for depot in ("East", "North", "West"):
            cell["row"][DEPOT]["value"] = depot
            bag = []
            for record in event["data"]:
                if record["input"][0] == depot:
                    row = record["input"][-len(keys):] + [record["output"]]
                    bag.append((tuple(map(typed, row)), None))
            assert bag
            oracle = keys, tuple(sorted(bag))
            assert keyed_expected(case, keyed) == oracle
            assert check_value(args, case, oracle) == "match"


def rollups(args):
    visual = (f'EVALUATE SUMMARIZECOLUMNS(ROLLUPADDISSUBTOTAL({DEPOT},"d",{SKU},"s"),'
              '"v",IGNORE([Generated])) ORDER BY [d],Dispatch[Depot],[s],Dispatch[Sku]')
    pairs = f'TREATAS({{("West","Box"),("North","Bag"),("East","Kit")}},{DEPOT},{SKU}),'
    filtered = visual.replace('"v",', pairs + '"v",')
    blank = "IF(Dispatch[Units]>=2,BLANK(),1)"
    facts = logged_rows("Dispatch", f',"__ran",1,"__value",{blank}')
    parents = f"SUMMARIZE(Dispatch,{DEPOT},{SKU})"
    rates = logged_rows(f"VALUES({RATE})", ',"__ran",1,"__value",[Total Units]', tags=parent_tags(2))
    nested = logged_parent("SUMX", parents, [DEPOT, SKU], f"MAXX({rates},[__value])", "parents", 0)
    cases = []
    for d, s in [(False, False), (False, True), (True, True)]:
        cell = {"resultSet": 0, "column": "[v]", "row": {
            DEPOT: {"kind": "blank"} if d else {"kind": "string", "value": "North"},
            SKU: {"kind": "blank"} if s else {"kind": "string", "value": "Bag"},
            "[d]": {"kind": "boolean", "value": d}, "[s]": {"kind": "boolean", "value": s}}}
        for depth, body, instrumented, query in [
            (1, f"SUMX(<domain>Dispatch</domain>,<step>{blank}</step>)", f"SUMX({facts},[__value])", filtered),
            (2, f"SUMX(<outer>{parents}</outer>,<body>CALCULATE(MAXX(<domain>VALUES({RATE})</domain>,"
                "<step>[Total Units]</step>))</body>)", nested, visual),
        ]:
            source = f"DEFINE MEASURE Dispatch[Generated]={body}\n{query}"
            cases.append(Case("rollup", source, cell, depth, instrumented))
    for _, case, direct, keyed in observations(args.port, list(enumerate(cases))):
        assert check(args, case, direct, keyed) == "match", case

    # Logging just the child preserves the optimized MAXX. Even the
    # keyed log drops the nonwinner without changing a single visual cell.
    diagonal = filtered.replace('("West","Box"),', '')
    source = f"DEFINE MEASURE Dispatch[Generated]=MAXX(VALUES({DEPOT}),<step>[Total Units]</step>)\n{diagonal}"
    rows = logged_rows(f"VALUES({DEPOT})", ',"__ran",1,"__value",[Total Units]')
    case = Case("rollup", source, {}, 1, f"MAXX({rows},[__value])")
    for index in [0, 2, 4]:
        row = dict(cases[index].cell["row"])
        if not row["[d]"]["value"]:
            row[DEPOT] = {"kind": "string", "value": "East"}
        if not row["[s]"]["value"]:
            row[SKU] = {"kind": "string", "value": "Kit"}
        case.cell = dict(cases[index].cell, row=row)
        _, _, direct, keyed = next(observations(args.port, [(0, case)]))
        if index == 2:
            split, = [e for e in direct if e["inputs"] == ["'Dispatch'[Depot]"] * 2]
            assert sorted((r["input"][1], r["output"]) for r in split["data"]
                          if r["input"][0] == "East") == [("East", 6), ("North", 1)]
            assert keyed_expected(case, keyed)[1] == (((typed("East"), typed(6)), None),)
            assert check_value(args, case, None) == "probe-partial-group"
        else:
            assert check(args, case, direct, keyed) == "match", case


def medians(args, cell):
    # Facts from the eight-row model. A scalar event can suppress a blank,
    # so log the original result ROW too. Only these exact halves are used.
    controls = [
        ("Dispatch", "Dispatch[Units]", "Int64", 2),
        ("Dispatch", RATE, "Double", 8.5),
        ("Dispatch", f"IF({RATE}=8,BLANK(),{RATE})", "Double", 7.5),
        ("FILTER(Dispatch,Dispatch[Units]<0)", "Dispatch[Units]", "Blank", None),
        (f"VALUES({RATE})", RATE, "Int64", 9),
        ("Dispatch", "Dispatch[Units]+2", "Int64", 4),
        ("Dispatch", "Dispatch[Units]+3", "Int64", 5),
    ]
    prefix = "DEFINE MEASURE Dispatch[Generated]="
    visual = 'ROW("v",[Generated])'
    pairs = []
    cases = []
    for table, value, kind, result in controls:
        body = f"MEDIANX({table},{value})"
        root = Case("median", f"{prefix}<step>{body}</step>\nEVALUATE {visual}", cell)
        marked = f"MEDIANX(<domain>{table}</domain>,<step>{value}</step>)"
        rows = logged_rows(table, f',"__ran",1,"__value",{value}')
        child = Case("median", f"{prefix}{marked}\nEVALUATE {visual}", cell, 1,
                     f"MEDIANX({rows},[__value])")
        original = root.render(False)
        assert original == child.render(False)
        pairs.append((original, original.replace(visual, f'EVALUATEANDLOG({visual},"root",100)')))
        pairs.append((original, child.keyed()))
        cases.append((root, child, kind, result))
    replies = iter(trace(args.port, pairs, scalar_type=True))
    for root, child, kind, result in cases:
        observed, (event,) = next(replies)
        assert observed == kind and event["label"] == "root" and event["outputs"] == ["[v]"]
        assert event["data"] == [{"input": [], "rowCount": 1, "output": [[result]]}]
        value = event["data"][0]["output"][0][0]
        oracle = ("double", str(value)) if kind == "Double" else typed(value)
        assert check_value(args, root, oracle) == "match", root.source
        observed, logs = next(replies)
        assert observed == kind
        assert check_value(args, child, keyed_expected(child, logs)) == "match", child.source


def empty_domain_controls():
    for label in ("domain", "outer"):
        source = ("<outer>" if label == "outer" else "") + "<domain>"
        case = Case("control", source, {"row": {}}, 2 if label == "outer" else 1)
        record = {"input": [], "rowCount": 0, "output": []}
        event = {"label": label, "inputs": [], "outputs": [SKU], "data": [record]}
        assert expected(case, [event]) == ((SKU,), ())
        record["rowCount"] = 1
        try:
            expected(case, [event])
        except Unverified:
            continue
        raise AssertionError("short domain counted as empty")
    nested = Case("control", "<outer><domain>", {"row": {}}, 2)
    logs = [
        {"label": "outer", "inputs": [], "outputs": [DEPOT],
         "data": [{"input": [], "rowCount": 1, "output": [["East"]]}]},
        {"label": "body", "inputs": [DEPOT], "data": [{"input": ["East"], "output": None}]},
        {"label": "domain", "inputs": [DEPOT], "outputs": [SKU],
         "data": [{"input": ["East"], "rowCount": 0, "output": []}]},
    ]
    assert expected(nested, logs) == ((DEPOT,), (((typed("East"), typed(None)), ((SKU,), ())),))


def calibrate(port):
    empty_domain_controls()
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

    # The original fallback is zero. A reached blank must still have
    # a value field and the repeated North row must survive twice.
    body = "IF(Dispatch[Units]>0,BLANK(),0)"
    table = logged_rows("Dispatch", f',"__ran",IF(Dispatch[Units]>0,1,0),"__value",{body}')
    case = Case("control", f'DEFINE MEASURE Dispatch[Generated]=SUMX(Dispatch,{body})\n'
                'EVALUATE ROW("v",[Generated])', {"row": {}}, 1, f"SUMX({table},[__value])")
    logs, = trace(port, [(case.render(False), case.keyed())])
    names, bag = keyed_expected(case, logs)
    assert len(bag) == 8 and len(set(bag)) == 7
    assert sum(len(row) == len(names) for row, _ in bag) == 1
    assert sum(row[-1] == ("blank", None) for row, _ in bag) == 7
    event, = logs
    entry, = event["data"]
    for data in [[], [entry, entry], [dict(entry, output=entry["output"][:-1])]]:
        try:
            keyed_expected(case, [dict(event, data=data)])
        except Unverified:
            continue
        raise AssertionError("missing, repeated or short keyed log counted")
    case.cell["row"][DEPOT] = {"kind": "string", "value": "North"}
    tagged = dict(entry, output=[["North", *row] for row in entry["output"]])
    grouped = dict(event, outputs=["[__cell0]", *event["outputs"]], data=[tagged])
    assert keyed_expected(case, [grouped]) == (names, bag)
    try:
        keyed_expected(case, [dict(grouped, data=[tagged, tagged])])
    except Unverified:
        return
    raise AssertionError("repeated context for a grouped cell counted")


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
