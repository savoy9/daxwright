"""Opt-in service proof. Creates and deletes synthetic models in the supplied workspace."""
import argparse
import json
import os
import signal
import subprocess
import tempfile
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


def run(root, args, mode):
    folder = root / "definition"
    stage(folder, mode == "lake", mode == "inactive")
    config = root / "target.json"
    config.write_text(json.dumps({"target": "hosted" if mode == "correct" else "local", "workspace": args.workspace}))
    data = root / "data.json"
    data.write_text(json.dumps({"tables": DATA}))
    catalog = root / "suite.json"
    cases = [
        case("red", 'EVALUATE ROW("v", CALCULATE([Orders], Products[Color] = "Red"))', 1),
        case("all", 'EVALUATE ROW("v", [Orders])', 1 if mode == "role" else 2),
        case("empty", 'EVALUATE ROW("v", COALESCE(COUNTROWS(EmptyFeed),0))', 0),
        case("derived", """EVALUATE ROW("v", SUM('Totals'[Derived]))""", 10),
    ]
    catalog.write_text(json.dumps({"cases": cases}))
    command = [args.binary, "test", catalog, "--model", folder, "--config", config, "--fixtures", data]
    if mode != "correct":
        command += ["--target", "hosted"]
    if mode == "edit":
        candidate = root / "candidate"
        stage(candidate, False, False)
        lines = candidate / "tables" / "Lines.tmdl"
        lines.write_text(lines.read_text().replace("DISTINCTCOUNT(Lines[OrderID])", "COUNTROWS(Lines)"))
        command += ["--edits", candidate]
    if mode == "role":
        command += ["--role", "OnlyRed"]
    if mode == "timeout":
        command += ["--timeout-ms", "15000"]
    if mode == "cancel":
        flags = subprocess.CREATE_NEW_PROCESS_GROUP if os.name == "nt" else 0
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   creationflags=flags, text=True)
        line = process.stderr.readline()
        assert line.startswith("fixture run:"), line
        process.send_signal(signal.CTRL_BREAK_EVENT if os.name == "nt" else signal.SIGINT)
        output, timings = process.communicate(timeout=180)
        assert process.returncode == 2 and json.loads(output)["tests"]["comparisons"] == 0, output
        assert "delete and confirm:" in timings, timings
        print(line, timings)
        return
    if mode == "killed":
        helper = subprocess.Popen(["dotnet", os.environ["DAXWRIGHT_HELPER"], "fixture"],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        helper.stdin.write(json.dumps({"workspace": args.workspace, "folder": str(folder),
                                       "timeoutMs": 120000, "tables": DATA}) + "\n")
        helper.stdin.flush()
        response = json.loads(helper.stdout.readline())
        assert "ready" in response, response
        run_id = response["ready"]["model"].removeprefix("Daxwright_")
        cleanup = [args.binary, "cleanup", "--fixture", run_id]
        assert subprocess.run(cleanup, capture_output=True).returncode == 2
        helper.kill()
        helper.wait()
        result = json.loads(subprocess.check_output(cleanup))
        assert result["engine"]["cleanup"]["models"]["confirmedAbsent"] == [run_id]
        assert not (Path.home() / ".daxwright" / "models" / f"{run_id}.json").exists()
        return
    process = subprocess.run(command, stdout=subprocess.PIPE)
    reply = json.loads(process.stdout)
    if mode == "timeout":
        assert process.returncode == 2 and reply["tests"]["comparisons"] == 0, reply
        assert "time" in reply["reason"].lower(), reply
        return
    failures = {"inactive": ["red"], "edit": ["all"]}.get(mode, [])
    assert process.returncode == int(bool(failures)), reply
    assert reply["tests"]["comparisons"] == len(cases)
    assert [c["id"] for c in reply["tests"]["cases"] if c["verdict"] == "failed"] == failures
    if mode == "edit":
        assert "MEASURE 'Lines'[Orders]" in reply["engine"]["queries"][0]["dax"]
    print(mode, [q["resultSets"][0]["rows"][0][0]["value"] for q in reply["engine"]["queries"]], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="daxwright")
    parser.add_argument("--workspace", required=True)
    parser.add_argument("modes", nargs="*", default=["correct", "inactive", "edit", "lake", "role", "killed"])
    options = parser.parse_args()
    for scenario in options.modes:
        with tempfile.TemporaryDirectory() as directory:
            run(Path(directory), options, scenario)
