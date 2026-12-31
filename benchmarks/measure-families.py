"""Time full CLI checks. Run with Python 3 and a release daxwright executable."""
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def check(folder, count):
    started = time.perf_counter()
    result = subprocess.run([sys.argv[1], "check", folder], capture_output=True, timeout=30)
    ms = (time.perf_counter() - started) * 1000
    report = json.loads(result.stdout)
    assert result.returncode == 0 and report["status"] == "ok", report
    assert report["coverage"]["checked"]["measures"] == count and not report["diagnostics"], report
    return ms


def benchmark(root):
    timings = {name: [] for name in ("source", "in-memory", "staged")}
    for name in timings:
        (root / name).mkdir()
    for edit in range(11):
        bases = [f"Sales {i}" for i in range(199)] + [f"Edited {edit}"]
        source = "table Orders\n\tmeasure Budget = 100\n" + "".join(
            f"\tmeasure '{base}' = {i + 1}\n" for i, base in enumerate(bases))
        recipe = {"families": [{"name": "targets", "bases": bases, "variants": [
            {"suffix": "Delta", "expression": "${base} - [Budget]"},
            {"suffix": "Pct", "expression": "DIVIDE(${variant:Delta}, [Budget])"},
            {"suffix": "Met", "expression": "${variant:Delta} >= 0"}]}]}
        # A stale expansion or broken sibling reference must fail this iteration.
        caller = f"\tmeasure Result = IF([{bases[-1]} Met], [{bases[-1]} Pct], 0)\n"
        for name, extra in (("source", ""), ("in-memory", caller)):
            folder = root / name
            (folder / "Orders.tmdl").write_text(source + extra, encoding="utf-8")
            if name == "in-memory":
                (folder / "measure-families.json").write_text(json.dumps(recipe), encoding="utf-8")
            timings[name].append(check(folder, 201 if name == "source" else 802))
        subprocess.run([sys.argv[1], "generate", root / "in-memory", "--output", root / "staged", "--write"],
                       capture_output=True, check=True, timeout=30)
        timings["staged"].append(check(root / "staged" / "definition", 802))
    for name, (cold, *edits) in timings.items():
        print(f"{name}: first {cold:.1f} ms, median of {len(edits)} edits {statistics.median(edits):.1f} ms")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        benchmark(Path(directory))
