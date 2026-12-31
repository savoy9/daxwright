"""Kind: fixture. CLI controls requiring a disposable live DispatchLab Desktop copy."""
import argparse
import json
from pathlib import Path
import runpy
import subprocess


def stage(root):
    lab = runpy.run_path(str(Path(__file__).parents[2] / "dax-test" / "tests" / "desktop.py"))
    lab["stage"](root)
    for folder in [root / lab["DEFINITION"], root / "broken"]:
        with (folder / "model.tmdl").open("a", encoding="utf-8") as model:
            model.write("\nref table Tariff\n")
        (folder / "tables" / "Tariff.tmdl").write_text("""table Tariff

\tcolumn Price
\t\tdataType: int64
\t\tisNameInferred
\t\tsourceColumn: [Price]

\tpartition Tariff = calculated
\t\tmode: import
\t\tsource = DATATABLE("Price", INTEGER, {{5},{8},{9},{10},{12},{15}})
""", "utf-8")
        (folder / "relationships.tmdl").write_text("""relationship DispatchTariff
\tfromColumn: Dispatch.Rate
\ttoColumn: Tariff.Price
""", "utf-8")


CELL = json.dumps({"resultSet": 0, "row": {}, "column": "[v]"})


def card(body):
    return f'DEFINE MEASURE Dispatch[Exam] = {body}\nEVALUATE SUMMARIZECOLUMNS("v",IGNORE([Exam]))'


def verify_filters(run):
    depot = "Dispatch[Depot]"
    east = f'{depot}="East"'
    west = f'{depot}="West"'
    keep = f"KEEPFILTERS({east})"
    total = "[Total Units]"

    def rows(data, node):
        replay = node["replay"]
        assert not replay["rows"]["truncated"]
        result = data["engine"]["queries"][replay["query"]]["resultSets"][replay["resultSet"]]
        return [[v.get("value") for v in row] for row in result["rows"]]

    # Hand-computed from the fixture's East (13 units; Box 7) and West
    # (3 units) rows. No dependency on the probe's projection or filter code.
    for body, wrapper, keys, expected in [
        (f"CALCULATE(CALCULATE({total},{keep}),{west})", keep, [], None),
        (f"CALCULATE({total},{keep},Dispatch[Units]>4)", keep, [["East"]], "7"),
        (f"CALCULATE(CALCULATE({total},{keep},REMOVEFILTERS({depot})),{west})",
         keep, [["East"]], "13"),
        (f"COUNTROWS(CALCULATETABLE(Dispatch,{keep}))", keep, [["East"]], "3"),
        (f"CALCULATE(COUNTROWS(CALCULATETABLE(Dispatch,{keep})),{west})", keep, [], None),
        (f"CALCULATE(CALCULATE({total},KEEPFILTERS(VALUES({depot}))),{west})",
         f"KEEPFILTERS(VALUES({depot}))", [["West"]], "3"),
        (f"CALCULATE(CALCULATE({total},KEEPFILTERS(FILTER(ALL({depot}),{east}))),{west})",
         f"KEEPFILTERS(FILTER(ALL({depot}),{east}))", [], None),
        (f'CALCULATE(CALCULATE({total},KEEPFILTERS({east} || Dispatch[Sku]="Box")),{west})',
         f'KEEPFILTERS({east} || Dispatch[Sku]="Box")', [["West", "Box"]], "3"),
    ]:
        data = run("explain", "--query", card(body), "--cell", CELL)
        nodes = data["engine"]["nodes"]
        assert data["status"] == ("degraded" if "REMOVEFILTERS" in body else "ok"), body
        assert nodes[0]["values"] == [{"kind": "blank"} if expected is None else
                                     {"kind": "integer", "value": expected}], body
        step, = [n for n in nodes if n["expression"] == wrapper]
        assert rows(data, step) == keys, body

    body = f"SUMX(VALUES({depot}),CALCULATE(SUM(Dispatch[Units]),{keep}))"
    data = run("explain", "--query", card(body), "--cell", CELL)
    step, = [n for n in data["engine"]["nodes"] if n["expression"] == keep]
    children = step["replay"]["rows"]["children"]
    for (key, _), child in zip(rows(data, step), children, strict=True):
        assert child["kind"] == "reached"
        assert child["data"]["rows"] == ([[{"kind": "string", "value": "East"}]] if key == "East" else [])
    assert data["status"] == "ok"

    for calc in [f"CALCULATE({total},{{}})", "COUNTROWS(CALCULATETABLE(Dispatch,{}))"]:
        for arg in [east, f"FILTER(ALL({depot}),{east})"]:
            plain, kept = [card(f"CALCULATE({calc.format(f)},{west})") for f in [arg, f"KEEPFILTERS({arg})"]]
            for left, right, change in [(plain, kept, "added"), (kept, plain, "removed")]:
                data = run("diverge", left, right, "--cell", CELL)
                assert data["status"] == "ok" and data["engine"]["finding"]["keepFilters"] == change
                keys = [rows(data, n) for n in data["engine"]["nodes"]]
                assert keys == ([[["East"]], []] if change == "added" else [[], [["East"]]])
    data = run("why_blank", "--query", card(f"CALCULATE(CALCULATE({total},{keep}),{west})"), "--cell", CELL)
    assert data["status"] == "ok" and data["engine"]["finding"]["cause"] == "noRows"
    print("KEEPFILTERS: checked visible keys, transitions, paired edits and blank")


def verify_functions(run):
    def step(data, expression):
        node, = [n for n in data["engine"]["nodes"] if n["expression"] == expression]
        return node

    # East has 13 units; the inner filter replaces East with West (3).
    for mode, expected in [("VAL", "13"), ("EXPR", "3")]:
        query = f'''DEFINE FUNCTION Lab.Check = (x:STRING {mode}) =>
            CALCULATE(x,Dispatch[Depot]="West")
            EVALUATE SUMMARIZECOLUMNS(TREATAS({{"East"}},Dispatch[Depot]),"v",IGNORE(Lab.Check([Total Units])))'''
        data = run("explain", "--query", query, "--cell", CELL)
        assert data["status"] == "ok"
        assert step(data, "x")["values"] == [{"kind": "string", "value": expected}]

    query = '''DEFINE FUNCTION Lab.Mask = (x:INT64 VAL) => x*0
        EVALUATE ROW("v",Lab.Mask(2.8))'''
    data = run("explain", "--query", query, "--cell", CELL)
    assert data["status"] == "ok"
    assert step(data, "x")["values"] == [{"kind": "integer", "value": "3"}]

    query = '''DEFINE FUNCTION Lab.Ratio = (x:NUMERIC VAL) => COALESCE(DIVIDE(1,x),42)
        EVALUATE ROW("v",Lab.Ratio(0))'''
    args = ["--query", query, "--cell", CELL, "--node"]
    path = json.dumps(step(run("probe", *args, "list"), "DIVIDE(1,x)")["path"])
    assert step(run("probe", *args, path), "DIVIDE(1,x)")["values"] == [{"kind": "blank"}]
    data = run("why_blank", *args, path)
    assert data["status"] == "ok" and data["engine"]["finding"]["cause"] == "zeroDenominator"

    query = '''DEFINE FUNCTION Lab.Inner = () => BLANK()
        FUNCTION Lab.Outer = (x) => x
        EVALUATE ROW("v",COALESCE(Lab.Outer(Lab.Inner()),42))'''
    args = ["--query", query, "--cell", CELL, "--node"]
    path = json.dumps(step(run("probe", *args, "list"), "x")["path"])
    data = run("why_blank", *args, path)
    assert data["status"] == "ok" and data["engine"]["finding"]["cause"] == "explicitBlank"
    assert step(data, "BLANK()")["values"] == [{"kind": "blank"}]

    query = 'DEFINE FUNCTION Lab.Size = (t) => COUNTROWS(t) EVALUATE ROW("v",Lab.Size({7}))'
    data = run("explain", "--query", query, "--cell", CELL)
    assert data["status"] == "degraded" and step(data, "t")["refusal"]["code"] == "probe-function"
    assert step(data, "Lab.Size({7})")["values"] == [{"kind": "integer", "value": "1"}]

    left = '''DEFINE FUNCTION Lab.Prior = (dt : DATETIME VAL) =>
        VAR yr = YEAR(dt)
        VAR cutoff = DATE(yr,2,28)
        VAR shifted = IF(dt < cutoff, DATE(yr-1,MONTH(dt),DAY(dt)), DATE(yr-1,12,31)-(DATE(yr,12,31)-dt))
        RETURN shifted
        FUNCTION Lab.Wrap = (arg : DATETIME EXPR) => Lab.Prior(arg)
        EVALUATE ROW("v",Lab.Wrap(DATE(2025,2,28)))'''
    right = left.replace("<", "<=")
    for query, day in [(left, 29), (right, 28)]:
        data = run("explain", "--query", query, "--cell", CELL)
        assert not data["truncated"]
        assert {n["refusal"]["code"] for n in data["engine"]["nodes"] if "refusal" in n} == {"probe-unreached"}
        assert step(data, "shifted")["values"] == [{"kind": "dateTime", "value": f"2024-02-{day}T00:00:00"}]
    data = run("diverge", left, right, "--cell", CELL)
    assert data["status"] == "ok" and data["engine"]["finding"]["operators"] == ["<", "<="]
    for node, query, truth in zip(data["engine"]["nodes"], [left, right], [False, True], strict=True):
        span = node["span"]
        assert query[span["start"]:span["end"]] == node["expression"]
        assert node["bindings"] == [{"parameter": "dt : DATETIME VAL", "argument": "arg"}]
        assert node["values"] == [{"kind": "boolean", "value": truth}]
    print("Functions: checked VAL, EXPR, conversion, a selected blank and the leap-year boundary")


def desktop(port, binary):
    def run(name, *args):
        process = subprocess.run([binary, name, "--desktop", port, *args], capture_output=True, timeout=100)
        assert not process.stderr
        data = json.loads(process.stdout)
        assert process.returncode == {"ok": 0, "degraded": 1, "refused": 2}[data["status"]]
        engine = data["engine"]
        assert engine["used"]["queries"] <= engine["budget"]["queries"]
        assert engine["used"]["rows"] <= engine["budget"]["rows"]
        if data["status"] == "refused" or (name == "probe" and args[-1] == "list"):
            assert all("resultSets" not in q for q in engine.get("queries", []))
            return data
        for node in engine.get("nodes", []):
            if "refusal" in node:
                assert data["status"] == "degraded"
                continue
            replay = node["replay"]
            query = engine["queries"][replay["query"]]
            assert query["dax"] and node["span"]["end"] > node["span"]["start"]
            result = query["resultSets"][replay["resultSet"]]
            if "column" in replay and "children" not in replay.get("rows", {}):
                index = [c["name"] for c in result["columns"]].index(replay["column"])
                node["values"] = [row[index] for row in result["rows"]]
        return data

    return run


def verify(root, port, binary):
    run = desktop(port, binary)
    verify_functions(run)
    verify_filters(run)

    def check(label, data, expected, uncertain=False):
        engine = data["engine"]
        assert "finding" in engine, (label, [d["code"] for d in data["diagnostics"]])
        finding = engine["finding"]
        assert ("gap" in finding) == uncertain, label
        if uncertain:
            assert data["status"] == "degraded", label
        nodes = engine["nodes"]
        assert [n["expression"] for n in nodes] == expected, label
        print(label, "uncertain" if uncertain else "found")
        return finding, nodes

    for label, a, b, x, y, uncertain in [
        ("literal", "[Total Units]+2", "[Total Units]+3", "2", "3", False),
        ("alias", "1+2", "VAR k=1+3 RETURN k", "2", "3", False),
        ("cancelled sibling", "(1-1)+2", "(3-3)+4", "2", "4", False),
        ("cancelled use", "VAR k=1 RETURN k-k+2", "VAR k=3 RETURN k-k+4", "2", "4", False),
        ("branch", "IF(TRUE(),2,5)", "IF(TRUE(),3,6)", "2", "3", False),
        ("iterator", "SUMX(VALUES(Dispatch[Sku]),[Total Units]+2)",
         "SUMX(VALUES(Dispatch[Sku]),[Total Units]+3)", "2", "3", False),
        ("minimum", "MINX(VALUES(Dispatch[Sku]),[Total Units]+2)",
         "MINX(VALUES(Dispatch[Sku]),[Total Units]+3)", "2", "3", False),
        ("median", "MEDIANX(Dispatch,Dispatch[Units]+2)", "MEDIANX(Dispatch,Dispatch[Units]+3)",
         "2", "3", False),
        ("new shape", "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Units]+1)",
         "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Units]+1)", False),
        ("changed filter form", 'CALCULATE([Total Units],FILTER(Dispatch,Dispatch[Depot]="East"))',
         'CALCULATE([Total Units],Dispatch[Depot]="West")',
         '"East"', '"West"', False),
        # Separate gap controls, not planted successes.
        ("refused child", "PRODUCTX(Dispatch,Dispatch[Units]+2)", "PRODUCTX(Dispatch,Dispatch[Units]+3)",
         "PRODUCTX(Dispatch,Dispatch[Units]+2)", "PRODUCTX(Dispatch,Dispatch[Units]+3)", True),
        ("different column", "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Fee]+1)",
         "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Fee]+1)", True),
    ]:
        data = run("diverge", card(a), card(b), "--cell", CELL)
        f, nodes = check(label, data, [x, y], uncertain)
        assert f["kind"] == "difference"
        if label in ("iterator", "median"):
            assert len(f["iteration"]) == 2
        if label == "new shape":
            assert [node["values"][0]["value"] for node in nodes] == ["22", "31"]
        elif label == "changed filter form":
            for node, value in zip(nodes, ["East", "West"]):
                assert node["values"] and all(v == {"kind": "string", "value": value} for v in node["values"])
        elif not uncertain:
            for n, value in zip(nodes, [x, y]):
                assert n["values"] and all(v == {"kind": "integer", "value": value} for v in n["values"]), label

    formula = 'IF(SELECTEDVALUE(Dispatch[Depot])=="West",{},1)'
    data = run("diverge", formula.format(2), formula.format(3), "--column", "Dispatch[Depot]")
    f, _ = check("only West", data, ["2", "3"])
    assert f["cell"]["row"]["Dispatch[Depot]"]["value"] == "West"
    data = run("diverge", "[Caller]", "--edits", root / "broken", "--column", "Dispatch[Depot]")
    finding, nodes = check("edited dependent", data, ["[Total Units]", "[Total Units] + 1"])
    assert finding["kind"] == "difference"
    assert [n["values"][0]["value"] for n in nodes] == ["2", "3"]
    assert [n["span"]["source"]["kind"] for n in data["engine"]["nodes"]] == ["model", "tmdl"]
    edited = data["engine"]["queries"][1]["dax"]
    assert "MEASURE 'Dispatch'[Caller]" in edited and "MEASURE 'Dispatch'[Sample]" in edited
    assert run("run", "--expression", "[Caller]")["engine"]["queries"][0]["resultSets"][0]["rows"][0][0]["value"] == "2"

    # Additional plants beyond the original thirteen.
    for label, a, b, steps in [
        ("else arm", "IF(FALSE(),91,8*4)", "8*5", ["4", "5"]),
        ("reverse filter", 'CALCULATE([Billed],Dispatch[Sku]="Bag")',
         'CALCULATE([Billed],FILTER(Dispatch,Dispatch[Sku]="Kit"))', ['"Bag"', '"Kit"']),
        ("grouped body", "AVERAGEX(VALUES(Dispatch[Rate]),[Total Units]*4)",
         "AVERAGEX(VALUES(Dispatch[Rate]),[Total Units]*7)", ["4", "7"]),
        ("nested alias", "VAR x=4 RETURN DIVIDE(12,x)", "VAR y=6 RETURN DIVIDE(12,y)", ["4", "6"]),
    ]:
        f, _ = check(label, run("diverge", card(a), card(b), "--cell", CELL), steps)
        assert f["kind"] == "difference"

    for label, a, b in [
        ("clipped rows", "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Units]-1)"),
        ("clipped predicate", 'CALCULATE([Total Units],FILTER(Dispatch,Dispatch[Depot]="East"))',
         'CALCULATE([Total Units],Dispatch[Depot]="North")'),
    ]:
        data = run("diverge", card(a), card(b), "--cell", CELL, "--row-limit", "1")
        assert data["status"] == "degraded" and data["truncated"] and "gap" in data["engine"]["finding"], label
    filtered = 'SUMMARIZECOLUMNS(TREATAS({"East"},Dispatch[Depot]),'
    explicit = card('CALCULATE([Total Units],FILTER(Dispatch,Dispatch[Depot]="East"))')
    implicit = card('CALCULATE([Total Units],Dispatch[Depot]="West")')
    data = run("diverge", explicit.replace("SUMMARIZECOLUMNS(", filtered),
               implicit.replace("SUMMARIZECOLUMNS(", filtered), "--cell", CELL)
    assert data["status"] == "degraded" and "gap" in data["engine"]["finding"]

    data = run("diverge", "1+2", "1+3", "--query", 'EVALUATE ROW("value",[__equiv])', "--max-queries", "4")
    assert data["status"] == "degraded" and data["truncated"]
    assert data["engine"]["finding"]["gap"]["code"] == "explain-budget"
    data = run("diverge", "1+2", "1+3", "--query", 'EVALUATE ROW("value",[__equiv])')
    check("template", data, ["2", "3"])

    for label, body, step, cause in [
        ("filtered", 'CALCULATE([Total Units], Dispatch[Depot]="Absent")', "SUM ( Dispatch[Units] )", "noRows"),
        ("empty table", "COUNTROWS(FILTER(Dispatch,Dispatch[Units]<0))", None, "noRows"),
        ("orphan", "CALCULATE(SUMX(Dispatch,RELATED(Tariff[Price])),Dispatch[Rate]=6)",
         "RELATED(Tariff[Price])", "missingMatch"),
        ("zero", "DIVIDE([Total Units],0)", None, "zeroDenominator"),
        ("blank divisor", "DIVIDE(1,BLANK())", None, "blankDenominator"),
        ("absent else", "IF(FALSE(),1)", None, "branch"),
        ("explicit arm", "IF(TRUE(),BLANK(),7)", "BLANK()", "branch"),
        ("operand", "VAR k=BLANK() RETURN k*3", "BLANK()", "blankOperand"),
        ("literal blank", "BLANK()", None, "explicitBlank"),
        ("several", "SELECTEDVALUE(Dispatch[Depot])", None, "multipleValues"),
        ("none", 'CALCULATE(SELECTEDVALUE(Dispatch[Depot]),Dispatch[Depot]="Absent")',
         "SELECTEDVALUE(Dispatch[Depot])", "noValues"),
    ]:
        data = run("why_blank", "--query", card(body), "--cell", CELL)
        f, nodes = check(label, data, [step or body], cause is None)
        assert f["kind"] == "blank" and f.get("cause") == cause, label
        assert nodes[0]["values"] and all(v == {"kind": "blank"} for v in nodes[0]["values"])
        if label in ("filtered", "zero", "blank divisor", "several", "none"):
            proof = f["evidence"]
            result = data["engine"]["queries"][proof["query"]]["resultSets"][proof["resultSet"]]
            index = [c["name"] for c in result["columns"]].index(proof["column"])
            assert result["rows"][0][index] == {
                "filtered": {"kind": "boolean", "value": True},
                "zero": {"kind": "integer", "value": "0"},
                "blank divisor": {"kind": "blank"},
                "several": {"kind": "integer", "value": "4"},
                "none": {"kind": "integer", "value": "0"},
            }[label]

    for text in ["0", '""', "IF(FALSE(),BLANK(),1)"]:
        assert run("why_blank", "--query", card(text), "--cell", CELL)["engine"]["finding"]["kind"] == "notBlank"
    for a, b, kind in [("1-1", "2-2", "noDifferenceFound"),
                       ("-CONVERT(0,DOUBLE)", "CONVERT(0,DOUBLE)", "noDifferenceFound"),
                       ("BLANK()", '""', "difference"), ("BLANK()", "0", "difference")]:
        assert run("diverge", a, b, "--column", "Dispatch[Depot]")["engine"]["finding"]["kind"] == kind
    identity = ["--role", "Viewer", "--as-user", "West@example.invalid"]
    for data in [run("diverge", "[Total Units]", "4", "--column", "Dispatch[Depot]", *identity),
                 run("why_blank", "--query", card("[Total Units]"), "--cell", CELL, *identity)]:
        assert data["engine"]["identity"] == {"roles": ["Viewer"], "user": "West@example.invalid"}
        assert data["engine"]["nodes"][0]["values"][0]["value"] == "3"
    cut = run("diverge", "1", "2", "--max-queries", "2")
    assert cut["status"] == "refused" and cut["truncated"]
    assert run("why_blank", "--query", card("BLANK()"), "--cell", CELL, "--max-rows", "1")["status"] == "refused"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--port")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/daxwright.exe"))
    args = parser.parse_args()
    if args.port:
        verify(args.root, args.port, args.binary.resolve())
    else:
        stage(args.root)
