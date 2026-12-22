"""Opt-in CLI checks against a disposable synthetic Power BI Desktop project."""
import argparse
import json
import shutil
import subprocess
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
    for folder, expression in [
        ("good", "SUMX(Dispatch, Dispatch[Units])"),
        ("broken", "IF(HASONEFILTER(Dispatch[Rate]) && SELECTEDVALUE(Dispatch[Rate]) == 15, [Total Units] + 1, [Total Units])"),
    ]:
        shutil.copytree(root / DEFINITION, root / folder)
        (root / folder / table).write_text(text.replace(LEAF, "measure Sample = " + expression), "utf-8")


def verify(root, port, binary):
    def command(name, *args):
        process = subprocess.run([binary, name, "--desktop", port, *args], capture_output=True, timeout=60)
        data = json.loads(process.stdout)
        assert process.returncode == {"ok": 0, "degraded": 1, "refused": 2}[data["status"]]
        return data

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
