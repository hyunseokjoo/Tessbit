from pathlib import Path
import subprocess
import tempfile
import unittest

import compare
from corpus import cases
import decode

ROOT = Path(__file__).resolve().parents[1]
TESSBIT = ROOT / "target/release/tessbit"


def run_filter(mode, text):
    return subprocess.run([TESSBIT, "filter", "--mode", mode], input=text.encode(),
                          capture_output=True, check=True).stdout.decode()


class Decoders(unittest.TestCase):
    def test_brace_counts_like_bash(self):
        self.assertEqual(decode.count("1", "3"), ["1", "2", "3"])
        self.assertEqual(decode.count("08", "11"), ["08", "09", "10", "11"])
        self.assertEqual(decode.count("9", "11"), ["9", "10", "11"])
        self.assertEqual(decode.count("3", "1"), ["3", "2", "1"])

    def test_literal_braces_stay_literal(self):
        source = "for i in {1..3}; do echo $i; done\n" * 6
        self.assertEqual(decode.read_blocks(source), source)
        self.assertTrue(decode.restores(source, source))
        self.assertIsNone(decode.read_blocks("… 4 lines: x{1..3}\n"))
        self.assertIsNone(decode.read_blocks("… 3 lines: x{1..3}{1..4}\n"))
        expanded = "".join(f"a{n} = b{{1..3}}\n" for n in range(1, 8))
        self.assertFalse(decode.restores("a1 = b{1..3}\n… 5 lines: a{2..6} = b{1..3}\n"
                                         "a7 = b{1..3}\n", expanded))

    def test_lossy_or_reordered_output_restores_nothing(self):
        for case in cases():
            lines = case.raw.splitlines(True)
            if len(lines) < 3:
                continue
            self.assertFalse(decode.restores("".join(lines[:-1]), case.raw), case.name)
            swapped = "".join([lines[1], lines[0], *lines[2:]])
            if swapped != case.raw:
                self.assertFalse(decode.restores(swapped, case.raw), case.name)
            self.assertFalse(decode.restores(lines[0] + "... +8 hidden\n", case.raw))


@unittest.skipUnless(TESSBIT.exists(), "needs cargo build --release")
class RoundTrip(unittest.TestCase):
    def assert_restores(self, mode, raw, shrinks=True):
        output = run_filter(mode, raw)
        if shrinks:
            self.assertNotEqual(output, raw, mode)
        self.assertTrue(decode.restores(output, raw), output)

    def test_benchmark_cases(self):
        for name in ("sed-numbered", "ls", "grep", "rg", "find", "cat"):
            case = next(c for c in cases() if c.name == name)
            self.assert_restores(case.mode, case.raw)
            self.assertFalse(compare.missing(case, run_filter(case.mode, case.raw), case.status))

    def test_real_outputs_from_this_checkout(self):
        listing = subprocess.check_output(["ls", "-1", "src/bits"], cwd=ROOT,
                                          env={"LC_ALL": "C"}, text=True)
        self.assert_restores("paths", listing, shrinks=False)
        numbered = subprocess.check_output("cat -n src/cli.rs | sed -n '1,60p'", shell=True,
                                           cwd=ROOT, text=True)
        self.assertTrue(decode.restores(run_filter("read-blocks", numbered), numbered))
        hits = subprocess.check_output(["grep", "-rn", "fn ", "src"], cwd=ROOT, text=True)
        self.assert_restores("matches", hits)

    def test_real_outputs_that_fold(self):
        log = subprocess.check_output("cat -n tests/fixtures/tsc/strict.log", shell=True,
                                      cwd=ROOT, text=True)
        hits = subprocess.check_output(["grep", "-rn", "TS", "tests/fixtures/tsc"], cwd=ROOT,
                                       text=True)
        with tempfile.TemporaryDirectory() as tmp:
            for n in range(1, 13):
                (Path(tmp) / f"0{n:02}_migration.sql").touch()
            listing = subprocess.check_output(["ls", "-1", tmp], env={"LC_ALL": "C"}, text=True)
        for mode, raw, marker in [("read-blocks", log, "\n… "), ("matches", hits, "\n… "),
                                  ("paths", listing, "{")]:
            output = run_filter(mode, raw)
            self.assertIn(marker, output, mode)
            self.assertTrue(decode.restores(output, raw), output)

    def test_matches_chain_edge_cases(self):
        fake = "a.rs:1:x\na.rs:2:… 3 lines: y{1..3}\na.rs:3:z\n"
        self.assertEqual(run_filter("matches", fake), fake)
        short = "".join(f"f.rs:{n}:a{n}\n" for n in range(1, 6))
        self.assertEqual(run_filter("matches", short), "f.rs\n1-5:\n" + "".join(
            f"a{n}\n" for n in range(1, 6)))
        crlf = ("".join(f"g.rs:{n}:hit {n}\n" for n in range(1, 4)) + "--\r\n"
                + "".join(f"g.rs:{n}:hit {n}\n" for n in range(7, 10)))
        self.assert_restores("matches", crlf)

    def test_repeated_blocks(self):
        block = "".join(f"error {n}: could not resolve the workspace member\n" for n in range(8))
        raw = f"== alpha\n{block}== beta\n{block}"
        output = run_filter("logs", raw)
        self.assertIn("… 8 lines repeat from: error 0:", output)
        self.assertTrue(decode.restores(output, raw), output)

    def test_counted_runs_in_real_shapes(self):
        rows = "".join(f"{n:6}\t    case {n}: return table[{n}];\n" for n in range(1, 41))
        self.assert_restores("read-blocks", rows)
        hits = "".join(f"src/gen/table.rs:{n}:    case {n}: return table[{n}];\n"
                       for n in range(100, 140))
        self.assert_restores("matches", hits)
        self.assertIn("… ", run_filter("matches", hits))


if __name__ == "__main__":
    unittest.main()
