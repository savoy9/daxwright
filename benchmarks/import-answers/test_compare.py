import unittest

from compare import compare


def table(kind, *values):
    return {"results": [{"columns": ["[v]"], "types": [kind], "rows": [[v] for v in values]}]}


class ReplayTests(unittest.TestCase):
    def test_midnight_tick_rolls_into_the_next_day(self):
        ref = table("DateTime", "2027-01-01 00:00:00")
        self.assertEqual(compare(ref, table("TIMESTAMP", "2026-12-31 23:59:59.999999"), True), "match")
        self.assertEqual(compare(ref, table("TIMESTAMP", "2026-12-31 23:59:59.998000"), True), "value")

    def test_cast_uses_reference_type_and_keeps_exact_numbers(self):
        ref = table("Double", "2", "1.01000000001")
        got = table("VARIANT", {"type": "BIGINT", "text": "2"}, {"type": "DECIMAL(19,4)", "text": "1.01"})
        self.assertEqual(compare(ref, got, True), "match")
        self.assertEqual(compare(ref, got, True, exact=True), "value")
        self.assertEqual(compare(table("Int64", "3"), table("DOUBLE", "2.9999999999999996"), True), "match")
        for target, answer, source, result in [
            ("Int64", "9007199254740993", "DOUBLE", "9007199254740992"),
            ("Double", "9007199254740992", "BIGINT", "9007199254740993"),
            ("Decimal", "900719925474099.1234", "DECIMAL(19,4)", "900719925474099.1235"),
            ("Decimal", "1.2345", "DOUBLE", "1.23451"),
            ("Double", "1.0", "DOUBLE", "1.00001"),
        ]:
            with self.subTest(target=target, result=result):
                self.assertEqual(compare(table(target, answer), table(source, result), True), "value")

    def test_blanks_specials_and_multiplicity(self):
        blank = table("String", "", None, None)
        self.assertEqual(compare(blank, table("VARCHAR", None, "", ""), False), "value")
        self.assertEqual(compare(blank, table("VARCHAR", None, None, ""), False), "match")
        self.assertNotEqual(compare(blank, table("VARCHAR", None, None, ""), True), "match")
        for v in ["NaN", "Infinity", "-Infinity"]:
            self.assertEqual(compare(table("Double", v), table("DOUBLE", v), True), "match")
            self.assertEqual(compare(table("Double", v), table("VARCHAR", v), True), "value")

    def test_unordered_close_rows_can_require_reassigning_an_exact_match(self):
        ref = table("Double", "0.000000001", "0")
        got = table("DOUBLE", "0.000000001", "0.000000002")
        self.assertEqual(compare(ref, got, False), "match")
        self.assertEqual(compare(ref, got, True), "value")

    def test_errors_and_subtotals_are_not_waived(self):
        error = {"error": "expected DAX error"}
        self.assertEqual(compare(error, table("BIGINT", None), True), "missing error")
        self.assertEqual(compare(error, {"refused": "INPUT: unsupported"}, True), "refused")
        self.assertEqual(compare(error, {"refused": "DAX: invalid date"}, True), "error")
        self.assertEqual(compare(table("String", "Red", None), table("VARCHAR", "Red", ""), False), "value")
