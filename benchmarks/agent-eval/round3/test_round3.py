"""Offline tests only; the stop test runs Python as a stand-in for the CLI."""

from contextlib import ExitStack, nullcontext
import json
import os
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

from cases import MEASURES, ROOT, assignment, stage
from boundary import guard, server
from lab import Channel, workspace
from oracle import equal, grade, hidden, timings
import spend
from spend import advance, blocks, metrics, MODEL, report, run_until_answer, ARMS


class Controls(unittest.TestCase):
    def test_ledger_holdout_only_preserves_the_two_allowed_physical_names(self):
        with workspace() as work:
            stage(work / "model", "ledger", 123, shifted=True)
            table = (work / "model" / "tables" / "Dispatch.tmdl").read_text()
            query = hidden("ledger", 123, shifted=True)
            for name in ("Posted", "Units", "Lane", "Period"):
                self.assertNotIn(f"column {name}\n", table)
                self.assertNotIn(f"Dispatch[{name}]", query)
            for name in ("Code", "Amount", "HoldoutLane", "HoldoutPeriod", "HoldoutUnits"):
                self.assertIn(f"column {name}\n", table)
                self.assertIn(f"Dispatch[{name}]", query)

    def test_ledger_grade_allows_virtual_columns_and_handles_wide_codes(self):
        key = assignment("ledger", 123)
        codes = ",".join(map(str, key))
        body = ('SUMX(SELECTCOLUMNS(Dispatch, "c", Dispatch[Code], "a", Dispatch[Amount]), '
                f'IF([c] IN {{{codes}}}, -[a], [a]))')
        answers = {label: dict(status="done", edits={"Balance": body}, codes=text)
                   for label, text in [("alias", codes), ("wide", "9"*5000),
                                       ("padded", "+" + "0"*5000 + codes)]}
        result = {"results": [{"columns": ["v"], "rows": [[1]]}], "truncated": False}
        with patch("oracle.model", return_value=nullcontext(("fixture", None))), \
                patch("oracle.connect", return_value=nullcontext(lambda query: result)):
            scores = grade("ledger", 123, answers)
        self.assertTrue(scores["alias"]["passed"], scores["alias"]["errors"])
        self.assertTrue(scores["padded"]["passed"])
        self.assertFalse(scores["wide"]["evidence_passed"])
        self.assertTrue(scores["wide"]["patch_passed"])

    def test_early_launcher_exit_does_not_leave_work_running(self):
        child = ("from pathlib import Path\nimport time\nPath('started').touch()\n"
                 "for _ in range(200):\n"
                 "    if Path('returned').exists(): Path('late').touch(); break\n"
                 "    time.sleep(.01)")
        launcher = ("import subprocess, sys, time\nfrom pathlib import Path\n"
                    f"subprocess.Popen([sys.executable, '-c', {child!r}])\n"
                    "while not Path('started').exists(): time.sleep(.01)")
        with workspace() as work:
            _, failure = run_until_answer([sys.executable, "-c", launcher], work, 5)
            self.assertEqual(failure, "no_submission")
            self.assertTrue((work / "started").exists())
            (work / "returned").touch()
            time.sleep(.2)
            self.assertFalse((work / "late").exists())

    def test_timeout_stops_a_child_ignoring_graceful_shutdown(self):
        child = ("import signal, time; from pathlib import Path; "
                 "signal.signal(getattr(signal, 'SIGBREAK', signal.SIGTERM), signal.SIG_IGN); "
                 "Path('started').touch(); time.sleep(5); Path('late').touch()")
        parent = ("import subprocess, sys, time; "
                  f"subprocess.Popen([sys.executable, '-c', {child!r}]); time.sleep(6)")
        with workspace() as work, patch("spend.time") as clock:
            # Trigger the deadline only once the child installed its signal handler.
            clock.sleep = time.sleep
            clock.monotonic.side_effect = lambda: time.monotonic() + (20 if (work / "started").exists() else 0)
            _, failure = run_until_answer([sys.executable, "-c", parent], work, 10, grace=.1)
            self.assertEqual(failure, "timeout")
            self.assertTrue((work / "started").exists())
            self.assertFalse((work / "late").exists())
            (work / "started").unlink()
            work.rmdir()

    @unittest.skipUnless(os.name == "nt", "Windows job lifetime")
    def test_crashed_runner_closes_the_job(self):
        child = ("import time; from pathlib import Path; Path('started').touch(); "
                 "time.sleep(.8); Path('late').touch()")
        runner = (f"import os, sys, time; sys.path.insert(0, {str(ROOT)!r})\n"
                  "from launcher import launch\nfrom pathlib import Path\n"
                  f"with launch([sys.executable, '-c', {child!r}]):\n"
                  "    while not Path('started').exists(): time.sleep(.01)\n"
                  "    os._exit(3)")
        with workspace() as work:
            proc = subprocess.run([sys.executable, "-c", runner], cwd=work, timeout=10)
            self.assertEqual(proc.returncode, 3)
            time.sleep(1)
            self.assertFalse((work / "late").exists())

    def test_accepted_answer_allows_usage_to_flush(self):
        script = ("import signal, time; from pathlib import Path; "
                  "signal.signal(getattr(signal, 'SIGBREAK', signal.SIGTERM), signal.SIG_IGN); "
                  "Path('answer.json').touch(); time.sleep(1.5); Path('usage.json').touch()")
        with workspace() as work:
            _, failure = run_until_answer([sys.executable, "-c", script], work, 5)
            self.assertIsNone(failure)
            self.assertTrue((work / "usage.json").exists())

    def test_files_gate_stops_before_buying_ledger(self):
        for outcome in ({"patch_passed": True}, {"failure": "no_submission"}):
            with self.subTest(outcome=outcome), workspace() as root:
                def block(root, phase, index, task, arms, seed):
                    self.assertNotEqual(task, "ledger")
                    fields = {} if task == "easy" else outcome
                    if "failure" not in fields:
                        folder = root / phase / f"{index}-{task}-files"
                        folder.mkdir()
                        (folder / "answer.json").write_text('{"edits":{}}')
                    return [dict(task=task, arm="files", index=0, passed="failure" not in fields,
                                 calls={}, failures={}, interrupted=0, seconds=1, partial=True, **fields)]

                with patch.dict(os.environ, EVAL_BINARY=sys.executable), \
                        patch("sys.argv", ["spend.py", "--spend", "files", "--out", str(root)]), \
                        patch("spend.subprocess.check_output", return_value="stub"), \
                        patch("spend.block", side_effect=block):
                    spend.main()
                self.assertFalse(spend.read(root / "files" / "summary.json")["eligible"])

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

            for call_id in ("server", "client"):
                events.extend([
                    {"type": "tool.execution_start", "data": {"toolName": "lab-profile", "toolCallId": call_id}},
                    {"type": "tool.execution_complete", "data": {"success": False, "toolCallId": call_id}},
                ])
            (folder / "events.jsonl").write_text("\n".join(map(json.dumps, events)))
            with (root / "calls.jsonl").open("a") as out:
                print('{"end_ns":456,"bytes":10,"error":true}', file=out)
            row = metrics(root, "daxwright")
            self.assertEqual(row["client_only"], {"profile": 1})
            self.assertEqual(row["failures"], {"profile": 2})

    def test_pairs_keep_failures_out_of_joint_ratios_but_in_costs(self):
        rows = [dict(task="speed", index=i, arm=arm, passed=passed, seconds=seconds,
                     calls={}, failures={}, interrupted=0, partial=True)
                for i, arm, passed, seconds in [(0, "query", True, 20), (0, "daxwright", True, 15),
                                                (1, "query", False, 180), (1, "daxwright", True, 40)]]
        result = report(rows)["speed"]
        self.assertEqual([p["outcome"] for p in result["pairs"]], ["both", "daxwright"])
        self.assertEqual(result["joint_median_ratios"], {"seconds": .75})
        self.assertEqual(result["query"]["per_solve"]["seconds"], 200)
