"""Opt-in Desktop comparisons on the plain or seeded synthetic DispatchLab."""
import argparse
from collections import Counter
import json
from pathlib import Path

from coverage import command, rows
from logged import actual


def native(args, query):
    result = command(args, "run", query)
    assert result["status"] == "ok" and not result["truncated"], result["diagnostics"]
    return [rows(table) for table in result["engine"]["queries"][0]["resultSets"]]


def check_rows(engine, node, expected):
    replay = node["replay"]
    meta = replay["rows"]
    assert not meta["truncated"] and not meta.get("skipped") and not meta.get("children")
    result = engine["queries"][replay["query"]]["resultSets"][replay["resultSet"]]
    assert int(meta["rowCount"]) == len(expected)
    assert Counter(rows(result)) == Counter(expected), (node["expression"], rows(result), expected)


def check(args, counts, name, query, depot=None, step=None, status="ok"):
    key = {} if depot is None else {"Dispatch[Depot]": {"kind": "string", "value": depot}}
    cell = json.dumps({"resultSet": 0, "row": key, "column": "[v]"})
    options = ["--cell", cell]
    if step:
        listing = command(args, "probe", query, *options, "--node", "list")
        node, = [n for n in listing["engine"]["nodes"] if n["expression"] == step]
        options.extend(["--node", json.dumps(node["path"])])
    result = command(args, name, query, *options)
    counts[result["status"]] += 1
    assert not result["truncated"] and result["status"] == status, (query, result["diagnostics"])
    return result["engine"]


def grouped(args, counts):
    # Derive each group's rows independently, without grouping or tuple filters.
    for depot, sku, step in [
        ("East", "Kit", "Dispatch[Units]-3"),
        ("North", "Bag", "[Total Units]"),
        ("North", None, "IF(Dispatch[Rate]==8,BLANK(),Dispatch[Units]-3)"),
        ("North", None, "Dispatch[Units]-3"),
    ]:
        other = '("East","Box")' if depot == "North" else '("North","Bag")'
        pairs = f'("{depot}","{sku}"),{other}' if sku else f'("North","Bag"),("North","Kit"),{other}'
        query = (f'EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],TREATAS({{{pairs}}},'
                 f'Dispatch[Depot],Dispatch[Sku]),"v",IGNORE(MEDIANX(Dispatch,{step})))')
        predicate = f'Dispatch[Depot]=="{depot}"' + (f' && Dispatch[Sku]=="{sku}"' if sku else "")
        value = step.replace("[Total Units]", "CALCULATE(SUM(Dispatch[Units]))")
        bag, root = native(args, f'DEFINE VAR Facts=FILTER(Dispatch,{predicate}) '
                           f'EVALUATE ADDCOLUMNS(Facts,"x",{value}) '
                           f'EVALUATE ROW("m",MEDIANX(Facts,{value}))')
        engine = check(args, counts, "explain", query, depot)
        median, table, child = engine["nodes"][:3]
        assert actual(engine, median["replay"]) == root[0][0]
        check_rows(engine, table, [r[:-1] for r in bag])
        check_rows(engine, child, bag)

    # Neither member of the filtered pair is in the transition key.
    query = ('EVALUATE SUMMARIZECOLUMNS(Dispatch[Depot],TREATAS({("North","Bag"),'
             '("North","Kit"),("East","Kit")},Dispatch[Depot],Dispatch[Sku]),'
             '"v",IGNORE(MEDIANX(VALUES(Dispatch[Rate]),[Total Units])))')
    bag, root = native(args, 'DEFINE VAR Facts=FILTER(Dispatch,Dispatch[Depot]=="North") '
                       'VAR ByRate=GROUPBY(Facts,Dispatch[Rate],"u",SUMX(CURRENTGROUP(),Dispatch[Units])) '
                       'EVALUATE ByRate EVALUATE ROW("m",MEDIANX(ByRate,[u]))')
    engine = check(args, counts, "explain", query, "North")
    median, table, child = engine["nodes"][:3]
    assert actual(engine, median["replay"]) == root[0][0]
    check_rows(engine, table, [r[:-1] for r in bag])
    check_rows(engine, child, bag)


def items(args, counts):
    for fn in ["MINX", "MEDIANX"]:
        for item, op in [("Triple", "*3"), ("Plus", "+5"), ("Overall", "")]:
            for depot in ["East", "North", "Absent"]:
                flt = f'TREATAS({{"{depot}"}},Dispatch[Depot]),'
                query = (f'DEFINE MEASURE Dispatch[Look]={fn}(VALUES(Dispatch[Sku]),[Total Units]-6) '
                         f'EVALUATE SUMMARIZECOLUMNS({flt}TREATAS({{"{item}"}},Scenario[Choice]),'
                         '"v",IGNORE([Look]))')
                # Native SKU groups, no item. Overall removes the depot before grouping.
                domain = "" if item == "Overall" else flt
                bag, root = native(args, f'DEFINE VAR BySku=SUMMARIZECOLUMNS(Dispatch[Sku],{domain}'
                                   '"u",SUM(Dispatch[Units])) EVALUATE ADDCOLUMNS(BySku,"x",[u]-6) '
                                   f'EVALUATE ROW("raw",{fn}(BySku,[u]-6),"applied",{fn}(BySku,[u]-6){op})')
                engine = check(args, counts, "explain", query)
                applied, raw, table, child, units = engine["nodes"][:5]
                assert "SELECTEDMEASURE()" in applied["expression"]
                assert actual(engine, applied["replay"]) == root[0][1]
                assert actual(engine, raw["replay"]) == root[0][0]
                check_rows(engine, table, [r[:1] for r in bag])
                check_rows(engine, child, [(r[0], r[2]) for r in bag])
                check_rows(engine, units, [r[:2] for r in bag])


def variants(args, counts):
    bag, = native(args, "EVALUATE Sample")
    for fn in ["MINX", "MAXX"]:
        for flag in ["TRUE()", "FALSE()"]:
            body = f'{fn}(Sample,IF(Sample[Token]==3,"Z",Sample[Weight]),{flag})'
            query = f'EVALUATE ROW("v",{body})'
            # Blanks, a duplicate and a text value. Only MAXX(TRUE) picks text.
            root, = native(args, query)
            expected = ("string", "Z") if fn == "MAXX" and flag == "TRUE()" else (
                "integer", "1" if fn == "MINX" else "2")
            assert root == [(expected,)]
            engine = check(args, counts, "probe", query, step="Sample")
            check_rows(engine, engine["nodes"][0], bag)


def blanks(args, counts):
    for table, value, cause in [
        ("FILTER(Sample,FALSE())", "Sample[Weight]", "noRows"),
        ("FILTER(Sample,Sample[Token]==2)", "Sample[Weight]", "blankOperand"),
        ("Sample", "BLANK()", "blankOperand"),
        ("Sample", "Sample[Weight]", None),
        ("Sample", "IF(Sample[Token]==3,-5,BLANK())", None),
    ]:
        query = f'EVALUATE ROW("v",MEDIANX({table},{value}))'
        root, bag = native(args, f'{query} EVALUATE ADDCOLUMNS({table},"x",{value})')
        blank = root == [(("blank", None),)]
        assert (not bag) == (cause == "noRows")
        assert (bool(bag) and all(r[-1] == ("blank", None) for r in bag)) == (cause == "blankOperand")
        mixed = blank and cause is None
        engine = check(args, counts, "why_blank", query, status="degraded" if mixed else "ok")
        finding = engine["finding"]
        assert finding["kind"] == ("blank" if blank else "notBlank")
        assert finding.get("cause") == cause and ("gap" in finding) == mixed
        node, = engine["nodes"]
        if cause == "blankOperand":
            check_rows(engine, node, bag)
        else:
            assert actual(engine, node["replay"]) == root[0][0]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", type=int)
    parser.add_argument("--binary", type=Path, default=Path(r"target\release\daxwright.exe"))
    parser.add_argument("--plain", action="store_true", help="No calculation groups; test split filters")
    args = parser.parse_args()
    counts = Counter()
    if args.plain:
        grouped(args, counts)
    else:
        items(args, counts)
        variants(args, counts)
        blanks(args, counts)
    print(counts)
