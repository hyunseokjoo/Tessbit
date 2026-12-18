"""Run a fixed list of local repo commands. Never replay a transcript command."""
import argparse
import os
import subprocess
import tempfile

from compare import execute
from usage import ROOT, counter

# These are explicit, conservative modes. No automatic routing is implied.
COMMANDS = [
    ("cat", "pass", ["cat", "src/bits/mod.rs"]),
    ("sed", "pass", ["sed", "-n", "1,140p", "src/tokens.rs"]),
    ("rg", "pass", ["rg", "--sort", "path", "-n", "filter", "src"]),
    ("paths", "pass", ["git", "ls-files", "src"]),
    ("diff", "pass", ["git", "diff", "--no-ext-diff", "--no-textconv", "HEAD^", "HEAD", "--"]),
    ("cargo test", "logs", ["cargo", "test", "--locked", "--offline", "--lib",
                            "--", "--test-threads=1"]),
    ("evaluation", "json", ["target/release/examples/filter_eval"]),
]


def filter_stdout(raw, mode, home):
    binary = ROOT / "target/release/tessbit"
    if mode.startswith("summary:"):
        argv = [binary, "summarize", mode.removeprefix("summary:"), "--keep", "full.log"]
    else:
        argv = [binary, "filter", "--mode", mode]
    out, err, status, _ = execute(argv, raw, home, {"HOME": home, "PATH": os.environ["PATH"]})
    if status or err or (mode == "pass" and raw != out):
        raise ValueError("unexpected filter behavior")
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--diff-rev", default="HEAD",
                        help="compare a particular commit with its first parent")
    parser.add_argument("--mode", action="append", default=[], metavar="NAME=MODE")
    args = parser.parse_args()
    overrides = {}
    for item in args.mode:
        key, _, value = item.partition("=")
        if key not in {name for name, _, _ in COMMANDS} or not value or key in overrides:
            parser.error("expected one known command per override")
        overrides[key] = value
    rev = subprocess.check_output(
        ["git", "rev-parse", "--verify", "--end-of-options", args.diff_rev + "^{commit}"],
        cwd=ROOT, text=True).strip()
    with counter() as count, tempfile.TemporaryDirectory() as home:
        print("| Command | Mode | Input | Output | Saved |")
        print("|---|---|---:|---:|---:|")
        for name, mode, argv in COMMANDS:
            mode = overrides.get(name, mode)
            if name == "diff":
                argv = [*argv[:4], rev + "^", rev, "--"]
            raw = subprocess.check_output(argv, cwd=ROOT, env={**os.environ, "NO_COLOR": "1"})
            out = filter_stdout(raw, mode, home)
            before = count(raw.decode())[0]
            after = count(out.decode())[0]
            print(f"| {name} | {mode} | {before} | {after} | {before - after} |")


if __name__ == "__main__":
    main()
