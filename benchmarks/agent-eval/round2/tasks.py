"""Public trial inputs. Only the staged model and request go to the agent."""

from pathlib import Path
import random
import shutil
import sys

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT.parent / "paired"))
import scenarios


CELLS = [(d, s) for d in ("East", "North", "West") for s in ("Bag", "Box", "Kit")
         if (d, s) != ("East", "Bag")]
GOODS = "SUMX(Dispatch, Dispatch[Units] * Dispatch[Rate])"
MEASURES = {
    "invoice": {
        "Charge A": "SUM(Dispatch[Fee])",
        "Charge B": "SUM(Dispatch[Levy])",
        "Extras": "[Charge A] + [Charge B]",
        "Invoice": "[Goods] + [Extras]",
    },
    "rewrite": {"Reserve": "ROUND([Goods] * 0.07, 0)"},
    "contract": {
        "Recognized": "[Goods]",
        "Statement": "[Recognized] + [Total Units]",
        "License Base": "[Recognized]",
        "License": "SUMX(VALUES(Dispatch[Depot]), MAX(0, [License Base] - 500) * 0.2)",
        "Transfer": "[License] + [License Base] * 0.03",
    },
    "blank": {
        "Band Factor": "SELECTEDVALUE(Dispatch[Band])",
        "Zone Factor": "SELECTEDVALUE(Dispatch[Zone])",
        "Multiplier": "[Band Factor] * [Zone Factor]",
        "Payout": "[Multiplier] * ([Goods] + SUM(Dispatch[Fee]))",
    },
    "easy": scenarios.measures("easy"),
}


def visual(measure):
    return ('EVALUATE SUMMARIZECOLUMNS(TREATAS({"North"},Dispatch[Depot]),'
            'TREATAS({"Kit"},Dispatch[Sku]),"keep",1,"v",[' + measure + '])')


REQUESTS = {
    "invoice": (
        "North Kit is overbilled. One of the two extras is a ticket charge copied onto "
        "each line; the other varies by line and must be added in full. Include each "
        "visible ticket's charge once, even on partial selections. Identify and fix only "
        "the first wrong measure, explain the overcount and report its original North Kit "
        "amount as observed. Visual: " + visual("Invoice")),
    "rewrite": (
        "Our new [Reserve] matches the closing total. Does it match the policy of setting "
        "aside 7% of visible goods per ticket, rounded to whole units per ticket before "
        "adding? Find the depot/SKU with the largest absolute discrepancy (detail cells "
        "only). Report location and signed observed difference (new minus policy), explain "
        "it and repair [Reserve]. Empty selections should stay blank."),
    "contract": (
        "Change [Recognized] to include the cleared adjustment on every line, even those "
        "with zero units. The import lost the labels: one of Fee and Levy is cleared, "
        "the other is pending. The cleared column sums to {ledger} for East Kit. "
        "[Statement] follows the new basis. Keep the old license base, license and transfer "
        "contracts exactly, everywhere. Explain the impact and report the original "
        "North Kit [Transfer] as observed."),
    "blank": (
        "Why is North Kit payout blank? We expect one band and one zone. Zero-unit admin "
        "lines carry a placeholder in just one of those fields. Fix only the offending "
        "factor: determine it from non-admin lines in view, leaving the other factor on "
        "all rows. No value or a real mix must still give blank. Retain every fee in the "
        "payout. Explain where the blank originates and report the sum of North Kit "
        "admin fees as observed. Visual: " + visual("Payout")),
    "easy": scenarios.REQUESTS["easy"],
}


def rows(task, shifted):
    rng = random.Random(8331 + int(shifted))
    result = []
    for i, (depot, sku) in enumerate(CELLS):
        for j in range(6):
            levy = rng.randint(2, 13)
            for k in range(2 + j % 3):
                admin = k == 0 and j % 2 == 0
                units = 0 if admin else rng.randint(1, 8)
                band = 9 if admin else 1 + (i % 3) + int(i == 1 and j == 0)
                zone = 1 + i // 3 + int(i == 5 and admin)
                result.append((depot, sku, 1000 + i * 10 + j, units, rng.randint(4, 27),
                               rng.randint(1, 12), levy if task == "invoice" else rng.randint(1, 12),
                               band, zone))
    rng.shuffle(result)
    return result


def stage(folder, task, shifted=False):
    if task == "easy":
        scenarios.stage(folder, task, shifted)
        return
    (folder / "tables").mkdir(parents=True)
    for name in ("database.tmdl", "model.tmdl"):
        shutil.copyfile(scenarios.LAB / name, folder / name)
    fields = "Depot Sku Ticket Units Rate Fee Levy Band Zone".split()
    text = "table Dispatch\n"
    for name, expr in ({"Total Units": "SUM(Dispatch[Units])", "Goods": GOODS}
                       | MEASURES[task]).items():
        text += f"\n\tmeasure '{name}' = {expr}\n"
    types = []
    for field in fields:
        kind = "string" if field in ("Depot", "Sku") else "int64"
        text += (f"\n\tcolumn {field}\n\t\tdataType: {kind}\n\t\tisNameInferred\n"
                 f"\t\tsourceColumn: [{field}]\n")
        types.append(f'"{field}", ' + ("STRING" if kind == "string" else "INTEGER"))
    lines = [f'{{ "{d}", "{s}", ' + ", ".join(map(str, values)) + " }"
             for d, s, *values in rows(task, shifted)]
    text += ("\n\tpartition Dispatch = calculated\n\t\tmode: import\n\t\tsource =\n"
             "\t\t\tDATATABLE (" + ", ".join(types) + ", {\n\t\t\t\t"
             + ",\n\t\t\t\t".join(lines) + "\n\t\t\t})\n")
    (folder / "tables" / "Dispatch.tmdl").write_text(text, encoding="utf-8")


def prompt(task, guided=False):
    request = REQUESTS[task]
    if task == "contract":
        request = request.format(ledger=sum(r[5] for r in rows(task, False) if r[:2] == ("East", "Kit")))
    if guided:
        request += (
            "\nUse the debugger: after run, explain a surprising visual cell and probe "
            "a relevant node from its path; use why_blank on a blank. For rewrites or "
            "changed callers use equiv then diverge on a difference. Check gaps with DAX.")
    return (request + "\nUse only the lab tools and synthetic model. Editable measures: "
            + ", ".join(MEASURES[task])
            + ". Use draft once per changed measure (measure name and DAX body), repeat "
            "to revise. The live model stays original. Finish with submit exactly once; "
            "only that frozen patch counts. Use done if ready or unsure if in doubt. "
            "Both can pass. Stop after a successful submit.")
