# Stats JSON token measurements

`tessbit stats --json` and `tessbit stats --daily --json` emit one JSON object
followed by a newline. The commands read the same `Report` as the terminal table.
The JSON boundary projects its values without querying or aggregating again.

## Compatibility and versions

The top-level `schema_version` remains `1`. All existing fields, including
`scope_id`, `daily`, `usage`, `filters`, `total`, and `measurements`, retain their
values and meanings. In particular, byte counts and byte savings in `total` and
`filters` remain bytes; `usage` remains imported model response usage, including
its separate input, cached, uncached, and output counters. Existing nested
`total.tokens`, `filters[].tokens`, and top-level `measurements` remain available.

The additive `token_measurements` object is a dedicated view of local tool-output
token estimates. Its `schema_version: 1` versions this JSON contract, independently
of the top-level schema, database migration version, and tokenizer version.
`groups[].tokenizer_version` identifies the counting implementation for that group;
it is a string, not a JSON schema version or a model identifier.

`stats` reports the current project: the current scope plus every scope linked to
the same verified project, such as other worktrees of one git repository. This
applies to `total`, `filters`, `measurements` and `usage` alike.
`scope_id` still names the current scope. With `--all`, the report covers every
scope in the database and adds a `scopes` array with one object per scope that has
calls, sorted by `scope_id`. Each object has `scope_id`, `project_id` (`null` when the
scope is not linked to a project) and the same fields as `total`. Without `--all`
the `scopes` field is absent.

Consumers must ignore unknown object fields. Additive fields preserve the current
schema version. Removing or renaming fields, changing their types or units, or
changing grouping, ordering, or null semantics requires a new relevant schema
version. Consumers should check the version before interpreting a contract they
do not support. Object key order is not part of the contract; array order is.

## `token_measurements` fields

| Field | Meaning |
| --- | --- |
| `schema_version` | Integer `1`, the token measurement JSON contract version. |
| `total` | The existing `Report.total.tokens` summary across the reported scopes and all dates, even with `--daily`. |
| `filters` | Day/mode summaries projected from `Report.filters`, with `day`, `mode`, and the summary fields below. |
| `groups` | The existing `Report.measurements`, grouped by day, mode, tokenizer, and tokenizer version. |

Each summary in `total`, `filters`, and `groups` has these fields:

| Field | Unit and meaning |
| --- | --- |
| `measured_calls` | Number of calls with both before and after token counts; unsigned 64-bit integer. |
| `unmeasured_calls` | Number of calls without a complete measurement; unsigned 64-bit integer. |
| `input_tokens` | Sum before filtering for measured calls only; nullable unsigned 128-bit integer. |
| `output_tokens` | Sum after filtering for measured calls only; nullable unsigned 128-bit integer. |
| `saved_tokens` | Before minus after; nullable signed 128-bit integer, negative when tokens increase. |
| `savings_percent` | Nullable floating-point percentage, `100 * saved_tokens / input_tokens`; `0.0` when measured input totals zero. |

Integer counters are emitted as JSON integer literals, without conversion to
floating point or narrowing to 64 bits. Consumers need an integer-capable parser
to preserve large values: JavaScript `Number` cannot exactly represent integers
above `2^53 - 1`. Percentages use the Report's floating-point result and may round.

Summary totals can include different tokenizers and versions, exactly as in the
Report; use `groups` when comparing estimates from a particular counting
implementation. These estimates are separate from model usage and billing.

## Groups, missing data, and zero

Without `--daily`, `day` is explicitly `null`; filter rows sort by mode and groups
sort lexicographically by `(mode, tokenizer, tokenizer_version)`. With `--daily`,
`day` is a UTC date string in `YYYY-MM-DD` form. Filter rows sort by `(day, mode)`;
groups sort by `(day, mode, tokenizer, tokenizer_version)`, ascending. JSON keeps
the Report's order, so repeated output for unchanged data has identical arrays.

Every group includes `day`, `mode`, `tokenizer`, `tokenizer_version`, and the
summary fields. Only measured calls belong to tokenizer groups, so their
`unmeasured_calls` is always `0`. A missing historical measurement or an explicit
counting failure contributes to total/filter `unmeasured_calls`, never to an
invented tokenizer group, even if the failure stored a tokenizer identity.
An absent group means there were no measured calls for that identity; it does not
mean measured zero. The JSON does not synthesize rows for dates without events.

All four nullable summary fields are explicitly `null` when no calls were
measured. A measured zero is the number `0`, with a numeric percentage of `0.0`.
Empty or uninitialized scopes have zero measured/unmeasured calls, null summary
values, and empty `filters` and `groups` arrays. Mixed summaries contain sums for
measured calls only, with missing calls counted separately. Percentages are
computed from aggregate counts by Report, not averaged from individual calls.

For example, one measured call with zero tokens plus one unmeasured call gives:

```json
{
  "measured_calls": 1,
  "unmeasured_calls": 1,
  "input_tokens": 0,
  "output_tokens": 0,
  "saved_tokens": 0,
  "savings_percent": 0.0
}
```

See `tests/report/stats_json.rs` for isolated CLI regressions covering both commands,
legacy fields, daily boundaries, tokenizer/version separation, stable ordering,
missing/zero measurements, weighted and negative savings, and integers beyond
64 bits.
