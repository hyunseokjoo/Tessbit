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
| `prefix_composition` | Table 6. |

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

### 6. `prefix_composition`

Splits table 2's `fixed_prefix` into the parts of each session's first request.
The split is an estimate: each part is counted with the o200k tokenizer, not
the model's.

- Claude: the first `api-request` row, the `api-request-shape` row its
  `shapeHash` names (system blocks and tool definitions) and the
  `api-request-blob` rows its `tail` names (the first user and system
  messages, including `tool_addition` definitions).
- Codex: rows before the first `token_usage_record`: `session_meta`
  `base_instructions`, `additional_tools` groups, and developer and user
  messages.

Each session's `fixed_prefix` (as in table 2) is divided in proportion to its
parts' o200k counts; the remainder of integer division goes to the largest
part, so `components` tokens sum exactly to `fixed_prefix`. A session with no
request record, or whose request names a shape that is not in the file, counts
under `unattributed`.

| Field | Meaning |
| --- | --- |
| `sessions` | Files with at least one call in the window. |
| `unattributed_sessions` | Of those, sessions without a request record. |
| `estimated_scale_median` | Median over attributed sessions of the first call's context over the summed o200k counts of its parts. Claude is about 1.5, Codex about 0.95. |
| `components` | One row per part, in fixed order, with `tokens`, `prefix_percent` (of `fixed_prefix`), `input_percent` (of `input_tokens`) and `cost_percent` (of table 1's weighted total). |
| `listed_vs_used` | Four lists, below. |

`components` names:

| Name | Claude | Codex |
| --- | --- | --- |
| `system` | System blocks, minus the sections below | `base_instructions` and the `You are Codex` message |
| `builtin_tools` | Tool definitions not named `mcp__…` | `additional_tools` groups other than `collaboration` and `mcp__…` |
| `mcp_tools` | Tool definitions named `mcp__…` | `mcp__…` groups |
| `multi_agent_tools` | – | The `collaboration` group |
| `deferred_tools` | "The following deferred tools…" and "The following tools just became available…" | `<tools>` |
| `mcp_instructions` | "# MCP Server Instructions" and "The following MCP servers…" | – |
| `skills` | "The following skills are available…" | `<skills_instructions>` |
| `agents` | "Available agent types…" | `<multi_agent…>`, `<collaboration…>` |
| `session_start_hooks` | Sections that start with `SessionStart` or `SubagentStart` | – |
| `instruction_files` | The reminder with `Contents of` files other than `MEMORY.md` | `# AGENTS.md` |
| `memory` | "# Memory" in the system prompt, and `MEMORY.md` contents | – |
| `environment` | "# Environment", IDE context, the session context reminder | `<environment_context>`, `<permissions…>` |
| `first_user_message` | User text that is not a system reminder, and tool results | User text that does not start with `<` |
| `other` | Everything else | Other developer and user messages |
| `unattributed` | Prefix of sessions without a request record | Same |

`cost_percent` fills each call's prefix from cache reads first, then one-hour
writes, five-minute writes and uncached input, and weights the result as in
table 1.

`listed_vs_used` has `mcp_servers`, `skills`, `agents` and `builtin_tools`.
Each row has `name`, `sessions` (sessions whose first request lists it),
`median` (median over those sessions) and `calls` (calls in the window).
Rows are ordered by total listed amount, then calls. Names are limited to ASCII
letters, digits and `_.:-`, up to 100 characters; anything else is left out.

- `mcp_servers`: `name` is the server (`mcp__<server>__…` in Claude,
  `mcp__<server>` group or namespace in Codex). `median` is tool names listed
  for it. `calls` is tool calls to it. In Codex this includes every
  `tools.mcp__<tool>(` call written inside an `exec` script; the server is the
  longest server the session lists that `<tool>` starts with (followed by `_`
  or `__`), otherwise the text up to the next `__`.
- `skills`, `agents`: `name` is the namespace before `:`, or `(none)`. `median`
  is listed entries. `calls` counts:
  - Claude: `Skill` and `Agent` calls (`Agent` with no `subagent_type` counts
    as `general-purpose`), and user slash commands
    (`<command-name>/<skill></command-name>`) whose name is in the session's
    skill list. Other slash commands such as `/compact` are not counted.
  - Codex: `<skill>` user messages, and `exec` calls whose input reads a
    `…/<dir>/SKILL.md` that the session's skill list names in `(file: …)`.
    `{a,b}/SKILL.md` counts both. Each skill counts once per call; files the
    list does not name are not counted.
- `builtin_tools`: `name` is the tool (Claude) or group (Codex). `median` is
  the o200k count of its definition. `calls` is calls to it. A Codex call with
  no `namespace` belongs to the group that lists it, or to `functions` when the
  session has no `additional_tools`.

Calls are deduplicated by `tool_use_id`, `call_id` or row `uuid` across all
files, so a resumed or forked session that copies earlier calls counts them
once.

Skill and agent descriptions, prompts, paths and message text are never
printed.
