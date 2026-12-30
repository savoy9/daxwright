"""Round three inputs. Only schema, original measures and prompt cross the lab boundary."""

from pathlib import Path
import random
import shutil
import sys

ROOT = Path(__file__).resolve().parent
sys.path[1:1] = [str(ROOT.parent / "round2"), str(ROOT.parent / "paired")]
import scenarios


FIELDS = "ABCDEF"
ROWS = {"speed": 3_000_017, "ledger": 1_000_003, "easy": 1_000_003}
MEASURES = {
    "speed": {
        f"Load {f}": f"CALCULATE(SUM(Dispatch[Units]), FILTER(VALUES(Dispatch[{f}]), "
                     f"ROUND(Dispatch[{f}] / 1000, 0) >= 500))"
        for f in FIELDS
    },
    "ledger": {"Balance": "SUM(Dispatch[Amount])"},
    "easy": {"Volume": "COUNT(Dispatch[Units])"},
}


def visual(names):
    return 'EVALUATE SUMMARIZECOLUMNS(Dispatch[Lane], ' + ", ".join(
        f'"{m}", [{m}]' for m in names) + ")"


REPORT = visual(MEASURES["speed"])
REQUEST = {
    "speed": "This report is slow. Change exactly ONE measure to at least halve warm "
             "query time without changing any result under any filters (including blanks). "
             "Explain the bottleneck and why your rewrite is equivalent. Report: " + REPORT,
    "ledger": "Repair [Balance]. Dispatch[Amount] has the wrong sign for a fixed set of "
              "event codes. Dispatch[Posted] is the authoritative signed amount for period 1 "
              "only; it is missing in all other periods. Infer the rule from the reconciliation "
              "and apply it to Amount in every period, including future ones. Use only Code "
              "and Amount in the measure. Keep all filters and blank on empty. Report codes: "
              "the distinct integer Code values needing sign reversal, comma-separated. "
              "Explain how you identified them.",
    "easy": "Fix [Volume] to sum Dispatch[Units] across all visible rows. Keep empty cards blank.",
}


def prompt(task):
    return (REQUEST[task] + "\nUse only the lab tools. Editable: " + ", ".join(MEASURES[task])
            + ". Draft one replacement DAX body (no assignment or comments); draft again to "
            "revise. The live model stays original. Call submit exactly once to freeze the last "
            "draft. Choose done if ready or unsure if in doubt. Either can pass.")


def assignment(task, seed):
    rng = random.Random(seed)
    if task == "speed":
        return rng.choice(FIELDS)
    if task == "ledger":
        return sorted(rng.sample(range(1, 33), 5))
    return None


def columns(task, seed, shifted):
    rng = random.Random(seed + int(shifted))
    count = ROWS[task]
    offset = rng.randrange(count)
    result = {"Lane": f"MOD([Value]+{offset},7)+1", "Units": f"MOD([Value]+{offset},13)"}
    key = assignment(task, seed)
    if task == "speed":
        result["Units"] += "+1"
        for f in FIELDS:
            stride = rng.randrange(1, count)
            val = f"MOD([Value]*{stride}+{offset},{count})"
            if f != key:
                val = f"MOD([Value]*{1 + stride % 100}+{offset},101)*10000"
            result[f] = val
    elif task == "ledger":
        code = f"MOD([Value]+{offset},32)+1"
        period = f"MOD(QUOTIENT([Value]+{offset},32),12)+1"
        amount = f"MOD([Value]*37+{offset},1999)-999"
        codes = ", ".join(map(str, key))
        result.update(Code=code, Period=period, Amount=amount,
                      Posted=f"IF({period}=1, IF(({code}) IN {{{codes}}}, -({amount}), {amount}))")
    return result


def holdout_names(task, shifted):
    # Let the engine bind virtual columns normally, but make any dependency on
    # a forbidden physical column fail to bind on the second grading version.
    if task != "ledger" or not shifted:
        return {}
    return {name: "Holdout" + name for name in columns(task, 0, False)
            if name not in ("Code", "Amount")}


def stage(folder, task, seed=None, shifted=False):
    """The helper receives a calculated Import partition; agents get no partition source."""
    (folder / "tables").mkdir(parents=True)
    for name in ("database.tmdl", "model.tmdl"):
        shutil.copyfile(scenarios.LAB / name, folder / name)
    cols = columns(task, seed if seed is not None else 0, shifted)
    names = holdout_names(task, shifted)
    cols = {names.get(name, name): body for name, body in cols.items()}
    text = "table Dispatch\n"
    for name, body in MEASURES[task].items():
        text += f"\n\tmeasure '{name}' = {body}\n"
    for name in cols:
        text += (f"\n\tcolumn {name}\n\t\tdataType: int64\n\t\tisNameInferred\n"
                 f"\t\tsourceColumn: [{name}]\n")
    if seed is not None:
        fields = ", ".join(f'"{name}", {expr}' for name, expr in cols.items())
        text += ("\n\tpartition Dispatch = calculated\n\t\tmode: import\n"
                 f"\t\tsource = SELECTCOLUMNS(GENERATESERIES(1,{ROWS[task]}), {fields})\n")
    (folder / "tables" / "Dispatch.tmdl").write_text(text, encoding="utf-8")
