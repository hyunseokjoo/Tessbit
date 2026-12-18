import collections
import json
from pathlib import Path
import tempfile
import unittest

import compare
from corpus import cases
import usage


def claude_pair(key, cmd, output):
    return [
        {"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Bash", "id": key, "input": {"command": cmd}}]}},
        {"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": key, "content": output}]}},
    ]


class Privacy(unittest.TestCase):
    def test_duplicate_and_redaction(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            base = root / ".claude/projects/private"
            base.mkdir(parents=True)
            flag = root / "never"
            rows = claude_pair("private_id", f"private_command; touch {flag}", "private_value")
            rows += claude_pair("b", "cat private_file", [{"type": "text", "text": "Hi"}])
            rows += claude_pair("c", "rg private_arg", "<<ccr:private>>")
            for name in ["a", "b"]:
                (base / f"{name}.jsonl").write_text("\n".join(map(json.dumps, rows)))
            report = usage.profile(root, lambda value, mode: (len(value), len(value)))
            self.assertFalse(flag.exists())
            self.assertNotIn("private", json.dumps(report))
            self.assertEqual(report["claude"]["commands"]["other"]["calls"], 1)
            self.assertEqual(report["claude"]["commands"]["cat"]["tokens"], 2)
            self.assertNotIn("rg", report["claude"]["commands"])
            self.assertEqual(report["claude"]["coverage"]["duplicates"], 2)

    def test_codex_nested_and_ambiguous(self):
        script = 'text(await tools.exec_command({cmd:"rg -n demo file"}))'
        rows = [
            dict(type="custom_tool_call", name="exec", call_id="a", input=script),
            dict(type="custom_tool_call_output", call_id="a", output=[
                {"text": "Script completed\nWall time: 1s\nOutput:\n"},
                {"text": json.dumps(dict(output="match", exit_code=0))}]),
            dict(type="custom_tool_call", name="exec", call_id="b", input=script+script),
            dict(type="custom_tool_call", name="exec", call_id="c",
                 input="tools.exec_command({cmd: variable})"),
            dict(type="function_call", name="exec_command", call_id="d",
                 arguments=json.dumps({"cmd": "cd repo && sed -n 1p f | head"})),
            dict(type="function_call_output", call_id="d", output="hello"),
        ]
        lines = [json.dumps(dict(type="response_item", payload=item)) for item in rows]
        stats = collections.Counter()
        got = list(usage.pairs(lines, "codex", set(), stats))
        self.assertEqual(got, [("rg", False, True, "match"), ("sed", True, True, "hello")])
        self.assertEqual(stats["ambiguous"], 2)

    def test_no_cross_file_join_or_double_count(self):
        a, b = map(json.dumps, claude_pair("a", "git diff && cargo test", "output"))
        seen, stats = set(), collections.Counter()
        self.assertFalse(list(usage.pairs([a], "claude", seen, stats)))
        self.assertFalse(list(usage.pairs([b], "claude", seen, stats)))
        self.assertEqual(list(usage.pairs([a, b], "claude", seen, stats)),
                         [("git diff", True, False, "output")])

    def test_overlap_is_disjoint(self):
        spans = set()
        block = "a\nb\nc\nd\ne\nf\ng\n"
        self.assertEqual(usage.read_overlap(block, spans), (7, 0))
        self.assertEqual(usage.read_overlap(block+"z\n", spans), (8, 7))


class Scoring(unittest.TestCase):
    def test_corruption_and_status(self):
        for case in cases():
            self.assertEqual(compare.missing(case, case.raw, case.status), [])
            self.assertIn("exit", compare.missing(case, case.raw, case.status+1))
            self.assertTrue(compare.missing(case, "", case.status))
            if case.name == "cargo-test":
                self.assertEqual(compare.missing(case, case.raw.replace("src/panel.rs", "?"),
                                                 case.status), ["location"])

    def test_no_credit_for_loss_or_expansion(self):
        rows = [dict(input=20, checks=2, results={
            "tessbit": dict(output=1, missing=["error"], times=[1, 3]),
            "rtk": dict(output=24, missing=["error"], times=[2, 4]),
        })]
        score = compare.summary(rows)
        self.assertEqual(score["tessbit"]["credited"], 0)
        self.assertEqual(score["tessbit"]["kept"], 1)
        self.assertEqual(score["rtk"]["credited"], -4)
        self.assertEqual(score["rtk"]["p95"], 4)


if __name__ == "__main__":
    unittest.main()
