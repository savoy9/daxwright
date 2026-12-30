"""Compare the reference and DuckDB streams without a floating-point JSON round trip."""

import argparse
import collections
from datetime import datetime
from decimal import Decimal, ROUND_HALF_EVEN
import gzip
import json
from pathlib import Path
import re


REVISION = "5a1a3d8e57f27f9770c0a54642ebe1e8609f4398"
SEED = "20261229"
MODELS = {"aac", "contoso", "edges", "features", "limits", "keys-clean", "keys-missing", "keys-restored"}
TYPES = {
    "DATE": "DateTime", "TIMESTAMP": "DateTime", "VARCHAR": "String", "BOOLEAN": "Boolean",
    "BIGINT": "Int64", "DOUBLE": "Double", "DECIMAL(19,4)": "Decimal", "DECIMAL(38,4)": "Decimal",
}

# These two answers contain a live catalog name or an identity-bearing permission error.
PRIVATE = {"contoso/adv-info/adv-info-properties-catalog", "contoso/adv-info/adv-info-info-tables-under-rls-role"}


def cell(value, kind):
    if value is None:
        return ("Blank", None)
    if isinstance(value, dict):
        kind, value = value["type"], value["text"]
    kind = TYPES.get(kind, kind)
    if kind == "DateTime":
        stamp = datetime.fromisoformat(value)
        # ADOMD transports milliseconds; DuckDB transports microseconds. DAX uses 300 ticks/s.
        ticks = (stamp.hour * 3600 + stamp.minute * 60 + stamp.second) * 300
        carry, ticks = divmod(ticks + round(stamp.microsecond * 300 / 1_000_000), 86400 * 300)
        value = stamp.toordinal() + carry, ticks
    elif kind == "Double" and value not in ("Infinity", "-Infinity", "NaN"):
        value = Decimal(str(float(value)))
    elif kind in ("Int64", "HUGEINT", "INTEGER", "SMALLINT", "TINYINT"):
        value = int(value)
    elif kind == "Decimal":
        value = Decimal(value)
    return kind, value


def rows(table):
    return [tuple(cell(v, t) for v, t in zip(row, table["types"], strict=True)) for row in table["rows"]]


def equal(a, b, ordered):
    return a == b if ordered else collections.Counter(a) == collections.Counter(b)


def close(a, b):
    if a == b:
        return True
    if a == int(a) and b == int(b):
        return False
    return abs(a - b) <= Decimal("1e-9") * max(1, abs(a), abs(b))


def cast_match(ref, got):
    target, expected = ref
    source, value = got
    if not isinstance(expected, (int, Decimal)) or not isinstance(value, (int, Decimal)):
        return ref == got
    if target == "Double":
        cast = Decimal(str(float(value)))
        return cast.is_finite() and close(value, cast) and close(expected, cast)
    if target == "Int64":
        if not -(2**63) <= value < 2**63:
            return False
        return value == expected or (source == "Double" and round(value) == expected and close(value, expected))
    if target == "Decimal":
        if not -(2**63) <= value * 10000 < 2**63:
            return False
        cast = Decimal(value).quantize(Decimal("0.0001"), rounding=ROUND_HALF_EVEN)
        return cast == expected and (close(value, cast) if source == "Double" else value == cast)
    raise ValueError(f"Unknown numeric type {target}")


def matching_rows(want, got, ordered, compare_cell):
    def matches(a, b):
        return all(compare_cell(x, y) for x, y in zip(a, b, strict=True))

    if ordered:
        return all(matches(a, b) for a, b in zip(want, got, strict=True))

    if equal(want, got, False):
        return True

    # Overlapping tolerances (including an exact match) can require reassigning a row.
    owners = {}
    for start in range(len(want)):
        pending = collections.deque([start])
        parent = {start: None}
        while pending:
            i = pending.popleft()
            for j, candidate in enumerate(got):
                if not matches(want[i], candidate):
                    continue
                if j not in owners:
                    owners[j] = i
                    while i != start:
                        i, j = parent[i]
                        owners[j] = i
                    break
                if owners[j] not in parent:
                    parent[owners[j]] = (i, j)
                    pending.append(owners[j])
            else:
                continue
            break
        else:
            return False
    return True


def compare(expected, actual, ordered, exact=False):
    if "refused" in actual:
        if "error" in expected and actual["refused"].startswith(("SYNTAX:", "SEMANTIC:", "DAX:", "DAX syntax:")):
            return "error"
        return "refused"
    if "error" in expected:
        return "error" if "error" in actual else "missing error"
    if "error" in actual:
        return "execution error"
    if len(expected["results"]) != len(actual["results"]):
        return "result count"
    flags = set()
    for ref, got in zip(expected["results"], actual["results"]):
        if len(ref["columns"]) != len(got["columns"]):
            return "width"
        if len(ref["rows"]) != len(got["rows"]):
            return "row count"
        if exact and ref["columns"] != got["columns"]:
            flags.add("names")
        x, y = rows(ref), rows(got)
        if not exact:
            if not matching_rows(x, y, ordered, cast_match):
                return "value"
            continue
        if not equal(x, y, ordered):
            if ordered and equal(x, y, False):
                return "order"
            def values(data):
                return [tuple(v for _, v in row) for row in data]
            if not equal(values(x), values(y), ordered):
                return "value"
            flags.add("types")
        for t, u in zip(ref["types"], got["types"]):
            if t != "Object" and t != TYPES.get(u, u):
                flags.add("types")
    return "+".join(sorted(flags)) or "match"


def read_answers(directory):
    files = sorted(directory.glob("*.prepare.jsonl"))
    if {f.name for f in files} != {f"{name}.prepare.jsonl" for name in MODELS}:
        raise ValueError("Expected only the five public models and three key snapshots")
    for file in files:
        batch = json.loads(file.with_suffix(".json").read_text("utf8"))
        model = file.name.split(".")[0]
        if not model.startswith("keys-") and (batch["revision"] != REVISION or batch["seed"] != SEED):
            raise ValueError(f"Unexpected revision or sample seed: {file}")
        queries = {q["id"]: q for q in batch["queries"]}
        seen = set()
        for line in file.read_text("utf8").splitlines():
            r = json.loads(line)
            key = r["id"]
            q = queries[key]
            if key in seen or r["hash"] != q["hash"]:
                raise ValueError(f"Stale or duplicate recording: {key}")
            seen.add(key)
            if key in PRIVATE:
                continue
            if not key.startswith(model.replace("-", "/") + "/"):
                raise ValueError(f"Unexpected model: {key}")
            if ("results" in r["answer"]) == ("error" in r["answer"]):
                raise ValueError(f"Expected rows or a query error: {key}")
            if re.search(r"(?i)Daxwright_|<euii>|powerbi://|https?://|\b[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}\b|@(?!contoso\.com\b)[\w.-]+\.",
                         line.replace("RowNumber-2662979B-1795-4F74-8F37-6A1BA8059B61", "")):
                raise ValueError(f"Review identifiers before publishing: {key}")
            yield {**r, "ordered": q["ordered"], "group": q["group"], "sample": q.get("sample", False)}
        if seen != queries.keys():
            raise ValueError(f"Incomplete recording: {file}")


def local_results(directory):
    results = {}
    for file in directory.glob("*.run.json"):
        batch = json.loads(file.read_text("utf8"))
        if results.keys() & batch.keys():
            raise ValueError(f"Duplicate replay IDs: {file}")
        results.update(batch)
    return results


def lake_value(v):
    if isinstance(v, bool):
        return ("Boolean", str(v).lower())
    if isinstance(v, (int, Decimal)):
        return ("number", v)
    return ("other", v)


def untyped(pair):
    kind, value = pair
    if kind == "DateTime":
        day, ticks = value
        stamp = datetime.fromordinal(day).isoformat().split("T")[0]
        if ticks:
            hour, rest = divmod(ticks // 300, 3600)
            stamp += f" {hour:02}:{rest // 60:02}:{rest % 60:02}"
        value = stamp
    if kind == "Boolean":
        return (kind, value)
    return lake_value(value)


def lake_diff(ref, lake, ordered):
    if "error" in ref or "error" in lake:
        return "same" if "error" in ref and "error" in lake else "error transition"
    sets = lake.get("results", [lake])
    if len(sets) != len(ref["results"]):
        return "sets"
    verdict = "same"
    for got, saved in zip(ref["results"], sets):
        a = [tuple(untyped(v) for v in row) for row in rows(got)]
        b = [tuple(lake_value(v) for v in row) for row in saved["rows"]]
        if len(a) != len(b):
            return "rows"
        if len(got["columns"]) != len(saved["columns"]):
            return "width"
        if not equal(a, b, ordered):
            def near(x, y):
                return x == y or (x[0] == y[0] == "number" and close(x[1], y[1]))
            if not matching_rows(a, b, ordered, near):
                return "cells"
            verdict = "tolerance"
    return verdict


def audit(records, checkout):
    by_family = {}
    counts = collections.Counter()
    for r in records:
        if r["group"] == "synthetic":
            continue
        model, family, key = r["id"].split("/")
        path = checkout / "conformance" / "golden" / model / f"{family}.json"
        if path not in by_family:
            by_family[path] = json.loads(path.read_text("utf8"), parse_float=Decimal)
        lake = by_family[path][key]
        if r["hash"] != lake["hash"]:
            raise ValueError(f"Stale Direct Lake answer: {key}")
        verdict = lake_diff(r["answer"], lake, r["ordered"])
        counts[r["group"], verdict] += 1
        if r["sample"]:
            counts["sample", verdict] += 1
        if verdict != "same":
            print(r["group"], "sample" if r["sample"] else "-", verdict, r["id"])
    print(counts)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["pack", "check", "audit"])
    parser.add_argument("directory", type=Path, help="scratch directory (pack/check) or checkout (audit)")
    parser.add_argument("--answers", type=Path, default=Path(__file__).with_name("answers.jsonl.gz"))
    parser.add_argument("--exact", action="store_true", help="also require raw types, column names and exact doubles")
    args = parser.parse_args()
    if args.action == "pack":
        records = sorted(read_answers(args.directory), key=lambda r: r["id"])
        if len({r["id"] for r in records}) != 4274 or len(records) != 4274:
            raise ValueError("Expected all five public models and three key snapshots")
        text = "".join(json.dumps(r, separators=(",", ":"), ensure_ascii=False) + "\n" for r in records)
        args.answers.write_bytes(gzip.compress(text.encode(), mtime=0))
        return
    with gzip.open(args.answers, "rt", encoding="utf8") as stream:
        records = [json.loads(line) for line in stream]
    if len(records) != 4274 or len({r["id"] for r in records}) != len(records):
        raise ValueError("Incomplete or duplicate answer archive")
    if args.action == "audit":
        audit(records, args.directory)
        return
    results = local_results(args.directory)
    if set(results) - PRIVATE != {r["id"] for r in records}:
        raise ValueError("Run the complete corpus before comparing")
    counts = collections.Counter()
    groups = collections.defaultdict(collections.Counter)
    failed = False
    for r in records:
        key = r["id"]
        got = results[key]
        if got["hash"] != r["hash"]:
            raise ValueError(f"Stale answer: {key}")
        verdict = compare(r["answer"], got, r["ordered"], args.exact)
        counts[verdict] += 1
        groups[r["group"]][verdict] += 1
        if verdict not in ("match", "error"):
            failed = True
            print(verdict, key)
    for group, results in sorted(groups.items()):
        print(group, dict(results))
    print("total", dict(counts))
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
