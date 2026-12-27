"""One synthetic model per request. No hidden queries or answers here."""

from pathlib import Path
import random
import re
import shutil


LAB = Path(__file__).resolve().parents[1] / "DispatchLab.SemanticModel" / "definition"
VISUAL = ('EVALUATE SUMMARIZECOLUMNS(TREATAS({"North"},Dispatch[Depot]),'
          'TREATAS({"Kit"},Dispatch[Sku]),"Invoice",[Invoice])')
REQUESTS = {
    "allocate": (
        "Write [Sponsored Units]. Each depot has five free units, capped at actual units "
        "for the products selected in the slicer. Allocate that depot's free units pro rata "
        "by units across those products. A matrix SKU row shows its share, not a fresh "
        "allowance. Add contributions across depots, respecting depot filters. Don't round. "
        "Zero-unit lines get zero; no dispatches in the cell means blank."
    ),
    "visual": (
        "Why does the North Kit invoice include a rebate? We add 10% of non-Kit billings "
        "in view to the full bill. No eligible lines means a blank rebate. Find and fix "
        "the single upstream measure that first goes wrong, not the invoice or a downstream "
        "symptom. Explain the filter mistake and give the faulty measure's numeric value "
        f"before the fix (observed). Here is the visual query: {VISUAL}"
    ),
    "callers": (
        "Change [Billable] from merchandise only to include all handling fees, even on "
        "zero-unit lines. The existing royalty and settlement contracts must NOT change "
        "anywhere, including at totals and empty intersections. Update any affected "
        "measures as needed; leave unrelated measures alone."
    ),
    "catalog": (
        "Fill in [Recovery Ratio] on Dispatch. For each depot in view use its current "
        "routing entry to find the approved recovery schedule. Multiply that schedule's "
        "net credit per unit by the depot's units in view. Report the sum of those credits "
        "as a fraction of the total billed amount in view, not an average of ratios. Keep "
        "all SKU filters. Blank if there is no bill. Reference the approved measures so "
        "that future schedule changes flow through; don't hardcode rates."
    ),
    "easy": (
        "Fix [Handling Fees]. It counts charges instead of summing them. Include every "
        "dispatch line, even zero-unit lines, and leave an empty card blank."
    ),
}


def measures(task):
    return {
        "allocate": {"Sponsored Units": "BLANK()"},
        "visual": {
            "Qualifying Sales": 'CALCULATE([Billed], Dispatch[Sku] <> "Kit")',
            "Credit Base": "[Qualifying Sales] * 0.1",
            "Rebate": "ROUND([Credit Base], 2)",
            "Invoice": "[Billed] + [Rebate]",
        },
        "callers": {
            "Billable": "SUMX(Dispatch, Dispatch[Rate] * Dispatch[Units])",
            "Ledger": "[Billable]",
            "Royalty": "SUMX(VALUES(Dispatch[Depot]), MAX(0, [Ledger] - 40) * 0.2)",
            "Settlement": "[Royalty] + SUM(Dispatch[Fee])",
        },
        "catalog": {"Recovery Ratio": "BLANK()"},
        "easy": {"Handling Fees": "COUNT(Dispatch[Fee])"},
    }[task]


def validate(edits, allowed):
    if not isinstance(edits, dict) or not edits or not edits.keys() <= allowed.keys():
        raise ValueError("Use only editable measure names without brackets.")
    for body in edits.values():
        if not isinstance(body, str) or not body.strip() or len(body) > 6000 or re.search(
                r"[\x00-\x1f]|\b(define|evaluate|measure|table|function|column)\b|//|--|/\*",
                body, re.I):
            raise ValueError("Supply a single-line DAX expression without comments or declarations.")


def schedules(folder, shifted):
    rng = random.Random(627)
    labels = rng.sample(range(1000, 9999), 96)
    routes = {"East": 21, "North": 70, "West": 43}
    routing = "".join(
        f"\n\t/// {depot} routing: current schedule {labels[i]}, retired {labels[i-1]}."
        f"\n\tmeasure '{depot} Schedule' = {labels[i]}\n" for depot, i in routes.items())
    with (folder / "model.tmdl").open("a", encoding="utf-8") as model:
        for i, label in enumerate(labels):
            name = f"Schedule{label}"
            model.write(f"\nref table {name}\n")
            rate = rng.randint(8, 99) + (i + 1 if shifted else 0)
            text = f"table {name}\n"
            for tier in ("Draft", "Legacy", "Forecast", "Approved"):
                prefix = f"{label} {tier}"
                text += (
                    f"\n\tmeasure '{prefix} Gross' = MAX({name}[Cents]) + {rng.randrange(10)}\n"
                    f"\n\tmeasure '{prefix} Reserve' = {rng.randrange(1, 6)}\n"
                    f"\n\tmeasure '{prefix} Net Credit' = ([{prefix} Gross] - [{prefix} Reserve]) / 100\n"
                    f"\n\tmeasure '{prefix} Credit Total' = [{prefix} Net Credit] * [Total Units]\n"
                )
            text += (
                "\n\tcolumn Cents\n\t\tdataType: int64\n\t\tisNameInferred\n\t\tsourceColumn: [Cents]\n"
                f"\n\tpartition {name} = calculated\n\t\tmode: import\n"
                f'\t\tsource = DATATABLE("Cents", INTEGER, {{{{{rate}}}}})\n'
            )
            (folder / "tables" / f"{name}.tmdl").write_text(text, encoding="utf-8")
    return routing


def stage(folder, task, shifted=False):
    (folder / "tables").mkdir(parents=True)
    for path in ("database.tmdl", "model.tmdl", "tables/Dispatch.tmdl"):
        shutil.copyfile(LAB / path, folder / path)
    table = folder / "tables" / "Dispatch.tmdl"
    text = table.read_text(encoding="utf-8")
    if shifted:
        text = text.replace("4, 12, 2", "1, 17, 7").replace("3, 9, 4", "9, 6, 1")
        text = text.replace("1, 10, 1", "6, 10, 4").replace("2, 8, 2", "4, 7, 3")
    if task == "catalog":
        text += schedules(folder, shifted)
    for name, expr in measures(task).items():
        text += f"\n\tmeasure '{name}' = {expr}\n"
    table.write_text(text, encoding="utf-8")
