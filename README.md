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
| `filter --mode logs` | Collapse consecutive identical lines, then replace a block of 6 or more lines (120+ non-space characters) that repeats an earlier block in the same output with `… N lines repeat from: <first line, trimmed, up to 60 characters>`. The quote names the first line of the earlier block, and the block is folded only when exactly one earlier output line has that quote. N counts lines of the output after `×N` collapsing. Diff hunks, `path:line:` matches and path lists are left as is. Before both steps, 4 or more consecutive lines that differ only in their numbers become one template line ending in two spaces and `xN`, if that is shorter: `{}` marks a number that changes, `{0..11}` one that counts up by 1, and each of the next N lines holds one line's `{}` values, separated by a space (no such lines if the template has no `{}`). Lines with `{` or `}`, `ls -l` rows, and runs with more than 4 `{}` are left as is. |
| `filter --mode text` | Like `logs`, but never folds lines that differ only in their numbers. The Claude Code hook uses it instead of `logs` when the command names `cat`, `nl`, `head`, `tail`, `sed`, `less`, `more` or `bat`, or runs `git show` or `git cat-file`, so file contents keep their numbers. Right after a pipe, only `cat` and `nl` count. |
| `filter --mode json` | Remove structural whitespace from valid JSON while preserving duplicate keys, string contents and numeric literals. |

The `logs`, `text` and `json` modes buffer up to 8 MiB plus one byte to check size.
Larger JSON inputs pass through unchanged. In `logs` and `text` mode,
larger inputs still collapse consecutive identical lines, with a 64 KiB line buffer
(including the line ending).
Longer lines pass through unchanged; compression resumes at the next line.
Line order, LF/CRLF endings, and the presence or absence of a final newline are
preserved. Invalid UTF-8 passes through byte for byte in all three modes, and invalid
JSON passes through in JSON mode. Usage errors exit with status 2.

If the input already has a line that looks like a `logs` template, such as `took {} ms  x4`, the output does not show that the line is original. Tessbit then folds no number rows in that output.

Large logs require temporary disk space up to the full input size in the OS
temporary directory (`TMPDIR` on Unix). On Unix, the private file is unlinked
immediately after creation and closed automatically; no original log is retained
permanently. Output starts after input EOF and full UTF-8 validation, so a late
invalid byte cannot leave partially compressed output. If temporary creation or
writing fails, output falls back to the complete original bytes, and may start
before EOF. Unix file-size limits are checked before each temporary append;
an append that would exceed the current soft limit (or a failed limit query)
falls back before writing. Signal handlers, thread masks, and pending signals
are untouched. This does not guarantee safety if another thread or external
actor lowers the limit between its check and the file write. Actual output
write/flush failures are returned to the caller. Memory stays bounded independently
of input length; temporary disk use and time to first output grow with input size.
Inputs over 8 MiB remain unmeasured with reason `InputTooLarge`, even when logs
are compressed or contain invalid UTF-8. Final output byte counts remain exact.

See [issues](https://github.com/hyunseokjoo/Tessbit/issues) for planned integrations.

## Development

See [docs/code-map.md](docs/code-map.md) for where each
command and module lives, and [docs/GATEWAY.md](docs/GATEWAY.md) for the Gateway.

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

### Offline filter evaluation

Run the fixed synthetic examples without models, credentials, or a Tessbit database:

```sh
cargo run --locked --offline --example filter_eval > /tmp/filter-eval.json
cargo run --locked --offline --example filter_eval -- --negative-control > /tmp/filter-eval-control.json
```

Build dependencies must already be cached for `--offline`. The first command exits
with status 0. The negative control exits with status 1 and reports
`connection_error` in `missing_required_ids`. It deliberately replaces the real
`E_CONN_042` code in the logs output with `[removed]` after filtering. The pass
output still contains that code. This corruption is outside the filter timer.
Unknown arguments and execution errors exit with status 2.

The fixed example table in [examples/filter_eval.rs](examples/filter_eval.rs)
contains each ID, complete input, designated mode, exact expected output, and
required `(ID, string)` pairs. Each example runs both `pass` and its designated mode:

| Example ID | Input | Designated mode | Required `(ID, string)` pairs |
| --- | --- | --- | --- |
| `repeated_logs` | Three identical retries, then an error | `logs` | `connection_error`: `E_CONN_042`; `retry`: `retrying connection` |
| `timestamp_logs` | Two retries with different timestamps, then an error | `logs` | `first_time`: `2026-01-01T00:00:01Z`; `second_time`: `2026-01-01T00:00:02Z`; `timeout_error`: `E_TIMEOUT_504` |
| `json` | Indented JSON with string spaces and an exponent literal | `json` | `message`: `keep this space`; `auth_error`: `E_AUTH_401`; `number_literal`: `1.00E-2` |
| `rust_tests` | One passing test, one failing test, panic location, and summary | `logs` | `passing_test`: `test tests::happy ... ok`; `failing_test`: `test tests::broken ... FAILED`; `assertion_error`: `E_ASSERT_007`; `source_location`: `src/lib.rs:8:5`; `summary`: `1 passed; 1 failed` |
| `code` | Rust code with indentation and a double space inside a string | `logs` | `code_exact`: the entire original code including its final newline |

The JSON report has `schema_version`, `tokenizer`, `tokenizer_version`, and
`results`. Each result contains the example ID, mode, actual final `output`,
`negative_control`, `tokens`, `missing_required_ids`, `matches_expected_output`,
and `timing`. Token counts use the existing embedded `o200k_base` tokenizer from
`tiktoken-rs 0.12.1` on the whole input and actual final output separately,
including pass output. No tokenizer download or runtime external call occurs.

`tokens.status = "measured"` supplies `input_tokens`, `output_tokens`, and
`saved_tokens = input_tokens - output_tokens`. An increase is negative savings.
`tokens.status = "unmeasured"` supplies a reason and omits numeric counts and
savings. A counting failure never becomes zero savings or a successful check.

`timing` contains 100 repetitions, unit `ns`, and nearest-rank `p50` and `p95`.
Each sample times only the existing filter call with internal token counting
disabled. Its buffering, validation, pre-token span check, and writes remain
inside the call. Buffer reset, final-output tokenization, preservation checks,
control corruption, JSON serialization, and process startup are outside it.
There is no timing threshold. Tiny inputs and host load can dominate timings;
these samples do not establish a performance advantage.

Status 0 means that these synthetic checks match the exact expected outputs,
preserve all required strings, and have measured counts. String preservation
alone does not establish task success. Token savings do not estimate cost or
change policy. Adoption also needs task success, retrieval behavior, actual
cost, missing information, and latency evidence from separate evaluations.

Run the example module tests and CLI integration tests explicitly:

```sh
cargo test --locked --offline --example filter_eval
cargo test --locked --offline --test filter_eval
```

The CLI tests build the example offline, then run it twice with a cleared
environment and temporary home and working directories. They compare every JSON
field except `timing.p50` and `timing.p95`, verify exit codes, and check database
and history sentinels for writes. On macOS, the child also runs in an OS sandbox
that denies network access, process creation, and all reads and writes under
those temporary home and working directories.

### Filter benchmarks

Criterion compares each transforming filter with passthrough on the same input,
reporting processing latency and byte throughput. The `large_logs` case always
includes 600,000 `ERROR timeout` LF lines (8,400,000 bytes), verifies the 23-byte
result, and includes temporary storage and validation in its timing. Rust
regression tests cover oversized lines, bounded allocations, invalid UTF-8,
temporary storage failures, and Unix file-size limits; no optional benchmark
flag or Python check is needed.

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

### Diffs and search results in mixed output

`diff` and `matches` shrink the parts they recognize and keep every other line as is.

- `filter --mode diff` and `summarize diff` handle each file section by itself. Lines before, between and after the sections stay, such as `git status` output, a diffstat or the start of a section that `tail` cut off.
- When the input ends inside a hunk, at the end of a line, the last section is still shortened. `summarize diff` keeps every line of that hunk and adds `… input ends inside this hunk`. `filter` adds nothing, because the hunk header has the full line counts. When the input ends without a final newline, as `head -c` can leave it, a section whose last hunk is cut stays unchanged.
- `summarize diff` also keeps every line of a hunk when the line after it starts with a space, `-` or `+`, because the hunk may have been cut and the lines may come from another command. The exception is when the next two lines start with `--- ` and `+++ `, because the next file of a diff starts that way.
- `summarize diff` and `summarize git-show` can hide output of another command in one case. When a hunk was cut and the output after it exactly fills the line counts in the hunk header, that output looks the same as the rest of the hunk. In `{ git diff | head -n 11; git status --short; }`, two ` M <path>` lines can take the place of the last two context lines. The `[N omitted | …]` line counts the hidden lines and says how to see the original, which has them.
- `filter --mode matches` groups each block of search results by file. A file with a match such as `12:34:56` in its text keeps its original lines, because the line number is unclear. If no match in the input has a clear line number, all matches are grouped by file as matches without line numbers.
- `filter` keeps the whole input when a line it would keep could be read as the notation below. Examples are a line that looks like a file path or a `3-5:` range next to grouped matches.
- A diff made with `--no-prefix` and any output with ANSI colors stay unchanged.

The rules below restore output that `filter` shortened. `filter` does not mark output that it left unchanged. Do not apply the rules if the input already had this form, such as `rg --heading` output or a diff without `diff --git` lines.

To restore the output of `filter --mode diff`, put back the `diff --git a/<path> b/<path>` line of each shortened file section:

1. Find each place where three lines in a row start with `--- `, `+++ ` and `@@ `. The first two must name `a/<path>` and `b/<path>` with the same path, or one of them must be `/dev/null`. Skip a path with a space, a tab, `"` or `\`, because such a section is never shortened.
2. Skip the place if the last `diff --git` line between it and the place before it is already the line to put back.
3. Put the line above the `--- ` line. If one or two lines directly above `--- ` start with `new file mode `, `deleted file mode ` or `index `, put it above those.

To restore the output of `filter --mode matches`, first expand the `… N lines:` lines, then read from top to bottom and use the first row that fits. If the input itself had a line that starts with `<number>:`, `<number>-` or `:`, nothing was grouped, so stop after the first step. The output does not show whether this is the case.

| Output | Original |
| --- | --- |
| `… 3 lines: <text>{4..6}<text>` | 3 lines with 4, 5 and 6 in place of `{4..6}`. Every range in the line moves by one per line, and `{6..4}` counts down. Numbers with leading zeros keep their width |
| `12-14:` or `12-14-` alone on a line | The next 3 lines are the texts of lines 12, 13 and 14, each without its number. The last character is the separator, as in the two rows below |
| `12:<text>` | `<path>:12:<text>`, a match |
| `12-<text>` | `<path>-12-<text>`, a context line |
| `:<text>` | `<path>:<text>`, a match without a line number |
| `--` | The same line. The path still applies |
| A line without a colon, right above a line that starts with `<number>:`, `<number>-` or `:` | The `<path>` for the lines below it, not a line of the original |
| Any other line | The same line |

### JSON summaries

`tessbit summarize json --keep <file>` and `tessbit summarize --store json` shorten JSON such as a `gh api` response. Members stay in input order and the result is still valid JSON, followed by one restore line if values were omitted.

- An object or array of 60 or more bytes that appeared earlier becomes `{"$same":"/earlier/path"}`, a JSON Pointer into the original document. No value is lost.
- In an object with three or more `http(s)` URL members, `url`, `html_url`, `href` and `link` stay. `"…urls":N` counts the rest.
- A string over 200 characters keeps its first 120 and the number left out. A string that makes up more than half of the document stays whole, and so does error text: anything under `error`, `errors`, `status` or `code`, and a `message` next to one of them.
- An array of four or more objects with the same keys becomes a table of its first and last rows. Any other array of eight or more items keeps the first three and the last. Items whose status or error differs from the others stay in both.

If the original cannot be saved, only the first step applies. In output that is not one JSON document, each line that is a JSON object or array of 200 or more bytes is shortened by itself, `$same` paths start at that line's document, and other lines keep their bytes. JSON nested more than 128 levels deep and output with a line over 64 KiB are left alone.

### Stored originals

The Claude Code hook never changes a command. It shortens the result after the command
succeeds. Claude Code gives the hook no way to replace the output of a command that
failed, so that output stays whole. When Claude Code saves a long output to a file and
shows a preview, the hook leaves the result alone.

In a Claude Code result, the hook also finds blocks of four kinds and applies the matching
lossless mode to each block. It changes a block only if the command names a program that prints
that kind:

| Block | Mode | The command names |
| --- | --- | --- |
| Diff sections that start with `diff --git` | `diff` | `git diff` |
| 2 or more `path:line:` rows, with their context rows | `matches` | `grep`, `rg` or `git grep`, with `-n` |
| 3 or more rows that have a `/` in them and no spaces | `paths` | `find`, `fd`, `tree`, `ls`, `git ls-files`, `--name-only`, `rg --files` or `rg -l` |
| 3 or more `ls -l` rows | `ls-long` | `ls -l` |

`git status` output keeps its original text, because `filter --mode git-status` cannot be undone.

The lines around the blocks go through `logs` as before. A block keeps its original lines if the
next line could be read as part of the shortened block, or if the result has fewer tokens without
blocks. The hook changes no block in these cases:

- The command prints file contents: one of the programs listed for `filter --mode text`, `git show`,
  `awk`, `cut`, `jq`, `perl`, `sort`, `strings`, `tac` or `uniq` (except right after a pipe), a
  search without `-n`, `$(<file)`, `done < file`, or a script that calls a function such as `open(`
  `read(` or `readTextFile`. `cat > file` and `cat >> file` print nothing, so they do not count.
- The command was interrupted.
- The rest of the output has a repeat reference, or the output already has a line that looks like
  a `logs` reference or template.
- `tessbit bit disable compression.logs` is set.

Known limit: the hook reads only the command text, and it knows only the programs and functions
listed above. Any other command can print file contents too, for example `dd`, `tee`, `paste`,
`echo "$x"`, `make` or a script file. If the same command also names a program from the table, and
the contents hold a block of that program's kind, the block in the contents is shortened too. This can happen
with all four kinds. The original lines can be restored from the shortened block, but an edit that
copies its text does not match the file.

The Codex hook adds only
`set -o pipefail;` and `| tessbit …` to a command and keeps every other byte, so Codex can
still read it segment by segment. It changes only printable ASCII commands made of known
program names or paths, plain or quoted words, and `&&`, `||`, `;` or `|`. Every other command runs
as written.

Known limit in Codex: an allow rule for a command does not cover the `set` and `tessbit`
that the hook adds, so the changed command runs inside the sandbox, and with the
`untrusted` approval policy Codex asks first.

With `tessbit init --agent claude --store`, lines that the session has already seen
become a one-line reference to the stored original. Before it writes a reference, Tessbit
reads the session's own transcript (`transcript_path` in Claude Code, the rollout files under
`$CODEX_HOME/sessions` in Codex) and checks that the lines are in a tool result the model
still has. Lines are shown again if the agent saved the result to a file, cut it, returned
before the output arrived, or has since compacted the conversation or gone back to a point
before the result.

Tessbit reads the transcript only when an output of 30,000 bytes or less shares at least six
consecutive lines with one of the session's last 20 outputs. It reads at most the last 8 MiB.
On an Apple silicon Mac this made the hook take 39 ms instead of 14 ms with a 2 MB transcript,
and 103 ms instead of 12 ms with 9 MB or more. Tessbit does not store what it reads from the
transcript. A long result is never cut, because
Claude Code puts stderr in the same output and the hook cannot tell which lines matter.
With `tessbit init --agent codex --store`, the hook keeps the original output of each
summarized segment. `tessbit run --store -- <program>` does the same for one command.

Known limits of these references: neither agent documents its transcript format as stable.
If the transcript is missing, unreadable or not written yet, or the format of its tool results
changes, nothing is folded. If only the way it marks a compaction or a rewind changes, Tessbit
can take results from before that mark as still visible and refer to lines the model no longer
has. Right after a rewind in Claude Code, the transcript may not show the rewind yet, so a
reference can point to lines from the part that was taken back. If an agent drops an old result
from its requests without recording that in the transcript, Tessbit cannot tell and may still
refer to it. In each case `tessbit recall <ref>` prints the lines.

If Tessbit shortened an output before the model saw it, a later copy with even one changed line
is usually not folded. The model gets the shortened output again.

Recall an original with `tessbit recall <ref>` and delete it with
`tessbit forget <ref>`. Originals are stored unmasked in `~/.tessbit/tessbit.db`
(directory 0700, file 0600), at most 256 per scope and 64 MiB compressed; older ones are
deleted first. SQLite may keep deleted bytes in free pages or the WAL until they are
reused.

## Filter statistics

After `init`, each successful filter records the mode, UTC timestamp, byte counts
and token measurement in one transaction. A measurement contains the tokenizer
name, version and counts, or a reason the counts were unavailable. The Rust API
returns counts from `filter_with_counter` to its caller but records `custom_counter`
instead of attributing those counts to the built-in tokenizer.

The database omits commands, input and output text, and counter error details.
A database error can produce a warning on stderr without changing the filter result.

Hook calls are the exception: when the Claude Code hook replaces a Bash result, or a
`filter --pipeline` stage that the hook added makes the output shorter, the call is
recorded even where `init` was never run, as long as `~/.tessbit/tessbit.db` exists.
Nothing is written to the working directory, and calls that do not get shorter are not
recorded anywhere. Stored originals, `recall`, memory and bit settings still need `init`.

- `tessbit stats` shows totals by mode for the current project: in a git checkout, every
  linked worktree of the same repository counts, including worktrees that were removed.
  Savings equal total bytes saved divided by total input bytes.
- `tessbit stats --all` adds every scope in the database and a per-scope table (`scopes` in JSON).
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

## Token audit

`tessbit audit [--days N] [--json]` reads local Claude Code transcripts
(`~/.claude/projects`, plus `$CLAUDE_CONFIG_DIR/projects` when set) and Codex
sessions (`~/.codex/sessions`) and counts API calls from the last N days
(default 14), judged by each call's timestamp. It
prints aggregates only: cost share by token kind, input composition, tool result
lifetime by tool (Bash by command name), context size per call, cache write
reasons, and an estimated split of the fixed prefix (system prompt, tool
definitions, skill and agent listings, MCP instructions, hook output and so on)
with listed-versus-used counts for MCP servers, skill and agent namespaces and
builtin tools, sessions by call count, compactions, an estimated split of
context over 100k, an upper bound for compacting earlier, and cache rewrites by
cause. Only those configuration names are printed. Transcript text, command arguments, paths and prompts are never printed
or stored; transcripts are read in place and no network request is made. API
calls are deduplicated by message or response ID. Lines, tool results and
calls it cannot count are reported as skipped. The JSON form is described in
[docs/audit-json.md](docs/audit-json.md).

### Before and after an install

Tessbit appends one line to `~/.tessbit/installs.jsonl` when you run
`init --agent`, `detach --agent` or `bit enable|disable`. A hook appends one
when it runs from a binary built from a different commit than the last line, so
a reinstall is recorded the first time the new binary runs. Each line holds the
time, the version, the build commit, the Claude Code and Codex hooks (with
`--store` or not) and, for a bit change, the scope. A hook writes nothing when
`~/.tessbit` does not exist.

`tessbit audit --compare <basis> [--days N] [--json]` compares the sessions
before and after one point in that history. The basis is a commit prefix (four
characters or more) or a version, which picks the first line with it, or a time:
Unix seconds, an RFC 3339 time, or a `YYYY-MM-DD` date taken as UTC midnight.
The before side runs from the previous line in the history to the basis. The
after side runs from the basis to the next line. Before the first line, the
state is `unknown`. A session is the main transcript together with its
subagent transcripts: Claude Code's `<session>/subagents/*.jsonl`, and Codex
rollouts whose `parent_thread_id` leads back to it. Each session goes to the
side its main transcript's first timestamp falls on, since an agent loads its
hooks when a session starts. A reinstall swaps the binary under sessions already
open, so a session with any file modified after the end of its side ran partly
on the next build and is left out as spanning, subagents included. A session
with any file modified in the last hour is left out as still open. Each side
shows how many it left out. Both checks read the file's modified time, so copy
logs with `cp -p` before you compare them elsewhere.

For each side it prints the install state and the sample size (sessions, API
calls, tool results). Then it prints tokens per API call and per session
(input, cache read, cache write, output, and the weighted total from the cost
share table), and tokens and lifetime per tool result for each command. It
notes `small_sample` when a side has fewer than 10 sessions, and
`work_mix_differs` when the shares of tool results by command differ by more
than 25% (total variation distance), and `same_state` when both sides ran the
same version, commit, hooks and bits. A build with uncommitted changes records
its commit as `<sha>-dirty`, so two dirty builds of the same commit count as the
same state. The last lines compare the change in weighted tokens per API call
with the goal of -10%, with a 95% interval from 1000 resamples of the sessions
on each side. The verdict is `met` only when the whole interval is at or below
-10%, and `not met` otherwise. With any note the verdict is `held` instead.
The resamples draw whole sessions, subagents included.

Give the after side two days or more. Long sessions cost more per call, and a
short after side holds only short sessions, so the change leans toward the
goal with no real effect. With a 12-day before side, simulated runs with no
effect gave a false `met` in 13 to 21% of cases for a half-day after side, 6 to
8% for one day, 1 to 3% for two days, and 0.2% or less from four days.
