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
