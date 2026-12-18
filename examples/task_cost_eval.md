# Offline task cost comparison

`task_cost_eval` is a development-only Rust example for synthetic or exported JSONL.
It reads the two supplied files and writes a deterministic JSON report to stdout.
It makes no provider calls and does not read Tessbit configuration, history, or a database.

## Run the synthetic comparison

1. Build the example.

   ```sh
   cargo build --locked --offline --example task_cost_eval
   ```

2. Compare the committed fixtures.

   ```sh
   target/debug/examples/task_cost_eval tests/fixtures/task_cost_eval/baseline.jsonl tests/fixtures/task_cost_eval/experiment.jsonl
   ```

The synthetic fixture has these exact results. A currency unit contains 1,000,000 micros.

| Report field | Baseline | Experiment |
| --- | ---: | ---: |
| Tasks | 2 | 2 |
| Successes | 2 | 1 |
| Success rate | 1.0 | 0.5 |
| Original requeries | 0 | 3 |
| Provider input tokens, including cache | 200 | 240 |
| Provider cached input tokens | 120 | 40 |
| Provider non-cached input tokens | 80 | 200 |
| Provider output tokens | 40 | 20 |
| Filter input tokens | 1800 | 1800 |
| Filter output tokens | 600 | 200 |
| Total billed USD | 4 | 3 |
| Billed USD per success | 2 | 3 |

Both output counts decrease while cost per success increases.
The failed experiment run contributes USD 2 of its USD 3 total.
These are explicit synthetic bills, not prices or a measured saving from real accounts.

## JSONL reference

Each nonblank line is one JSON object with these fields. Unknown fields are errors.

| Field | Type and meaning |
| --- | --- |
| `task_id` | Nonblank string identifying the task |
| `model` | Nonblank model identifier |
| `environment` | Nonblank environment identifier |
| `repetition` | Unsigned integer identifying the trial |
| `success` | Boolean outcome of the complete task |
| `original_requeries` | Unsigned count of original-content requeries for the complete run |
| `provider_usage` | Object with optional unsigned `input_tokens`, `cached_input_tokens`, and `output_tokens` |
| `filter_tokens` | Object with optional unsigned `input_tokens` and `output_tokens` |
| `billing` | Optional object with `currency` and optional unsigned `amount_micros` |

The four identity fields must match exactly across files, regardless of row order.
Each identity occurs once per condition. Distinct repetitions of the same task are allowed.
The CLI rejects missing partners, duplicate identities, empty conditions, invalid JSON, invalid types, and overflowing totals.
No timestamp, request proximity, or content similarity participates in pairing.
Each row contains the whole run's usage and bill, including its retries.
Exporters must avoid counting the same provider response twice within a row.

`cached_input_tokens` is a subset of provider `input_tokens`.
The CLI rejects a cache count larger than a known input count.
It never adds cached input to provider input or combines filter counts with provider usage.
If any row omits a usage count, the corresponding aggregate is `null`.
Missing cache is unknown, while explicit zero is measured.
Missing cache or input makes the non-cached input aggregate `null`.

`amount_micros` is an explicit billed amount in millionths of the stated currency.
The currency must be a three-letter uppercase code and must agree across both files.
The CLI performs no currency conversion and applies no token prices.
Negative, fractional, and string amounts are errors.
If any run lacks billing or its amount, that condition's `total_billed_micros` is `null`.
Its `cost_per_success.status` is `unmeasured` with reason `missing_billing`.
With complete bills but zero successes, the total remains available and cost per success is `unmeasured` with reason `no_successes`.
Explicit zero bills remain measured when successes exist.

For measured cost, `cost_per_success.amount_micros` equals the condition's total bill divided by its successes.
Integer totals are exact within `u64`; the displayed quotient uses floating point.
Use the total and success count for an exact fraction when rounding matters.
`success_rate` is a fraction between zero and one.
The report exits with code 0 even if tasks failed or cost is unmeasured.
Invalid input, unreadable files, invalid arguments, and report write errors exit with code 2.

## Verification

Run the Rust module tests and CLI integration tests separately.

```sh
cargo test --locked --offline --example task_cost_eval
cargo test --locked --offline --test task_cost_eval
```

The integration test builds and invokes the actual example executable.
It uses temporary input files, a temporary working directory, cleared environment variables, an empty executable search path, and temporary user directories.
It checks byte-identical stdout and exit code 0 across reruns and reordered input.
Invalid input produces no report and exits with code 2.
Database and history sentinel bytes remain unchanged.
On macOS, `sandbox-exec` also denies network access, child processes, and access to the temporary user and working directories.
Other platforms use environment and directory isolation without an OS network denial.

These tests prove the accounting and pairing rules for synthetic data.
They do not verify exported bills, task labels, live provider behavior, or generalization across models and environments.
