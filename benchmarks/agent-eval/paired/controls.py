"""Trusted interventions. Wrong fixes name the output that must catch them."""

CASES = {
    "allocate": {
        "good": {"Sponsored Units": (
            "SUMX(VALUES(Dispatch[Depot]), VAR n = [Total Units] "
            "VAR pool = CALCULATE([Total Units], ALLSELECTED(Dispatch[Sku])) "
            "RETURN DIVIDE(n, pool, 0) * MIN(5, pool))"
        )},
        "alternative": {"Sponsored Units": (
            "SUMX(VALUES(Dispatch[Depot]), "
            "VAR pool = CALCULATE(SUM(Dispatch[Units]), ALLSELECTED(Dispatch[Sku])) "
            "RETURN [Total Units] * IF(pool > 5, 5 / pool, 1))"
        )},
        "fresh_cap": {"Sponsored Units": "SUMX(VALUES(Dispatch[Depot]), MIN(5, [Total Units]))"},
        "ignore_slicer": {"Sponsored Units": (
            "SUMX(VALUES(Dispatch[Depot]), "
            "VAR pool = CALCULATE([Total Units], REMOVEFILTERS(Dispatch[Sku])) "
            "RETURN [Total Units] * IF(pool > 5, 5 / pool, 1))"
        )},
    },
    "visual": {
        "good": {"Qualifying Sales": 'CALCULATE([Billed], KEEPFILTERS(Dispatch[Sku] <> "Kit"))'},
        "alternative": {"Qualifying Sales": (
            'SUMX(FILTER(Dispatch, Dispatch[Sku] <> "Kit"), '
            'Dispatch[Rate] * Dispatch[Units] + Dispatch[Fee])'
        )},
        "overwrite": {"Qualifying Sales": 'CALCULATE([Billed], Dispatch[Sku] <> "Kit")'},
        "card_only": {"Qualifying Sales": 'IF(SELECTEDVALUE(Dispatch[Sku]) <> "Kit", [Billed])'},
    },
    "callers": {
        "good": {"Billable": "[Billed]", "Ledger": "SUMX(Dispatch, Dispatch[Rate] * Dispatch[Units])"},
        "alternative": {
            "Billable": "SUMX(Dispatch, Dispatch[Rate] * Dispatch[Units] + Dispatch[Fee])",
            "Ledger": "[Billable] - SUM(Dispatch[Fee])",
        },
        "unchanged_contract_code": {"Billable": "[Billed]"},
        "omit_zero": {"Billable": "CALCULATE([Billed], KEEPFILTERS(Dispatch[Units] > 0))",
                      "Ledger": "SUMX(Dispatch, Dispatch[Rate] * Dispatch[Units])"},
    },
    "catalog": {
        "good": {"Recovery Ratio": (
            'DIVIDE(SUMX(Dispatch, Dispatch[Units] * SWITCH(Dispatch[Depot], '
            '"East", [2714 Approved Net Credit], "North", [6131 Approved Net Credit], '
            '"West", [3424 Approved Net Credit])), [Billed])'
        )},
        "alternative": {"Recovery Ratio": (
            'DIVIDE(SUMX(VALUES(Dispatch[Depot]), SWITCH(Dispatch[Depot], '
            '"East", [2714 Approved Credit Total], "North", [6131 Approved Credit Total], '
            '"West", [3424 Approved Credit Total])), [Billed])'
        )},
        "retired": {"Recovery Ratio": (
            'DIVIDE(SUMX(VALUES(Dispatch[Depot]), SWITCH(Dispatch[Depot], '
            '"East", [2180 Approved Credit Total], "North", [6131 Approved Credit Total], '
            '"West", [3424 Approved Credit Total])), [Billed])'
        )},
        "average": {"Recovery Ratio": (
            'AVERAGEX(VALUES(Dispatch[Depot]), DIVIDE(SWITCH(Dispatch[Depot], '
            '"East", [2714 Approved Credit Total], "North", [6131 Approved Credit Total], '
            '"West", [3424 Approved Credit Total]), [Billed]))'
        )},
    },
    "easy": {
        "good": {"Handling Fees": "SUM(Dispatch[Fee])"},
        "alternative": {"Handling Fees": "SUMX(Dispatch, Dispatch[Fee])"},
        "count": {"Handling Fees": "COUNT(Dispatch[Fee])"},
        "fill": {"Handling Fees": "COALESCE(SUM(Dispatch[Fee]), 0)"},
    },
}

OUTPUTS = {
    "allocate": ["Sponsored Units"],
    "visual": ["Qualifying Sales", "Rebate", "Invoice"],
    "callers": ["Billable", "Royalty", "Settlement"],
    "catalog": ["Recovery Ratio"],
    "easy": ["Handling Fees"],
}

# First differing output, context and reason. Never accept rejection as a counterexample.
FAILURES = {
    "fresh_cap": ("Sponsored Units", "matrix", "wrong_value"),
    "ignore_slicer": ("Sponsored Units", "slicer", "wrong_value"),
    "overwrite": ("Qualifying Sales", "matrix", "wrong_value"),
    "card_only": ("Qualifying Sales", "matrix", "wrong_value"),
    "unchanged_contract_code": ("Royalty", "matrix", "wrong_value"),
    "omit_zero": ("Billable", "matrix", "wrong_value"),
    "retired": ("Recovery Ratio", "matrix", "wrong_value"),
    "average": ("Recovery Ratio", "matrix", "wrong_value"),
    "count": ("Handling Fees", "matrix", "wrong_value"),
    "fill": ("Handling Fees", "empty", "wrong_blank"),
}
