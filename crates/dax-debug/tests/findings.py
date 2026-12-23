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


def verify(root, port, binary):
    def run(name, *args):
        process = subprocess.run([binary, name, "--desktop", port, *args], capture_output=True, timeout=100)
        assert not process.stderr
        data = json.loads(process.stdout)
        assert process.returncode == {"ok": 0, "degraded": 1, "refused": 2}[data["status"]]
        engine = data["engine"]
        assert engine["used"]["queries"] <= engine["budget"]["queries"]
        assert engine["used"]["rows"] <= engine["budget"]["rows"]
        if data["status"] == "refused":
            assert all("resultSets" not in q for q in engine.get("queries", []))
            return data
        for node in engine.get("nodes", []):
            replay = node["replay"]
            query = engine["queries"][replay["query"]]
            assert query["dax"] and node["span"]["end"] > node["span"]["start"]
            result = query["resultSets"][replay["resultSet"]]
            if "column" in replay:
                index = [c["name"] for c in result["columns"]].index(replay["column"])
                node["values"] = [row[index] for row in result["rows"]]
        return data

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
        ("refused child", "MEDIANX(Dispatch,Dispatch[Units]+2)", "MEDIANX(Dispatch,Dispatch[Units]+3)",
         "MEDIANX(Dispatch,Dispatch[Units]+2)", "MEDIANX(Dispatch,Dispatch[Units]+3)", True),
        ("new shape", "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Units]+1)",
         "SUM(Dispatch[Units])", "SUMX(Dispatch,Dispatch[Units]+1)", True),
        ("changed filter form", 'CALCULATE([Total Units],FILTER(Dispatch,Dispatch[Depot]="East"))',
         'CALCULATE([Total Units],Dispatch[Depot]="West")',
         "SUM ( Dispatch[Units] )", "SUM ( Dispatch[Units] )", True),
    ]:
        data = run("diverge", card(a), card(b), "--cell", CELL)
        f, nodes = check(label, data, [x, y], uncertain)
        assert f["kind"] == "difference"
        if label == "iterator":
            assert len(f["iteration"]) == 2
        if not uncertain:
            for n, value in zip(nodes, [x, y]):
                assert n["values"] and all(v == {"kind": "integer", "value": value} for v in n["values"]), label

    formula = 'IF(SELECTEDVALUE(Dispatch[Depot])=="West",{},1)'
    data = run("diverge", formula.format(2), formula.format(3), "--column", "Dispatch[Depot]")
    f, _ = check("only West", data, ["2", "3"])
    assert f["cell"]["row"]["Dispatch[Depot]"]["value"] == "West"
    data = run("diverge", "[Caller]", "--edits", root / "broken", "--column", "Dispatch[Depot]")
    assert data["engine"]["finding"]["kind"] == "difference" and "gap" in data["engine"]["finding"]
    assert [n["span"]["source"]["kind"] for n in data["engine"]["nodes"]] == ["model", "tmdl"]
    edited = data["engine"]["queries"][1]["dax"]
    assert "MEASURE 'Dispatch'[Caller]" in edited and "MEASURE 'Dispatch'[Sample]" in edited
    assert run("run", "--expression", "[Caller]")["engine"]["queries"][0]["resultSets"][0]["rows"][0][0]["value"] == "2"
    print("edited dependent uncertain")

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
        ("unknown", "SELECTEDVALUE(Dispatch[Depot])", None, None),
    ]:
        data = run("why_blank", "--query", card(body), "--cell", CELL)
        f, nodes = check(label, data, [step or body], cause is None)
        assert f["kind"] == "blank" and f.get("cause") == cause, label
        assert nodes[0]["values"] and all(v == {"kind": "blank"} for v in nodes[0]["values"])
        if label in ("filtered", "zero", "blank divisor"):
            proof = f["evidence"]
            result = data["engine"]["queries"][proof["query"]]["resultSets"][proof["resultSet"]]
            index = [c["name"] for c in result["columns"]].index(proof["column"])
            assert result["rows"][0][index] == {
                "filtered": {"kind": "boolean", "value": True},
                "zero": {"kind": "integer", "value": "0"},
                "blank divisor": {"kind": "blank"},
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
