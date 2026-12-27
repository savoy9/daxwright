from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import grading
import scripted
import trials
from lab import ARMS, Channel, server
from tasks import prompt, stage


class Controls(unittest.TestCase):
    def test_replay_and_files_witnesses(self):
        data = grading.load()
        for task, record in data["tasks"].items():
            with tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp) / "definition"
                stage(folder, task)
                answer, calls, _ = scripted.route(folder, None, "files", task, "correct")
                self.assertEqual(calls, record["calls"]["files"]["correct"])
                self.assertTrue(grading.score(task, answer, record["evidence"], set())["passed"])
                if task != "easy":
                    answer["observed"] += 1
                    verdict = grading.score(task, answer, record["evidence"], set())
                    self.assertTrue(verdict["patch_passed"])
                    self.assertFalse(verdict["passed"])
        fixture = data["tasks"]["contract"]["fixtures"][1]
        fixture["leak"] = fixture["correct"]
        with self.assertRaisesRegex(ValueError, "contract/leak"):
            grading.verify(data)

    def test_regression_is_distinct_from_target_failure(self):
        record = grading.load()["tasks"]["contract"]
        for fixture in record["fixtures"]:
            errors = grading.differences("contract", fixture["correct"], fixture["leak"])
            self.assertNotIn("Recognized", errors)
            self.assertTrue({"License Base", "License", "Transfer"} <= errors)

    def test_wrong_evidence_and_downstream_mask_do_not_pass(self):
        answer = {"status": "done", "observed": 5, "explanation": "mixed band",
                  "edits": {"Payout": "0"}}
        self.assertFalse(grading.score("blank", answer, {"observed": 5}, set())["passed"])
        answer.update(edits={"Reserve": "1"}, location="West/Kit")
        evidence = {"location": "North/Kit", "observed": 5}
        self.assertFalse(grading.score("rewrite", answer, evidence, set())["passed"])


class Submissions(unittest.TestCase):
    def test_typed_drafts_are_local_revisable_and_not_final(self):
        with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
            folder = Path(tmp)
            stage(folder / "definition", "contract")
            client = Channel(stack, server("files", "contract"), cwd=tmp)
            spec = {t["name"]: t["inputSchema"] for t in client.tools}
            self.assertEqual(spec["draft"]["required"], ["measure", "body"])
            self.assertEqual(spec["submit"]["required"], ["status", "observed", "explanation"])
            answer = folder / "answer.json"
            final = dict(status="unsure", observed=10, explanation="license basis")
            with self.assertRaisesRegex(ValueError, "before submit"):
                client.call("submit", **final)
            for args, message in [({"edits": "{}"}, "measure, body"),
                                  ({"measure": "Other", "body": "1"}, "choose"),
                                  ({"measure": "Recognized", "body": "{}"}, "DAX"),
                                  ({"measure": "Recognized", "body": "1\nmeasure X=1"}, "declarations")]:
                with self.assertRaisesRegex(ValueError, message):
                    client.call("draft", **args)
            client.call("draft", measure="Recognized", body="1")
            client.call("draft", measure="License Base", body="[Goods]")
            client.call("draft", measure="Recognized", body="[Goods] +\nSUM(Dispatch[Fee])")
            for observed in ("10", True, float("inf")):
                with self.assertRaisesRegex(ValueError, "number"):
                    client.call("submit", **(final | {"observed": observed}))
            self.assertFalse(answer.exists())
            with self.assertRaisesRegex(ValueError, "unavailable"):
                client.call("query", query="EVALUATE Dispatch")
            text = client.call("read", file="tables/Dispatch.tmdl")
            self.assertIn("measure 'Recognized' = [Goods] + SUM(Dispatch[Fee])", text)
            client.call("submit", **final)
            with self.assertRaisesRegex(ValueError, "Already"):
                client.call("draft", measure="Recognized", body="0")
            with self.assertRaisesRegex(ValueError, "Already"):
                client.call("submit", **final)
            self.assertEqual(json.loads(answer.read_text())["edits"], grading.CORRECT["contract"])

    def test_separate_guidance_same_natural_prompt_and_budget(self):
        prompts = []

        def fake(cmd, **options):
            work = Path(options["cwd"])
            lab = json.loads((work / "mcp.json").read_text())["mcpServers"]["lab"]
            arm = lab["args"][1]
            self.assertEqual(lab["tools"], list(ARMS[arm]))
            self.assertIn("--available-tools=" + ",".join("lab-" + t for t in ARMS[arm]), cmd)
            self.assertNotIn("save", lab["tools"])
            self.assertEqual("EVAL_WORKSPACE" in options["env"], arm != "files")
            self.assertEqual("EVAL_BINARY" in options["env"], arm == "daxwright")
            self.assertEqual(options["timeout"], 180)
            prompts.append(cmd[-1])
            (work / "ready").touch()
            return subprocess.CompletedProcess(cmd, 0)

        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, EVAL_WORKSPACE="fake",
                                                               EVAL_BINARY="fake"), \
                patch("pilot.execute", fake), patch("trials.telemetry", return_value={}):
            folder = Path(tmp) / "definition"
            stage(folder, "blank")
            for phase, arms in trials.STAGES.items():
                for arm in arms:
                    output = Path(tmp) / f"{phase}-{arm}"
                    trials.agent(folder, "blank", arm, "target", output, phase)
                    result = json.loads((output / "run.json").read_text())
                    self.assertEqual(result["failure"], "no_submission")
            self.assertEqual(prompts[:3], [prompt("blank")] * 3)
            self.assertIn("why_blank", prompts[-1])
            self.assertNotIn("why_blank", prompts[0])


class Telemetry(unittest.TestCase):
    def test_measure_server_and_api_time_without_double_counting_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            output = folder / "out"
            home = output / "home" / "session-state" / "session"
            home.mkdir(parents=True)
            events = [
                ("tool.execution_start", {"toolCallId": "d", "mcpToolName": "draft"}),
                ("tool.execution_complete", {"toolCallId": "d", "success": False}),
                ("session.usage_record", {"usage": {"model": trials.MODEL, "duration": 30,
                    "inputTokens": 110, "outputTokens": 8, "aiCreditsStatus": "complete",
                    "copilotUsage": {"totalNanoAiu": 42}}}),
            ]
            (home / "events.jsonl").write_text("\n".join(
                json.dumps({"type": t, "data": d}) for t, d in events))
            calls = folder / "calls.jsonl"
            calls.write_text('{"name":"draft","start_ns":1}\n{"end_ns":2000001,"error":true,"bytes":32}\n')
            counts = output / "usage.json"
            counts.write_text(json.dumps({"totalApiDurationMs": 31, "totalNanoAiu": 42,
                "aiCreditsStatus": "complete", "modelMetrics": {trials.MODEL: {"usage": {
                    "inputTokens": 110, "outputTokens": 8, "cacheReadTokens": 50}}}}))
            row = trials.telemetry(folder, output, "files", False)
            self.assertEqual((row["tool_ms"], row["model_ms"], row["bytes"]), (2, 31, 32))
            self.assertEqual((row["failed_calls"], row["failed_drafts"]), (1, 1))
            self.assertEqual((row["input"], row["output"], row["nano_aiu"]), (110, 8, 42))
            success = dict(row, seconds=1, passed=True, patch_passed=True)
            counts.unlink()
            with calls.open("a") as log:
                log.write('{"name":"submit","start_ns":4000000}\n')
            row = trials.telemetry(folder, output, "files", True)
            self.assertTrue(row["partial"])
            self.assertEqual((row["model_ms"], row["interrupted"]), (30, 1))
            timeout = dict(row, seconds=180, passed=False, failure="timeout", nano_aiu=None)
            summary = trials.summarize([success, timeout])
            self.assertEqual(summary["per_solve"]["seconds"], 181)
            self.assertIsNone(summary["totals"]["credits"])
            self.assertIsNone(trials.summarize([timeout])["per_solve"]["seconds"])


if __name__ == "__main__":
    unittest.main()
