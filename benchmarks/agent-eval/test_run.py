import json
from pathlib import Path
from subprocess import CompletedProcess, TimeoutExpired
import tempfile
import unittest
from unittest.mock import patch

import grade
import run


class DesktopSample(unittest.TestCase):
    def test_report_has_a_theme_collection_even_for_a_blank_page(self):
        project = json.loads((grade.ROOT / "DispatchLab.pbip").read_text(encoding="utf-8"))
        folder = grade.ROOT / project["artifacts"][0]["report"]["path"]
        report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
        config = json.loads(report["config"])
        self.assertIsInstance(config.get("themeCollection"), dict)


class Trials(unittest.TestCase):
    def test_quoted_names_strings_and_comments_are_not_declarations(self):
        body = '''VAR x = "MEASURE )" // )
RETURN IF ( x <> "", 'Dispatch'[Fee], [Measure] ) /* ( */'''
        self.assertIn(body, grade.candidate(body))

    def test_an_answer_cannot_append_a_query_definition(self):
        snapshot = grade.load()
        args = run.argparse.Namespace(model="demo", tools=None, port=1)
        good = grade.CONTROLS["name"]["good"]
        for suffix in ("\nMEASURE Dispatch[Extra] = 1", ") MEASURE Dispatch[Extra] = (1"):
            with self.subTest(suffix=suffix), tempfile.TemporaryDirectory() as tmp, \
                    patch("run.subprocess.run", return_value=CompletedProcess([], 0, stdout=good + suffix)), \
                    patch("grade.desktop") as desktop:
                result = run.trial("name", args, [], snapshot, Path(tmp))
                desktop.assert_not_called()
                self.assertEqual(result["failure"], "invalid_expression")
                self.assertEqual((Path(tmp) / "name.dax").read_text(encoding="utf-8"), good + suffix)

    def test_fresh_agent_gets_only_one_task_and_its_answer_is_graded(self):
        folders = []
        snapshot = grade.load()

        def agent(command, **kwargs):
            folder = Path(kwargs["cwd"])
            folders.append(folder)
            self.assertEqual([p.name for p in folder.iterdir()], ["definition"])
            prompt = command[-1]
            self.assertIn(grade.TASKS["name"]["broken"], prompt)
            self.assertNotIn(grade.CONTROLS["name"]["alternative"], prompt)
            self.assertNotIn(grade.TASKS["row"]["prompt"], prompt)
            self.assertIn("--available-tools=report_intent", command)
            self.assertNotIn("--resume", command)
            usage = Path(command[command.index("--usage-output-file") + 1])
            usage.write_text('{"modelMetrics":{"demo":{"usage":{"inputTokens":42}}}}')
            return CompletedProcess(command, 0, stdout="```dax\n[Candidate]\n```")

        def desktop(port, query=None):
            if query is None:
                return
            values = iter(snapshot["responses"]["name"]["good"])
            rows = [[key + [next(values)] for key in table] for table in snapshot["keys"]]
            if "[Candidate]" in query:
                rows[-1][0][-1] = 0  # The empty card must stay blank.
            return rows

        with tempfile.TemporaryDirectory() as tmp, patch("run.subprocess.run", agent), \
                patch("grade.desktop", desktop):
            for arm in ("one", "two"):
                out = Path(tmp) / arm
                with patch("sys.argv", ["run.py", "--pilot", "--model", "demo", "--port", "1",
                                        "--task", "name", "--out", str(out)]):
                    self.assertEqual(run.main(), 1)
                trial = json.loads((out / "trials.jsonl").read_text())
                self.assertEqual(trial["failure"], "wrong_blank")
                self.assertEqual(trial["tokens"]["demo"]["inputTokens"], 42)
        self.assertNotEqual(*folders)
        self.assertFalse(any(p.exists() for p in folders))

    def test_timeout_is_not_a_bad_measure(self):
        with tempfile.TemporaryDirectory() as tmp, patch("run.subprocess.run",
                side_effect=TimeoutExpired("copilot", 120)), patch("grade.desktop") as desktop:
            args = run.argparse.Namespace(model="demo", tools=None)
            trial = run.trial("name", args, run.tool_options(None), grade.load(), Path(tmp))
            self.assertEqual(trial["failure"], "agent_timeout")
            desktop.assert_not_called()
