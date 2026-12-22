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
| `sessions` | Table 7. |
| `long_context` | Table 8. |
| `cache_rewrites` | Table 9. |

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

### 7. `sessions`

Eight rows: `kind` `main` or `subagent` (as in table 5), each with `calls`
`1-20`, `21-100`, `101-300` and `over_300`, the number of calls a file has in
the window. Fields: `sessions` (files in that bucket), `input_percent` (their
context over `input_tokens`) and `beyond_100k_percent` (their context above
100000 per call over `input_tokens`; the rows sum to table 4's 100000 row).

### 8. `long_context`

`compactions` counts compaction rows in the window: `auto`, `manual` and
`unknown` by Claude's `compactMetadata.trigger`; Codex `compacted` rows have no
trigger and count as `unknown`. `pre_tokens_median` is the median of
`compactMetadata.preTokens` (Claude) or `latest_token_usage_record` input
tokens (Codex), falling back to the previous call's context.
`post_tokens_median` is the median of `compactMetadata.postTokens`, falling
back to the next call's context (always the case for Codex). Both are `null`
without compactions.

`over_100k` covers calls whose context exceeds 100000: `calls`,
`context_tokens` (their summed context) and `estimated_composition`, rows with
`tokens` and `percent` of `context_tokens`. The rows are estimates and overlap:

| Name | Per call |
| --- | --- |
| `fixed_prefix` | As in table 2. |
| `prior_output` | Output tokens of earlier calls in the same file since the last compaction, including thinking. |
| `tool_results` | o200k count of tool results seen since the last compaction, as in table 2. |
| `tool_results_10_calls_old` | Of those, results that at least 10 earlier calls already re-read. |
| `tool_results_30_calls_old` | Same, at least 30. |
| `main_exploratory_results` | Of `tool_results`, results in main sessions from `Read`, `Grep`, `Glob`, `WebFetch` and Bash `cat`, `sed`, `head`, `tail`, `grep`, `rg`, `ls`, `find`, `git diff`, `git show`, `git log`. Codex tool names carry no command and count as 0. |
| `other` | Context minus `fixed_prefix`, `prior_output` and `tool_results`, floored at zero. |

Each row is capped at the call's context.

`estimated_compaction_upper_bound` has one row per `threshold` 150000, 200000
and 250000. For every run of calls between compactions, a compaction is
assumed whenever the context, minus what earlier assumed compactions removed,
exceeds the threshold; the context then drops to `post_tokens_median`, and
later calls grow by the same amounts as observed. Fields: `compactions`
(assumed), `input_percent` (context removed over `input_tokens`) and
`cost_percent` (removed tokens at the cache read weight, minus each assumed
compaction's own cost: its context read, 5000 output tokens, and
`post_tokens_median` written at the provider's average write weight, or the
input weight when it has no writes, over table 1's weighted total). Rows are 0
without observed compactions or when `post_tokens_median` is not below the
threshold. Rereads after a compaction and the loss from summarising are not
counted, so both values are upper bounds.

### 9. `cache_rewrites`

Calls, other than a file's first, with context of at least 20000 and cache
writes of at least half of it. Fourteen rows: `kind` `main` or `subagent`,
each with the first matching `cause` against the previous call in the same
file:

| Cause | When |
| --- | --- |
| `after_compact` | A compaction lies between the two calls. |
| `idle_over_1h` | More than an hour passed. |
| `model_changed` | `message.model` (Claude) or `model` (Codex) differs. |
| `definitions_changed` | The latest `api-request` `shapeHash` (system and tools) differs (Claude). |
| `idle_over_5m_with_5m_ttl` | More than five minutes passed and the call wrote no one-hour cache. |
| `idle_5m_to_1h_with_1h_ttl` | More than five minutes passed and it did. |
| `no_visible_cause` | Anything else. |

Fields: `calls`, `tokens` (cache writes) and `cost_percent` (writes weighted
as in table 1, over its weighted total).

## Compare

`tessbit audit --compare <basis> --json [--days N]` emits a different object,
one per run. Only files modified within the window are opened. Every call in a
session counts toward the side where the session's first timestamp falls.

| Field | Meaning |
| --- | --- |
| `schema_version` | Integer `1`. |
| `days` | The look-back window in days. |
| `basis` | `arg` (the basis as given) and `at` (Unix seconds it resolved to). |
| `providers` | One object per source, in order `claude`, `codex`. |

Each provider has these fields.

| Field | Meaning |
| --- | --- |
| `provider` | `claude` or `codex`. |
| `before`, `after` | The two sides. `from` and `to` are Unix seconds, `null` for an open end. `state` is the line from `~/.tessbit/installs.jsonl` in effect (`at`, `event`, `version`, `commit`, `claude`, `codex`, and `scope` for a bit change), `null` when unknown. `claude` and `codex` are `{"store": bool}` or `null` when that hook is not registered. `sessions` counts main sessions with at least one call; a session is a main transcript with its subagent transcripts (Claude `<session>/subagents/*.jsonl`, Codex rollouts whose `parent_thread_id` leads back to it) and sits on the side of the main transcript's first timestamp; `open_sessions` counts sessions with any file modified in the last hour, which are left out as still open; `spanning_sessions` counts sessions with any file modified at or after the end of the side, which are left out because they ran past it; subagent calls count toward `calls` but not `sessions`. `tool_results` counts tool results. |
| `per_call`, `per_session` | Five rows, `kind` `input`, `cache_read`, `cache_write` (5 minute and 1 hour), `output` and `weighted` (token kinds times the weights of table 1). Each row has `before` and `after` means and `change_percent`, `(after - before) / before × 100`. `change_percent` is `null` when either side has no calls or sessions, or the before mean is 0. |
| `tool_results` | Row `all`, then up to 15 commands by lifetime tokens on both sides, labelled as in table 3. Fields: `before_results`, `after_results`, `before_tokens` and `after_tokens` (mean tokens per result), `before_lifetime` and `after_lifetime` (mean lifetime tokens per result), `tokens_change_percent` and `lifetime_change_percent` (`null` when either side has no results for that command). |
| `notes` | `small_sample` when either side has fewer than 10 sessions. `work_mix_differs` when the total variation distance between the shares of tool results by command is above 0.25. `same_state` when both sides have the same `version`, `commit`, `claude`, `codex` and `scope`. |
| `goal` | `metric` `weighted_per_call`, `target_percent` `-10`, `change_percent` (the `weighted` row of `per_call`), `interval_percent` (`[low, high]`, the 2.5th and 97.5th percentiles of `change_percent` over 1000 resamples of each side's sessions, subagents included, with replacement, `null` when there is no change), `progress_percent` (`change_percent / target_percent × 100`, `null` when there is no change), and `verdict`: `met` when `high` is at or below the target, `not_met` otherwise, `held` when `notes` is not empty, `null` when there is no change. |
