import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import candidate
import dogfood
from test_benchmark import claude_pair
from usage import profile


class Replay(unittest.TestCase):
    def test_unsupported_and_ambiguous(self):
        for modes in [["unknown"], ["matches", "matches"], ["numbered", "read-blocks"]]:
            with self.assertRaises(ValueError):
                candidate.routes(modes)

    def test_focus_and_mode_are_independent(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / ".claude/projects"
            folder.mkdir(parents=True)
            rows = (claude_pair("1", "rg private", "private text") +
                    claude_pair("2", "rg private && git status", "mixed") +
                    claude_pair("3", "cat private", "private"))
            (folder / "sample.jsonl").write_text("\n".join(map(json.dumps, rows)))
            seen = []

            def measure(value, mode):
                seen.append(mode)
                return (10, 5) if mode == "candidate:matches" else (10, 10)

            report = profile(root, measure, candidates=candidate.routes(["matches"]))
            self.assertEqual(seen, ["candidate:matches", "pass", "pass"])
            self.assertNotIn("private", json.dumps(report))
            row = report["claude"]["commands"]["rg"]
            self.assertEqual(row["candidate_calls"], 1)
            self.assertEqual(row["candidate_saved"], 5)
            self.assertEqual(row["tokens"], 20)
            self.assertEqual(row["saved"], 5)

    def test_only_fixed_command_runs(self):
        with patch("candidate.counter") as counter, patch("candidate.subprocess.run") as run:
            counter.return_value.__enter__.return_value = lambda text, mode="pass": (len(text),)*2
            run.return_value.returncode = 0
            run.return_value.stdout = run.return_value.stderr = b""
            with candidate.candidate_counter(["matches"]) as (_, replay):
                self.assertEqual(replay("__SAMPLE__", "candidate:matches"), (10, 0))
            argv = run.call_args.args[0]
            self.assertEqual(argv[1:], ["filter", "--mode", "matches"])
            self.assertNotIn("__SAMPLE__", str(argv))
            self.assertEqual(run.call_args.kwargs["input"], b"__SAMPLE__")
            self.assertFalse(run.call_args.kwargs.get("shell"))

    def test_baseline_mode_does_not_select_a_candidate(self):
        with patch("candidate.counter") as counter, patch("candidate.subprocess.run") as run:
            counter.return_value.__enter__.return_value = lambda text, mode: (12, 9)
            run.return_value.returncode = 0
            run.return_value.stdout = run.return_value.stderr = b""
            with candidate.candidate_counter(["logs"]) as (_, replay):
                self.assertEqual(replay("ordinary", "logs"), (12, 9))
                with self.assertRaises(ValueError):
                    replay("ordinary", "candidate:json")
            self.assertEqual(run.call_count, 1)  # empty probe only

    def test_repository_summary_uses_explicit_recovery(self):
        with patch("dogfood.execute", return_value=(b"short", b"", 0, 1)) as run:
            self.assertEqual(dogfood.filter_stdout(b"long", "summary:cargo-test", "/tmp"), b"short")
            self.assertEqual(run.call_args.args[0][1:],
                             ["summarize", "cargo-test", "--keep", "full.log"])
            with self.assertRaises(ValueError):
                dogfood.filter_stdout(b"long", "pass", "/tmp")

    def test_candidate_failures_are_not_unreadable_files(self):
        with patch("candidate.counter"), patch("candidate.subprocess.run") as run:
            run.side_effect = OSError("private")
            with self.assertRaisesRegex(RuntimeError, "^candidate invocation failed$"):
                with candidate.candidate_counter(["json"]):
                    self.fail("failed probe must stop before replay")
