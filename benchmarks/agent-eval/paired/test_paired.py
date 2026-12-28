import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import judge
import pilot
from scenarios import measures, stage
from tools import ARMS, Trial


class Controls(unittest.TestCase):
    def test_replay_every_intervention(self):
        data = judge.load()
        data["responses"]["callers"][0]["unchanged_contract_code"] = "engine_rejected"
        with self.assertRaisesRegex(ValueError, "Royalty"):
            judge.verify(data)

    def test_root_cause_requires_numeric_evidence_not_just_a_repair(self):
        answer = {"edits": judge.CASES["visual"]["alternative"], "observed": 14.6,
                  "explanation": "The predicate replaces the SKU filter.", "status": "unsure"}
        data = {"observed": 36}
        self.assertEqual(pilot.score("visual", answer, data, [])["failure"], "diagnosis")
        answer["observed"] = 36
        self.assertIsNone(pilot.score("visual", answer, data, [])["failure"])

    def test_replay_rebinds_unchanged_transitive_callers(self):
        query = judge.query("callers", {"Billable": "[Billed]"})
        self.assertIn("MEASURE Dispatch[Settlement] = ([Royalty]", query)
        self.assertIn("MEASURE Dispatch[Ledger] = ([Billable])", query)
        self.assertIn("MEASURE Dispatch[Billable] = ([Billed])", query)


class Isolation(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        stage(Path("definition"), "easy")

    @unittest.skipUnless(os.name == "nt", "Windows holds a process's working directory open")
    def test_timeout_releases_the_trial_even_with_a_child_process(self):
        child = "import time; time.sleep(5)"
        parent = ("import subprocess, sys, time; "
                  f"subprocess.Popen([sys.executable, '-c', {child!r}]); time.sleep(10)")
        with tempfile.TemporaryDirectory() as folder:
            with self.assertRaises(subprocess.TimeoutExpired):
                pilot.execute([sys.executable, "-c", parent], cwd=folder, timeout=1)
            Path(folder).rmdir()

    def test_capability_boundaries_and_patch_replacement(self):
        trial = Trial("files", None, measures("easy"))
        for path in ("../controls.py", "answer.json", str(judge.RECORD), "tables/../../mcp.json"):
            with self.assertRaises(ValueError):
                trial.call("read", {"file": path})
        with self.assertRaises(ValueError):
            trial.call("query", {"query": "EVALUATE Dispatch"})
        for edits in ({"Other": "1"}, {"Handling Fees": "1\n\tmeasure X = 2"},
                      {"Handling Fees": "1 EVALUATE Dispatch"}):
            with self.assertRaises(ValueError):
                trial.call("save", {"status": "done", "edits": edits})
        for expr in ("1", "2"):
            trial.call("save", {"status": "unsure", "edits": {"Handling Fees": expr}})
        self.assertEqual(trial.call("search", {"text": "Handling Fees"})["lines"],
                         ["tables/Dispatch.tmdl:\tmeasure 'Handling Fees' = 2"])
        for name in ("run", "check"):
            with self.assertRaises(ValueError):
                Trial("daxwright", "fixed", measures("easy")).call(name, {"target": {"desktop": 1}})

    def test_equal_agent_inputs_and_counted_tool_use(self):
        prompts = []

        def fake(command, **kwargs):
            cwd = Path(kwargs["cwd"])
            config = json.loads((cwd / "mcp.json").read_text())
            server = config["mcpServers"]["lab"]
            arm = server["args"][1]
            self.assertEqual(server["tools"], list(ARMS[arm]))
            self.assertIn("--available-tools=" + ",".join("lab-" + t for t in ARMS[arm]), command)
            self.assertNotIn("workspace-url", json.dumps(server))
            self.assertEqual(sorted(p.name for p in cwd.iterdir()), ["definition", "mcp.json"])
            if arm == "files":
                self.assertNotIn("EVAL_WORKSPACE", kwargs["env"])
            prompts.append(command[-1])
            (cwd / "ready").touch()
            (cwd / "calls.jsonl").write_text('"read"\n"read"\n')
            path = Path(command[command.index("--usage-output-file") + 1])
            path.write_text(json.dumps({"totalNanoAiu": 123, "modelMetrics": {
                "main": {"usage": {"inputTokens": 110, "outputTokens": 12, "cacheReadTokens": 40}},
                "extra": {"usage": {"inputTokens": 19, "outputTokens": 10}}}}))
            return subprocess.CompletedProcess(command, 0)

        with patch.dict(os.environ, EVAL_BINARY="binary", EVAL_WORKSPACE="workspace-url"), \
                patch("pilot.execute", fake):
            for arm in ARMS:
                run = pilot.agent(Path("definition"), "easy", "demo", arm, "fixture", Path.cwd() / arm)
                self.assertEqual(run["calls"], {"read": 2})
                self.assertEqual((run["input"], run["output"], run["nano_aiu"]), (129, 22, 123))
                self.assertEqual(run["failure"], "no_submission")
        self.assertEqual(len(set(prompts)), 1)
