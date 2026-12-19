# Audit JSON

`tessbit audit --json [--days N]` emits one JSON object followed by a newline. It
holds the same numbers as the text tables. Every value is an aggregate; no
transcript text, command argument, path or prompt appears in it.

## Top level

| Field | Meaning |
| --- | --- |
| `schema_version` | Integer `1`. Additive fields keep the version; removing, renaming or changing units raises it. Consumers ignore unknown fields. |
| `days` | The look-back window in days. Only files modified within the window are opened, and only API calls whose own `timestamp` falls within it are counted. Tool results are counted whatever their timestamp, since in-window calls still re-read them. |
| `providers` | One object per source, in order `claude`, `codex`. |

## Provider

| Field | Meaning |
| --- | --- |
| `provider` | `claude` or `codex`. |
| `files` | Transcript files read. Files reached through more than one root (a symlinked `$CLAUDE_CONFIG_DIR/projects`) count once. |
| `calls` | API calls after deduplication by `message.id` (Claude) or `response_id` (Codex). Calls whose usage counters are all zero (Claude's `<synthetic>` messages) are left out. |
| `input_tokens` | Sum of uncached input, cache writes and cache reads over all calls. |
| `skipped` | What could not be counted: `unparsed_lines` (non-empty lines that are not valid JSON), `uncounted_results` (tool results the tokenizer could not count; they are left out of tables 2 and 3), `undated_calls` (calls without an RFC 3339 timestamp ending in `Z` or a `±HH:MM` offset; left out of every table). |
| `cost` | Table 1, below. |
| `input_composition` | Table 2. |
| `tool_results` | Table 3. |
| `context` | Table 4. |
| `cache_writes` | Table 5. |

### 1. `cost`

Rows `input`, `cache_write_5m`, `cache_write_1h`, `cache_read`, `output`, each with
`tokens`, `weight` and `percent`. `percent` is `tokens × weight` over the sum of
that product across the rows. The weights are price ratios to uncached input:
1, 1.25, 2, 0.1, 5. Codex reports no cache write TTL, so its writes are
`cache_write_5m`; Codex `input` is input minus cached and written tokens.

### 2. `input_composition`

Rows `fixed_prefix`, `tool_results`, `other`, each with `tokens` and `percent` of
`input_tokens`.

- `fixed_prefix`: for every call, the smaller of its context and the first
  call's context in the same file, even when that first call is older than the window. The first call's context approximates the
  system prompt, tools and instructions that every later call re-reads.
- `tool_results`: tool results are deduplicated by `tool_use_id` (Claude) or `call_id` (Codex) within each file, so a forked subagent's copy of a parent result counts in the fork too. The value is the sum over tool results of the result's o200k token count
  times the number of API calls after it in the same file, stopping at the next
  compaction boundary (`compact_boundary` in Claude, `compacted` in Codex). The
  tokenizer differs from the model's, so this is an estimate.
- `other`: the remainder, floored at zero.

### 3. `tool_results`

Up to 15 rows, largest `lifetime_tokens` first. `name` is the tool name. Claude
`Bash` rows are `Bash <command>`, where `<command>` follows the classifier in
`benchmarks/usage.py`: the first program after setup words, plus a known
subcommand for `git`, `cargo`, `gh` and `npm`, or `other`. Fields: `results`,
`tokens` (sum of result sizes), `lifetime_tokens` (as in table 2), `percent`
(`lifetime_tokens` over `input_tokens`).

### 4. `context`

`median` and `p90` of per-call context (input plus cache writes plus cache
reads). `over` has one row per threshold 100000, 150000 and 200000:
`calls_percent` is the share of calls whose context exceeds it, and
`tokens_beyond_percent` is the sum of context above the threshold over
`input_tokens`.

### 5. `cache_writes`

Rows `session_start`, `subagent_start`, `idle_5m`, `idle_1h`, `other`, each with
`tokens` and `percent` of all cache writes. A write is `session_start` or
`subagent_start` on the first call of a file (subagent files live under
`subagents/` for Claude, or carry a `subagent` source for Codex), `idle_1h` when
more than an hour passed since the previous call, `idle_5m` when more than five
minutes passed, and `other` otherwise.
