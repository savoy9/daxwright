"""Offline tests only; the stop test runs Python as a stand-in for the CLI."""

from contextlib import ExitStack
import json
import os
import subprocess
import sys
import unittest

from cases import MEASURES, ROOT, stage
from boundary import guard, server
from lab import Channel, workspace
from oracle import equal, timings
from spend import advance, blocks, metrics, MODEL, report, run_until_answer, ARMS


class Controls(unittest.TestCase):
    def test_sources_are_not_staged(self):
        with workspace() as tmp:
            for task in MEASURES:
                stage(tmp / task, task)
                stage(tmp / (task + "-live"), task, 100)
                table = "tables/Dispatch.tmdl"
                public = (tmp / task / table).read_text()
                private = (tmp / (task + "-live") / table).read_text()
                self.assertEqual(public, private.split("\n\tpartition")[0])
                self.assertNotIn("GENERATESERIES", public)
        for text in ("EVALUATE\nINFO.PARTITIONS()", "USERPRINCIPALNAME()"):
            with self.assertRaises(ValueError):
                guard({"equiv": {"left": text}})
        guard({"query": "DEFINE MEASURE Dispatch[X]=1 EVALUATE {[X]}"})

    def test_replacement_is_not_a_second_edit(self):
        with workspace() as work, ExitStack() as stack:
            stage(work / "definition", "speed")
            client = Channel(stack, server("files", "speed"), cwd=work)
            client.call("draft", measure="Load A", body="0")
            client.call("draft", measure="Load B", body="1")
            self.assertIn(MEASURES["speed"]["Load A"], client.call("read", file="tables/Dispatch.tmdl"))
            with self.assertRaises(ValueError):
                client.call("submit", status="done")
            client.call("submit", status="unsure", explanation="Not enough evidence.")
            self.assertEqual({"Load B": "1"}, json.loads((work / "answer.json").read_text())["edits"])
            with self.assertRaises(ValueError):
                client.call("draft", measure="Load B", body="2")

    def test_stop_before_another_turn(self):
        with workspace() as work:
            stage(work / "definition", "easy")
            script = f"""
import sys, os
sys.path.insert(0, {str(ROOT)!r})
from boundary import server, lab
from pathlib import Path
with lab.ExitStack() as stack:
    client = lab.Channel(stack, server("files", "easy"))
    client.call("draft", measure="Volume", body="SUM(Dispatch[Units])")
    client.call("submit", status="done")
    Path("extra-turn").touch()
"""
            elapsed, failure = run_until_answer([sys.executable, "-c", script], work, 10,
                                                env=dict(os.environ, EVAL_STOP_ON_SUBMIT="1"),
                                                stderr=subprocess.DEVNULL)
            self.assertIsNone(failure)
            self.assertLess(elapsed, 10)
            self.assertFalse((work / "extra-turn").exists())
            self.assertEqual(json.loads((work / "answer.json").read_text())["status"], "done")
            self.assertEqual(len((work / "calls.jsonl").read_text().splitlines()), 4)

    def test_ledger_grades_wrong_integers_but_rejects_malformed_lists(self):
        with workspace() as work, ExitStack() as stack:
            stage(work / "definition", "ledger")
            client = Channel(stack, server("files", "ledger"), cwd=work)
            client.call("draft", measure="Balance", body="0")
            fields = {"status": "unsure", "explanation": "No observations."}
            for codes in ("1,,2", "3.5", "1,", "1 2"):
                with self.assertRaisesRegex(ValueError, "comma-separated"):
                    client.call("submit", codes=codes, **fields)
            self.assertFalse((work / "answer.json").exists())
            codes = "100, -2000, +3, 0, 100"
            client.call("submit", codes=codes, **fields)
            self.assertEqual(json.loads((work / "answer.json").read_text())["codes"], codes)

    def test_draft_and_submit_errors_identify_the_field_to_correct(self):
        with workspace() as work, ExitStack() as stack:
            stage(work / "definition", "speed")
            client = Channel(stack, server("files", "speed"), cwd=work)
            with self.assertRaisesRegex(ValueError, "body"):
                client.call("draft", measure="Load A")
            with self.assertRaisesRegex(ValueError, "6000"):
                client.call("draft", measure="Load A", body="1" * 6001)
            client.call("draft", measure="Load A", body="0")
            with self.assertRaisesRegex(ValueError, "done or unsure"):
                client.call("submit", status="ready", explanation="Test")
            with self.assertRaisesRegex(ValueError, "explanation"):
                client.call("submit", status="done", explanation=" ")
            client.call("submit", status="done", explanation="Test")

    def test_exact_hidden_outputs_and_noise(self):
        expected = [{"columns": ["card", "v"], "rows": [[1, None], [2, 10000000000]]}]
        for value in (0, False, ""):
            actual = {"truncated": False, "results": json.loads(json.dumps(expected))}
            actual["results"][0]["rows"][0][1] = value
            self.assertEqual(equal(expected, actual), "value")
        actual["results"][0]["rows"] = [[1, None], [2, 10000000001]]
        self.assertEqual(equal(expected, actual), "value")
        self.assertTrue(timings([400]*7, [25]*7)["fast"])
        self.assertFalse(timings([400]*7, [25]*5 + [401]*2)["fast"])
        self.assertFalse(timings([100, 110, 120, 300, 500, 510, 520], [50]*7)["fast"])

    def test_stage_gates(self):
        self.assertEqual([3, 6, 16], [sum(len(a) for _, _, a in blocks(p))
                                      for p in ("files", "compare", "repeat")])
        rows = [dict(task="easy", passed=True), dict(task="speed", passed=False),
                dict(task="ledger", passed=False)]
        self.assertTrue(advance("files", rows))
        rows[1]["patch_passed"] = True
        self.assertFalse(advance("files", rows))
        rows[1]["passed"] = True
        self.assertFalse(advance("compare", rows))
        self.assertTrue(advance("compare", rows + [dict(task="ledger", passed=True)]))

    def test_interrupted_counters_are_not_imputed(self):
        with workspace() as root:
            folder = root / "home" / "session-state" / "trial"
            folder.mkdir(parents=True)
            tools = [{"name": "lab-" + t} for t in ARMS["daxwright"]]
            events = [{"type": "session.tool_baseline", "data": {"tools": tools}},
                      {"type": "session.usage_record", "data": {"usage": {
                          "model": MODEL, "duration": 99, "inputTokens": 16, "outputTokens": 2}}}]
            (folder / "events.jsonl").write_text("\n".join(map(json.dumps, events)))
            (root / "calls.jsonl").write_text('{"name":"profile","start_ns":123}\n')
            row = metrics(root, "daxwright")
            self.assertTrue(row["partial"])
            self.assertIsNone(row["nano_aiu"])
            self.assertEqual((row["input"], row["output"], row["interrupted"]), (16, 2, 1))

    def test_pairs_keep_failures_out_of_joint_ratios_but_in_costs(self):
        rows = [dict(task="speed", index=i, arm=arm, passed=passed, seconds=seconds,
                     calls={}, failures={}, interrupted=0, partial=True)
                for i, arm, passed, seconds in [(0, "query", True, 20), (0, "daxwright", True, 15),
                                                (1, "query", False, 180), (1, "daxwright", True, 40)]]
        result = report(rows)["speed"]
        self.assertEqual([p["outcome"] for p in result["pairs"]], ["both", "daxwright"])
        self.assertEqual(result["joint_median_ratios"], {"seconds": .75})
        self.assertEqual(result["query"]["per_solve"]["seconds"], 200)
