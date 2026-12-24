"""Opt-in CLI checks against a disposable synthetic Power BI Desktop project."""
import argparse
import json
import os
import shutil
import subprocess
import uuid
from pathlib import Path

LAB = Path(__file__).resolve().parents[3] / "benchmarks" / "agent-eval"
DEFINITION = Path("DispatchLab.SemanticModel") / "definition"
LEAF = "measure Sample = [Total Units]"


def stage(root):
    root.mkdir()
    for item in LAB.glob("DispatchLab*"):
        (shutil.copytree if item.is_dir() else shutil.copyfile)(item, root / item.name)
    table = Path("tables") / "Dispatch.tmdl"
    source = root / DEFINITION / table
    text = source.read_text("utf-8").replace(
        "\tcolumn Depot",
        f"\t{LEAF}\n\n\tmeasure Caller = CALCULATE([Sample], Dispatch[Rate] = 15)\n\n\tcolumn Depot",
    ).replace('{ "East", "Kit", 4', '{ BLANK(), "Bag", 1, 6, 0 },\n\t\t\t        { "East", "Kit", 4')
    source.write_text(text, "utf-8")
    roles = root / DEFINITION / "roles"
    roles.mkdir()
    with (root / DEFINITION / "model.tmdl").open("a", encoding="utf-8") as model:
        for name, permission in [
            ("East", ' = Dispatch[Depot] = "East"'),
            ("West", ' = Dispatch[Depot] = "West"'),
            ("Viewer", ' = Dispatch[Depot] & "@example.invalid" = USERPRINCIPALNAME()'),
            ("Limited", "\n\t\tcolumnPermission Fee = none"),
        ]:
            model.write(f"\nref role {name}\n")
            (roles / f"{name}.tmdl").write_text(
                f"role {name}\n\tmodelPermission: read\n\n\ttablePermission Dispatch{permission}\n", "utf-8")
    for folder, expression in [
        ("good", "SUMX(Dispatch, Dispatch[Units])"),
        ("wrong", "[Total Units] + 1"),
        ("broken", "IF(HASONEFILTER(Dispatch[Rate]) && SELECTEDVALUE(Dispatch[Rate]) == 15, [Total Units] + 1, [Total Units])"),
    ]:
        shutil.copytree(root / DEFINITION, root / folder)
        (root / folder / table).write_text(text.replace(LEAF, "measure Sample = " + expression), "utf-8")


def verify_suite(root, port, binary):
    suite = Path(__file__).with_name("dispatch.json")
    snapshot = root / f"before-{uuid.uuid4()}.json"

    def run(folder, *extra, code=0):
        model = ["--edits", root / folder] if folder else ["--model", root / DEFINITION]
        process = subprocess.run([binary, "test", suite, "--desktop", port, *model, *extra],
                                 capture_output=True, timeout=60)
        data = json.loads(process.stdout)
        assert process.returncode == code, (process.returncode, data)
        return data

    cases = ["--case", "leaf", "--case", "caller"]
    recorded = run(None, *cases, "--record", snapshot)
    assert recorded["tests"]["comparisons"] == 0
    assert [c["verdict"] for c in recorded["tests"]["cases"]] == ["recorded"] * 2
    for folder, verdicts in [
        ("wrong", ["failed", "failed"]),
        ("broken", ["passed", "failed"]),
        ("good", ["passed", "passed"]),
        (None, ["passed", "passed"]),
    ]:
        data = run(folder, *cases, "--snapshot", snapshot, code=int("failed" in verdicts))
        assert data["tests"]["comparisons"] == 2
        assert [c["verdict"] for c in data["tests"]["cases"]] == verdicts
        for query in data["engine"]["queries"]:
            for name in ("Sample", "Caller"):
                assert (f"MEASURE 'Dispatch'[{name}]" in query["dax"]) == bool(folder)
        print(folder or "unchanged live", *verdicts)
    run(None, "--case", "east", "--role", "East")
    run(None, "--case", "empty", "--case", "negative")
    run(None, "--case", "empty", "--case", "negative", "--max-queries", "1", code=2)
    snapshot.unlink()


def view_as(command, root):
    scalar = ["--expression", "[Total Units]"]
    for roles, total in [([], 22), (["East"], 13), (["West"], 3), (["East", "West"], 16)]:
        options = [arg for role in roles for arg in ("--role", role)]
        engine = command("run", *scalar, *options)["engine"]
        assert engine.get("identity") == ({"roles": roles} if roles else None)
        assert engine["queries"][0]["resultSets"][0]["rows"][0][0]["value"] == str(total)

    refused = command("run", *scalar, "--role", "East", "--role", "Missing")
    assert refused["status"] == "refused" and refused["engine"]["used"]["queries"] == 0
    assert "identity" not in refused["engine"] and "queries" not in refused["engine"]
    hidden = command("equiv", "1", "SUM(Dispatch[Fee])", "--column", "Dispatch[Depot]", "--role", "Limited")
    assert hidden["status"] == "refused" and "queries" not in hidden["engine"]
    assert hidden["engine"]["identity"] == {"roles": ["Limited"]}
    assert any(d["code"] == "engine-error" for d in hidden["diagnostics"])

    edited = command("run", "--role", "East", "--expression", "[Sample]", "--edits", root / "good")
    replay, = edited["engine"]["queries"]
    assert "DEFINE" in replay["dax"] and replay["resultSets"][0]["rows"][0][0]["value"] == "13"
    result = command("equiv", *scalar[1:], "[Total Units]+1", "--column", "Dispatch[Depot]", "--role", "West")
    assert result["engine"]["comparison"]["verdict"] == "different"
    for replay, total in zip(result["engine"]["queries"], ["3", "4"], strict=True):
        assert replay["resultSets"][0]["rows"][0][0]["value"] == total
        sample, = replay["resultSets"][2]["rows"]
        assert sample[0]["value"] == "West"

    user = "West@example.invalid"
    cell = ["--role", "Viewer", "--as-user", user, "--cell", '{"resultSet":0,"column":"[Score]","row":{}}',
            "--query", 'EVALUATE SUMMARIZECOLUMNS("Score",IGNORE([Total Units]))']
    listing = command("probe", *cell, "--node", "list")["engine"]
    path = json.dumps(listing["nodes"][0]["path"])
    for name, extra in [("probe", ["--node", path]), ("explain", [])]:
        engine = command(name, *cell, *extra)["engine"]
        assert engine["identity"] == {"roles": ["Viewer"], "user": user}
        assert engine["queries"][1]["resultSets"][0]["rows"][0][0]["value"] == "3"


def response_formats(command):
    query = ('EVALUATE ROW("blank",BLANK(),"empty","","whole",9007199254740993,'
             '"amount",CONVERT("900719925474099.1234",CURRENCY),"date",CONVERT(-7.75,DATETIME),'
             '"tick",DATE(2024,2,29)+1/86400/300,"flag",TRUE(),"zero",-CONVERT(0,DOUBLE))')
    env = os.environ.copy()
    env.pop("DAXWRIGHT_NO_BINARY_XML", None)
    # The sign of zero distinguishes Desktop's binary and text responses.
    for options, zero in [(env, "-0"), (dict(env, DAXWRIGHT_NO_BINARY_XML="1"), "0")]:
        data = command("run", "--query", query, env=options)
        assert data["status"] == "ok"
        assert data["engine"]["queries"][0]["resultSets"][0]["rows"] == [[
            {"kind": "blank"}, {"kind": "string", "value": ""},
            {"kind": "integer", "value": "9007199254740993"},
            {"kind": "currency", "value": "9007199254740991234"},
            {"kind": "dateTime", "value": "1899-12-23T18:00:00"},
            {"kind": "dateTime", "value": "2024-02-29T00:00:00.003333"},
            {"kind": "boolean", "value": True}, {"kind": "double", "value": zero},
        ]]


def verify(root, port, binary):
    def command(name, *args, env=None):
        process = subprocess.run([binary, name, "--desktop", port, *args], capture_output=True, timeout=60, env=env)
        assert not process.stderr
        data = json.loads(process.stdout)
        assert process.returncode == {"ok": 0, "degraded": 1, "refused": 2}[data["status"]]
        return data

    response_formats(command)
    verify_suite(root, port, binary)
    view_as(command, root)
    axes = ["--column", "Dispatch[Depot]", "--column", "Dispatch[Sku]"]

    def check(label, expected, *args):
        data = command("equiv", *args)
        report = data["engine"].get("comparison", {})
        assert report.get("verdict") == expected, (label, data["status"], report.get("verdict"))
        assert data["status"] == ("ok" if expected == "noDifferenceFound" else "degraded"), label
        print(label, expected)
        return report["pairs"]

    def original():
        data = command("run", "--expression", "[Caller]")
        assert data["status"] == "ok"
        assert data["engine"]["queries"][0]["resultSets"][0]["rows"] == [[{"kind": "integer", "value": "2"}]]

    original()
    check("lookup pairs", "noDifferenceFound", "[Total Units]",
          "SUMX(Dispatch,LOOKUPVALUE(Dispatch[Units],Dispatch[Rate],Dispatch[Rate],Dispatch[Fee],Dispatch[Fee]))",
          *axes)
    controls = json.loads((LAB / "holdout" / "controls.json").read_text("utf-8"))
    tasks = json.loads((LAB / "tasks.json").read_text("utf-8"))
    for name, task in controls.items():
        check(name, "noDifferenceFound", task["good"], task["alternative"], *axes)
        if task["failure"].startswith("wrong"):
            check(name, "different", task["good"], tasks[name]["broken"], *axes)
    for label, condition, index in [
        ("total only", "NOT ISFILTERED(Dispatch[Depot]) && NOT ISFILTERED(Dispatch[Sku])", 0),
        ("blank only", "HASONEFILTER(Dispatch[Depot]) && ISBLANK(SELECTEDVALUE(Dispatch[Depot]))", 1),
        ("pair only", 'SELECTEDVALUE(Dispatch[Depot]) == "East" && SELECTEDVALUE(Dispatch[Sku]) == "Box"', 5),
    ]:
        pair, = check(label, "different", "[Total Units]", f"IF({condition}, -1, [Total Units])", *axes)
        assert pair["differences"] == 1 and pair["firstDifferences"][0]["resultSet"] == index
    check("edited", "noDifferenceFound", "[Sample]", "--edits", root / "good")
    leaf, caller = check("dependent only", "different", "[Sample]", "--edits", root / "broken")
    assert leaf["differences"] == 0 and caller["differences"] > 0 and caller["subject"].endswith("[Caller]")
    original()
    check("custom", "noDifferenceFound", "[Billed]", "[Billed]", *axes,
          "--filter", 'Dispatch[Sku] <> "Kit"', "--query",
          'EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot], "value", [__equiv])')
    generated, custom = check("missing row", "different", "[Total Units]",
                              'IF(SELECTEDVALUE(Dispatch[Depot]) == "East", BLANK(), [Total Units])',
                              *axes, "--query", 'EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot], "value", [__equiv])')
    assert generated["firstDifferences"][0]["kind"] == "type"
    assert custom["firstDifferences"][0]["kind"] == "missingRow"
    check("blanks", "inconclusive", "BLANK()", "BLANK()")
    check("cut", "inconclusive", "1", "1", "--max-rows", "2")
    partial, = check("cut caller", "inconclusive", "[Sample]", "--edits", root / "broken", "--max-queries", "2")
    assert partial["differences"] == 0
    check("one error", "different", "1", 'ERROR("bad")')
    check("two errors", "inconclusive", 'ERROR("bad")', 'ERROR("bad")')


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--port", help="Verify the staged project instead of creating it")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/daxwright.exe"))
    args = parser.parse_args()
    if args.port:
        verify(args.folder, args.port, args.binary.resolve())
    else:
        stage(args.folder)
