"""Secret-free CLI proof. Run with Python 3 and the path to a built daxwright."""
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from copy import deepcopy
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


def fixture(root):
    for name in ("base", "lake", "edit", "typed"):
        folder = root / name
        hosted.stage(folder, name == "lake", False)
        if name != "typed":
            (folder / "functions.tmdl").write_text("function 'Lab.Twice' = (n : NUMERIC VAL) => n * 2\n")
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
    assert [r["tests"]["comparisons"] for r in replies] == [4] * 7 + [8]
    print("Clean, orphan, repaired, Direct Lake, both overrides, edited measure, exact types")

    unsafe = write(root, "unsupported.json", {"cases": [
        {"id": str(i), "kind": "fixture", "input": {"query": f'EVALUATE ROW("v",{expr})'},
         "expect": {"error": ".+"}} for i, expr in enumerate([
             "(CURRENCY(900719925474099)+CURRENCY(0.1234))/2",
             "MIN(/* physical */ 'Samples'[Stamp])+0.000001 == MIN(Samples[Stamp])+26/25920000",
             "FIRSTDATE(Samples[Stamp])"])]})
    for refused in run(args(unsafe), args(unsafe, "lake"), code=2):
        assert refused["status"] == "refused" and refused["tests"]["comparisons"] == 0
        for case, reason in zip(refused["tests"]["cases"], ["precision", "physical MIN", "time intelligence"], strict=True):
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
        examples = Path(__file__).resolve().parents[1] / "examples"
        run([examples / "sales-tests.json", "--model", examples / "sales.json"])
        print("Sales recipe: both original cases passed")
        if "--cold" in sys.argv:
            cold(Path(folder))
