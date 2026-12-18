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

The local API also exposes `Workspace::project_id()` without registering or changing
stored scopes. It hashes the canonical Git common directory with a project namespace.
The main tree, its nested directories, and genuine linked worktrees share this ID;
their existing scope IDs still hash each canonical worktree root independently.
When the main tree uses a `.git` file, its local `core.worktree` must resolve back
to that tree. Git normally records this for submodules. With `--separate-git-dir`
Git may leave it unset, so the main tree stays isolated until the reverse link
is configured. For example, in the verified main tree you can set
`git config --local core.worktree "$(pwd -P)"`. Tessbit never changes Git settings.
Copying a `.git` file alone cannot establish project sharing.

Linked trees must be registered under the common directory's `worktrees/` directory,
with a `gitdir` backlink to their own `.git` file. A forward pointer alone is insufficient.
The backlink must name `.git`, its canonical parent must be the current worktree root,
and the final file must be regular, not a symlink. The `gitdir` metadata itself must
also be a regular file of at most 64 KiB; special files, symlinks, oversized files and
malformed paths cannot establish sharing. Root directory symlink aliases still work.

If Git is unavailable or linkage cannot be verified, the project ID hashes the
canonical scope root in a separate namespace. Outside Git, that root is the current
directory. An empty or invalid `.git` inside a repository also stops inheritance
of both IDs. Each directory at or below that marker uses its own scope and needs
its own `tessbit init` to record activity. Previously recorded events stay in the
outer scope. Ordinary subdirectories still share both IDs with their worktree.
Separate clones remain independent even with identical remotes.
IDs contain only hashes, never raw paths; they are local path
identifiers, not credentials or portable repository IDs.

Moving a linked worktree with `git worktree move` preserves its Project ID while
changing its scope ID. Moving the main tree and its common `.git` directory changes
the Project ID; linked worktrees stay isolated until `git worktree repair` verifies
their updated links, then share the new ID. The linked trees' scope IDs stay unchanged
if their own roots stay put. Symlink aliases resolve to the same canonical identity.
No existing records are migrated, merged, or connected by this API; `init` and storage
continue to use scope IDs.

## Filter statistics

After `init`, each successful filter records the mode, UTC timestamp, byte counts
and token measurement in one transaction. A measurement contains the tokenizer
name, version and counts, or a reason the counts were unavailable. The Rust API
returns counts from `filter_with_counter` to its caller but records `custom_counter`
instead of attributing those counts to the built-in tokenizer.

The database omits commands, input and output text, and counter error details.
A database error can produce a warning on stderr without changing the filter result.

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
