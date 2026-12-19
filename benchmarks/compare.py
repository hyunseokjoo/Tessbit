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
import decode
from usage import ROOT, counter

RTK_VERSION = "rtk 1.4.0"
WEIGHTS = Path(__file__).with_name("usage_weights.json")
TOOLS = ("tessbit", "rtk")


def missing(case, text, status):
    checked = case.raw if decode.restores(text, case.raw) else text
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
        credited = saved - sum(max(0, row["input"] - r["output"])
                               for row, r in zip(rows, results) if r["missing"])
        totals[tool] = dict(output=output, saved=saved, credited=credited,
                            kept=totals["checks"] - sum(len(r["missing"]) for r in results),
                            p50=round(statistics.median(times), 2),
                            p95=round(times[math.ceil(.95*len(times))-1], 2))
    return totals


def load_weights(categories, path=WEIGHTS):
    weights = json.loads(path.read_text())["weights"]
    absent = sorted(set(categories) - set(weights))
    if absent:
        raise ValueError(f"no usage weight for {', '.join(absent)}")
    if any(not w >= 0 for w in weights.values()) or sum(weights.values()) > 1 + 1e-9:
        raise ValueError("usage weights must be non-negative and sum to at most 1")
    return weights


def weighted(groups, weights):
    return {tool: {key: round(100 * sum(weights[c] * groups[c][tool][key] / groups[c]["input"]
                                        for c in groups if groups[c]["input"]), 2)
                   for key in ("credited", "saved")} for tool in TOOLS}


def table(report):
    print("| Category | Input | Saved T / R | Credited T / R | Kept T / R / total | "
          "p50 ms T / R | p95 ms T / R |")
    print("|---|---:|---:|---:|---:|---:|---:|")
    for category, row in report["summary"].items():
        def pair(key):
            return " / ".join(str(row[t][key]) for t in TOOLS)
        print(f"| {category} | {row['input']} | {pair('saved')} | {pair('credited')} | "
              f"{pair('kept')} / {row['checks']} | {pair('p50')} | {pair('p95')} |")
    total = report["summary"]["total"]
    print("\n| Tool | Credited saved | Raw saved | Weighted credited % | Weighted raw % |")
    print("|---|---:|---:|---:|---:|")
    for tool in TOOLS:
        w = total["weighted"][tool]
        print(f"| {tool} | {total[tool]['credited']} | {total[tool]['saved']} | "
              f"{w['credited']:.2f} | {w['saved']:.2f} |")
    for row in report["cases"]:
        for tool in TOOLS:
            lost = row["results"][tool]["missing"]
            if lost:
                print(f"\n- {tool} {row['name']} missed {', '.join(lost)}")


def run(runs, tessbit, rtk, modes):
    weights = load_weights({case.category for case in cases()})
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
        repo = Path(tmp) / "initialized-git-repo"
        repo.mkdir()
        subprocess.run(["git", "init", "--quiet"], cwd=repo, env=env, check=True)
        subprocess.run([tessbit, "init"], cwd=repo, env=env, check=True, capture_output=True)
        control = next(case for case in cases() if case.category == "control")
        real_use = run_case(control, prepare(control, repo, tessbit, rtk), repo, env, count, runs)
    groups = defaultdict(list)
    for row in rows:
        groups[row["category"]].append(row)
    by_category = {k: summary(v) for k, v in groups.items()}
    total = summary(rows)
    total["weighted"] = weighted(by_category, weights)
    return dict(rtk=version, runs=runs, tokenizer="o200k_base",
                summary={**by_category, "total": total,
                         "control in initialized git repo": summary([real_use])},
                cases=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        description="Compare two installed CLIs without installing hooks or recording real commands.")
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
