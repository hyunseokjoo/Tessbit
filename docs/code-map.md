# Tessbit code map: where things live

Tessbit is one Cargo package with two crates: a binary (`src/main.rs`) and a
library (`src/lib.rs`). This map says what to read first, follows one Bash call
through the code, and then lists every source file.

## What to read first

1. `src/main.rs`: `cli::parse` turns the arguments into a `cli::Command`, and
   `commands::run` runs it.
2. `src/cli.rs`: the `Command` enum lists everything the program can do.
3. `src/commands.rs`: `run` sends each `Command` to a file in `src/commands/`.
4. `src/bits.rs`: `Mode` names the filters, and `mode_bits` lists the Bits
   that each mode runs.
5. `src/bits/engine.rs`: `FilterEngine` runs the Bits and returns the original
   if the result is larger.
6. `src/hooks/claude.rs`: how the result of a Bash command is shortened for Claude
   Code. `src/hooks/codex.rs`, then `src/hooks/rewrite.rs`: how a Codex command is
   rewritten to pass through Tessbit.
7. `src/shrink.rs`: the repeat, mode, and cap steps. `src/commands/filter.rs`: what a
   rewritten command runs.
8. `src/store.rs`: `Workspace`, the SQLite database behind statistics, stored
   originals, and memory.

## How one Bash call passes through

### Claude Code

`tessbit init --agent claude` registers `tessbit hook claude` for the `PostToolUse`
event. If you add `--store` to that `init` command, it registers
`tessbit hook claude --store`, which lets the hook store originals. This section calls
that the hook's `--store`. The hook prints nothing for a `PreToolUse` event, so the
command that Claude Code checks and runs is always the one the model wrote.

1. **After the command succeeds**, `hooks::claude::run` reads the `PostToolUse` event.
   `BashOutput::parse` skips images, results that Claude Code saved to a file, commands
   that already pipe into Tessbit, and, with the hook's `--store`, `tessbit recall`.
2. **`shrink::shrink` shortens the output** with the `logs` mode, or with the `text`
   mode if `route::reads_file` finds a command that reads a file. `text` is `logs`
   without the folding of lines that differ only in their numbers (`bits/logs/rows.rs`).
   `route::block_modes` names the kinds of block that the command can print. If there are any,
   `bits::shorten_blocks` finds those blocks (diffs, search results, path lists
   and `ls -l` rows), applies each one's own mode, and applies `logs` between them.
   `shrink` uses that text if it has fewer tokens, and records the call as `blocks`.
   `tessbit bit disable compression.logs` turns all of this off. With the hook's `--store` and a valid
   session ID, `repeated` runs first. It replaces lines this session has already seen
   with a reference (`store/repeat.rs`), if `transcript::visible` finds them in a tool result
   that the model still has. The transcript is read before the write transaction starts. The hook never cuts long output. Claude Code
   puts stderr in the same text, so a cut could omit an error line.
3. **`write_replacement` returns the shorter text**, and `shrink::record` records the
   call in `store/filters.rs`. `tessbit stats` reads it back. If the result is not
   shorter, the hook prints nothing and records nothing.

A command that fails raises `PostToolUseFailure`. Claude Code does not accept a
replacement for that output, so Tessbit does not register for the event.

### Codex

`tessbit init --agent codex` registers `tessbit hook codex` for the `PreToolUse` event.
Codex has no step after the command.

1. **Before the command runs**, `hooks::codex::run` reads the event, and
   `rewrite::rewrite` adds Tessbit to the end of each pipeline it recognizes. It
   rewrites commands only if the login shell is bash or zsh and `rewrite::splits` accepts
   the command. That is an allowlist: printable ASCII, a program in `PROGRAMS` or a path,
   words that are plain characters with at most one quoted string at the end, and the
   operators `&&`, `||`, `;` and `|`. The rewrite only inserts text. With the hook's
   `--store`, a script that runs `tessbit recall` is left alone. A command without a pipe
   is left alone if a pipeline with a pipe comes later in the script or is in the same
   `&&` or `||` chain. `route::summary` and `route::mode` choose what to add:
   - `tessbit summarize --store <kind> --pipeline`, only with the hook's `--store` and a
     command that has a summarizer
   - `tessbit filter --mode <mode> --pipeline` otherwise. The hook's `--store` also adds
     `--session` if the event has a valid session ID.

   A command that is not recognized is left alone. The exception is a plain
   `cargo test` when the hook runs without its `--store`. It gets the `logs` mode.
2. **The shell runs the rewritten command.** The first time the rewrite changes
   a command without a pipe, it puts `set -o pipefail` before that command, or before the
   whole `&&` or `||` chain that contains it. The option stays on for the rest of the
   script and keeps the exit code of the command. The stderr of the command reaches Codex
   without passing through Tessbit.
3. **`tessbit filter` shrinks the output** in `commands::filter::filter`, and records only
   calls whose output got smaller. With `--session` it calls the same `shrink::shrink`, so
   repeats are replaced too. Without it, only the mode runs (`shrink::filter`).
   `tessbit summarize --store` goes through `summarize::stored` instead. It stores the
   original and prints the summary, or runs the `logs`, `text` (`git-show`) or `diff`
   filter if the summary is not smaller or the original cannot be stored. For `json`, repeated values still
   fold without a stored original if that is smaller.

Storing originals and finding repeats both need `tessbit init` in that project.

## Binary and library

`main.rs` and `lib.rs` each declare their own modules, but the files sit side by
side in `src/`. The binary uses the library through `tessbit::`. The library
cannot use binary modules.

| Crate | Modules | What belongs here |
|-------|---------|-------------------|
| Binary (`main.rs`) | `audit`, `cli`, `commands`, `gateway`, `hooks`, `installs`, `pipeline`, `report`, `shrink`, `summarize`, `trailer`, `transcript` | Commands, agent hooks, and output |
| Library (`lib.rs`) | `bits`, `metrics`, `store`, `tokens` | Filters, the database, statistics types, and token counting. Tests, benches, and examples use these too |

`tests/gateway.rs` also compiles `src/gateway.rs`, through `#[path]`. The `#[path]`
attributes inside `gateway.rs` let that second build find `src/gateway/`.

## Source (`src/`)

| Path | Crate | Responsibility | Entry point |
|------|-------|----------------|-------------|
| `main.rs` | bin | Binary entry: parse arguments, print usage, map the result to an exit code | `main` |
| `commands.rs` | bin | Command dispatch and helpers several commands share: `workspace`, `home`, `filter` | `commands::run(Command)` |
| `commands/filter.rs` | bin | `tessbit filter` (`--store`, `--pipeline`, `--session`, `--cap`), and `filter --stderr` (`relay`) | `filter::filter` |
| `commands/summarize.rs` | bin | `tessbit summarize <kind> --keep` and `summarize --store` | `summarize::summarize`, `summarize::store` |
| `commands/run.rs` | bin | `tessbit run -- <program>`: spawn, filter, record | `run::run` |
| `commands/stats.rs` | bin | `tessbit stats` (text or JSON via `report/`), `status`, `usage import` | `stats::stats` |
| `commands/audit.rs` | bin | `tessbit audit` entry: passes the home and `CLAUDE_CONFIG_DIR` to `audit.rs` | `audit::audit` |
| `commands/memory.rs` | bin | `tessbit memory add/search/switch/pin/unpin/preview`, `recall`, `forget` | `memory::add` |
| `commands/bit.rs` | bin | `tessbit bit enable\|disable` | `bit::bit` |
| `commands/init.rs` | bin | `tessbit init`, `init --agent`, `detach --agent` | `init::init_agent` |
| `commands/hook.rs` | bin | `tessbit hook claude\|codex` | `hook::claude`, `hook::codex` |
| `commands/gateway.rs` | bin | `tessbit gateway` entry | `gateway::gateway` |
| `cli.rs` | bin | Argument parsing into `Command` | `cli::parse` |
| `lib.rs` | lib | Public library API (re-exports) | — |
| `bits/` | lib | Generic line filters ("Bits") used by `tessbit filter --mode <mode>` | `Mode::ALL`, `bits::filter` |
| `bits.rs` | lib | `Mode` registry, `Bit` trait, `OutputGuard` | `Mode::ALL`, `Mode::parse` |
| `bits/engine.rs` | lib | Runs Bits in order, decides the final output once | `FilterEngine::filter` |
| `bits/spool.rs` | lib | Bounded temporary storage for large input | — |
| `bits/policy.rs` | lib | `Toggle` and `BitPolicy`, the on/off switch for the `logs`, `text` and `json` modes (`tessbit bit`), re-exported as `tessbit::bit_policy` | `BitPolicy::filter_with` |
| `bits/blocks.rs` | lib | Finds diff, search, path and `ls -l` blocks in mixed output and applies each one's mode. The `leading` function in each filter file measures the block | `shorten_blocks` |
| `bits/<name>.rs` | lib | One filter each: `diff`, `git_branch`, `git_push`, `git_status`, `json`, `logs` (the `logs` and `text` modes, + `bits/logs/rows.rs`, which folds lines that differ only in their numbers, and `bits/logs/large.rs` with its tests, `bits/logs/large/tests.rs`), `ls_long`, `matches`, `paths`, `read_blocks`, `wc` | one `…Bit` type each (`LogBit` for logs, `TextBit` for text) |
| `summarize.rs` | bin | `Kind` registry, and the two ways to keep the original: `--keep <file>` and `--store` | `summarize::run`, `summarize::stored` |
| `summarize/<tool>.rs` | bin | One tool each: `cargo`, `rust` (cargo test), `pytest`, `jest`, `vitest`, `tsc`, `gh` (`gh-list`), `gh_checks`, `git_log`, `git_show`, `json`, `logs`. The `diff` kind reuses `bits/diff.rs` | `summarize(text)` (`rust::tests` for cargo test) |
| `shrink.rs` | bin | Shortens one output for `hooks/claude.rs` and `commands/filter.rs`: repeats, then the mode (with blocks for Claude Code), then the cap. Also records the call | `shrink::shrink`, `shrink::record` |
| `trailer.rs` | bin | Reads and removes the [shell trailer](#shell-trailer) | `trailer::strip`, `Trailed::new` |
| `pipeline.rs` | bin | `--pipeline` for `tessbit filter` and `tessbit summarize --store`: reads the previous shell stage, and on Unix does not wait for its background children. Also `warn` | `pipeline::stage_input`, `pipeline::finish_stage` |
| `transcript.rs` | bin | Reads the agent's own transcript: the tool results the model still has after cuts, compactions and rewinds. Follows a Codex session across the files that a revert starts | `transcript::visible` |
| `hooks.rs` | bin | Declares the hook modules below, and names the two agents | `Agent` |
| `hooks/shared.rs` | bin | Helpers every hook module uses: event reading, Bash event parsing, shell quoting of the tessbit path | `shared::bash_event`, `shared::shell_path` |
| `hooks/claude.rs` | bin | `tessbit hook claude`: Claude Code PostToolUse adapter | `hooks::claude::run` |
| `hooks/codex.rs` | bin | `tessbit hook codex`: Codex PreToolUse adapter | `hooks::codex::run` |
| `hooks/rewrite.rs` | bin | Add `tessbit filter` or `tessbit summarize` to the pipelines of a Codex command | `rewrite::rewrite` |
| `hooks/route.rs` | bin | Pick the summarizer or lossless filter mode for one pipeline, tell whether a command reads a file (`text` mode), and list the block kinds a command can print | `route::route`, `route::reads_file`, `route::block_modes` |
| `hooks/shell.rs` | bin | Split a Bash command into lists, pipelines, and stages | `shell::parse` |
| `hooks/install.rs` | bin | `tessbit init/detach --agent claude\|codex`: add or remove Tessbit's hooks in the agent's user settings | `hooks::install::register`, `hooks::install::detach` |
| `hooks/install/settings.rs` | bin | Read, edit, and atomically write the agent's settings JSON, keeping its key order | `read_settings`, `write_atomically` |
| `installs.rs` | bin | `~/.tessbit/installs.jsonl`: when hooks and Bits changed, read by `tessbit audit --compare` | `installs::hook_changed`, `installs::read` |
| `gateway.rs` | bin | `tessbit gateway`: loopback HTTP proxy to one model provider | `gateway::run` |
| `gateway/connection.rs` | bin | One client connection: local authentication gate, then the chunked relay of the provider response | `serve_connection` |
| `gateway/provider.rs` | bin | Provider endpoint validation and upstream request construction | `ModelProvider::prepare` |
| `gateway/transport.rs` | bin | Upstream HTTPS client | `Transport::exchange` |
| `gateway/sse.rs` | bin | Watches relayed SSE for first output text | `FirstText::feed` |
| `gateway/tls_tests.rs` | bin | TLS tests for `gateway/transport.rs` (test-only) | — |
| `store.rs` | lib | `Workspace`: SQLite path, migrations, scope/project ids | `Workspace::new`, `init` |
| `store/git_root.rs` | lib | Finds the git worktree root that identifies a scope and its project | `worktree_root`, `verified_common_dir` |
| `store/*.rs` | lib | One table group each: `filters` (`stats`, and the record of each filtered call), `usage` (`usage import`), `gateway`, `memory` (`memory …`), `original` (`filter --store`, `run --store`, `summarize --store`), `policy` (`bit`), `recall` (`recall`, `forget`), `repeat` (`filter --session`), `sessions` | `impl Workspace` methods |
| `store/NNN_*.sql` | lib | Schema migrations, applied in number order. Each one is also listed in `MIGRATIONS` in `store.rs` | — |
| `tokens.rs` | lib | Offline `o200k_base` token counting (ranks in `assets/`). The Claude Code hook runs inside `count_each_text_once`, so each text is counted once per call | `count_tokens` |
| `tokens/vocabulary.rs` | lib | The embedded `o200k_base` rank table: header, format, and the loader that validates it | `short_ranks` |
| `metrics.rs` | lib | Stats and usage report types (re-exported as `tessbit::Report` and friends) | `Report` |
| `report.rs` | bin | Declares the binary's report modules below | — |
| `report/text.rs` | bin | Text rendering of `tessbit stats` | `text::stats` |
| `report/json.rs` | bin | The `tessbit stats --json` shape ([stats JSON](stats-json.md)) | `json::write_stats_json` |
| `audit.rs` | bin | `tessbit audit`: token cost breakdown from local Claude Code and Codex transcripts | `audit::run` |
| `audit/transcript.rs` | bin | Finds the Claude Code and Codex transcripts and reads their API calls and tool results | `transcript::claude`, `transcript::codex` |
| `audit/command.rs` | bin | Names the program behind a shell command, for the cost by tool | `command::classify` |
| `audit/render.rs` | bin | Text output of `tessbit audit` | `render::render` |
| `audit/prefix.rs` | bin | What the first request of a session is made of | `Composition::report` |
| `audit/longctx.rs` | bin | Cost of long contexts and compactions | `LongContext::report` |
| `audit/compare.rs` | bin | `tessbit audit --compare`: usage before and after an install change | `compare::run` |

## Shell trailer

`tessbit filter --cap` cuts long output only if the shell wrote a trailer after it. The
hooks do not use `--cap`. A caller that does writes up to two marks into the pipe. Both
start with the byte `0x1e`, written `\036` in the shell and `\x1e` in Rust.

| Mark | Meaning | Read by |
|------|---------|---------|
| `tessbit-exit:<code>` | The command's exit code. `tessbit filter` exits with it, and does not cut unless it is 0 | `EXIT` and `exit_status` in `trailer.rs` |
| `tessbit-stderr` | The command wrote to stderr, so its output is not cut. `tessbit filter --stderr` writes it (`relay` in `commands/filter.rs`) | `STDERR` and `exit_status` in `trailer.rs` |

The tests in `trailer.rs` hold the shell text that writes both marks. For input over
8 MiB, `Trailed` removes the trailer while streaming, and nothing is cut.

## Limits and constants

| Limit | Value | Defined in |
|-------|-------|------------|
| Largest command output held in memory. Larger output is streamed or passed through, except that `tessbit filter --store` holds all of it | 8 MiB | `MAX_INPUT` in `bits.rs` |
| Largest hook event. Larger events are ignored | 8 MiB | `MAX_EVENT_BYTES` in `hooks/shared.rs` |
| Longest output that `tessbit filter --cap` does not cut | 8,000 characters | `MAX_CHARS` in `shrink.rs` |
| Kept at each end of a cut output, besides lines that match `ERRORS` | Up to 3,800 characters | `KEEP_CHARS` in `shrink.rs` |
| Longest rewritten command | 10,000 bytes | `MAX_COMMAND` in `hooks/rewrite.rs` |
| Command label kept with an output | 120 bytes | `MAX_LABEL` in `store/repeat.rs` |
| Shortest repeat that becomes a reference, and the window used to find it | 12 lines, 6 lines | `MIN_LINES`, `WINDOW` in `store/repeat.rs` |
| Largest output checked for repeats | 30,000 bytes | `MAX_SHOWN` in `store/repeat.rs` |
| Earlier outputs compared per session | 20 | `RECENT` in `store/repeat.rs` |
| Shortest repeated block the `logs` mode folds | 6 lines and 120 non-space characters | `MIN_FOLD_LINES`, `MIN_FOLD_CHARS` in `bits/logs.rs` |
| Stored originals kept per scope | 256, and 64 MiB compressed | `KEEP_ORIGINALS`, `KEEP_COMPRESSED_BYTES` in `store/original.rs` |
| Length of a reference such as `orig_000000000000` | 17 characters | `SHORT_REFERENCE` in `store/original.rs`. `REFERENCE_PLACEHOLDER` next to it has the same length |
| Longest token span that is counted | 64 KiB | `MAX_TOKEN_SPAN_BYTES` in `tokens.rs` |

## Which tests cover what

Many source files also have unit tests in the same file. Paths in the second
column are under `tests/`. Commands that only call `Workspace` are tested with the
`store/` file they call.

| Source | Tests |
|--------|-------|
| `cli.rs`, `main.rs` | `cli.rs` |
| `commands/filter.rs` | `hooks/hook_cap.rs`, `hooks/hook_repeat.rs`, `store/store_original.rs` |
| `shrink.rs` | `hooks/hook_cap.rs`, `hooks/hook_repeat.rs`, `hooks/hook_blocks.rs` |
| `trailer.rs` | `hooks/hook_cap.rs` |
| `commands/run.rs` | `run.rs`, `run_recall.rs` |
| `commands/summarize.rs`, `summarize.rs` | `summarize/store.rs`, `hooks/hook_recall.rs` |
| `summarize/<tool>.rs` | `summarize/<tool>.rs`, except `cargo` in `summarize/build.rs`, `git_show` in `summarize/show.rs`, and `gh_checks` in `summarize/gh.rs` |
| `bits/engine.rs` | `bits/bit_engine.rs`, `bits/filter_tokens.rs` |
| `bits/policy.rs`, `store/policy.rs` | `bits/bit_policy.rs` |
| `bits/logs/large.rs`, `bits/spool.rs` | `bits/large_logs.rs` |
| `bits.rs`, `bits/json.rs`, `bits/logs.rs` | `cli.rs` |
| `bits/logs/rows.rs` | `bits/number_rows.rs`, `hooks/hook_number_rows.rs` |
| `bits/blocks.rs` | `hooks/hook_blocks.rs` |
| Other `bits/<name>.rs` | `bits/<name>.rs` |
| `tokens.rs` | `bits/filter_tokens.rs` |
| `hooks/claude.rs`, `pipeline.rs` | `hooks/hook_claude.rs` |
| `hooks/codex.rs` | `hooks/hook_codex.rs` |
| `commands/hook.rs`, `hooks/shared.rs` | `hooks/hook_claude.rs`, `hooks/hook_codex.rs` |
| `hooks/rewrite.rs`, `hooks/shell.rs` | `hooks/hook_segments.rs` |
| `hooks/route.rs` | `hooks/hook_segments.rs`, `hooks/hook_number_rows.rs`, `hooks/hook_blocks.rs` |
| `commands/init.rs`, `hooks/install.rs`, `hooks/install/settings.rs` | `hooks/agent_claude.rs`, `hooks/agent_codex.rs` |
| `store.rs`, `store/git_root.rs` | `store/migrations.rs`, `store/project_scope.rs`, `store/workspace/identity.rs`, `hooks/hook_uninit.rs`, `scope_and_import_regressions.rs` |
| `store/filters.rs` | `store/workspace/measurements.rs`, `report/token_report.rs`, `report/report_bytes.rs` |
| `store/usage.rs` | `store/workspace/usage_import.rs`, `scope_and_import_regressions.rs` |
| `store/memory.rs` | `store/memory_delivery.rs`, `store/memory_notes.rs`, `store/memory_search.rs`, `store/memory_spaces.rs` |
| `store/original.rs`, `store/recall.rs` | `store/store_original.rs`, `store/recall.rs` |
| `store/repeat.rs`, `transcript.rs` | `hooks/hook_repeat.rs` |
| `store/sessions.rs` | `store/local_sessions.rs` |
| `store/gateway.rs` | `gateway/forwarding.rs` |
| `metrics.rs`, `report/text.rs`, `report/json.rs` | `report/token_report.rs`, `report/report_bytes.rs`, `report/stats_display.rs`, `report/stats_json.rs` |
| `commands/audit.rs`, `audit.rs`, and the `audit/` files except `audit/compare.rs` | `audit.rs` |
| `audit/compare.rs` | Unit tests in the same file only |
| `installs.rs` | `hooks/agent_claude.rs` |
| `commands/gateway.rs`, `gateway.rs`, `gateway/*.rs` | `gateway/*.rs` |

## Outside `src/`

| Path | Responsibility |
|------|----------------|
| `tests/<group>.rs` + `tests/<group>/` | One test binary per group: `bits`, `summarize` (one file per tool), `hooks`, `store` (with `store/workspace/`), `report`, `gateway`. Each `tests/<group>.rs` declares its files with `#[path]` |
| `tests/*.rs` | Other top-level tests: `audit`, `cli`, `run`, `run_recall`, `filter_eval`, `task_cost_eval`, `scope_and_import_regressions` |
| `tests/common/` | Shared test helpers |
| `tests/fixtures/` | Recorded tool output |
| `benches/filters.rs` | `cargo bench` throughput for filters |
| `benchmarks/` | Token comparison against rtk (`compare.py`, `corpus.py`, `RESULTS.md`) |
| `examples/` | Offline filter and task-cost evaluations, and the token counter `benchmarks/` uses (`replay_counts.rs`) |
| `build.rs` | Sets `TESSBIT_COMMIT`, the commit built into the binary |
| `assets/` | Embedded tokenizer ranks ([how to regenerate](tokenizer-ranks.md)) |
| `npm/`, `pyproject.toml`, `scripts/` | npm and Python wheel packaging |
| `.github/workflows/ci.yml` | CI checks |
| `docs/` | This map, [Gateway](GATEWAY.md), [stats JSON](stats-json.md), [audit JSON](audit-json.md), [tokenizer ranks](tokenizer-ranks.md) |

## Adding a document

`.gitignore` ignores `/docs/`, so Git does not show a new file there. Add it by
its exact name with `git add -f docs/<name>.md`. Files that are already tracked
need no flag.
