"""Compare two installed CLIs without installing hooks or recording real commands."""
import argparse
from collections import defaultdict
from dataclasses import replace
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile
import time

from corpus import cases
from usage import ROOT, counter

RTK_VERSION = "rtk 1.4.0"
TOOLS = ("tessbit", "rtk")


RANGE = re.compile(r"([0-9]+)-([0-9]+)([:-])\n")


def expand_ranges(text):
    """Decode `filter --mode matches` range headers before the search checks.

    `a-b:` (or `a-b-`) stands for exactly b - a + 1 following lines, numbered
    a..b, and needs b >= a + 2. The encoder never writes a body that reads as a
    range header (such input passes through whole), so a block containing one
    is malformed. A malformed header stays as it is, so a range that claims
    more or fewer lines than belong to it, or one shorter than 3, fails."""
    # Lines end at LF only, as in the encoder; splitlines would also split at
    # CR, FF, U+2028 and others and so count bodies the format does not have.
    lines = re.findall(r"[^\n]*\n|[^\n]+", text)
    out, i = [], 0
    while i < len(lines):
        found = RANGE.fullmatch(lines[i])
        if found:
            start, end, sep = int(found[1]), int(found[2]), found[3]
            bodies = lines[i + 1:i + 2 + end - start] if end >= start + 2 else []
            if len(bodies) == end - start + 1 and not any(map(RANGE.fullmatch, bodies)):
                out += [f"{n}{sep}{body}" for n, body in zip(range(start, end + 1), bodies)]
                i += len(bodies) + 1
                continue
        out.append(lines[i])
        i += 1
    return "".join(out)


def missing(case, text, status):
    checked = expand_ranges(text) if case.category == "search" else text
    lost = [name for name, pattern in case.checks.items() if not re.search(pattern, checked)]
    if case.exact and text != case.raw:
        lost.append("byte_exact")
    if status != case.status:
        lost.append("exit")
    return lost


def prepare(case, directory, tessbit, rtk):
    raw = case.raw.encode()
    path = directory / ("input.json" if case.rtk == "@json" else "input.ts")
    path.write_bytes(raw)
    if case.mode.startswith("summary:"):
        argv = [tessbit, "summarize", case.mode.removeprefix("summary:"), "--keep", "full.log"]
    else:
        argv = [tessbit, "filter", "--mode", case.mode]
    commands = {"tessbit": (argv, raw)}
    if case.rtk == "@ls":
        listing = directory / "listing"
        listing.mkdir()
        for name in case.raw.splitlines():
            (listing / name).touch()
        if subprocess.check_output(["ls", "-1", "listing"], cwd=directory,
                                   env={"LC_ALL": "C"}) != raw:
            raise ValueError("ls fixture mismatch")
        commands["rtk"] = ([rtk, "ls", "-1", "listing"], b"")
    elif case.rtk.startswith("@"):
        commands["rtk"] = ([rtk, case.rtk[1:], path.name], b"")
    else:
        commands["rtk"] = ([rtk, "pipe", "--filter", case.rtk], raw)
    return commands


def execute(argv, data, cwd, env):
    if argv[-2:] == ["--keep", "full.log"]:
        # Every timed process must incur the write and sync. Verify recovery
        # outside the timer, including when the command is wrapped by Bash.
        with tempfile.TemporaryDirectory(dir=cwd) as tmp:
            result = invoke(argv, data, tmp, env)
            if result[0] != data:
                original = Path(tmp) / "full.log"
                if (not result[0].endswith(b" omitted | cat -- full.log]\n")
                        or original.read_bytes() != data):
                    raise ValueError("summary is not recoverable")
            return result
    return invoke(argv, data, cwd, env)


def invoke(argv, data, cwd, env):
    start = time.perf_counter_ns()
    proc = subprocess.run(argv, input=data, cwd=cwd, env=env, capture_output=True, timeout=30)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    return proc.stdout, proc.stderr, proc.returncode, elapsed


def pipeline_status(argv, data, cwd, env, status):
    # Check the observed status independently. A stdin filter cannot see the
    # producer's exit code. Keep this separate from actual run/hook coverage.
    shell = 'code=$1; shift; { cat; exit "$code"; } | "$@"'
    return execute(["bash", "-o", "pipefail", "-c", shell, "bench", str(status), *argv],
                   data, cwd, env)


def run_case(case, commands, directory, env, count, runs):
    if missing(case, case.raw, case.status):
        raise ValueError(f"invalid checklist for {case.name}")
    results = {}
    checks = len(case.checks) + 1 + int(case.exact)
    for tool, (argv, data) in commands.items():
        stdout, stderr, code, _ = execute(argv, data, directory, env)
        if code:
            raise RuntimeError(f"{case.name} {tool} filter failed ({code})")
        if data:
            out, err, code, _ = pipeline_status(argv, data, directory, env, case.status)
            if (out, err) != (stdout, stderr):
                raise ValueError(f"unstable pipeline output for {case.name} {tool}")
        elif case.status:
            raise ValueError("file adapters only support status zero")
        results[tool] = {
            "output": count(stdout.decode())[0] + count(stderr.decode())[0],
            "stderr_tokens": count(stderr.decode())[0],
            "missing": missing(case, stdout.decode(), code), "exit": code,
            "times": [], "expected": (stdout, stderr),
        }
    for n in range(runs):
        for tool in TOOLS[::1 if n % 2 == 0 else -1]:
            stdout, stderr, code, elapsed = execute(*commands[tool], directory, env)
            if code or (stdout, stderr) != results[tool]["expected"]:
                raise ValueError(f"unstable replay for {case.name} {tool}")
            results[tool]["times"].append(elapsed)
    for item in results.values():
        del item["expected"]
    return dict(category=case.category, name=case.name, input=count(case.raw)[0],
                mode=case.mode, rtk=case.rtk, source_exit=case.status,
                sha256=hashlib.sha256(case.raw.encode()).hexdigest(),
                checks=checks, results=results)


def summary(rows):
    totals = {"input": sum(row["input"] for row in rows),
              "checks": sum(row["checks"] for row in rows)}
    for tool in TOOLS:
        results = [r["results"][tool] for r in rows]
        times = sorted(t for r in results for t in r["times"])
        output = sum(r["output"] for r in results)
        saved = totals["input"] - output
        # Missing a fact disqualifies savings, but never erases an expansion.
        credited = saved - sum(max(0, row["input"] - r["output"])
                               for row, r in zip(rows, results) if r["missing"])
        totals[tool] = dict(output=output, saved=saved, credited=credited,
                            kept=totals["checks"] - sum(len(r["missing"]) for r in results),
                            p50=round(statistics.median(times), 2),
                            p95=round(times[math.ceil(.95*len(times))-1], 2))
    return totals


def table(report):
    print("| Category | Input | Saved T / R | Credited T / R | Kept T / R / total | "
          "p50 ms T / R | p95 ms T / R |")
    print("|---|---:|---:|---:|---:|---:|---:|")
    for category, row in report["summary"].items():
        def pair(key):
            return " / ".join(str(row[t][key]) for t in TOOLS)
        print(f"| {category} | {row['input']} | {pair('saved')} | {pair('credited')} | "
              f"{pair('kept')} / {row['checks']} | {pair('p50')} | {pair('p95')} |")
    for row in report["cases"]:
        for tool in TOOLS:
            lost = row["results"][tool]["missing"]
            if lost:
                print(f"\n- {tool} {row['name']} missed {', '.join(lost)}")


def run(runs, tessbit, rtk, modes):
    rows = []
    with tempfile.TemporaryDirectory() as tmp, counter() as count:
        env = dict(PATH=os.environ["PATH"], HOME=tmp, LC_ALL="C", NO_COLOR="1",
                   XDG_CONFIG_HOME=tmp, XDG_DATA_HOME=tmp, XDG_CACHE_HOME=tmp,
                   RTK_TELEMETRY_DISABLED="1")
        version = subprocess.check_output([rtk, "--version"], cwd=tmp, env=env, text=True).strip()
        if version != RTK_VERSION:
            raise ValueError(f"expected {RTK_VERSION}, got {version}")
        for case in cases():
            if case.name in modes:
                case = replace(case, mode=modes[case.name])
            directory = Path(tmp) / case.name
            directory.mkdir()
            commands = prepare(case, directory, tessbit, rtk)
            rows.append(run_case(case, commands, directory, env, count, runs))
        # Hooks run inside an initialized Git repository; the cases above do not.
        # This row repeats the control case there and stays out of the totals.
        repo = Path(tmp) / "initialized-git-repo"
        repo.mkdir()
        subprocess.run(["git", "init", "--quiet"], cwd=repo, env=env, check=True)
        subprocess.run([tessbit, "init"], cwd=repo, env=env, check=True, capture_output=True)
        control = next(case for case in cases() if case.category == "control")
        real_use = run_case(control, prepare(control, repo, tessbit, rtk), repo, env, count, runs)
    groups = defaultdict(list)
    for row in rows:
        groups[row["category"]].append(row)
    groups["total"] = rows
    return dict(rtk=version, runs=runs, tokenizer="o200k_base",
                summary={**{k: summary(v) for k, v in groups.items()},
                         "control in initialized git repo": summary([real_use])},
                cases=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=11)
    parser.add_argument("--tessbit", type=Path, default=ROOT / "target/release/tessbit")
    parser.add_argument("--rtk", type=Path, default=shutil.which("rtk"))
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--mode", action="append", default=[], metavar="CASE=MODE",
                        help="override an explicit Tessbit stdin mode for one case")
    args = parser.parse_args()
    if args.runs < 1 or not args.rtk:
        parser.error("install rtk and choose a positive run count")
    overrides = {}
    for item in args.mode:
        key, _, value = item.partition("=")
        if key not in {c.name for c in cases()} or not value or key in overrides:
            parser.error("use a known case exactly once per override")
        overrides[key] = value
    result = run(args.runs, args.tessbit.resolve(), args.rtk.resolve(), overrides)
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        table(result)
