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

    def test_codex_command_output_is_not_a_second_envelope(self):
        body = '{"output": "ok", "exit_code": 0, "detail": "keep"}'
        rows = [
            dict(type="function_call", name="exec_command", call_id="a",
                 arguments=json.dumps({"cmd": "jq ."})),
            dict(type="function_call_output", call_id="a",
                 output="Wall time: 0.1s\nOutput:\n"+body),
        ]
        lines = [json.dumps(dict(type="response_item", payload=item)) for item in rows]
        got = list(usage.pairs(lines, "codex", set(), collections.Counter()))
        self.assertEqual(got, [("jq", False, True, body)])
        self.assertEqual(len(got[0][-1].encode()), 50)

    def test_direct_stdout_and_wrapped_output_count_the_same_json(self):
        body = '{"output": "ok", "exit_code": 0, "detail": "keep"}'
        call = 'await tools.exec_command({cmd:"jq ."})'
        wrapped = json.dumps({"output": body, "exit_code": 0})
        for script, output in [(f"text(({call}).output)", body), (f"text({call})", wrapped),
                               (f"const r = {call}; text(r.output)", body)]:
            rows = [
                dict(type="custom_tool_call", name="exec", call_id="a", input=script),
                dict(type="custom_tool_call_output", call_id="a",
                     output="Script completed\nWall time: 1s\nOutput:\n"+output),
            ]
            with self.subTest(script=script), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp) / ".codex/sessions"
                folder.mkdir(parents=True)
                (folder / "input.jsonl").write_text("\n".join(json.dumps(
                    dict(type="response_item", payload=r)) for r in rows))

                def measure(text, mode):
                    self.assertEqual((text, mode), (body, "json"))
                    return 19, 14

                row = usage.profile(Path(tmp), measure)["codex"]["commands"]["jq"]
                self.assertEqual((row["bytes"], row["tokens"], row["saved"]), (50, 19, 5))

    def test_client_text_is_not_command_output(self):
        stdout = "src/a.rs:3:fn a() {}\nsrc/b.rs:9:fn b() {}\n"
        rows = claude_pair("a", "rg -n fn src", stdout + "Shell cwd was reset to /work/repo")
        rows += claude_pair("b", "rg -n x", "Shell cwd was reset to x\n[notice]")
        got = list(usage.pairs(map(json.dumps, rows), "claude", set(), collections.Counter()))
        self.assertEqual([v for *_, v in got], [stdout, "Shell cwd was reset to x\n[notice]"])

        exec_call = 'tools.exec_command({cmd:"rg -n fn src"})'
        empty = {"chunk_id": "110f22", "wall_time_seconds": 0.1, "exit_code": 0,
                 "original_token_count": 0, "output": ""}
        scripts = {
            f"text(await tools.write_stdin({{session_id:1}}));text((await {exec_call}).output)":
                [json.dumps(empty), stdout],
            f"text(await {exec_call});text({{session:1}})":
                [json.dumps({**empty, "output": stdout}), '{"session":1}'],
            f'const r=await {exec_call};r.output.split("\\n").forEach(text)':
                stdout.split("\n"),
        }
        rows = []
        for key, (script, items) in enumerate(scripts.items()):
            header = "Script completed\nWall time 0.4 seconds\nOutput:\n"
            rows += [dict(type="custom_tool_call", name="exec", call_id=str(key), input=script),
                     dict(type="custom_tool_call_output", call_id=str(key), output=[
                         {"type": "input_text", "text": text} for text in [header, *items]])]
        lines = [json.dumps(dict(type="response_item", payload=r)) for r in rows]
        got = list(usage.pairs(lines, "codex", set(), collections.Counter()))
        self.assertEqual([v for *_, v in got], [stdout, stdout + '{"session":1}', stdout])

    def test_overlap_is_disjoint(self):
        spans = set()
        block = "a\nb\nc\nd\ne\nf\ng\n"
        self.assertEqual(usage.read_overlap(block, spans), (7, 0))
        self.assertEqual(usage.read_overlap(block+"z\n", spans), (8, 7))


class Scoring(unittest.TestCase):
    def test_vitest_file_counts_cannot_satisfy_test_totals(self):
        case = next(c for c in cases() if c.name == "vitest")
        short = "".join(line for line in case.raw.splitlines(True) if "src/tab" not in line)
        broken = short.replace("Tests  1 failed", "Tests  11 failed")
        self.assertEqual(compare.missing(case, broken, case.status), ["failed"])
        compact = "PASS (50) FAIL (1)\n"
        self.assertTrue({"passed", "failed"}.isdisjoint(compare.missing(case, compact, 1)))
        self.assertIn("failed", compare.missing(case, compact.replace("(1)", "(11)"), 1))

    def test_missing_hit_is_specific_to_its_file(self):
        for case in cases():
            if case.category != "search":
                continue
            lines = case.raw.splitlines(keepends=True)
            grouped = "".join(f"[file] {chunk[0].split(':')[0]} (18):\n"
                              + "".join("  " + line.split(":", 1)[1] for line in chunk)
                              for chunk in (lines[:18], lines[18:]))
            self.assertFalse(compare.missing(case, grouped, case.status))
            self.assertEqual(compare.missing(case, grouped.replace("  38:    validate(38)?;\n", "", 1),
                                             case.status), ["shortcuts_38"])
            for index, key in [(0, "shortcuts_21"), (17, "shortcuts_38"),
                               (18, "layout_21"), (-1, "layout_38")]:
                broken = case.raw.replace(lines[index], "")
                lost = compare.missing(case, broken, case.status)
                self.assertEqual(lost, [key])
                result = dict(output=526, missing=lost, times=[1])
                row = dict(input=540, checks=len(case.checks)+1,
                           results={name: result for name in compare.TOOLS})
                self.assertEqual(compare.summary([row])["tessbit"]["credited"], 0)

    def test_range_header_hits_stay_in_their_own_file(self):
        p = "packages/editor/src/preferences/"
        body = "".join

        def bodies(numbers):
            return body(f"    validate({n})?;\n" for n in numbers)

        for case in cases():
            if case.category != "search":
                continue
            good = (f"{p}shortcuts.rs\n21-38:\n{bodies(range(21, 39))}"
                    f"{p}layout.rs\n21-38:\n{bodies(range(21, 39))}")
            self.assertFalse(compare.missing(case, good, case.status))
            lossy = (f"{p}shortcuts.rs\n21-38:\n{bodies(range(21, 30))}"
                     f"{p}layout.rs\n32-38:\n{bodies(range(32, 39))}"
                     f"{p}layout.rs\n21-38:\n{bodies(range(21, 39))}")
            self.assertIn("shortcuts_38", compare.missing(case, lossy, case.status))
            short = good.replace("21-38:", "21-37:", 1)
            self.assertIn("shortcuts_38", compare.missing(case, short, case.status))
            shifted = good.replace("21-38:", "22-39:", 1)
            self.assertIn("shortcuts_29", compare.missing(case, shifted, case.status))
            overlong = good.replace("21-38:", "21-56:", 1)
            self.assertEqual(len(compare.missing(case, overlong, case.status)), 6)
            single = (f"{p}shortcuts.rs\n21-37:\n{bodies(range(21, 38))}38-38:\n"
                      f"{bodies([38])}{p}layout.rs\n21-38:\n{bodies(range(21, 39))}")
            self.assertEqual(len(compare.missing(case, single, case.status)), 6)
            for stray in ("\r", "\x0b", "\x0c", "\x1c", "\x85", "\u2028"):
                split = good.replace("validate(30)?;\n", f"validate(30)?;{stray}", 1)
                self.assertTrue(compare.missing(case, split, case.status), repr(stray))
            wide = good.replace("21-38:", "２１-３８:")
            self.assertEqual(len(compare.missing(case, wide, case.status)), 6)
            mixed = (f"{p}shortcuts.rs\n21-23:\n{bodies(range(21, 24))}"
                     + "".join(f"{n}:    validate({n})?;\n" for n in range(24, 39))
                     + f"{p}layout.rs\n21-38:\n{bodies(range(21, 39))}")
            self.assertEqual(compare.missing(case, mixed, case.status), [])
            gap = mixed.replace("".join(f"{n}:    validate({n})?;\n" for n in range(24, 29)), "")
            self.assertEqual(len(compare.missing(case, gap, case.status)), 6)

    def test_numeric_suffix_is_not_the_count(self):
        for case in cases():
            for key, value in [("failed", "1 failed"), ("warnings", "2 warnings"),
                               ("passed", "50 passed"), ("warnings", "3 warnings")]:
                if value in case.raw:
                    corrupted = case.raw.replace(value, "1"+value)
                    self.assertIn(key, compare.missing(case, corrupted, case.status))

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


class Weighted(unittest.TestCase):
    def rows(self, missing):
        def row(category, input_, tessbit, rtk, lost=()):
            return dict(category=category, input=input_, checks=2, results={
                "tessbit": dict(output=tessbit, missing=[], times=[1]),
                "rtk": dict(output=rtk, missing=list(lost), times=[1])})
        return {"git": [row("git", 100, 20, 10, missing)],
                "search": [row("search", 200, 50, 100)]}

    def test_formula_and_lost_facts(self):
        weights = dict(git=0.5, search=0.25)
        for missing, rtk_credited in [((), 57.5), (("last",), 12.5)]:
            groups = {k: compare.summary(v) for k, v in self.rows(missing).items()}
            score = compare.weighted(groups, weights)
            self.assertEqual(score["tessbit"], dict(credited=58.75, saved=58.75))
            self.assertEqual(score["rtk"], dict(credited=rtk_credited, saved=57.5))

    def test_committed_weights_cover_the_corpus(self):
        weights = compare.load_weights({c.category for c in cases()})
        self.assertEqual(weights["reads"], 0)
        self.assertAlmostEqual(sum(weights.values()), 0.3586)

    def test_missing_category_or_invalid_weight_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "w.json"
            path.write_text(json.dumps(dict(weights=dict(git=0.6, search=0.5))))
            with self.assertRaises(ValueError):
                compare.load_weights({"git"}, path)
            path.write_text(json.dumps(dict(weights=dict(git=0.6))))
            with self.assertRaises(ValueError):
                compare.load_weights({"git", "search"}, path)
            self.assertEqual(compare.load_weights({"git"}, path), dict(git=0.6))
            for bad in (-0.1, float("nan")):
                path.write_text(json.dumps(dict(weights=dict(git=bad))))
                with self.assertRaises(ValueError):
                    compare.load_weights({"git"}, path)

    def test_weights_file_holds_aggregates_only(self):
        text = compare.WEIGHTS.read_text()
        self.assertNotRegex(text, r"/|\\|\$ |\bsrc\b")


if __name__ == "__main__":
    unittest.main()
