# Task cost evaluation verification

The goal is an offline comparison of paired task outcomes and explicit bills.
The synthetic example proves that reduced output can accompany increased cost per successful task.

## Revision and scope

- Start branch: `feat/tb80-task-cost-eval`.
- Fetched base: `2edc5feff1ff20e48c17343edb97d538944550c0` from `origin/develop`.
- `git merge-base --is-ancestor 2edc5fe origin/develop` exited with code 0 before implementation.
- The worktree was clean before implementation. No repository `AGENTS.md` was present.
- Changes contain only the new example, its guide, this evidence, its integration test, and two synthetic fixtures.

The library, Cargo files, existing evaluation tools, public README, and database code are unchanged.
During verification, another worker advanced `origin/develop` to `35448c439b905a452eb909a2db777d8e0e74e9ce`.
The recorded base remains the fetched starting revision.

## Local checks

Verified on macOS arm64 with `rustc 1.99.1` and `cargo 1.99.1`.
Cargo used two build jobs, offline dependency resolution, a temporary target directory, and temporary user directories.
The environment contained only tool paths, those directories, and the existing Cargo dependency cache path.
No real account or provider call participated.

| Command | Exit code | Result |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | 0 | Formatting passed |
| `cargo check --locked --offline --all-targets --all-features` | 0 | All targets passed |
| `cargo clippy --locked --offline --all-targets --all-features -- -D warnings` | 0 | No warnings |
| `cargo test --locked --offline --example task_cost_eval` | 0 | 6 module tests passed |
| `cargo test --locked --offline --test task_cost_eval` | 0 | 3 CLI tests passed |
| `cargo test --locked --offline --all-features -- --test-threads=1` | 0 | 95 tests passed; 0 failed |
| `cargo test --locked --offline --bench filters` | 0 | All four benchmark smoke cases passed |
| `cargo-audit audit --file Cargo.lock --no-fetch` | 0 | No vulnerabilities in 155 dependencies against 1662 cached advisories |
| `git diff --check` | 0 | No whitespace errors |

After the final accounting change, formatting, check, Clippy, and both dedicated test commands passed again.
The full test suite completed after that change.
The local audit uses the installed cached advisory database; CI refreshes the database.

## Actual CLI replay

The executable was built from this worktree, then invoked twice with copies of the committed fixtures in a temporary directory.
Both invocations ran with a cleared environment, temporary user directories, and an empty executable search path.
The macOS sandbox denied network access, child processes, and reads or writes to the temporary user and working directories.

- Exit codes: `0`, `0`.
- Stdout: 1022 bytes, identical byte for byte; stderr was empty.
- Stdout SHA-256: `99de69bea71de0b3f3c7bd0ded086b006b375233fadfce06b9749d82b32766cf`.
- A changed task ID produced exit code `2`, empty stdout, and an `unmatched task pairs` diagnostic.
- Database and history sentinel bytes remained unchanged.

The CLI test also reverses the experiment rows and asserts identical report bytes.
It asserts baseline success `2/2`, total `4000000` micros, and cost per success `2000000` micros.
It asserts experiment success `1/2`, total `3000000` micros, and cost per success `3000000` micros.
Provider output falls from 40 to 20 tokens, and filter output falls from 600 to 200 tokens.
See [the example guide](task_cost_eval.md) for all condition totals and replay commands.

## Review and limits

The architect comparison considered a new library module and a standalone example.
The standalone example owns parsing, pairing, and accounting, so no production interface or Cargo change is needed.
The Laziness Protocol kept the implementation in the example and reused the existing Cargo integration-test pattern.
Prove It Works required the real executable replay and observable exit codes.
Explain the Number kept synthetic bills separate from provider prices and counted the failed run's bill.

The precommit ponytail review removed an unused baseline-input option in the test helper.
The correctness pass made missing billing take precedence over unmeasurable partial totals, independent of row order.
The deslop and unslop passes found no further changes to make.
The comment review ran locally because this task prohibits helper workers.

The completion debt scan found one existing marker at `src/tokens.rs:8` with no explicit upgrade trigger.
This change adds no ponytail debt markers.
No performance claim or generalization across tasks, models, or environments follows from these fixtures.
Bills and success labels are supplied inputs; the CLI cannot authenticate them.
The displayed quotient uses floating point; integer totals and success counts preserve its exact fraction.
OS network denial is tested on macOS. Other platforms use environment and directory isolation.

## Object-only JSON regression follow-up

Starting PR #94 revision: `277ada42b01b29101d29c7a030bf608ad07183c4`.
The row, `provider_usage`, `filter_tokens`, and `billing` previously accepted positional arrays.
New regression tests were added before changing the parser.
The module command exited 101 (6 passed, 1 failed); the CLI command exited 101 (5 passed, 4 failed).
Each CLI failure was an independent array case that incorrectly exited 0 and printed a report.

| First experiment row mutation | Before: exit / stdout bytes | After: exit / stdout bytes |
| --- | --- | --- |
| Whole row in declared field order | 0 / 1022 | 2 / 0 |
| `provider_usage` in declared field order | 0 / 1022 | 2 / 0 |
| `filter_tokens` in declared field order | 0 / 1022 | 2 / 0 |
| `billing: ["USD", 9000000]` | 0 / 1024 | 2 / 0 |

The billing array incorrectly reported total and cost per success of 10000000 micros.
After the fix, every array diagnostic names `experiment.jsonl:1`, rejects `sequence`, and expects a JSON object of the relevant struct type.
The parser forwards map entries directly to the existing Serde struct deserializer, preserving duplicate and unknown field errors.
CLI regressions verify duplicate fields at all four object boundaries and missing `amount_micros` remaining unmeasured.
The existing normal/reversed report equality, failed-run cost, zero-success, and cache-subset tests still pass.

All commands below used a cleared environment, temporary HOME/config directories, offline dependencies, two build jobs, and a dedicated temporary target directory.
Actual CLI replays also denied network access and child processes with the macOS sandbox.

| Command | Exit | Result |
| --- | ---: | --- |
| `cargo test --locked --offline --example task_cost_eval` | 0 | 7 module tests |
| `cargo test --locked --offline --test task_cost_eval` | 0 | 9 actual CLI tests |
| `cargo fmt --all -- --check` | 0 | Formatting |
| `cargo check --locked --offline --all-targets --all-features` | 0 | All targets/features |
| `cargo clippy --locked --offline --all-targets --all-features -- -D warnings` | 0 | No warnings |
| `cargo test --locked --offline --all-features -- --test-threads=1` | 0 | 101 tests |
| `cargo test --locked --offline --bench filters` | 0 | Four benchmark smoke cases |
| `cargo-audit audit --file Cargo.lock --no-fetch` | 0 | 155 dependencies, 1662 cached advisories |
| `git diff --check` | 0 | No whitespace errors |

An isolated source archive combined develop `8fa5944b72559215a668787146dae9a88c899990` with the PR's six example/test files.
It used its own target and user directories, separate from the PR worktree.
Before the fix, its CLI regression command exited 101 with the same four failures; direct replays reproduced all four accepted arrays and the 10000000-micro billing error.
After applying the example parser fix, its module tests (7) and CLI tests (9) passed, and direct replays rejected all four arrays with exit 2 and empty stdout.
An initial integration attempt shared the PR target directory and reused its example binary; that result was discarded and replaced by the separate-target run above.

Raw command logs and before/after JSON captures are retained at `/private/tmp/tb80-array-fix-kbwzYm` and its `integration-run` subdirectory.
The local audit uses cached advisories; GitHub CI refreshes them.
No real account, paid provider call, database access, deployment, merge, or backup-ref/stash mutation participated.
