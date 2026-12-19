"""Replay explicitly selected stdin modes on focused calls only, without a shell."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile

from usage import ROOT, counter, profile

# Label membership is fixed. No transcript text can become an argument.
MODES = {
    "json": ("jq", "curl", "gh api"),
    "logs": ("cargo test", "npm test", "pytest", "vitest", "make"),
    "matches": ("grep", "rg", "git grep"),
    "paths": ("find", "rg --files"),
    "read-blocks": ("cat", "sed", "head", "tail"),
    "numbered": ("cat", "sed", "nl"),
    "diff": ("git diff",),
    "diff-stat": ("git diff",),
    "ls-long": ("ls",),
    "git-status": ("git status",),
    "git-log": ("git log",),
    "git-branch": ("git branch",),
    "wc": ("wc",),
}


def routes(modes):
    mapping = {}
    for mode in modes:
        if mode not in MODES:
            raise ValueError("unsupported candidate")
        for label in MODES[mode]:
            if label in mapping:
                raise ValueError("overlapping command sets, compare in separate runs")
            mapping[label] = "candidate:" + mode
    return mapping


@contextmanager
def candidate_counter(modes):
    mapping = routes(modes)
    with tempfile.TemporaryDirectory() as tmp, counter() as measure:
        def apply(text, mode):
            try:
                proc = subprocess.run(
                    [ROOT / "target/release/tessbit", "filter", "--mode", mode],
                    input=text.encode(), capture_output=True, timeout=30,
                    cwd=tmp, env={"HOME": tmp, "PATH": os.defpath, "LC_ALL": "C"},
                )
                result = proc.stdout.decode()
            except (OSError, UnicodeError, subprocess.TimeoutExpired):
                raise RuntimeError("candidate invocation failed") from None
            if proc.returncode or proc.stderr:
                raise RuntimeError("candidate failed or emitted diagnostics")
            return result

        for mode in modes:
            if apply("", mode) != "":
                raise RuntimeError("candidate changed empty input")

        def replay(text, mode):
            if not mode.startswith("candidate:"):
                return measure(text, mode)
            mode = mode.removeprefix("candidate:")
            if mode not in modes:
                raise ValueError("unselected candidate")
            before = measure(text)
            if before is None:
                return None
            result = apply(text, mode)
            after = measure(result)
            return None if after is None else (before[0], after[0])

        yield mapping, replay


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--until", required=True)
    parser.add_argument("--mode", choices=sorted(MODES), action="append", required=True)
    args = parser.parse_args()
    with candidate_counter(args.mode) as (mapping, replay):
        print(json.dumps(profile(Path.home(), replay, args.until, mapping),
                         sort_keys=True, indent=2))
