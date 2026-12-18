"""Run a fixed list of local repo commands. Never replay a transcript command."""
import os
import subprocess
import tempfile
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


def main():
    with counter() as count, tempfile.TemporaryDirectory() as home:
        print("| Command | Mode | Input | Output | Saved |")
        print("|---|---|---:|---:|---:|")
        for name, mode, argv in COMMANDS:
            raw = subprocess.check_output(argv, cwd=ROOT, env={**os.environ, "NO_COLOR": "1"})
            proc = subprocess.run([ROOT / "target/release/tessbit", "filter", "--mode", mode],
                                  input=raw, capture_output=True, check=True, cwd=ROOT,
                                  env={"HOME": home, "PATH": os.environ["PATH"]})
            if proc.stderr or (mode == "pass" and raw != proc.stdout):
                raise ValueError(f"unexpected filter behavior for {name}")
            before = count(raw.decode())[0]
            after = count(proc.stdout.decode())[0]
            print(f"| {name} | {mode} | {before} | {after} | {before - after} |")


if __name__ == "__main__":
    main()
