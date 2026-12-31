"""Secret-free CLI proof. Run with Python 3 and the path to a built daxwright."""
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from copy import deepcopy
from datetime import date, timedelta
from pathlib import Path

import hosted


def write(root, name, data):
    path = root / name
    path.write_text(json.dumps(data), encoding="utf-8")
    return str(path)


def run(*variants, code=0, env=None):
    args = [sys.argv[1], "test"]
    for i, variant in enumerate(variants):
        if i:
            args.append("--next")
        args.extend([*variant, "--target", "duckdb"])
    proc = subprocess.run(args, capture_output=True, timeout=180, env=env)
    replies = [json.loads(line) for line in proc.stdout.splitlines()]
    assert proc.returncode == code, [(r.get("reason"), r.get("tests")) for r in replies]
    assert len(replies) == len(variants)
    for r in replies:
        assert r["tests"]["source"] == "localDuckDb", r
        if r["status"] == "ok":
            assert all(c["verdict"] == "passed" for c in r["tests"]["cases"]), r
    return replies


def time_intelligence(root):
    # Power BI Import: the same four rows, with and without calendar tags.
    folder = root / "periods"
    (folder / "tables").mkdir(parents=True)
    (folder / "database.tmdl").write_text("database Synthetic\n\tcompatibilityLevel: 1702\n")
    (folder / "model.tmdl").write_text("model Model\n\tculture: en-US\n\nref table Dates\nref table Gaps\n")
    tables = []
    for name in ("Dates", "Gaps"):
        text = f"table {name}\n"
        if name == "Dates":
            text += ("\n\tmeasure Days = COUNTROWS(Dates)\n"
                     "\n\tmeasure Period = TOTALYTD([Days], 'Dates Cal')\n"
                     "\n\tmeasure Nested = [Period]\n"
                     "\n\tcalendar 'Dates Cal'\n")
            for unit, col in [("date", "Stamp"), ("year", "Yr"), ("quarter", "Qtr"), ("month", "Mo")]:
                text += f"\t\tcalendarColumnGroup = {unit}\n\t\t\tprimaryColumn: {col}\n"
        columns = {"Stamp": "dateTime", "Yr": "integer", "Qtr": "integer", "Mo": "integer", "Flag": "integer"}
        for col, ty in columns.items():
            kind = "int64" if ty == "integer" else ty
            text += f"\n\tcolumn {col}\n\t\tdataType: {kind}\n\t\tsourceColumn: {col}\n"
        text += f'\n\tpartition {name} = m\n\t\tmode: import\n\t\tsource = error "Never execute"\n'
        (folder / "tables" / f"{name}.tmdl").write_text(text)
        tables.append(hosted.table(name, columns, [
            (f"2024-{day}T00:00:00", "2024", "20241", "2024" + day[:2], "0" if day == "01-31" else "1")
            for day in ("01-31", "02-01", "02-29", "03-01")]))
    data = write(root, "period-data.json", {"tables": tables})

    def dates(query, *days, table="Gaps"):
        return {"id": query.split("(")[0], "kind": "fixture",
                "input": {"query": f"EVALUATE {query} ORDER BY {table}[Stamp]"},
                "expect": {"table": {"columns": [{"name": f"{table}[Stamp]", "type": "dateTime"}],
                                     "rows": [[hosted.cell("dateTime", f"2024-{d}T00:00:00")] for d in days]}}}

    safe = [
        hosted.case("ordinary", 'EVALUATE ROW("v",CALCULATE([Days],Dates[Mo]=202402))', 2),
        dates("FIRSTDATE(Gaps[Stamp])", "01-31"),
        dates('DATESINPERIOD(Gaps[Stamp],dt"2024-02-29",-1,MONTH)', "02-01", "02-29"),
        *[hosted.case(fn, f'EVALUATE ROW("v",CALCULATE({fn}(COUNTROWS(Gaps),Gaps[Stamp]),Gaps[Mo]=202402))', 2)
          for fn in ("TOTALYTD", "TOTALQTD", "TOTALMTD")],
    ]

    def args(cases, inputs=data, model=folder):
        return [write(root, "period-tests.json", {"cases": cases}), "--model", model, "--fixtures", inputs,
                "--max-queries", str(len(cases))]

    rank = hosted.case("rank", 'EVALUATE ROW("v",VAR d=ALL(Dates[Stamp]) VAR g=ALL(Gaps[Stamp]) RETURN RANKX(g,1))', 1)
    tagged = [
        hosted.case("rankMonth", 'EVALUATE ROW("v",CALCULATE(RANKX(ALL(Dates[Stamp]),'
                    'CALCULATE(SUM(Dates[Yr])),,ASC,DENSE),Dates[Mo]=202402))', 2),
        hosted.case("nested", 'EVALUATE ROW("v",[Nested])', 4),
        hosted.case("filter", 'EVALUATE ROW("v",CALCULATE(CALCULATE([Days],DATESYTD(Dates[Stamp])),Dates[Mo]=202402))', 3),
        hosted.case("period", 'EVALUATE ROW("v",CALCULATE(CALCULATE([Days],'
                    'DATESINPERIOD(Dates[Stamp],dt"2024-02-29",-2,MONTH)),Dates[Mo]=202402))', 3),
        hosted.case("unrelated", 'EVALUATE ROW("v",CALCULATE(TOTALYTD([Days],Dates[Stamp]),'
                    'Dates[Mo]=202402,Dates[Flag]=1))', 2),
        *[hosted.case(f"{kind}{fn}", f'EVALUATE ROW("v",CALCULATE({fn}([Days],{operand}),Dates[Mo]=202402))', count)
          for kind, operand in [("classic", "Dates[Stamp]"), ("named", "'Dates Cal'")]
          for fn, count in [("TOTALYTD", 3), ("TOTALQTD", 3), ("TOTALMTD", 2)]],
    ]
    page = {"id": "page", "kind": "fixture",
            "input": {"query": "EVALUATE TOPNSKIP(2,1,Gaps,Gaps[Stamp],ASC) ORDER BY Gaps[Stamp]"},
            "expect": {"table": {"columns": [{"name": f"Gaps[{k}]", "type": v} for k, v in columns.items()],
                                 "rows": tables[1]["rows"][1:3]}}}
    run(args([*safe, rank, page, *tagged, dates("CALCULATETABLE(DATESYTD(Dates[Stamp]),Dates[Mo]=202402)",
                                                "01-31", "02-01", "02-29", table="Dates")]))
    periods = search(folder, "TOTALMTD([Days],'Dates Cal')", "[Nested]", "--datasets", "10")
    assert periods["verdict"] == "unconfirmed" and "2024-03-01" in periods["finding"]["filters"][0], periods
    assert [v["value"] for v in periods["finding"]["duckdb"]] == ["1", "61"], periods
    # Check the same hand-written caller, period calculation and budget
    # variance against a recipe and independently written TMDL.
    source = folder / "tables" / "Dates.tmdl"
    original = source.read_text()
    caller = original + "\n\tmeasure Result = [Days YTD] + [Days Variance]\n"
    source.write_text(caller)
    families = write(folder, "measure-families.json", {"families": [
        {"name": "period", "bases": ["Days"], "variants": [
            {"suffix": "YTD", "expression": "TOTALYTD(${base},'Dates Cal')"}]},
        {"name": "budget", "bases": ["Days"], "variants": [
            {"suffix": "Variance", "expression": "${base} - 1"}]}]})
    cases = [hosted.case("combined", 'EVALUATE ROW("v",CALCULATE([Result],Dates[Mo]=202402))', 4)]
    expanded, = run(args(cases))
    stage = root / "staged"
    subprocess.run([sys.argv[1], "generate", folder, "--output", stage, "--write"],
                   check=True, capture_output=True, timeout=30)
    staged, = run(args(cases, model=stage / "definition"))
    assert staged["tests"]["cases"] == expanded["tests"]["cases"]
    Path(families).unlink()
    source.write_text(caller + "\n\tmeasure 'Days YTD' = TOTALYTD([Days],'Dates Cal')\n"
                              "\n\tmeasure 'Days Variance' = [Days] - 1\n")
    written, = run(args(cases))
    assert written["tests"]["cases"] == expanded["tests"]["cases"]
    source.write_text(original)
    unsafe = [
        "COUNTROWS(DATESYTD('Dates Cal'))",
        "TOTALYTD([Days],'Dates Cal',Dates[Flag]=1)",
        "COUNTROWS(DATEADD(Dates[Stamp],1,MONTH))",
        'COUNTROWS(DATESINPERIOD(Dates[Stamp],dt"2024-02-15",-1,MONTH))',
        'COUNTROWS(DATESINPERIOD(Gaps[Stamp],dt"2024-02-15",-1,MONTH))',
        "SUMX({1,2},COUNTROWS(TOPNSKIP([Value],1,Gaps,Gaps[Stamp],ASC)))",
        "SUMX({1,2},COUNTROWS(TOPNSKIP(1,[Value],Gaps,Gaps[Stamp],ASC)))",
    ]
    mixed, = run(args([safe[0], *[
        {"id": f"bad{i}", "kind": "fixture", "input": {"query": f'EVALUATE ROW("v",{expr})'},
         "expect": {"error": ".+"}} for i, expr in enumerate(unsafe)]]), code=2)
    assert mixed["tests"]["comparisons"] == 1, mixed
    assert mixed["tests"]["cases"][0]["verdict"] == "passed"
    reasons = ["calendar", "calendar", "contiguous", "stored date", "stored date", "compile", "compile"]
    for case, reason in zip(mixed["tests"]["cases"][1:], reasons, strict=True):
        assert case["verdict"] == "notRun" and reason in case["message"], case
    lake, = run([*args([page, *tagged]), "--semantics", "directlake"], code=2)
    assert lake["tests"]["comparisons"] == 0, lake
    dates_file = folder / "tables" / "Dates.tmdl"
    dates_file.write_text(dates_file.read_text().replace("primaryColumn: Mo", "primaryColumn: Mo\n\t\t\tassociatedColumn: Flag"))
    unsupported, = run(args([safe[0], *tagged]), code=2)
    assert unsupported["tests"]["cases"][0]["verdict"] == "passed"
    assert all(c["verdict"] == "notRun" for c in unsupported["tests"]["cases"][1:]), unsupported
    tables[1]["rows"][0][0] = hosted.cell("dateTime", None)
    blank = write(root, "period-blank.json", {"tables": tables})
    for result in run(args(safe[1:], blank), [*args(safe[1:]), "--semantics", "directlake"], code=2):
        assert result["tests"]["comparisons"] == 0, result
        assert all(c["verdict"] == "notRun" and "time intelligence" in c["message"]
                   for c in result["tests"]["cases"]), result


def date_keys(root):
    folder = root / "date-keys"
    (folder / "tables").mkdir(parents=True)
    (folder / "database.tmdl").write_text("database Synthetic\n\tcompatibilityLevel: 1604\n")
    tables = [hosted.table("T", {"X": "integer"}, [("1",)])]
    (folder / "tables" / "T.tmdl").write_text(
        "table T\n\tcolumn X\n\t\tdataType: int64\n\t\tsourceColumn: X\n"
        '\n\tpartition T = m\n\t\tmode: import\n\t\tsource = error "Never execute"\n')
    cases = []
    # Power BI Import clears the year for either flag, not for the category alone.
    for name, marked, flag in [("Dates", True, "isKey"), ("Bare", False, "isUnique"), ("Plain", True, "")]:
        text = f"table {name}\n" + ("\tdataCategory: Time\n" if marked else "")
        text += "\n\tcolumn Stamp\n\t\tdataType: dateTime\n\t\tsourceColumn: Stamp\n"
        if flag:
            text += f"\t\t{flag}\n"
        text += "\n\tcolumn Yr\n\t\tdataType: int64\n\t\tsourceColumn: Yr\n"
        text += f'\n\tpartition {name} = m\n\t\tmode: import\n\t\tsource = error "Never execute"\n'
        (folder / "tables" / f"{name}.tmdl").write_text(text)
        tables.append(hosted.table(name, {"Stamp": "dateTime", "Yr": "integer"},
                                   [("2023-12-31T00:00:00", "2023"), ("2024-01-01T00:00:00", "2024")]))
        query = (f'EVALUATE ROW("v",CALCULATE(CALCULATE(COUNTROWS({name}),'
                 f'{name}[Stamp]=DATE(2024,1,1)),{name}[Yr]=2023))')
        cases.append({"id": name, "kind": "fixture", "input": {"query": query},
                      "expect": {"value": hosted.cell("integer", "1" if flag else None)}})
    (folder / "model.tmdl").write_text("model Model\n\tculture: en-US\n" +
                                       "".join(f"\nref table {t['name']}" for t in tables))
    # The physical count compares equal in Power BI, unlike a query-scoped DATATABLE.
    cases.append({"id": "offset", "kind": "fixture",
                  "input": {"query": 'EVALUATE ROW("v",DATE(2024,1,1)+COUNTROWS(T)/1000000 == DATE(2024,1,1)+26/25920000)'},
                  "expect": {"value": hosted.cell("boolean", True)}})
    cases.extend([
        hosted.case("variable", 'EVALUATE ROW("v",VAR d=ALL(Dates[Stamp]) VAR e=d RETURN RANKX(e,1))', 1),
        hosted.case("table", 'DEFINE TABLE d=ALL(Bare[Stamp]) EVALUATE ROW("v",RANKX(d,1))', 1),
    ])
    result, = run([write(root, "key-tests.json", {"cases": cases}), "--model", folder,
                   "--fixtures", write(root, "key-data.json", {"tables": tables})], code=2)
    *keys, offset, variable, table = result["tests"]["cases"]
    assert all(c["verdict"] == "passed" for c in keys), result
    assert offset["verdict"] == "notRun" and "clock ticks" in offset["message"], offset
    assert all(c["verdict"] == "passed" for c in (variable, table)), result


def fixture(root):
    for name in ("base", "lake", "edit", "typed"):
        folder = root / name
        hosted.stage(folder, name == "lake", False)
        if name != "typed":
            (folder / "functions.tmdl").write_text("function 'Lab.Twice' = (n : NUMERIC VAL) => n * 2\n")
        else:
            lines = folder / "tables" / "Lines.tmdl"
            lines.write_text(lines.read_text() + '\n\tmeasure Fail = ERROR("invalid dispatch")\n'
                             '\n\tmeasure Half = DIVIDE(CURRENCY(900719925474)+CURRENCY(0.1234),2.0)\n')
        if name == "edit":
            lines = folder / "tables" / "Lines.tmdl"
            lines.write_text(lines.read_text().replace("DISTINCTCOUNT(Lines[OrderID])", "COUNTROWS(Lines)"))
    data = write(root, "data.json", {"tables": hosted.DATA})
    changed = deepcopy(hosted.DATA)
    changed[1]["rows"][0][1]["value"] = "99"
    orphan = write(root, "orphan.json", {"tables": changed, "allowOrphans": ["ProductLines"]})

    def cases(keys, derived, orders):
        return write(root, f"{keys}-{derived}-{orders}.json", {"cases": [
            hosted.case("keys", 'EVALUATE ROW("k",COUNTROWS(VALUES(Products[ProductID])))', keys),
            hosted.case("derived", """EVALUATE ROW("d",SUM('Totals'[Derived]))""", derived),
            hosted.case("nested", 'DEFINE FUNCTION F = (x : NUMERIC) => Lab.Twice(x)+1\n'
                        'EVALUATE ROW("v",F([Orders]))', orders * 2 + 1),
            hosted.case("empty", 'EVALUATE ROW("e",COALESCE(COUNTROWS(EmptyFeed),0))', 0),
        ]})

    def args(suite, model="base", inputs=data):
        return [suite, "--model", root / model, "--fixtures", inputs]

    controls, full, short = hosted.partial_control()
    control = write(root, "control.json", {"cases": controls})
    explicit, partial = run(args(control, inputs=write(root, "full.json", full)),
                            args(control, inputs=write(root, "short.json", short)))
    hosted.check_partial(partial)
    assert "fixtureDefaults" not in explicit["tests"]
    assert explicit["engine"]["queries"] == partial["engine"]["queries"]

    typed = write(root, "typed.json", {"cases": [
            hosted.case("quotient", 'EVALUATE ROW("v",QUOTIENT(9007199254740993,1))', 9007199254740992),
            hosted.case("convert", 'EVALUATE ROW("v",CONVERT("9007199254740993",INTEGER))', 9007199254740993),
            {"id": "alias", "kind": "fixture",
             "input": {"query": 'DEFINE TABLE T = DATATABLE("X",INTEGER,{{1}}) EVALUATE SELECTCOLUMNS(T,"Y",T[X])'},
             "expect": {"table": {"columns": [{"name": "[Y]", "type": "integer"}],
                                   "rows": [[hosted.cell("integer", "1")]]}}},
            {"id": "overflow", "kind": "fixture",
             "input": {"query": 'EVALUATE ROW("v",CURRENCY(922337203685477)+CURRENCY(1))'},
             "expect": {"value": hosted.cell("currency", "-9223372036854771616")}},
            {"id": "ticks", "kind": "fixture",
             "input": {"query": 'EVALUATE ROW("v",DATE(2024,1,1)+0.000001 == DATE(2024,1,1)+26/25920000)'},
             "expect": {"value": hosted.cell("boolean", True)}},
            {"id": "blank", "kind": "fixture", "input": {"query": 'EVALUATE ROW("b",BLANK(),"s","")'},
             "expect": {"table": {"columns": [{"name": "[b]", "type": "integer"}, {"name": "[s]", "type": "string"}],
                                   "rows": [[{"kind": "blank"}, hosted.cell("string", "")]]}}},
            {"id": "error", "kind": "fixture", "input": {"query": 'EVALUATE ROW("v",ERROR("invalid dispatch"))'},
             "expect": {"error": "invalid dispatch"}},
            {"id": "measureError", "kind": "fixture", "input": {"query": 'EVALUATE ROW("v",[Fail])'},
             "expect": {"error": "invalid dispatch"}},
            {"id": "queryError", "kind": "fixture",
             "input": {"query": 'DEFINE FUNCTION Throw = (x : NUMERIC) => ERROR("invalid ""dispatch""") '
                                'MEASURE Lines[Bad] = Throw(1) EVALUATE ROW("v",[Bad])'},
             "expect": {"error": 'invalid "dispatch"'}},
            {"id": "types", "kind": "fixture",
             "input": {"query": 'EVALUATE ROW("c",MAX(Samples[Money]),"i",MAX(Samples[Whole]),'
                                '"s","","b",MAX(Samples[NoText]),"d",MAX(Samples[Stamp]))'},
             "expect": {"table": {"columns": [
                 {"name": f"[{name}]", "type": kind} for name, kind in
                 zip("cisbd", ["currency", "integer", "string", "string", "dateTime"], strict=True)],
                 "rows": [[hosted.cell("currency", "9223372036854775806"),
                           hosted.cell("integer", "9223372036854775806"), hosted.cell("string", ""),
                           hosted.cell("string", None), hosted.cell("dateTime", "2024-02-29T12:34:56.500")]]}}},
    ]})

    base = args(cases(2, 10, 2))
    lake = cases(3, 10, 2)
    replies = run(base, args(cases(3, 206, 2), inputs=orphan), base,
                  args(lake, "lake"), [*args(lake), "--semantics", "directlake"],
                  [*args(base[0], "lake"), "--semantics", "import"],
                  [*args(cases(2, 10, 3)), "--edits", root / "edit"], args(typed, "typed"))
    assert [r["tests"]["semantics"] for r in replies] == [
        "import", "import", "import", "directlake", "directlake", "import", "import", "import"]
    assert [r["tests"]["comparisons"] for r in replies] == [4] * 7 + [10]
    print("Clean, orphan, repaired, Direct Lake, both overrides, edited measure, exact types")

    parameters = write(root, "parameters.json", {"cases": [
        {**hosted.case("bound", 'EVALUATE ROW("v",@n)', 1),
         "parameters": {"n": hosted.cell("integer", "1")}},
        hosted.case("plain", 'EVALUATE ROW("v", [Orders])', 2),
    ]})
    mixed, = run(args(parameters), code=2)
    bound, plain = mixed["tests"]["cases"]
    assert bound["verdict"] == "notRun" and "parameters" in bound["message"], bound
    assert plain["verdict"] == "passed" and mixed["tests"]["comparisons"] == 1, mixed

    indirect = write(root, "indirect.json", {"cases": [
        # An unused measure containing the same literal cannot authorize a computed message.
        {"id": "computed", "kind": "fixture",
         "input": {"query": 'DEFINE MEASURE Lines[Unused]=ERROR("invalid dispatch") '
                            'EVALUATE ROW("v",ERROR("invalid " & "dispatch"))'},
         "expect": {"error": "invalid dispatch"}},
        {"id": "generated", "kind": "fixture", "input": {"query": 'EVALUATE ROW("v",DIVIDE(SQRT(-1),2))'},
         "expect": {"error": ".+"}},
        {"id": "variant", "kind": "fixture",
         "input": {"query": 'EVALUATE SELECTCOLUMNS({1,2},"x",IF([Value]=1,CURRENCY(900719925474099)+CURRENCY(0.1234),"a"))'},
         "expect": {"error": ".+"}},
    ]})
    refused, = run(args(indirect, "typed"), code=2)
    computed, generated, variant = refused["tests"]["cases"]
    assert computed["verdict"] == generated["verdict"] == variant["verdict"] == "notRun", refused
    assert "schema" in variant["message"], refused

    inputs = deepcopy(hosted.DATA)
    inputs[3]["rows"] = inputs[3]["rows"][:2]
    for row, text in zip(inputs[3]["rows"], ["2", "bad"], strict=True):
        row[5] = hosted.cell("string", text)
    overflow = write(root, "overflow.json", {"cases": [
        {"id": str(i), "kind": "fixture", "input": {"query": q}, "expect": {"error": ".+"}}
        for i, q in enumerate([
            'EVALUATE ROW("v",DIVIDE(CURRENCY(1),0,950000000000000.5))',
            'EVALUATE ROW("v",DIVIDE(CURRENCY(1),0,-950000000000000.5)<0)',
        ])]})
    result, = run(args(overflow, "typed"), code=2)
    assert all(c["verdict"] == "notRun" and "execute" in c["message"] for c in result["tests"]["cases"]), result

    def pair(name, query, ticks):
        return {"id": name, "kind": "fixture", "input": {"query": query + " ORDER BY [v]"},
                "expect": {"table": {"columns": [{"name": "[v]", "type": "currency"}],
                                     "rows": [[hosted.cell("currency", t)] for t in ("0", ticks)]}}}

    split = 'DEFINE MEASURE Lines[SplitAmount]=CURRENCY(900719925474)+CURRENCY(0.0997) EVALUATE SELECTCOLUMNS({1,2},"v",'
    division = write(root, "division.json", {"cases": [
        pair("slash", split + 'IF([Value]=1,[SplitAmount],0)/2.0)', "4503599627370498"),
        pair("divide", split + 'DIVIDE(IF([Value]=1,[SplitAmount],0),2.0))', "4503599627370498"),
        pair("if", 'EVALUATE SELECTCOLUMNS(Samples,"v",IF(Samples[Flag],DIVIDE(CURRENCY(1),VALUE(Samples[Phrase])),0))', "5000"),
        pair("switch", 'EVALUATE SELECTCOLUMNS(Samples,"v",SWITCH(Samples[Flag],TRUE(),CURRENCY(1)/VALUE(Samples[Phrase]),0))', "5000"),
        *[{"id": name, "kind": "fixture", "input": {"query": f'EVALUATE ROW("v",{expr})'},
           "expect": {"value": hosted.cell(kind, expected)}} for name, expr, kind, expected in [
            ("large", "(CURRENCY(900719925474099)+CURRENCY(0.1234))/2", "currency", "4503599627370495488"),
            ("measure", "[Half]", "currency", "4503599627370618"),
            ("equal", "[Half] == (CURRENCY(900719925474)+CURRENCY(0.1236))/2", "boolean", True),
            ("unused", "DIVIDE(CURRENCY(1),2,950000000000000.5)", "currency", "5000"),
            ("blank", "DIVIDE(CURRENCY(BLANK()),0,950000000000000.5)", "currency", None),
            ("rounded", "DIVIDE(CURRENCY(1),0,1.23456)", "currency", "12346"),
            ("time", 'DATE(2024,1,1)+TIME(1,2,3) == dt"2024-01-01T01:02:03"', "boolean", True),
        ]],
    ]})
    run(args(division, "typed", write(root, "division-data.json", {"tables": inputs})))

    unsafe = write(root, "unsupported.json", {"cases": [
        {"id": str(i), "kind": "fixture", "input": {"query": f'EVALUATE ROW("v",{expr})'},
         "expect": {"error": ".+"}} for i, expr in enumerate([
             "MIN(/* physical */ 'Samples'[Stamp])+0.000001 == MIN(Samples[Stamp])+26/25920000",
             "FIRSTDATE(Samples[Stamp])"])]})
    for refused in run(args(unsafe), args(unsafe, "lake"), code=2):
        assert refused["status"] == "refused" and refused["tests"]["comparisons"] == 0
        for case, reason in zip(refused["tests"]["cases"], ["physical MIN", "time intelligence"], strict=True):
            assert case["verdict"] == "notRun" and reason in case["message"], case
            print("REFUSED:", case["message"])
    mistyped = write(root, "mistyped.json", {"cases": [
        {**hosted.case("wrongType", 'EVALUATE ROW("v", [Orders])', 2),
         "expect": {"value": hosted.cell("double", "2")}, "compare": {"double": "1"}}]})
    failed, cast = run(args(cases(3, 10, 2)), args(mistyped), code=1)
    assert failed["tests"]["cases"][0]["verdict"] == "failed"
    assert cast["tests"]["cases"][0]["verdict"] == "passed"
    assert cast["tests"]["cases"][0]["types"] == ["double"]
    lossy = write(root, "lossy.json", {"cases": [
        hosted.case("fraction", 'EVALUATE ROW("v",3/2)', 2),
        hosted.case("unsafe", 'EVALUATE ROW("v",9007199254740993/1)', 9007199254740992),
    ]})
    refused, = run(args(lossy), code=2)
    assert refused["tests"]["comparisons"] == 0
    assert all("precision" in c["message"] for c in refused["tests"]["cases"])


def library(root):
    model, package = root / "library-model", root / "package"
    for path in [model / "tests", package / "tests", package / "lib"]:
        path.mkdir(parents=True)
    (model / "database.tmdl").write_text("database Synthetic\n\tcompatibilityLevel: 1702\n")
    (model / "model.tmdl").write_text("model Model\n\tculture: en-US\n")
    (model / "table.tmdl").write_text("table Lab\n\tmeasure Input = 3\n\tmeasure Answer = [Input Doubled]\n"
                                     "\tcolumn X\n\t\tdataType: int64\n\t\tsourceColumn: X\n"
                                     '\tpartition Lab = m\n\t\tmode: import\n\t\tsource = error "Never execute"\n')
    write(package, "manifest.daxlib", {"id": "Lab", "version": "1.0.0"})
    write(package, "daxwright.templates.json", {"templates": [
        {"name": "scale", "variants": [{"suffix": "Doubled", "expression": "Lab.Double(${base})"}]}]})
    write(model, "measure-families.json", {"families": [{"template": "scale", "bases": ["Input"]}]})
    body = package / "lib/functions.tmdl"
    body.write_text("function 'Lab.Double' = (x : NUMERIC VAL) => x * 2\n")
    for path, expr, expected in [(model, "[Answer]", 6), (package, "Lab.Double(4)", 8)]:
        write(path / "tests", "fixtures.json", {"tables": [hosted.table("Lab", {"X": "integer"}, [("1",)])]})
        write(path / "tests", "suite.json", {"cases": [
            hosted.case(f"double-{i}", f'EVALUATE ROW("v",{expr})', expected) for i in range(17)
        ]})

    def apply(action, code, verdict):
        proc = subprocess.run([sys.argv[1], "library", action, model, package, "--write",
                               "--max-queries", "17", "--semantics", "directlake"],
                              capture_output=True, timeout=180)
        result = json.loads(proc.stdout)
        assert proc.returncode == code and result["written"] == (code == 0), result
        for key in ("model", "library:Lab"):
            report = result["tests"][key]["report"]
            assert report["semantics"] == "directlake" and len(report["cases"]) == 17, report
            assert report["cases"][0]["verdict"] == verdict, result

    apply("install", 0, "passed")
    before = (model / "functions.tmdl").read_bytes()
    body.write_text("function 'Lab.Double' = (x : NUMERIC VAL) => x * 3\n")
    apply("update", 2, "failed")
    assert (model / "functions.tmdl").read_bytes() == before


def mutations(root, target="duckdb"):
    model = root / "discounts"
    (model / "tables").mkdir(parents=True)
    (model / "database.tmdl").write_text("database Synthetic\n\tcompatibilityLevel: 1604\n")
    (model / "model.tmdl").write_text("model Model\n\tculture: en-US\n\nref table Sales\n")
    source = model / "tables" / "Sales.tmdl"
    source.write_text("""table Sales
	measure Eligible = CALCULATE(SUM(Sales[Units]), KEEPFILTERS(Sales[Units] <= 2))
	measure Billed = [Eligible]
	measure Twice = CALCULATE(SUM(Sales[Units]), Sales[Units] = 2, Sales[Units] = 2)
	measure Guarded = IF(MAX(Sales[Units]) <= 3, 1, ERROR("outside range"))
	measure Selected = CALCULATE(SUM(Sales[Units]), ALLSELECTED(Sales))
	measure Visual = CALCULATE(SUM(Sales[Units]), ALLSELECTED())
	measure Strict = IF(MAX(Sales[Units]) < 3 || MIN(Sales[Units]) > 1, 0, 1)
	measure EmptyResult = IF(MAX(Sales[Units]) > 9, 1)
	measure Gate = IF(MAX(Sales[Units]) <= 3, 1, 0)
	measure CallerGuard = IF([Gate] = 1, 1, ERROR("wrong group"))

	column Units
		dataType: int64
		sourceColumn: Units

	partition Sales = m
		mode: import
		source = error "Never execute"
""", encoding="utf-8")
    original = source.read_bytes()
    data = write(root, "units.json", {"tables": [hosted.table(
        "Sales", {"Units": "integer"}, [("1",), ("2",), ("3",)])]})
    cases = [hosted.case("caller", 'EVALUATE ROW("v",CALCULATE([Billed],Sales[Units]=1))', 1),
             hosted.case("unrelated", 'EVALUATE ROW("v",42)', 0),
             hosted.case("redundant", 'EVALUATE ROW("v",[Twice])', 2),
             hosted.case("guard", 'EVALUATE ROW("v",[Guarded])', 1),
             hosted.case("total", 'EVALUATE ROW("v",[Selected])', 6)]

    def mutate(name, code, *options, env=None):
        suite = write(root, "mutations.json", {"cases": cases})
        proc = subprocess.run([sys.argv[1], "mutate", model, "--measure", name, "--suite", suite,
                               "--fixtures", data, "--target", target, *options],
                              capture_output=True, timeout=180, env=env)
        reply = json.loads(proc.stdout)
        assert proc.returncode == code and reply["target"] == target, (reply, proc.stderr)
        assert source.read_bytes() == original
        return reply

    reply = mutate("[Eligible]", 1)
    assert [c["id"] for c in reply["tests"]["cases"]] == ["caller"], reply
    removed, intersection, boundary = reply["mutations"]
    assert removed["verdict"] == boundary["verdict"] == "survivedDifferent", reply
    assert boundary["context"] == "total" and boundary["row"] == {}
    assert (boundary["before"], boundary["after"]) == (hosted.cell("integer", "3"), hosted.cell("integer", "1"))
    assert original[boundary["span"]["start"]:boundary["span"]["end"]] == b"<="
    assert "Sales[Units] < 2" in boundary["dax"] and "2" in boundary["suggestion"]
    assert intersection["verdict"] == "caught" and intersection["case"] == "caller"
    assert intersection["cause"] == "expectedValue"
    assert "[Billed] =" in reply["engine"]["queries"][intersection["query"]]["dax"]
    print(f"{target}: boundary 3 -> 1, dropped KEEPFILTERS caught through caller")
    cases.append(hosted.case("boundary", 'EVALUATE ROW("v", CALCULATE([Billed], Sales[Units]=2))', 2))
    caught = mutate("Eligible", 1)["mutations"][-1]
    assert caught["verdict"] == "caught" and caught["case"] == "boundary", caught
    same = mutate("Twice", 0)["mutations"]
    assert len(same) == 2 and all(m["verdict"] == "survivedNoDifferenceFound"
                                  and m["contexts"] > 1 for m in same), same
    error, = mutate("Guarded", 0)["mutations"]
    assert error["verdict"] == "caught" and error["cause"] == "daxError", error
    print(f"{target}: explicit ERROR caught")
    if target != "duckdb":
        cases.append(hosted.case("visual", 'EVALUATE ROW("v",[Visual])', 6))
        visual = mutate("Visual", 1)["mutations"][-1]
        assert visual["replacement"] == "ALL" and "ALL()" in visual["dax"], visual
        return
    selected = mutate("Selected", 1)["mutations"][-1]
    assert selected["replacement"] == "ALL" and selected["verdict"] == "survivedDifferent", selected
    cases.append(hosted.case("strict", 'EVALUATE ROW("v",[Strict])', 1))
    strict = mutate("Strict", 0)["mutations"]
    assert [m["replacement"] for m in strict] == ["<=", ">="] and all(m["verdict"] == "caught" for m in strict)
    cases.append(hosted.case("outer", 'EVALUATE ROW("v",[CallerGuard])', 1))
    assert mutate("Gate", 0)["mutations"][0]["cause"] == "daxError"
    cases[-1] = hosted.case("inline", 'EVALUATE ROW("v",IF([Gate]=1,1,ERROR("wrong total")))', 1)
    assert mutate("Gate", 0)["mutations"][0]["cause"] == "daxError"
    cases.append({**hosted.case("empty", 'EVALUATE ROW("v",[EmptyResult])', 0),
                  "expect": {"value": {"kind": "blank"}}})
    empty, = mutate("EmptyResult", 1)["mutations"]
    assert empty["verdict"] == "notRun" and "nonblank" in empty["reason"], empty
    cases.append({**hosted.case("param", 'EVALUATE ROW("v",[Twice]+@n)', 3),
                  "parameters": {"n": hosted.cell("integer", "1")}})
    partial = mutate("Twice", 1)
    passed, skipped = partial["tests"]["cases"]
    assert passed["verdict"] == "passed" and skipped["verdict"] == "notRun" and "parameters" in skipped["message"]
    assert partial["mutations"][0]["verdict"] == "survivedNoDifferenceFound" and "param" in partial["reason"]
    cases.pop()
    cases.append({**hosted.case("negative", 'EVALUATE ROW("v",[Selected])', 0),
                  "expect": {"error": "failure"}})
    partial = mutate("Selected", 1)
    assert partial["mutations"][-1]["verdict"] == "survivedDifferent" and "negative" in partial["reason"]
    cases.pop()
    row_limit = mutate("Twice", 1, "--max-rows", "5")
    assert row_limit["truncated"] and row_limit["mutations"][0]["verdict"] == "notRun", row_limit
    limited = mutate("Eligible", 1, "--max-queries", "2", "--max-mutations", "1")
    assert limited["truncated"] and limited["omitted"] == 2
    assert limited["mutations"][0]["verdict"] == "notRun"
    # One successful baseline, then fail the changed query at the worker boundary.
    hook = root / "fault.mjs"
    hook.write_text("""
import { createInterface } from 'node:readline';
let attempt = 0;
for await (const line of createInterface({input: process.stdin})) {
    const input = JSON.parse(line);
    const [dax] = input.queries;
    if (attempt++ && (!input.resume || input.fixtures || input.model)) process.exit(5);
    if (!dax.includes('MEASURE')) {
        console.log(JSON.stringify({answers: [{data: {types: ['integer'],
            set: {columns: [{name: '[v]'}], rows: [[{kind: 'integer', value: '1'}]]}}}]}));
        continue;
    }
    if (process.env.FAULT === 'first' && attempt === 4) {
        console.log(JSON.stringify({answers: [{data: {types: ['string'],
            set: {columns: [{name: '[v]'}], rows: [[{kind: 'string', value: 'one'}]]}}}]}));
        continue;
    }
    if (process.env.FAULT === 'timeout') await new Promise(resolve => setTimeout(resolve, 30000));
    if (process.env.FAULT === 'exit') process.exit(4);
    const fault = process.env.FAULT === 'first' ? 'refused' : process.env.FAULT;
    console.log(JSON.stringify({answers: [{[fault]: 'could not execute'}]}));
}
""")
    for fault in ("refused", "rejected", "exit", "timeout"):
        env = dict(os.environ, NODE_OPTIONS=f"--import={hook.as_uri()}", FAULT=fault)
        reply = mutate("Guarded", 1, "--timeout-ms", "3000", env=env)
        assert reply["tests"]["cases"][0]["verdict"] == "passed"
        change, = reply["mutations"]
        assert change["verdict"] == "notRun" and change["reason"], reply
        if fault == "timeout":
            assert reply["truncated"] and "time budget" in change["reason"], reply
    cases.append(hosted.case("later", 'EVALUATE ROW("v",[Guarded]+0)', 1))
    env = dict(os.environ, NODE_OPTIONS=f"--import={hook.as_uri()}", FAULT="first")
    later, = mutate("Guarded", 0, env=env)["mutations"]
    assert later["case"] == "later" and later["cause"] == "expectedValue", later
    cases[0]["expect"]["value"]["value"] = "9"
    failed = mutate("Eligible", 2)
    assert "Unchanged case caller failed" in failed["reason"] and failed["engine"]["used"]["queries"] == 1
    assert all(m["verdict"] == "notRun" for m in failed["mutations"])


def search_model(root):
    model = root / "orders"
    (model / "tables").mkdir(parents=True)
    (model / "database.tmdl").write_text("database Synthetic\n\tcompatibilityLevel: 1604\n")
    (model / "model.tmdl").write_text(
        "model Model\n\tculture: en-US\n\tdefaultPowerBIDataSourceVersion: powerBI_V3\n\n"
        "ref table Stores\nref table Sales\n")
    (model / "relationships.tmdl").write_text(
        "relationship StoreSales\n\tfromColumn: Sales.StoreKey\n\ttoColumn: Stores.StoreKey\n")
    for name, fields in [("Stores", ["StoreKey"]), ("Sales", ["Ticket", "StoreKey", "Qty", "Cost"])]:
        body = f"table {name}\n"
        if name == "Sales":
            body += """
	measure Volume = SUM(Sales[Qty])
	measure Net = [Volume] + 0
	measure Merged = SUMX(VALUES(Sales[Qty]), Sales[Qty])
	measure MeanQty = AVERAGE(Sales[Qty])
	measure UnitPrice = DIVIDE(SUM(Sales[Cost]), [Volume])
	measure RawPrice = SUM(Sales[Cost]) / [Volume]
	measure Places = COUNTROWS(VALUES(Stores[StoreKey]))
	measure Stored = COUNTROWS(DISTINCT(Stores[StoreKey]))
	measure DenseRank = IF(HASONEVALUE(Sales[StoreKey]), RANKX(ALL(Sales[StoreKey]), [Volume],, DESC, DENSE))
	measure SkipRank = IF(HASONEVALUE(Sales[StoreKey]), RANKX(ALL(Sales[StoreKey]), [Volume],, DESC, SKIP))
"""
        for field in fields:
            body += f"\n\tcolumn {field}\n\t\tdataType: int64\n\t\tsourceColumn: {field}\n"
            if field == fields[0]:
                body += "\t\tisKey\n"
            elif field == "StoreKey":
                body += "\t\tisNullable: false\n"
        body += f'\n\tpartition {name} = m\n\t\tmode: import\n\t\tsource = error "Never execute"\n'
        (model / "tables" / f"{name}.tmdl").write_text(body)
    return model


def search(model, *args, code=1):
    p = subprocess.run([sys.argv[1], "counterexample", model, *args, "--seed", "88"],
                       capture_output=True, timeout=180)
    reply = json.loads(p.stdout)
    assert p.returncode == code, (reply, p.stderr)
    return reply


def period_model(root):
    model = root / "dated"
    (model / "tables").mkdir(parents=True)
    (model / "database.tmdl").write_text("database Synthetic\n\tcompatibilityLevel: 1604\n")
    (model / "model.tmdl").write_text(
        "model Model\n\tculture: en-US\n\tdefaultPowerBIDataSourceVersion: powerBI_V3\n\n"
        "ref table Dates\nref table Sales\n")
    (model / "relationships.tmdl").write_text(
        "relationship SalesDates\n\tfromColumn: Sales.Stamp\n\ttoColumn: Dates.Stamp\n")
    for name in ("Dates", "Sales"):
        body = f"table {name}\n"
        if name == "Dates":
            body += "\tdataCategory: Time\n"
        body += "\n\tcolumn Stamp\n\t\tdataType: dateTime\n\t\tsourceColumn: Stamp\n"
        if name == "Dates":
            body += "\t\tisKey\n"
            for field in ("Yr", "Mo"):
                body += f"\n\tcolumn {field}\n\t\tdataType: int64\n\t\tsourceColumn: {field}\n"
        else:
            body += """
	column Qty
		dataType: int64
		sourceColumn: Qty

	measure Volume = SUM(Sales[Qty])
	measure Base = 1
	measure Wrapper = [Base]
	measure Prior = CALCULATE([Volume], SAMEPERIODLASTYEAR(Dates[Stamp]))
	measure Fixed = VAR d = MAX(Dates[Stamp]) - 365 RETURN CALCULATE([Volume], Dates[Stamp] = d)
	measure Growth = IF(NOT ISBLANK([Prior]), DIVIDE([Volume] - [Prior], [Prior]))
	measure FixedGrowth = IF(NOT ISBLANK([Fixed]), DIVIDE([Volume] - [Fixed], [Fixed]))
	measure Running = TOTALYTD([Volume], Dates[Stamp])
	measure Exclusive = VAR d = MAX(Dates[Stamp]) RETURN CALCULATE([Volume], FILTER(ALL(Dates[Stamp]), Dates[Stamp] < d && YEAR(Dates[Stamp]) = YEAR(d)))
"""
        body += f'\n\tpartition {name} = m\n\t\tmode: import\n\t\tsource = error "Never execute"\n'
        (model / "tables" / f"{name}.tmdl").write_text(body)
    return model


def period_search(root, confirm=False):
    model = period_model(root)
    for left, right in [("[Prior]", "[Fixed]"), ("[Running]", "[Exclusive]")]:
        out = root / left
        saved = search(model, left, right, "--datasets", "1", "--expect", "left", "--write", out,
                       *(["--confirm", "local"] if confirm else []))
        assert saved["written"] and saved["verdict"] == ("confirmed" if confirm else "unconfirmed"), saved
        hit = saved["finding"]
        assert "2024-03-01" in hit["filters"][0] and hit["duckdb"][0] != hit["duckdb"][1], hit
        assert not hit["shrinkIncomplete"] and hit["initialRows"] == 4
        assert sum(len(t["rows"]) for t in hit["fixtures"]["tables"]) == 1
        assert hit["fixtures"]["calendars"]["Dates"]["columns"].count("day") == 1
        failed, = run([out / "suite.json", "--model", model, "--fixtures", out / "fixtures.json"], code=1)
        assert failed["tests"]["cases"][0]["verdict"] == "failed", failed
    for left, right in [("[Prior]", "CALCULATE([Volume], DATEADD(Dates[Stamp], -1, YEAR))"),
                        ("[Growth]", "DIVIDE([Volume] - [Prior], [Prior])"),
                        ("[Running]", "CALCULATE([Volume], DATESYTD(Dates[Stamp]))"),
                        ("[Fixed]", "VAR d = MAX(Dates[Stamp]) - 365 RETURN CALCULATE([Volume], FILTER(ALL(Dates[Stamp]), Dates[Stamp] = d))")]:
        same = search(model, left, right, "--datasets", "4", "--column", "Dates[Stamp]", code=0)
        assert same["verdict"] == "nothingFound" and same["compared"] == 24, same
    unsupported = search(model, "[Running]", 'TOTALYTD([Volume], Dates[Stamp], "6/30")', "--datasets", "1")
    assert unsupported["verdict"] == "inconclusive" and unsupported["refused"], unsupported
    holes = 'CALCULATE([Prior], Dates[Stamp] <> dt"2024-03-02")'
    unsafe = search(model, holes, holes, "--datasets", "1")
    assert unsafe["verdict"] == "inconclusive" and unsafe["refused"] == unsafe["contexts"], unsafe
    for size in (31, 167):
        only = f"IF(COUNTROWS(Dates) = {size}, [Running], BLANK())"
        result = search(model, only, "BLANK()", "--datasets", "1")
        assert result["verdict"] == "unconfirmed" and "<=" in result["finding"]["filters"][0], result
    growth = search(model, "[Growth]", "[FixedGrowth]", "--datasets", "1")
    assert growth["verdict"] == "unconfirmed" and not growth["refused"], growth
    nullable = search(model, "COALESCE(COUNTBLANK(Sales[Stamp]), 0)", "0", "--datasets", "7")
    assert nullable["verdict"] == "unconfirmed", nullable

    # Power BI Import on both versions: the relationship clears the March
    # filter for YTD even without isKey. Each day's quantity is its ordinal.
    data = {"calendars": {"Dates": {"firstYear": 2023, "lastYear": 2024,
                                    "columns": ["day", "year", "yearMonth"]}},
            "tables": [hosted.table("Dates", {"Stamp": "dateTime", "Yr": "integer", "Mo": "integer"}, []),
                       hosted.table("Sales", {"Stamp": "dateTime", "Qty": "integer"},
                                    [(f"{date(2023, 1, 1) + timedelta(days=i)}T00:00:00", str(i + 1))
                                     for i in range(731)])]}
    cases = [hosted.case(name, f'EVALUATE CALCULATETABLE(ROW("v",[{name}]), Dates[Mo]=202403)', expected)
             for name, expected in [("Running", 37401), ("Volume", 13671)]]
    cases.extend([
        hosted.case("leap-day", """EVALUATE CALCULATETABLE(ROW("v",[Prior]),
            'Dates'[Stamp] = dt"2024-02-29")""", 59),
        hosted.case("march-to-february", """EVALUATE CALCULATETABLE(
            ROW("v", CALCULATE([Volume], DATEADD(Dates[Stamp], -1, MONTH))),
            'Dates'[Stamp] >= dt"2024-03-01" && 'Dates'[Stamp] <= dt"2024-03-31")""", 11919),
    ])
    args = [write(root, "months.json", {"cases": cases}), "--model", model,
            "--fixtures", write(root, "days.json", data)]
    run(args)
    indirect = [hosted.case(label, f"""DEFINE {definition}
        EVALUATE CALCULATETABLE(ROW("v", {call}), Dates[Stamp] <> dt"2024-03-02")""", 0)
        for label, definition, call in [
            ("alias", "MEASURE Sales[Alias] = [Prior]", "[Alias]"),
            ("function", "FUNCTION Shift = (x : NUMERIC) => [Prior] + x", "Shift(1)"),
            ("override", "MEASURE Sales[Base] = CALCULATE([Volume], SAMEPERIODLASTYEAR(Dates[Stamp]))", "[Wrapper]"),
        ]]
    refused, = run([write(root, "indirect.json", {"cases": indirect}), *args[1:]], code=2)
    assert all("contiguous" in c["message"] for c in refused["tests"]["cases"]), refused
    functions = model / "functions.tmdl"
    functions.write_text("function 'Lab.Shift' = (x : NUMERIC) => [Prior] + x\n"
                         "function 'Lab.Direct' = (x : NUMERIC) => CALCULATE([Volume], SAMEPERIODLASTYEAR(Dates[Stamp])) + x\n")
    sales = model / "tables" / "Sales.tmdl"
    original = sales.read_text()
    sales.write_text(original + "\n\tmeasure Wrapped = Lab.Shift(1)\n\tmeasure Direct = Lab.Direct(1)\n")
    wrapped = [hosted.case(name, f"""EVALUATE CALCULATETABLE(ROW("v", [{name}]),
        Dates[Stamp] <> dt"2024-03-02")""", 0) for name in ("Wrapped", "Direct")]
    refused, = run([write(root, "wrapped.json", {"cases": wrapped}), *args[1:]], code=2)
    assert all("contiguous" in c["message"] for c in refused["tests"]["cases"]), refused
    run(args)
    sales.write_text(original)
    functions.write_text("function 'Lab.Left' = (x : NUMERIC) => Lab.Right(x)\n"
                         "function 'Lab.Right' = (x : NUMERIC) => Lab.Left(x)\n")
    run(args)
    dates = model / "tables" / "Dates.tmdl"
    dates.write_text(dates.read_text().replace("\tdataCategory: Time\n", "").replace("\t\tisKey\n", ""))
    run(args)


def counterexamples(root, confirm=False):
    model = search_model(root)

    def check(*args, code=1):
        return search(model, *args, code=code)

    versions = ["[Volume]", "[Merged]"]
    preview = check(*versions)
    hit = preview["finding"]
    assert preview["seed"] == 88 and preview["verdict"] == "unconfirmed", preview
    assert not preview["written"] and hit["suite"] is None
    assert hit["duckdb"] == [hosted.cell("integer", "4"), hosted.cell("integer", "2")], hit
    assert sum(len(t["rows"]) for t in hit["fixtures"]["tables"]) == 2 < hit["initialRows"]
    assert not hit["shrinkIncomplete"] and hit["shrinkAttempts"] > 0
    mixed = ["[Volume]", "IF(MAX(Sales[Qty]) > 5+4, 1, [Volume])", "--datasets", "32"]
    later = check(*mixed)
    assert later["patterns"]["mixed"] and later["finding"] == check(*mixed)["finding"]
    out = root / "regression"
    check(*versions, "--write", out, code=2)
    missing = check(*versions, "--write", out / "missing", "--expect", "left", code=2)
    assert "existing directory" in missing["reason"], missing
    assert not out.exists()
    save = [*versions, "--write", out, "--expect", "left"]
    saved = check(*save, *(["--confirm", "local"] if confirm else []))
    assert saved["written"] and saved["finding"]["fixtures"] == hit["fixtures"], saved
    if confirm:
        assert saved["verdict"] == "confirmed" and saved["finding"]["powerBi"] == hit["duckdb"], saved
    check(*save, code=2)
    failed, = run([out / "suite.json", "--model", model, "--fixtures", out / "fixtures.json"], code=1)
    assert failed["tests"]["cases"][0]["verdict"] == "failed"
    rule = check("[MeanQty]", "--additive-over", "Sales[Ticket]")
    assert rule["verdict"] == "unconfirmed" and rule["finding"]["suite"], rule
    for left, right in [("[UnitPrice]", "[RawPrice]"), ("[Places]", "[Stored]"),
                        ("[DenseRank]", "[SkipRank]")]:
        result = check(left, right, "--datasets", "8")
        assert result["verdict"] == "unconfirmed", result
        a, b = result["finding"]["duckdb"]
        assert a != b and not result["finding"]["shrinkIncomplete"], result
        if left == "[DenseRank]":
            assert result["finding"]["filters"] and [a["value"], b["value"]] == ["2", "3"], result
        if left == "[Places]":
            assert result["finding"]["dataset"] == 7, result
    for expression, counter in [('ERROR("no result")', "failed"), ("USERNAME()", "refused"),
                                ("1.0", "refused")]:
        skipped = check("1", expression, "--datasets", "1")
        assert skipped["verdict"] == "inconclusive" and skipped["compared"] == 0, skipped
        assert skipped[counter] == skipped["contexts"] > 0
    timeout = check(*versions, "--timeout-ms", "1")
    assert timeout["verdict"] == "inconclusive" and timeout["timedOut"] and timeout["truncated"], timeout
    for flag in ("--max-queries", "--max-rows"):
        cut = check(*versions, flag, "1")
        assert cut["verdict"] == "inconclusive" and cut["truncated"] and not cut["finding"], cut
    cut = check(*versions, "--max-queries", str(preview["contexts"]))
    assert cut["finding"]["shrinkIncomplete"] and cut["truncated"], cut
    unverified = root / "unverified"
    cut = check(*versions, "--max-queries", str(preview["contexts"]), "--confirm", "local",
                 "--expect", "right", "--write", unverified)
    assert cut["verdict"] == "unconfirmed" and cut["failed"] and not unverified.exists(), cut
    same = check("[Volume]", "SUMX(Sales, Sales[Qty])", "--datasets", "12", code=0)
    assert same["verdict"] == "nothingFound" and same["datasets"] == 12, same
    assert same["compared"] == same["contexts"] > 12 and "Not proof" in same["message"]
    assert check("[Net]", "--additive-over", "Sales[Ticket]", "--datasets", "8",
                 code=0)["verdict"] == "nothingFound"
    assert check("[Volume]", "[Net]")["finding"]["dataset"] == 1
    noise = ["1.0", "1.0000000001", "--datasets", "1"]
    assert check(*noise, code=0)["verdict"] == "nothingFound"
    exact = root / "exact"
    check(*noise, "--tolerance", "0", "--write", exact, "--expect", "left")
    case = json.loads((exact / "suite.json").read_text())["cases"][0]
    assert case["compare"]["absoluteDouble"] == "0"
    args = ["--model", model, "--fixtures", exact / "fixtures.json"]
    run([exact / "suite.json", *args], code=1)
    case["compare"]["absoluteDouble"] = "1e-9"
    run([write(root, "tolerant.json", {"cases": [case]}), *args])

    sales = model / "tables" / "Sales.tmdl"
    sales.write_text(sales.read_text() + """
	column Status
		dataType: string
		sourceColumn: Status
	column Price
		dataType: decimal
		sourceColumn: Price
	column Weight
		dataType: double
		sourceColumn: Weight
	measure Closed = CALCULATE([Volume], Sales[Status] = "Closed")
""")
    closed = check("[Closed]", "BLANK()", "--datasets", "16")
    assert closed["patterns"]["literal"] and "Closed" in json.dumps(closed["finding"]["fixtures"])
    large = check("[Volume]", "IF(MAX(Sales[Qty]) > 100, 1, [Volume])", "--datasets", "16")
    assert large["finding"]["duckdb"][0] == hosted.cell("integer", "101"), large
    for field in ("Sales[Price]", "Sales[Weight]"):
        fractional = f"IF(HASONEVALUE({field}), MAX({field}) <> INT(MAX({field})), FALSE())"
        result = check(fractional, "FALSE()", "--column", field, "--datasets", "11")
        assert result["patterns"]["fraction"] and result["finding"]["filters"], result
    rel = model / "relationships.tmdl"
    rel.write_text(rel.read_text() + "\trelyOnReferentialIntegrity\n")
    strict = check("[Volume]", "SUMX(Sales, Sales[Qty])", "--datasets", "12", code=0)
    assert strict["datasets"] < 12 and not strict["skipped"] and strict["patterns"]["unmatched"], strict
    for table in (model / "tables").glob("*.tmdl"):
        table.write_text(table.read_text().replace("mode: import", "mode: directLake"))
    lake = check(*versions, "--confirm", "local")
    assert lake["verdict"] == "unconfirmed" and lake["refused"] == 1 and not lake["finding"]["powerBi"], lake


def cold(root):
    lab = Path(__file__).resolve().parents[3] / "benchmarks/agent-eval/DispatchLab.SemanticModel/definition"
    data = write(root, "no-physical-inputs.json", {"tables": []})
    cases = [hosted.case(str(i), f'EVALUATE ROW("v",[Total Units]+{i})', 21 + i) for i in range(100)]
    for count, state in [(1, "empty"), (1, "cached"), (100, "cached")]:
        suite = write(root, "dispatch.json", {"cases": cases[:count]})
        args = [suite, "--model", lab, "--fixtures", data, "--target", "duckdb", "--max-queries", "100"]
        samples = {"cold": [], "warm": []}
        for i in range(3):
            env = dict(os.environ, DAXWRIGHT_DUCKDB_TIMINGS="1")
            if state == "empty":
                path = root / f"fresh-{i}"
                env.update(DAXWRIGHT_DUCKDB_HOME=str(path), npm_config_cache=str(path / "npm"))
            start = time.monotonic()
            with subprocess.Popen([sys.argv[1], "test", *args, "--next", *args],
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env) as proc:
                for phase in samples:
                    line = proc.stdout.readline()
                    end = time.monotonic()
                    reply = json.loads(line)
                    assert reply["status"] == "ok" and reply["tests"]["comparisons"] == count, reply
                    timing = json.loads(proc.stderr.readline())
                    elapsed = (end - start) * 1000
                    timing["other"] = elapsed - sum(timing.values())
                    samples[phase].append(dict(total=elapsed, **timing))
                    start = end
                assert proc.wait(timeout=10) == 0
        for phase, values in samples.items():
            median = {k: round(statistics.median(t[k] for t in values), 2) for k in values[0]}
            print(f"{phase} ms cases={count} packages={state}: {median} "
                  f"totals={[round(v['total'], 2) for v in values]}", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        fixture(Path(folder))
        time_intelligence(Path(folder))
        date_keys(Path(folder))
        mutations(Path(folder))
        counterexamples(Path(folder), "--confirm-local" in sys.argv)
        period_search(Path(folder), "--confirm-local" in sys.argv)
        library(Path(folder))
        examples = Path(__file__).resolve().parents[1] / "examples"
        run([examples / "sales-tests.json", "--model", examples / "sales.json"])
        print("Sales recipe: both original cases passed")
        if "--cold" in sys.argv:
            cold(Path(folder))
