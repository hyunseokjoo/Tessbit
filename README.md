# Tessbit

A local Rust CLI for reducing repetitive tool output. The filters run offline and require no setup, database, or model credentials.

```sh
cargo build --locked
./target/debug/tessbit --version
printf 'connecting\nconnecting\nERROR 42\n' | ./target/debug/tessbit filter --mode logs
printf '{ "name": "a b", "count": 2 }' | ./target/debug/tessbit filter --mode json
```

| Command | Behavior |
| --- | --- |
| `filter` or `filter --mode pass` | Stream all bytes unchanged. |
| `filter --mode logs` | Collapse consecutive identical lines only when the output is shorter. |
| `filter --mode json` | Remove structural whitespace from valid JSON while preserving duplicate keys, string contents and numeric literals. |

The two transforming modes buffer up to 8 MiB plus one byte to check size. Larger inputs and invalid UTF-8 pass through unchanged. Invalid JSON passes through in JSON mode. Usage errors exit with status 2.

The 8 MiB limit bounds the input buffer, not total process memory. Token counting
also allocates tokenizer data and working memory. A long line without newlines
can use hundreds of MiB, even when the filter leaves its bytes unchanged.

See [issues](https://github.com/hyunseokjoo/Tessbit/issues) for planned integrations.

## Development

Use [rustup](https://rustup.rs/) to install the stable toolchain declared in
`rust-toolchain.toml`, including rust-analyzer, Clippy, and rustfmt.

Run the same checks as CI before opening a pull request:

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo test --locked --bench filters
```

Install the additional development tools once:

```sh
cargo install --locked cargo-audit flamegraph
```

Audit dependencies, including benchmark dev-dependencies, against the RustSec
advisory database (requires network access):

```sh
cargo audit --file Cargo.lock
```

### Performance

Criterion compares each transforming filter with passthrough on the same input,
reporting processing latency and byte throughput.

```sh
cargo bench --bench filters
```

Open `target/criterion/report/index.html` for the HTML report.
For CPU profiling, run a single benchmark with Flamegraph:

```sh
cargo flamegraph --bench filters \
  --output target/flamegraph.svg -- --bench --profile-time 10 logs/logs
```

Open `target/flamegraph.svg` to inspect the profile. Flamegraph requires
Xcode's `xctrace` on macOS or `perf` on Linux. On Linux with lld or mold, set
`RUSTFLAGS="-C link-arg=-Wl,--no-rosegment"` when profiling. Required profiler
permissions depend on the system. CI only smoke-tests benchmarks; performance
measurements should run on a quiet local machine.

The 8 MiB single-line case is opt-in because token counting needs substantial
memory. Normal CI benchmark smoke tests omit it. Run it once per mode in release
mode, or use Criterion for repeated latency measurements:

```sh
TESSBIT_BENCH_LONG_LINE=1 cargo test --release --locked --bench filters -- long_line_8mib
TESSBIT_BENCH_LONG_LINE=1 cargo bench --bench filters -- long_line_8mib
```

To measure the release CLI's peak resident memory on macOS or Linux, run:

```sh
cargo build --release --locked
python3 scripts/check-long-line.py target/release/tessbit
```

The script requires Python 3.9 or later and runs one `filter --mode logs` process with
8,388,608 ASCII `a` bytes and no newline. It uses a temporary home and working
directory, reports peak RSS in bytes, and checks the exit code and exact output.
RSS covers the CLI process, including tokenizer initialization, but excludes the
Python driver and input generation. It does not enforce a memory threshold.

To compare changes on the same machine:

```sh
cargo bench --bench filters -- --save-baseline before
# Make the change, then:
cargo bench --bench filters -- --baseline before
```

## Local storage

Build with Rust 2024 edition support and system SQLite 3.37 or later.
Run `tessbit init` once per Git worktree to register it in `~/.tessbit/tessbit.db`.
Run it again after a schema upgrade. Outside Git, each directory has its own scope.
`tessbit status` shows a hash of the canonical root and its registration status.

## Filter statistics

After `init`, each successful filter records the mode, UTC timestamp, and byte counts.
The database omits commands and input text. A database error can produce a warning
on stderr without changing the filter result.

- `tessbit stats` shows totals by mode. Savings equal total bytes saved divided by total input bytes.
- `tessbit stats --daily` groups by UTC day and mode.
- `tessbit stats --daily --json` emits a versioned report with the current scope ID, filter rows, and an overall total.

## Model usage

Import one Responses JSON object per invocation. No network request is made.

```sh
printf '%s\n' '{"id":"example-1","provider":"demo","model":"m","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":60},"output_tokens":20}}' | tessbit usage import
tessbit stats --daily --json
```

The `usage` array groups responses by provider and model. Daily reports use the response's
`created_at` Unix seconds in UTC, or import time if absent. Provider and model are optional.
The first import wins for each scope and response ID. The database stores only those fields,
the timestamp, and token counters. A missing counter makes its group total unknown
(`null` in JSON, `-` in text). The example has 40 uncached input tokens.
Filter byte savings do not measure token savings or cost.
