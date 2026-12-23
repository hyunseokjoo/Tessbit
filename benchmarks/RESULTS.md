# Tessbit vs rtk

**Baseline, 18 December 2026.** Tessbit saved **668 of 8,162 tokens (8.18%)** and rtk saved **5,081 (62.25%)**. Tessbit kept 90 of 90 required facts, rtk kept 76. Tessbit trails on raw savings and latency. No overall win.

[Method and commands](README.md) · [Case definitions](corpus.py) · [Tracking issue #93](https://github.com/hyunseokjoo/Tessbit/issues/93)

## Scoreboard, develop `2d49085` (19 December 2026)

**Goal.** The headline metric is **credited savings**: tokens saved only in cases that keep every required fact. Raw savings and the real-usage-weighted number are shown next to it in every report. Tessbit meets the goal when it also:

- saves more than rtk in every category,
- beats rtk on the real-usage replay, overall and on each of the top 10 commands,
- has a p50 at or below rtk's in an initialized git repo,
- shows hook savings in `tessbit stats`.

This table covers the fixed corpus only. The replay and hook criteria are measured separately.

Measured with `python3 -B benchmarks/compare.py --runs 21` against rtk 1.4.0, with an isolated `HOME` and `CARGO_TARGET_DIR`, on an otherwise idle macOS arm64 machine. Same 8,477-token input as the reruns below. Pairs are Tessbit / rtk.

| develop | Credited saved | Raw saved | Real-usage weighted | Kept | p50 ms | p95 ms | p50 ms, initialized git repo (`unknown` control only) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `2d49085` | **6,316 / 450** | 6,316 / 5,381 | 27.14% / 2.79% (raw 27.14% / 24.09%) | 90/90 · 76/90 | 11.54 / 5.07 | 13.26 / 7.37 | 3.53 / 5.03 |
| `9e91f3c` + #216 (TB-128) | **7,310 / 450** | 7,310 / 5,381 | 30.68% / 2.79% (raw 30.68% / 24.09%) | 90/90 · 76/90 | 12.55 / 5.55 | 16.14 / 9.25 | 4.39 / 6.24 |

The #216 row changes only git: credited and raw 1,064 → 1,089 against rtk's 33 and 892, with 16/16 facts kept. Develop `9e91f3c` (after #255's scoring change) measured 7,285 / 450 in the same session, with no other build running.

The real-usage-weighted column uses the weights in `usage_weights.json` (#238). For each category c, take the benchmark savings rate and multiply it by that category's share of real Bash output tokens: `weighted = 100 × Σ_c w_c × saved_c / input_c`. Credited savings use the same formula. The unit is the percent of real Bash output tokens saved. Categories with no benchmark case (about 30.7% of real output) and reads (33.5%, weighted 0, see below) together make up 64.14% and count as 0 for both tools. This is not a forecast of real-session savings: replaying the real records gives 2.6–4.7% (#227, #229).

**The reads weight is 0 for now (owner decision).**
- Real file reads (cat, sed, head, tail and similar) are 33.5% of real Bash output tokens.
- Existing modes save about 0.1% on them, with both tools. Tessbit saves 1,819 of 1,381,419 cat tokens and 548 of 923,713 sed tokens. rtk saves 0.
- The two benchmark reads cases are synthetic generated code and repeated numbered lines, so on the `2d49085` run they save about 400 times more than real reads do (about 870 times after #225).
- Weighting reads at their real share would add points that no real session shows. On the `2d49085` scoreboard run, Tessbit's weighted figure would rise from 27.14% to about 41.4%.
- The weight changes to 0.3349 once the corpus has a reads case that represents real file reads.

Tessbit saves more than rtk in every category, both credited and raw. All of rtk's credited savings come from the three cases where it keeps every fact and saves tokens: cargo-test (417), git-diff and git-status (33 together).

| Category | Input | Credited T / R | Raw T / R | Kept T / R / possible | Tessbit leads |
|---|---:|---:|---:|---:|---|
| reads | 1,207 | 515 / 0 | 515 / 0 | 8 / 8 / 8 | yes |
| search | 1,080 | 672 / 0 | 672 / 620 | 14 / 10 / 14 | yes |
| paths | 680 | 492 / 0 | 492 / 437 | 8 / 7 / 8 | yes |
| git | 1,310 | 1,064 / 33 | 1,064 / 892 | 16 / 15 / 16 | yes |
| rust | 535 | 434 / 417 | 434 / 417 | 6 / 6 / 6 | yes |
| python | 846 | 779 / 0 | 779 / 771 | 7 / 6 / 7 | yes |
| javascript | 883 | 579 / 0 | 579 / 474 | 13 / 10 / 13 | yes |
| json | 659 | 603 / 0 | 603 / 602 | 5 / 4 / 5 | yes |
| logs | 1,269 | 1,178 / 0 | 1,178 / 1,168 | 10 / 7 / 10 | yes |
| control | 8 | 0 / 0 | 0 / 0 | 3 / 3 / 3 | exact, as required |
| **Total** | **8,477** | **6,316 / 450** | **6,316 / 5,381** | **90 / 76 / 90** | |

**The p50 goal is not met.** Across all 17 cases, Tessbit's p50 is 11.54 ms and rtk's is 5.07 ms. Outside a git repo, every category except paths and control has a slower p50 than rtk (for example python 12.37 / 5.18 ms). The slowdown comes from the fixed cost of the filter and summary modes, and #234 targets that gap. In an initialized git repo, `compare.py` times only the `unknown` control case: 8 tokens that both tools pass through. That case's 3.53 / 5.03 ms says nothing about the filtering cases. Their p50 in an initialized git repo is not yet measured.

The sections below are the historical record, starting with the 18 December baseline.

## Fixed synthetic inputs

Tessbit `2edc5fe`, release profile, rtk 1.4.0, macOS arm64, Python 3.12.10, Cargo 1.99.1. Each CLI ran 21 times per case after validation. All 17 cases used the default adapters in `corpus.py`. Both tools saw the same bytes per case. A second run matched all hashes, output token counts, missing IDs and exit codes.

Values in pairs are Tessbit / rtk. “Credited” removes positive savings for any case missing a required fact. Raw savings and retention remain separate gates for a win. The control must stay exact.

| Category | Input | Saved | Credited | Kept T / R / possible | p50 ms | p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| Reads | 1,207 | 0 / 0 | 0 / 0 | 8 / 8 / 8 | 13.81 / 6.14 | 35.67 / 15.71 |
| Search | 1,080 | 0 / 620 | 0 / 0 | 14 / 10 / 14 | 11.53 / 5.82 | 11.97 / 6.59 |
| Paths | 680 | 0 / 437 | 0 / 0 | 8 / 7 / 8 | 11.12 / 6.22 | 11.71 / 8.00 |
| Git | 1,310 | 0 / 892 | 0 / 33 | 16 / 15 / 16 | 11.40 / 4.37 | 12.39 / 4.91 |
| Rust | 535 | 0 / 417 | 0 / 417 | 6 / 6 / 6 | 59.64 / 4.86 | 65.22 / 5.73 |
| Python | 487 | 0 / 421 | 0 / 0 | 7 / 6 / 7 | 64.84 / 5.75 | 71.82 / 8.34 |
| JavaScript | 927 | 0 / 524 | 0 / 0 | 13 / 10 / 13 | 38.41 / 5.85 | 103.39 / 10.67 |
| JSON | 659 | 327 / 602 | 327 / 0 | 5 / 4 / 5 | 63.71 / 6.41 | 81.13 / 7.29 |
| Logs | 1,269 | 341 / 1,168 | 341 / 0 | 10 / 7 / 10 | 60.38 / 5.55 | 65.60 / 6.28 |
| Opaque control | 8 | 0 / 0 | 0 / 0 | 3 / 3 / 3 | 12.00 / 5.67 | 12.92 / 6.11 |
| **Total** | **8,162** | **668 / 5,081** | **668 / 450** | **90 / 76 / 90** | **12.26 / 5.64** | **74.42 / 10.23** |

rtk omitted the last hit in each of two files for both grep and rg, last find path, last git-log subject, pytest warning count, Vitest location and error, TypeScript column, last JSON record, repeated log message and both log time endpoints. Both preserved the tested pipeline exits. The shell provided `pipefail`. Native wrapper and hook validation is pending.

### Review correction

The original 88 checks accepted a line number from the wrong file and matched numeric suffixes in counts. The updated 90 checks require the exact file, line and body for three hits per file, plus numeric boundaries. Removing just the last line in either search case now saves 14 raw tokens and earns zero credit. The table retains the initial timing samples because these changes affect only untimed scoring. A fresh 21-run check under higher load gave identical inputs, token counts and exits, with p50 of 37.18 / 11.44 ms and p95 of 166.49 / 27.42 ms.

## Local workload

The private snapshot used the first parser. Review subsequently corrected a potential undercount for native Codex commands returning JSON shaped like a tool envelope. The correction was verified on synthetic data only. The UTC cutoff was 2026-12-18 13:57. Claude contributed 7,917 matched results, 17,292,251 bytes and 4,374,041 tokens. Codex contributed 708 results, 1,978,863 bytes and 554,120 tokens. The scan excluded 106 duplicate IDs, 511 ambiguous nested calls and 10 unavailable results. These are observed output sizes, independent of provider billing.

Of **8,625 results and 4,928,161 tokens**, 8,304 results had compound shell syntax. Whole-result assignment can overstate an individual command's opportunity. The focused subset contains **618 results and 464,202 tokens**. Unknown executables are pooled to avoid disclosing names. Counts below are selected leading commands.

| Leading command | Calls | Bytes | Tokens | Focused calls | Focused tokens |
|---|---:|---:|---:|---:|---:|
| cat | 808 | 4,946,365 | 1,209,211 | 143 | 222,579 |
| sed | 1,047 | 2,863,221 | 684,236 | 126 | 63,656 |
| Other | 1,506 | 2,312,625 | 612,619 | 0 | 0 |
| grep | 1,126 | 2,047,664 | 508,103 | 137 | 49,735 |
| Python interpreter | 947 | 1,223,171 | 335,045 | 33 | 35,011 |
| git diff | 270 | 838,499 | 217,849 | 30 | 34,345 |
| ls | 300 | 564,974 | 169,012 | 8 | 1,026 |
| git status | 181 | 411,718 | 101,851 | 2 | 364 |
| gh pr | 241 | 309,917 | 91,572 | 23 | 11,360 |
| git fetch | 187 | 293,618 | 80,426 | 0 | 0 |
| git show | 94 | 327,381 | 77,467 | 4 | 9,438 |
| git log | 112 | 224,185 | 59,250 | 1 | 51 |
| find | 78 | 239,941 | 54,712 | 0 | 0 |
| rg | 70 | 167,119 | 45,951 | 18 | 10,131 |
| curl | 14 | 25,137 | 8,968 | 1 | 1,280 |
| cargo test | 9 | 16,073 | 5,897 | 0 | 0 |

Conservative offline routing saved **0 tokens** on the matched sample. Read, search and diff have no dedicated filter on this revision. Identical results for the same command label within a transcript account for only 3,659 tokens. Across cat, sed, head and tail, 4,412 of 161,201 lines overlap a prior block of six or more lines. Cross-call deduplication alone offers limited leverage here.

## Live commands in this checkout

`python3 -B benchmarks/dogfood.py` on `2edc5fe` measured release CLI stdout. The JSON evaluation contains timing numbers and may vary. The diff covers that commit against its parent.

| Command | Mode | Input | Output | Saved |
|---|---|---:|---:|---:|
| cat | pass | 1,610 | 1,610 | 0 |
| sed | pass | 1,339 | 1,339 | 0 |
| rg | pass | 1,452 | 1,452 | 0 |
| git ls-files | pass | 96 | 96 | 0 |
| git diff | pass | 6,334 | 6,334 | 0 |
| cargo test --lib | logs | 343 | 343 | 0 |
| filter_eval | json | 1,689 | 1,157 | 532 |

## Decision log and intended features

The first review covered the README, Gateway notes, 77 earlier issue bodies, PR descriptions through #100, and local architecture, domain, memory, schema and TB-01–30 design notes. The implementation snapshot is pinned above. Later PRs are tracked separately.

| Decision | Evidence and next check |
|---|---|
| [#95](https://github.com/hyunseokjoo/Tessbit/issues/95) Group search paths | 59,866 focused tokens. Repeated paths can be factored without hiding the last hit. Require all file, line and body triples in order. |
| [#96](https://github.com/hyunseokjoo/Tessbit/issues/96) Factor read prefixes | 286,235 focused tokens, the largest opportunity. Test reversibility before exposing any source transformation to agents. |
| [#97](https://github.com/hyunseokjoo/Tessbit/issues/97) Group directories | rtk saved 437 on find by omitting names. Retain every path, including the tail. |
| [#98](https://github.com/hyunseokjoo/Tessbit/issues/98) Reduce startup cost | The p95 gap exceeds 64 ms. Profile fresh process startup and counting while preserving token guards. |
| [#99](https://github.com/hyunseokjoo/Tessbit/issues/99) Compact diffs | 34,345 focused tokens. Keep every hunk coordinate and signed change. |
| Keep arbitrary Python and mixed commands unchanged | No reliable output contract for arbitrary scripts. Restrict experiments to recognized output structures. No shell evaluation of transcript data. |

### Existing work already assigned

- Filter storage, byte-exact recall, deletion, cache, bit settings, pipelines and search are covered by #7–9, #14–15, #26 and #43–46. Large logs and final token, byte and flush guards belong to #85–86.
- A single execution with exit and stderr preservation, Claude and Codex registration, detach, events and accounting belong to #16–20 and #40–42. #76 and #77 add explicit Cargo and timed-log modes. These do not cover automatic selection for read and search commands.
- CLI and JSON token reports, npm and Python launchers, and offline evaluation work are tracked by #37–39, #23–24 and #78–83. No package publication is needed.
- Project linkage, memory spaces, session observations, summaries, pins and one-time delivery are covered by #11–13, #21, #25 and #48–58. The local listener alone does not provide authenticated forwarding, cancellation, request metrics or evidence linkage. Those are in #27–30 and #60–67.
- Outside those issues, automatic routing for the dominant commands, hook-level access to recall, numbered reads, Git history and status, structured PR output, pytest, Vitest and TypeScript diagnostics still need evaluation. The sample had no leading pytest, Vitest or tsc calls. Their priority comes from benchmark losses. Dashboard/API, cross-agent handoff, automatic memory lifecycle, repository indexing and semantic or graph search remain design questions with no measured savings here.

## Reruns after merges

| develop | Change | Saved T / R | Kept T / R | p50 ms T / R | p95 ms T / R | Live savings |
|---|---|---:|---:|---:|---:|---:|
| `8b220ce` | #88, #91, #92 | 668 / 5,081 | 88/88 · 76/88 | 76.60 / 13.97 | 364.34 / 28.70 | 532, JSON only |
| `d4dc55a` | #101, #104 | 668 / 5,081 | 90/90 · 76/90 | 32.60 / 6.84 | 109.87 / 14.16 | 532, JSON only |
| `a830748` | #102, #94 | 668 / 5,081 | 90/90 · 76/90 | 48.56 / 9.34 | 123.74 / 17.57 | 532, JSON only |
| `77aa7ea` | #120 | 668 / 5,081 | 90/90 · 76/90 | 47.74 / 8.95 | 131.57 / 17.42 | 532, JSON only |
| `328f428` | #119 | 668 / 5,081 | 90/90 · 76/90 | 39.64 / 8.75 | 139.97 / 14.20 | 532, JSON only |
| `f12238c` | #100 oversized logs | 668 / 5,081 | 90/90 · 76/90 | 29.49 / 7.76 | 192.84 / 14.56 | 532, JSON only |
| `6120e7b` | 2026-12-19: summary/filter modes from #123, #131, #134, #136, #137, #148; #148 logs added 837 | 3,247 / 5,081 | 90/90 · 76/90 | 10.64 / 7.37 | 22.22 / 11.49 | 532 default, 1,933 with those modes |
| `20dc8b8` | 2026-12-19. Input is 8,477 after #176, so not comparable with earlier rows. On the 8,162 input: #151 json +276, #155 vitest +341, #163 tsc +382, #157 git-log +838 (5,084 / 5,081); #181 and #135 +0. #176 gave 4,945 / 5,381, then #183 vitest +151, #166 +0, #178 cat +515 | 5,611 / 5,381 | 90/90 · 76/90 | 14.81 / 7.84 | 25.54 / 13.89 | 532 default, 5,416 with those modes |
| `75786f7` | 2026-12-19. Same 8,477 input. #185 +0 (no search case has context lines or unnumbered paths), #190 pytest +68 (256 → 188 tokens out), #193 find +177 (215 → 38). #161 and #173 are gateway only. Local replay at the 2026-12-19T00:09:48Z cutoff: #185 matches 8,817 → 10,734, #193 +0 | 5,856 / 5,381 | 90/90 · 76/90 | 12.32 / 5.58 | 15.48 / 8.31 | 532 default, 5,435 with those modes |
| `68ed3f3` | 2026-12-19. Same 8,477 input. #195 git-status +201 (265 → 64 tokens out). #191 gh-list and #197 git-show +0, because no fixed case uses them. On real commands they save 498–796 per list (rtk drops rows and cuts titles) and 1,439–2,810 per `git show`. #153 and #154 are memory only. Local replay at the 2026-12-19T01:33:36Z cutoff: matches+paths+json+logs 11,665, git-status +0 (2 short calls) | 6,057 / 5,381 | 90/90 · 76/90 | 11.76 / 5.12 | 13.71 / 8.01 | 532 default, 5,502 with those modes |
| `#215` | 2026-12-19, on develop `5428bd9` plus this change. Same 8,477 input. #215 search +128 (268 → 204 tokens out per case): consecutive line numbers within one file become one `21-38:` range header followed by the raw bodies. The grep/rg must-keep regex now also reads that header (body for line N is N−a lines below `a-b:`); `reference.json` signatures for grep and rg change with it, while the facts and rtk's misses stay the same. Local replay at the 2026-12-19T00:00:00Z cutoff, whole outputs through matches: grep 40,465 → 41,649 saved (1,206 calls), rg 691 → 696 (100 calls) | 6,195 / 5,381 | 90/90 · 76/90 | 12.08 / 5.36 | 13.73 / 7.78 | grep +1,184, rg +5 with matches |
| `#211/#214` | 2026-12-19, on develop `93677c7` plus this change. Same 8,477 input. pytest +121 (188 → 67 tokens out): a single-frame failure block becomes `FAILED id`, `file:line > source` and its `E` lines up to pytest's `assert` introspection, and warnings become one `(N× file:line Kind, ...)` suffix on the totals line when the counts add up to the total. Python saves 779 vs rtk 771 with 7/7 kept. No other case changed. Local replay: +0 (no local pytest calls) | 6,316 / 5,381 | 90/90 · 76/90 | 13.1 / 6.28 | 24.11 / 11.18 | +0 |
| `2d49085` | 2026-12-19. Same 8,477 input. Scoreboard rerun. Since `68ed3f3` (6,057 saved), these benchmark-affecting PRs merged: #201, #203, #204 and #213 (+10 together, measured at `5428bd9`), #217 (search +128, 6,195 at `#215`), #223 (a range-check fix, +0) and #228 (pytest +121). The other merges in that span are hook, memory, CLI and docs changes. Credited 6,316 / 450, real-usage weighted 27.14% / 2.79% (raw 27.14% / 24.09%). In an initialized git repo, the `unknown` passthrough control's p50 is 3.53 / 5.03 ms; the filtering cases are not yet measured there. The p50 goal is not met overall. See the scoreboard at the top | 6,316 / 5,381 | 90/90 · 76/90 | 11.54 / 5.07 | 13.26 / 7.37 | not rerun |
| `#225` | 2026-12-19, on develop `6fc999b` plus this change. Same 8,477 input and checklists. Scoring rule (owner-approved): a lossless range notation keeps a fact only if `benchmarks/decode.py`, which shares no code with the filters, restores the input byte for byte, for both tools. sed-numbered uses `read-blocks` (616 → 54 tokens out), ls uses `paths` (160 → 21), and matches now runs read-blocks after factoring (grep and rg 204 → 70 each). Read-blocks keeps its input unless the fold saves tokens, and matches passes through bodies that start with the `… ` marker. +969 raw and credited (issue estimate +701 to +1,077). rtk is unchanged: none of its outputs decodes, and its misses are the same. Credited 7,285 / 450, real-usage weighted 30.38% / 2.79% (raw 30.38% / 24.09%). In an initialized git repo, the `unknown` passthrough control's p50 is 3.73 / 5.42 ms; the filtering cases are not measured there. Reads, search and paths p50 rise from about 5–9 to about 9 ms, because those cases now run a filter instead of passing through | 7,285 / 5,381 | 90/90 · 76/90 | 12.13 / 5.42 | 13.62 / 7.87 | not rerun |
| `#299` | 2026-12-22, on develop `0f7c063` plus this change. Same 8,477 input and checklists. Vitest +128 (200 → 72 tokens out, 5/5 facts kept): each failure becomes its `FAIL` row, first error line and `❯ file:line:col` rows, and the totals lose their alignment spaces. The `RUN` header, failing-file tree, `Failed Tests N` divider, `- Expected`/`+ Received` diff, code frame and blank lines go to the saved file. A block without a location row, with a multi-line message or with a snapshot mismatch (`Error: Snapshot …`) keeps the previous format. JavaScript saves 707 vs rtk 474. No other case changed (7,310 before on the same base). On a real Vitest 5.1.2 run with failures in two files, 631 → 125 tokens out (previous build 362). The load average was about 4 to 6 during the timed run, so the machine was not idle. Local replay not rerun. Issue #226 found no vitest among the top 45 local commands | 7,438 / 5,381 | 90/90 · 76/90 | 11.97 / 4.92 | 13.58 / 8.33 | not rerun |
| `#239` | 2026-12-23, on develop `f616170` plus this change. **New input: 14,269 tokens, 101 checks, 18 cases**, so not comparable with earlier rows. The new `gh-api-pr` case (synthetic one-line pull request JSON, 5,792 tokens) is 40.6% of the input. `summary:json` turns it into 1,339 tokens with 11/11 facts. rtk returns 2,093 and loses number, state, title, merged, merge commit and both labels. Raw with the case: 11,927 / 9,080 (1.31x). Raw without it, on the old 8,477 input: 7,474 / 5,381 (1.39x), and this change moves no other case. Credited with / without: 11,927 / 450 and 7,474 / 450. Real-usage weighted with: 30.85% / 2.79% (raw 30.85% / 23.50%). Without: 31.17% / 2.79% (raw 31.17% / 24.09%). The owner has not settled the size of the case. Timings ran on a busy machine | 11,927 / 9,080 | 101/101 · 80/101 | 19.95 / 11.52 | 25.85 / 17.81 | not rerun |

Each row uses 21 samples per case. The first precedes the checklist correction. Subsequent runs use file-specific search checks and numeric boundaries. Starting with `a830748` the Vitest checks distinguish test totals from file totals. Through `f12238c` all 17 input hashes, output token counts and observed exits were unchanged. At `6120e7b` the inputs, exits and rtk counts still match `reference.json`, and Tessbit's output changed in the eight cases that now use those modes. Concurrent builds varied. These times include machine contention, so they cannot isolate the effect of a storage or reporting change.

**Input change, #142.** The pytest and vitest inputs are now real tool output: pytest 9.0.3 `-v` in a clean venv and Vitest 5.1.2 `npx vitest run 2>&1` with no TTY and no NO_COLOR, paths shortened to `/work`. The input total is 8,477 tokens, so later rows are not comparable with earlier ones. On one build (develop `08e5875`) the change moved Tessbit from 4,246 to 4,107 and rtk from 5,081 to 5,381 saved tokens, with 90/90 vs 76/90 kept. Vitest 5 prints no passing file rows, so Tessbit saves 46 of 397 tokens on it.

At `8b220ce` the original local sample had identical per-command counts to the baseline. Later runs used synthetic inputs and repository commands only. The native and nested Codex JSON parsing corrections have synthetic regression coverage. They may affect the earlier private estimates.

### Follow-up decisions

| Issues | Evidence and decision |
|---|---|
| #105 | Pin the benchmark inputs and checklists. Measure opt-in filters separately from actual hook behavior. |
| #106–108 | In the first snapshot, numbered cat accounted for 79,789 tokens, long ls flags for 74,468 and diffstat for 40,891. These are first-command estimates. Test each recognized structure independently. |
| #109–110 | Git status barely shrank in rtk and the tail of Git history disappeared. Preserve every status/path and commit/subject pair. |
| #111–114 | A manual filter has no automatic reach. Use the same verified modes in the wrapper and client-specific hooks. Keep unknown shell input unchanged and make raw storage opt-in. |
| #115–118 | Address the observed pytest warning, Vitest error and location, TypeScript column and JSON tail losses after the dominant local commands. |

### Filter priorities after #100

The raw deficit is **4,413 tokens**. The oversized-log fix reduced a separate 8,400,000-byte repeated input to 23 bytes. That stress probe measures bytes and is outside the fixed comparison. No public case changed. Further comparison runs follow filter changes only.

- #122 and #115 come first. Rust and pytest have a combined deficit of 838 tokens. Preserve failure names, source positions, error text, totals, warnings and status. Count the cost of a single recovery line and the time to save the original. A checklist plus a working recovery command permits dropping passing rows. This supersedes the earlier per-transform reversibility requirement, including #96.
- #111–113 follow the first two summaries. A manual replay is evidence of potential savings only. Measure automatic routing separately. Require explicit permission to store originals and leave commands unchanged if client approval or sandbox semantics are uncertain. #114 depends on scoped storage and recall.
- #124, #116, #125 and #117 cover build and JavaScript diagnostics. The fixed JavaScript deficit is 524 tokens. Keep supplementary build and Jest fixtures separate from the original 17.
- #109–110, #126, #99, #95 and #97 address Git, search and paths. The fixed deficits are 892, 620 and 437 tokens respectively. Check actual reach against the focused counts above.
- #98 remains necessary even when a case wins on tokens. The median and tail vary with load and the fixed comparison still shows a substantial latency gap.
