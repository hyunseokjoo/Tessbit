# Tessbit code map: where things live

Every command starts in `src/main.rs`: `cli::parse` turns the arguments into a
`cli::Command`, and `commands::run` in `src/commands.rs` dispatches it to one file
per command group in `src/commands/`. `run`, `hook`, `summarize`, `gateway`,
`audit` and `init/detach --agent` call into their own module below. `init`, `status`,
`stats`, `usage import`, `recall`, `bit` and `memory …` are a few lines that call
`Workspace` methods in `store/`.
The library crate (`src/lib.rs`) holds what commands share: filters, the
workspace database, token counting, and stats types.

## Source (`src/`)

| Path | Responsibility | Entry point |
|------|----------------|-------------|
| `main.rs` | Binary entry: parse arguments, print usage, map the result to an exit code | `main` |
| `commands.rs` | Command dispatch and helpers several commands share: `workspace`, `home`, `policy`, `filter`, `stage_input`, `warn` | `commands::run(Command)` |
| `commands/filter.rs` | `tessbit filter` (`--store`, `--pipeline`, `--session`, `--cap`) and the 8,000-character cap the Claude hook shares | `filter::filter`, `filter::capped` |
| `commands/summarize.rs` | `tessbit summarize <kind> --keep` and `summarize --store` | `summarize::summarize`, `summarize::store` |
| `commands/run.rs` | `tessbit run -- <program>`: spawn, filter, record | `run::run` |
| `commands/stats.rs` | `tessbit stats` (text or JSON via `report/`), `status`, `usage import` | `stats::stats` |
| `commands/audit.rs` | `tessbit audit` entry: passes the home and `CLAUDE_CONFIG_DIR` to `audit.rs` | `audit::audit` |
| `commands/memory.rs` | `tessbit memory add/search/switch/pin/unpin/preview`, `recall`, `forget` | `memory::add` |
| `commands/bit.rs` | `tessbit bit enable\|disable` | `bit::bit` |
| `commands/init.rs` | `tessbit init`, `init --agent`, `detach --agent` | `init::init_agent` |
| `commands/hook.rs` | `tessbit hook claude\|codex` | `hook::claude`, `hook::codex` |
| `commands/gateway.rs` | `tessbit gateway` entry | `gateway::gateway` |
| `cli.rs` | Argument parsing into `Command` | `cli::parse` |
| `lib.rs` | Public library API (re-exports) | — |
| `bits/` | Generic line filters ("Bits") used by `tessbit filter --mode <mode>` | `Mode::ALL`, `bits::filter` |
| `bits/mod.rs` | `Mode` registry, `Bit` trait, `OutputGuard` | `Mode::ALL`, `Mode::parse` |
| `bits/engine.rs` | Runs Bits in order, decides the final output once | `FilterEngine::filter` |
| `bits/spool.rs` | Bounded temporary storage for large input | — |
| `bits/policy.rs` | Per-scope on/off switch for each Bit (`tessbit bit`), re-exported as `tessbit::bit_policy` | `BitPolicy::filter_with` |
| `bits/<name>.rs` | One filter each: `diff`, `git_branch`, `git_status`, `json`, `logs` (+ `logs/large.rs`), `ls_long`, `matches`, `paths`, `read_blocks`, `wc` | one `…Bit` type each (`LogBit` for logs) |
| `summarize/` | Per-tool summarizers for `tessbit summarize <kind> --keep <file>` | `summarize::run` |
| `summarize/<tool>.rs` | One tool each: `cargo`, `rust` (cargo test), `pytest`, `jest`, `vitest`, `tsc`, `gh`, `git_log`, `git_show`, `json`, `logs`. The `diff` kind reuses `bits/diff.rs` | `summarize(text)` (`rust::tests` for cargo test) |
| `pipeline.rs` | `tessbit filter --pipeline`: read the previous shell stage (Unix) | `pipeline::StageInput::new` |
| `hooks.rs` | Declares the hook modules below | — |
| `hooks/shared.rs` | Helpers every hook module uses: event reading, Bash event parsing, shell quoting of the tessbit path | `shared::bash_event`, `shared::shell_path` |
| `hooks/claude.rs` | `tessbit hook claude`: Claude Code Bash hook adapter | `hooks::claude::run` |
| `hooks/codex.rs` | `tessbit hook codex`: Codex PreToolUse adapter | `hooks::codex::run` |
| `hooks/segments.rs` | Split a hook's Bash command into pipelines and pick each one's lossless filter mode | `segments::rewrite`, `segments::mode` |
| `hooks/install.rs` | `tessbit init/detach --agent claude\|codex`: add or remove Tessbit's hooks in the agent's user settings | `hooks::install::register`, `hooks::install::detach` |
| `gateway.rs` | `tessbit gateway`: loopback HTTP proxy to one model provider | `gateway::run` |
| `gateway/connection.rs` | One client connection: local authentication gate, then the chunked relay of the provider response | `serve_connection` |
| `gateway/provider.rs` | Provider endpoint validation and upstream request construction | `ModelProvider::prepare` |
| `gateway/transport.rs` | Upstream HTTPS client | `Transport::exchange` |
| `gateway/sse.rs` | Watches relayed SSE for first output text | `FirstText::feed` |
| `gateway/tls_tests.rs` | TLS tests for `transport.rs` (test-only) | — |
| `store.rs` | `Workspace`: SQLite path, migrations, scope/project ids | `Workspace::new`, `init` |
| `store/*.rs` | One table group each: `filters` (`stats`, `filter --store`), `usage` (`usage import`), `gateway`, `memory` (`memory …`), `original`, `recall` (`recall`), `repeat` (`filter --session`), `sessions` | `impl Workspace` methods |
| `store/NNN_*.sql` | Schema migrations, applied in number order | — |
| `tokens.rs` | Offline `o200k_base` token counting (ranks in `assets/`) | `count_tokens` |
| `tokens/vocabulary.rs` | The embedded `o200k_base` rank table: header, format, and the loader that validates it | `short_ranks` |
| `report.rs` | Declares the binary's report modules below | — |
| `report/metrics.rs` | Stats and usage report types (library, re-exported as `tessbit::Report` and friends) | `Report` |
| `report/text.rs` | Text rendering of `tessbit stats` | `text::stats` |
| `report/json.rs` | The `tessbit stats --json` shape ([stats JSON](stats-json.md)) | `json::write_stats_json` |
| `audit.rs` | `tessbit audit`: token cost breakdown from local Claude Code and Codex transcripts | `audit::run` |

## Outside `src/`

| Path | Responsibility |
|------|----------------|
| `tests/<group>.rs` + `tests/<group>/` | One test binary per `src/` folder: `bits`, `summarize` (one file per tool), `hooks`, `store` (with `store/workspace/`), `report`, `gateway`. Each `tests/<group>.rs` declares its files with `#[path]` |
| `tests/*.rs` | Other top-level tests: `audit`, `cli`, `run`, `run_recall`, `filter_eval`, `task_cost_eval`, `pr32_regressions` |
| `tests/common/` | Shared test helpers |
| `tests/fixtures/` | Recorded tool output |
| `benches/filters.rs` | `cargo bench` throughput for filters |
| `benchmarks/` | Token comparison against rtk (`compare.py`, `corpus.py`, `RESULTS.md`) |
| `examples/` | Offline filter and task-cost evaluations |
| `assets/` | Embedded tokenizer ranks ([how to regenerate](tokenizer-ranks.md)) |
| `npm/`, `pyproject.toml`, `scripts/` | npm and Python wheel packaging |
| `.github/workflows/ci.yml` | CI checks |
| `docs/` | This map, [Gateway](GATEWAY.md), [stats JSON](stats-json.md), [audit JSON](audit-json.md) |
