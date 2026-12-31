"""Opt-in fixture proof. Use a dedicated workspace or an interactive Windows desktop."""
import argparse
import json
import os
import signal
import subprocess
import tempfile
from copy import deepcopy
from pathlib import Path


def cell(kind, value):
    return {"kind": "blank"} if value is None else {"kind": kind, "value": value}


def table(name, columns, rows):
    return {"name": name,
            "columns": [{"name": key, "type": kind} for key, kind in columns.items()],
            "rows": [[cell(k, v) for k, v in zip(columns.values(), row, strict=True)] for row in rows]}


DATA = [
    table("Products", {"ProductID": "integer", "Color": "string"}, [("1", "Red"), ("2", "Blue")]),
    table("Lines", {"OrderID": "string", "ProductID": "integer"}, [("A", "1"), ("A", "2"), ("B", "2")]),
    table("EmptyFeed", {"K": "integer", "Label": "string"}, []),
    table("Samples", {"Whole": "integer", "Money": "currency", "FloatVal": "double",
                      "Stamp": "dateTime", "Flag": "boolean", "Phrase": "string",
                      "NoText": "string", "NoMoney": "currency", "NoFlag": "boolean",
                      "NoDate": "dateTime", "NoDouble": "double", "NoInt": "integer"}, [
        ["9223372036854775806", "9223372036854775806", "0.1", "2024-02-29T12:34:56.500", True, None] + [None]*6,
        ["-9223372036854775807", "-9223372036854775807", "-12.125", "1899-12-30T01:02:03", False, ""] + [None]*6,
        ["9007199254740993", "9007199254740991234", "1.23456789012345", "1901-01-02T00:00:00",
         None, 'a "quote"\n雪 café'] + [None]*6,
        ["-9007199254740995", "1", "0", "2024-02-29T00:00:00.003333", True, "tick"] + [None]*6,
    ]),
]


def stage(root, lake, inactive):
    def write(file, text):
        path = root / file
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")

    write("database.tmdl", "database Synthetic\n\tcompatibilityLevel: 1604\n")
    model = "model Model\n\tculture: en-US\n\tdefaultPowerBIDataSourceVersion: powerBI_V3\n"
    if lake:
        model += "\tdefaultMode: directLake\n\tdirectLakeBehavior: directLakeOnly\n"
    else:
        model += "\tsourceQueryCulture: en-US\n"
    write("model.tmdl", model + "".join(f"\nref table {t['name']}" for t in DATA) +
          "\nref table Totals\nref role OnlyRed\n")
    if lake:
        write("expressions.tmdl", 'expression Origin = error "Must never execute"\n')
    for t in DATA:
        name = t["name"]
        body = f"table {name}\n"
        if name == "Lines":
            body += ("\n\tmeasure Orders = DISTINCTCOUNT(Lines[OrderID])\n"
                     "\n\tcolumn Twice = Lines[ProductID] * 2\n\t\tdataType: int64\n")
        for column in t["columns"]:
            field = column["name"]
            kind = {"integer": "int64", "currency": "decimal"}.get(column["type"], column["type"])
            body += f"\n\tcolumn {field}\n\t\tdataType: {kind}\n\t\tsourceColumn: src{field}\n"
        if lake:
            body += (f"\n\tpartition {name} = entity\n\t\tmode: directLake\n\t\tsource\n"
                     f"\t\t\tentityName: {name}\n\t\t\tschemaName: dbo\n\t\t\texpressionSource: Origin\n")
        else:
            body += f'\n\tpartition {name} = m\n\t\tmode: import\n\t\tsource = error "Must never execute"\n'
        write(f"tables/{name}.tmdl", body)
    write("tables/Totals.tmdl", "table Totals\n\tcolumn Derived\n\t\tdataType: int64\n"
          "\t\tsourceColumn: [Derived]\n\n\tpartition Totals = calculated\n\t\tmode: import\n"
          '\t\tsource = ROW("Derived", SUM(Lines[Twice]))\n')
    write("relationships.tmdl", "relationship ProductLines\n" + ("\tisActive: false\n" if inactive else "") +
          "\tfromColumn: Lines.ProductID\n\ttoColumn: Products.ProductID\n")
    write("roles/OnlyRed.tmdl", 'role OnlyRed\n\tmodelPermission: read\n\n'
          '\ttablePermission Products = Products[Color] = "Red"\n')


def case(name, query, expected):
    return {"id": name, "kind": "fixture", "input": {"query": query},
            "expect": {"value": cell("integer", str(expected))}}


def partial_control():
    full = deepcopy(DATA)
    for row in full[0]["rows"]:
        row[1] = cell("string", None)
    full[3]["rows"] = []
    short = [table("Products", {"ProductID": "integer"}, [("1",), ("2",)]), DATA[1]]
    cases = [
        case("all", 'EVALUATE ROW("v", [Orders])', 2),
        case("empty", 'EVALUATE ROW("v", COALESCE(COUNTROWS(EmptyFeed),0))', 0),
        case("blank", 'EVALUATE ROW("v", COUNTROWS(FILTER(Products, ISBLANK(Products[Color]))))', 2),
    ]
    return cases, {"tables": full}, {"partial": True, "tables": short}


def check_partial(reply):
    defaults = reply["tests"]["fixtureDefaults"]
    assert defaults["emptyTables"] == ["EmptyFeed", "Samples"], defaults
    assert defaults["blankColumns"] == {"Products": ["Color"]}, defaults
    assert set(defaults["referencedBy"]) == {"empty", "blank"}, defaults
    assert "EmptyFeed" in defaults["referencedBy"]["empty"][0]
    assert "[Color]" in defaults["referencedBy"]["blank"][0]


def run(root, args, mode):
    folder = root / "definition"
    stage(folder, mode == "lake", mode == "inactive")
    config = root / "target.json"
    target, other = ("local", "hosted") if args.local else ("hosted", "local")
    config.write_text(json.dumps({"target": target if mode == "correct" else other,
                                  "workspace": args.workspace, "reuseDesktop": args.local and mode != "cold",
                                  "localPort": 1}))
    data = root / "data.json"
    inputs = deepcopy(DATA)
    if mode == "changed":
        inputs[0]["rows"][1][1] = cell("string", "Red")
    data.write_text(json.dumps({"tables": inputs}))
    catalog = root / "suite.json"
    cases = [
        case("red", 'EVALUATE ROW("v", CALCULATE([Orders], Products[Color] = "Red"))', 2 if mode == "changed" else 1),
        case("all", 'EVALUATE ROW("v", [Orders])', 1 if mode == "role" else 2),
        case("empty", 'EVALUATE ROW("v", COALESCE(COUNTROWS(EmptyFeed),0))', 0),
        case("derived", """EVALUATE ROW("v", SUM('Totals'[Derived]))""", 10),
    ]
    if mode in ("full", "partial"):
        cases, full, short = partial_control()
        data.write_text(json.dumps(short if mode == "partial" else full))
    catalog.write_text(json.dumps({"cases": cases}))
    command = [args.binary, "test", catalog, "--model", folder, "--config", config, "--fixtures", data]
    if mode != "correct":
        command += ["--target", target]
    if mode == "edit":
        candidate = root / "candidate"
        stage(candidate, False, False)
        lines = candidate / "tables" / "Lines.tmdl"
        lines.write_text(lines.read_text().replace("DISTINCTCOUNT(Lines[OrderID])", "COUNTROWS(Lines)"))
        command += ["--edits", candidate]
    if mode == "role":
        command += ["--role", "OnlyRed"]
    if mode == "timeout":
        command += ["--timeout-ms", "1000" if args.local else "15000"]
    if mode == "cancel":
        flags = subprocess.CREATE_NEW_PROCESS_GROUP if os.name == "nt" else 0
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   creationflags=flags, text=True)
        line = process.stderr.readline()
        assert line.startswith("fixture run:"), line
        process.send_signal(signal.CTRL_BREAK_EVENT if os.name == "nt" else signal.SIGINT)
        output, timings = process.communicate(timeout=180)
        assert process.returncode == 2 and json.loads(output)["tests"]["comparisons"] == 0, output
        if args.local:
            assert not (args.ledger / f"{line.split()[-1]}.json").exists(), timings
        else:
            assert "delete and confirm:" in timings, timings
        print(line, timings)
        return
    if mode == "killed":
        with subprocess.Popen(["dotnet", os.environ["DAXWRIGHT_HELPER"], "fixture"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True) as helper:
            helper.stdin.write(json.dumps({"workspace": args.workspace, "folder": str(folder), "desktop": args.local,
                                           "timeoutMs": 120000, "tables": DATA}) + "\n")
            helper.stdin.flush()
            response = json.loads(helper.stdout.readline())
            assert ("desktop" if args.local else "ready") in response, response
            line = helper.stderr.readline()
            assert line.startswith("fixture run:"), line
            run_id = line.split()[-1]
            cleanup = [args.binary, "cleanup", "--fixture", run_id]
            assert subprocess.run(cleanup, capture_output=True).returncode == 2
            helper.kill()
            helper.wait()
        result = json.loads(subprocess.check_output(cleanup))
        assert result["engine"]["cleanup"]["models"]["confirmedAbsent"] == [run_id]
        assert not (args.ledger / f"{run_id}.json").exists()
        if args.local:
            assert not (args.ledger.parent / "desktop" / f"Daxwright_{run_id}").exists()
            assert not (args.ledger / f"{run_id}.desktop").exists()
        print("killed: active lease refused, abandoned fixture removed")
        return
    process = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
    print(process.stderr, end="", flush=True)
    reply = json.loads(process.stdout)
    if mode == "timeout":
        assert process.returncode == 2 and reply["tests"]["comparisons"] == 0, reply
        assert "time" in reply["reason"].lower(), reply
        return
    failures = {"inactive": ["red"], "edit": ["all"]}.get(mode, [])
    assert process.returncode == int(bool(failures)), reply
    if args.local:
        run_id = next(line.split()[-1] for line in process.stderr.splitlines() if line.startswith("fixture run:"))
        if mode == "cold":
            assert not (args.ledger / f"{run_id}.desktop").exists()
        else:
            assert "Desktop retained." in process.stderr
            assert args.retained in (None, run_id)
            if args.retained:
                assert "Desktop reload:" in process.stderr
            args.retained = run_id
    assert reply["tests"]["comparisons"] == len(cases)
    if mode == "partial":
        check_partial(reply)
    assert [c["id"] for c in reply["tests"]["cases"] if c["verdict"] == "failed"] == failures
    if mode == "edit":
        assert "MEASURE 'Lines'[Orders]" in reply["engine"]["queries"][0]["dax"]
    print(mode, [q["resultSets"][0]["rows"][0][0]["value"] for q in reply["engine"]["queries"]], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="daxwright")
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--workspace")
    where.add_argument("--local", action="store_true")
    parser.add_argument("modes", nargs="*")
    options = parser.parse_args()
    if not options.modes:
        options.modes = ["correct", "inactive", "edit", "lake", "role", "full", "partial"]
        if options.local:
            options.modes += ["changed", "cold"]
        options.modes.append("killed")
    options.ledger = Path.home() / ".daxwright" / "models"
    options.retained = None
    if options.local and any(options.ledger.glob("*.desktop")):
        parser.error("Clean up the previous local fixture before running the proof.")

    def release():
        if options.retained:
            run_id = options.retained
            options.retained = None
            subprocess.check_call([options.binary, "cleanup", "--fixture", run_id])

    try:
        for scenario in options.modes:
            if scenario in ("killed", "cold", "timeout", "cancel"):
                release()
            with tempfile.TemporaryDirectory() as directory:
                run(Path(directory), options, scenario)
    finally:
        release()
