#!/usr/bin/env python3
"""Check the release CLI's 8 MiB single-line case outside normal CI."""

import argparse
import filecmp
import json
import os
from pathlib import Path
import resource
import subprocess
import sys
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", nargs="?", type=Path, default=Path("target/release/tessbit"))
args = parser.parse_args()
binary = args.binary.resolve(strict=True)
if sys.platform not in ("darwin", "linux"):
    parser.error("peak RSS reporting requires macOS or Linux")

with tempfile.TemporaryDirectory(prefix="tessbit-long-line-") as directory:
    root = Path(directory)
    source = root / "input"
    output = root / "output"
    errors = root / "stderr"
    source.write_bytes(b"a" * (8 * 1024 * 1024))
    with (
        source.open("rb") as stdin,
        output.open("wb") as stdout,
        errors.open("wb") as stderr,
    ):
        started = time.perf_counter()
        result = subprocess.run(
            [str(binary), "filter", "--mode", "logs"],
            stdin=stdin,
            stdout=stdout,
            stderr=stderr,
            cwd=root,
            env={
                "HOME": directory,
                "USERPROFILE": directory,
                "PATH": os.environ.get("PATH", ""),
            },
        )
        elapsed = time.perf_counter() - started
    peak_rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    peak_bytes = int(peak_rss) * (1024 if sys.platform == "linux" else 1)
    exact = filecmp.cmp(source, output, shallow=False)
    print(json.dumps({
        "binary": str(binary),
        "input_bytes": source.stat().st_size,
        "output_bytes": output.stat().st_size,
        "exit_code": result.returncode,
        "byte_exact": exact,
        "max_rss_bytes": peak_bytes,
        "elapsed_seconds": round(elapsed, 6),
    }))
    sys.stderr.write(errors.read_text(errors="replace"))
    sys.exit(0 if result.returncode == 0 and exact else 1)
