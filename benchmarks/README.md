# Comparing Tessbit with rtk

[Scoreboard and decisions](RESULTS.md) · [Public fixtures and checklists](corpus.py)

Use Python 3.10+, Bash, Rust stable, and the official [rtk 1.4.0 release](https://github.com/rtk-ai/rtk/releases/tag/v1.4.0). The Python scripts use only the standard library. The Rust example uses Tessbit's embedded o200k_base tokenizer. No API key, agent session, hook registration or database initialization is required.

### Reproduce the comparison

1. Download the rtk binary for the host and verify its release digest. The baseline used macOS arm64 and the following commands in a disposable directory.

```sh
gh release download v1.4.0 -R rtk-ai/rtk -p rtk-aarch64-apple-darwin.tar.gz
echo 'fc29c0490326f1a165283f5cab5a33f41849f13f1b1aec9f163dcab4715c7044  rtk-aarch64-apple-darwin.tar.gz' | shasum -a 256 -c -
tar xzf rtk-aarch64-apple-darwin.tar.gz rtk
export PATH="$PWD:$PATH"
```

2. From the repository root run the following. Only dependency installation needs network access.

```sh
cargo build --locked --release --bins --examples
python3 -B -m unittest discover -s benchmarks
python3 -B benchmarks/compare.py --runs 21
python3 -B benchmarks/dogfood.py
```

3. For machine-readable per-case hashes, adapters, exit codes, missing IDs and all timing samples use `python3 -B benchmarks/compare.py --runs 21 --json`. Use `--tessbit PATH` for a different release binary or `--rtk PATH` for the pinned comparator. Pass `--mode grep=matches --mode rg=matches` once those modes exist. Record overrides with each result. An unknown filter or unstable output fails the run.

### Method

The Rust test case selects `summary:cargo-test`. For each invocation, the harness creates a fresh private directory and supplies `--keep full.log`. The timing includes saving and syncing the file. The token count includes the single recovery line. The harness compares the saved file with the complete input outside the timer. To replay the original pass/logs baseline for Rust use `--mode cargo-test=logs`.

To use the CLI in Bash, run `set -o pipefail` and then `cargo test | tessbit summarize cargo-test --keep full.log`. Read the original with `cat -- full.log` in that directory. Choose a new file in a trusted directory outside version control for sensitive output. The caller owns retention and cleanup. This is an explicit file export, separate from the planned workspace recall store. Only Unix can currently create the private file. Missing consent (no `--keep`) is a usage error. The CLI passes through unsupported inputs, files that already exist, unsafe shell paths, save errors, inputs above 8 MiB or lines above 64 KiB. A failed write may leave a partial private file. Only a successful save can produce a reference.

- Each case generates one UTF-8 payload. Tessbit receives those bytes on stdin. rtk receives the same bytes using `pipe --filter`, `read` for source text, or `json` for JSON. For `ls` the harness creates an isolated directory and verifies that `ls -1` yields precisely the expected bytes before invoking `rtk ls -1`. The native listing includes filesystem work. No input comes from a private transcript. rtk telemetry is disabled and both CLIs get a temporary home.
- The baseline uses the closest safe explicit Tessbit mode available at the measured revision. Unsupported cases take `pass`. A separate untimed invocation sends the original and final streams to `examples/replay_counts.rs`. Input tokens minus stdout and stderr tokens gives signed savings. The aggregate sums counts across examples, so a long fixture has more weight. Keep transcript frequency estimates separate.
- Each named check in `corpus.py` is worth one point, plus one per exit and a byte-exact check for the opaque control. Tests include failing names, diagnostics, locations, warning counts, hunk coordinates and signed changes. Patterns allow equivalent forms where known. A recall hint alone cannot satisfy a missing fact. A range notation (`… N lines:` from read-blocks, `{a..b}` in paths, `a-b:` in matches) keeps the facts it hides only when the independent decoder in `decode.py`, which shares no code with the filters, restores the input byte for byte. Otherwise the checks see only the literal output. The same rule applies to rtk. `compare.py` reports four numbers per tool under the table and in `--json` `summary.total`: credited saved (the headline), raw saved, weighted credited % and weighted raw %. Weighted % is `100 × Σ_c w_c × saved_c / input_c` over categories c. The weights in `usage_weights.json` are each category's share of real Bash output tokens. They hold aggregate counts only, and reads is weighted 0 (see RESULTS.md). `compare.py` stops with an error when a corpus category has no weight, a weight is negative or not a number, or the weights sum to more than 1. The checks sample facts and do not establish semantic equivalence. Every miss disqualifies positive savings on that case. Expansions count even when a check fails.
- For stdin adapters a separate Bash `pipefail` probe feeds the same bytes and exits with the fixture status. The script checks the resulting exit and verifies identical streams. This measures the shell pipeline contract. It gives no evidence that a hook or native process wrapper preserves a child status. A file adapter must succeed with status zero. Failures of a filter itself abort measurement.
- Each case has an untimed validation run, followed by alternating CLI order with a new process per invocation. Timings cover process startup through captured stdout, stderr and exit, including any internal token counting. External scoring, fixture setup and the exit probe are outside the timer. Per-category and overall latency pool all samples and use the median and nearest-rank p95. Run on an idle machine for comparisons. No fixed CI time limit is implied.
- `dogfood.py` runs seven fixed commands in this checkout and pipes their stdout through the release binary. It deliberately excludes child stderr from savings. The latest change, test names and timing fields may vary. Run in a trusted checkout with Git history, ripgrep and cached Cargo dependencies.

### The `gh-api-pr` case

This case is a synthetic copy of a one-line `gh api` pull request response at its real size, 5,792 tokens. It makes up 40.6% of the 14,269 input tokens, so report totals with and without it. The owner has not settled its size.

| Baseline, Tessbit / rtk | Input | Raw saved | Credited saved | Kept |
|---|---:|---:|---:|---:|
| With `gh-api-pr` | 14,269 | 11,927 / 9,080 | 11,927 / 450 | 101 / 80 / 101 |
| Without `gh-api-pr` | 8,477 | 7,474 / 5,381 | 7,474 / 450 | 90 / 76 / 90 |

### Local usage only

```sh
python3 -B benchmarks/usage.py --until 2026-12-18T13:57:00.000Z
```

Omit the timestamp for a fresh snapshot. This optional scan walks local Claude Code projects and Codex sessions. It never evaluates commands, imports them into a database or calls rtk. Private output is sent through a local pipe to the Rust example, which returns two numbers or an unmeasured result. Only fixed command labels and aggregate counters leave the script. Keep local data and diagnostics out of git.

Match Claude Bash tool IDs and Codex response call IDs within one JSONL file. Suppress repeated result IDs across files per provider. Accept native shell calls and a single literal nested `tools.exec_command` in a Codex exec event. Rebuild a Codex exec result from its printed items, one line per `text()` call, and replace any item that is exactly a Codex result object (`chunk_id`, `output` and only other envelope keys) with its `output`. Unwrap other outer result objects only for a direct `text(await tools.exec_command(...))` call. Preserve JSON printed via `.output` even if it has an `output` key. Drop the final `Shell cwd was reset to …` line that Claude Code appends. Skip ambiguous scripts, unavailable results and compression placeholders. Count observed result text, which may already have been truncated, merged with stderr or formatted by the client. Nested calls can include surrounding tool text. The parser is a workload estimate, unsuitable for deciding which commands may be executed.

A compound result is charged once to its first executable after setup. The narrower “focused” column permits a leading `cd &&` and simple output pipes such as `head` or `sort`. It excludes unknown commands, multiline scripts, redirects and mixed producers. These are shell heuristics. Only non-compound build/test output is routed to `logs` and recognizable jq, curl or gh api JSON to `json`. Other results pass through. The report separates exact same-label repeated output tokens from six-line overlap across reads within one file. Neither is counted as saved.

### Comparing a candidate mode

Use a release build you have reviewed locally. The optional candidate runner submits only **focused** result text to the selected stdin filter. It runs the repository binary with fixed arguments in a temporary, uninitialized directory. It never runs an executable named in a transcript or sends text to rtk. Empty-input probes must succeed before reading any records. Unsupported filters abort the run.

After the corresponding filters land, compare them using the same cutoff.

```sh
python3 -B benchmarks/candidate.py --until 2026-12-18T13:57:00.000Z --mode matches --mode paths
python3 -B benchmarks/dogfood.py --diff-rev 2edc5fe --mode rg=matches --mode paths=paths
```

`candidate_calls` and `candidate_tokens` are the measured subset. `candidate_saved` is signed and already included in `saved`. `reduced`, `unchanged` and `expanded` count individual results by token delta. `candidate_unmeasured` counts selected results without a token measurement. A label can be selected by one candidate per run. For example, test `read-blocks` and `numbered` separately because both target cat and sed. Report their results separately to avoid double counting. A decrease in this replay is an explicit-mode opportunity. Automatic hook coverage and information retention require separate evidence.

`--diff-rev` pins the actual Git diff to one commit and its first parent. The other dogfood inputs reflect the current checkout. For a build with Rust test summaries use `--mode "cargo test=summary:cargo-test"` on the repository commands. This option includes the recovery trailer and writes the original to a temporary directory. The optional local usage runner accepts stdin filters only. `reference.json` records the original case-level token counts, missing facts and a fingerprint of each input, adapter, exit and checklist. Changing a mode under test leaves that fingerprint alone. Changing the corpus requires a separate comparison with a new baseline.
