use super::{WEIGHTS, percent};
use serde::Serialize;
use std::io::{self, Write};

const LONG: u64 = 100_000;
const BUCKETS: [(&str, u64); 4] = [
    ("1-20", 20),
    ("21-100", 100),
    ("101-300", 300),
    ("over_300", u64::MAX),
];
const KINDS: [&str; 2] = ["main", "subagent"];
const PARTS: [&str; 7] = [
    "fixed_prefix",
    "prior_output",
    "tool_results",
    "tool_results_10_calls_old",
    "tool_results_30_calls_old",
    "main_exploratory_results",
    "other",
];
const EXPLORATORY: [&str; 16] = [
    "Read",
    "Grep",
    "Glob",
    "WebFetch",
    "Bash cat",
    "Bash sed",
    "Bash head",
    "Bash tail",
    "Bash grep",
    "Bash rg",
    "Bash rg --files",
    "Bash ls",
    "Bash find",
    "Bash git diff",
    "Bash git show",
    "Bash git log",
];
const THRESHOLDS: [u64; 3] = [150_000, 200_000, 250_000];
const SUMMARY_OUTPUT: u64 = 5_000;
const REWRITE_CONTEXT: u64 = 20_000;
const CAUSES: [&str; 7] = [
    "after_compact",
    "idle_over_1h",
    "model_changed",
    "definitions_changed",
    "idle_over_5m_with_5m_ttl",
    "idle_5m_to_1h_with_1h_ttl",
    "no_visible_cause",
];

pub struct Call<'a> {
    pub context: u64,
    pub prefix: u64,
    pub usage: [u64; 5],
    pub gap: Option<i64>,
    pub model: Option<&'a str>,
    pub segment: u32,
    pub recent: bool,
}

struct Seen {
    context: u64,
    prefix: u64,
    output_before: u64,
    segment: u32,
}

struct Previous {
    segment: u32,
    model: Option<String>,
    shape: Option<String>,
}

#[derive(Default)]
pub struct Track {
    pub shape: Option<String>,
    output: (u32, u64),
    previous: Option<Previous>,
    last: Option<u64>,
    pending: Option<usize>,
    calls: Vec<Seen>,
}

#[derive(Clone, Copy, Default)]
struct SessionRow {
    sessions: u64,
    input: u64,
    beyond: u64,
}

#[derive(Clone, Copy, Default)]
struct RewriteRow {
    calls: u64,
    tokens: u64,
    cost: f64,
}

struct Compaction {
    trigger: usize,
    pre: Option<u64>,
    post: Option<u64>,
}

#[derive(Default)]
pub struct LongContext {
    sessions: [[SessionRow; 4]; 2],
    compactions: Vec<Compaction>,
    over_calls: u64,
    over_context: u64,
    over_parts: [u64; 7],
    runs: Vec<Vec<u64>>,
    rewrites: [[RewriteRow; 7]; 2],
}

impl Track {
    pub fn call(&mut self, long: &mut LongContext, call: Call, subagent: bool) {
        if let Some(i) = self.pending.take() {
            long.compactions[i].post = Some(call.context);
        }
        self.last = Some(call.context);
        if self.output.0 != call.segment {
            self.output = (call.segment, 0);
        }
        let output_before = self.output.1;
        self.output.1 += call.usage[4];
        let previous = self.previous.replace(Previous {
            segment: call.segment,
            model: call.model.map(str::to_owned),
            shape: self.shape.clone(),
        });
        if !call.recent {
            return;
        }
        self.calls.push(Seen {
            context: call.context,
            prefix: call.prefix,
            output_before,
            segment: call.segment,
        });
        let writes = call.usage[1] + call.usage[2];
        let Some(previous) = previous else {
            return;
        };
        if call.context < REWRITE_CONTEXT || writes * 2 < call.context {
            return;
        }
        let gap = call.gap.unwrap_or(0);
        let shape_changed =
            previous.shape.is_some() && self.shape.is_some() && previous.shape != self.shape;
        let cause = if previous.segment != call.segment {
            0
        } else if gap > 3600 {
            1
        } else if previous.model.as_deref() != call.model {
            2
        } else if shape_changed {
            3
        } else if gap > 300 && call.usage[2] == 0 {
            4
        } else if gap > 300 {
            5
        } else {
            6
        };
        let row = &mut long.rewrites[usize::from(subagent)][cause];
        row.calls += 1;
        row.tokens += writes;
        row.cost += call.usage[1] as f64 * WEIGHTS[1] + call.usage[2] as f64 * WEIGHTS[2];
    }

    pub fn compact(
        &mut self,
        long: &mut LongContext,
        recent: bool,
        trigger: Option<&str>,
        pre: Option<u64>,
        post: Option<u64>,
    ) {
        if !recent {
            return;
        }
        let trigger = match trigger {
            Some("auto") => 0,
            Some("manual") => 1,
            _ => 2,
        };
        long.compactions.push(Compaction {
            trigger,
            pre: pre.or(self.last),
            post,
        });
        if post.is_none() {
            self.pending = Some(long.compactions.len() - 1);
        }
    }

    pub fn finish(
        self,
        long: &mut LongContext,
        results: &[(usize, u32, String, u64)],
        subagent: bool,
    ) {
        let n = self.calls.len() as u64;
        if n == 0 {
            return;
        }
        let bucket = BUCKETS.iter().position(|&(_, max)| n <= max).unwrap_or(3);
        let row = &mut long.sessions[usize::from(subagent)][bucket];
        row.sessions += 1;
        for (i, call) in self.calls.iter().enumerate() {
            row.input += call.context;
            row.beyond += call.context.saturating_sub(LONG);
            if call.context <= LONG {
                continue;
            }
            let [mut tools, mut old10, mut old30, mut exploratory] = [0; 4];
            for (at, segment, label, tokens) in results {
                if *at > i || *segment != call.segment {
                    continue;
                }
                tools += tokens;
                if i - at >= 10 {
                    old10 += tokens;
                }
                if i - at >= 30 {
                    old30 += tokens;
                }
                if !subagent && EXPLORATORY.contains(&label.as_str()) {
                    exploratory += tokens;
                }
            }
            let output = call.output_before.min(call.context);
            let tools = tools.min(call.context);
            let parts = [
                call.prefix,
                output,
                tools,
                old10.min(tools),
                old30.min(tools),
                exploratory.min(tools),
                call.context.saturating_sub(call.prefix + output + tools),
            ];
            long.over_calls += 1;
            long.over_context += call.context;
            long.over_parts
                .iter_mut()
                .zip(parts)
                .for_each(|(t, p)| *t += p);
        }
        long.runs.extend(
            self.calls
                .chunk_by(|a, b| a.segment == b.segment)
                .map(|run| run.iter().map(|c| c.context).collect()),
        );
    }
}

fn median(mut values: Vec<u64>) -> Option<u64> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

fn hypothetical(
    runs: &[Vec<u64>],
    threshold: u64,
    post: u64,
    write_weight: f64,
) -> (u64, u64, f64) {
    let (mut compactions, mut saved, mut extra) = (0, 0, 0.0);
    if post >= threshold {
        return (compactions, saved, extra);
    }
    for run in runs {
        let mut offset = 0;
        for &context in run {
            let now = context.saturating_sub(offset);
            if now > threshold {
                compactions += 1;
                extra += now as f64 * WEIGHTS[3]
                    + SUMMARY_OUTPUT as f64 * WEIGHTS[4]
                    + post as f64 * write_weight;
                offset = context - post;
            }
            saved += context - context.saturating_sub(offset).max(post.min(context));
        }
    }
    (compactions, saved, extra)
}

impl LongContext {
    pub fn report(self, input: u64, cost: f64, usage: [u64; 5]) -> Tables {
        let sessions = KINDS
            .iter()
            .zip(self.sessions)
            .flat_map(|(&kind, rows)| {
                BUCKETS
                    .iter()
                    .zip(rows)
                    .map(move |(&(calls, _), row)| SessionsRow {
                        kind,
                        calls,
                        sessions: row.sessions,
                        input_percent: percent(row.input as f64, input as f64),
                        beyond_100k_percent: percent(row.beyond as f64, input as f64),
                    })
            })
            .collect();
        let mut triggers = [0; 3];
        for c in &self.compactions {
            triggers[c.trigger] += 1;
        }
        let post = median(self.compactions.iter().filter_map(|c| c.post).collect());
        let writes = usage[1] + usage[2];
        let write_weight = if writes > 0 {
            (usage[1] as f64 * WEIGHTS[1] + usage[2] as f64 * WEIGHTS[2]) / writes as f64
        } else {
            WEIGHTS[0]
        };
        let upper_bound = THRESHOLDS
            .iter()
            .map(|&threshold| {
                let (compactions, saved, extra) = post.map_or((0, 0, 0.0), |post| {
                    hypothetical(&self.runs, threshold, post, write_weight)
                });
                Hypothetical {
                    threshold,
                    compactions,
                    input_percent: percent(saved as f64, input as f64),
                    cost_percent: percent(saved as f64 * WEIGHTS[3] - extra, cost),
                }
            })
            .collect();
        let rewrites = KINDS
            .iter()
            .zip(self.rewrites)
            .flat_map(|(&kind, rows)| {
                CAUSES.iter().zip(rows).map(move |(&cause, row)| Rewrite {
                    kind,
                    cause,
                    calls: row.calls,
                    tokens: row.tokens,
                    cost_percent: percent(row.cost, cost),
                })
            })
            .collect();
        Tables {
            sessions,
            long_context: Long {
                compactions: Compactions {
                    auto: triggers[0],
                    manual: triggers[1],
                    unknown: triggers[2],
                    pre_tokens_median: median(
                        self.compactions.iter().filter_map(|c| c.pre).collect(),
                    ),
                    post_tokens_median: post,
                },
                over_100k: Over {
                    calls: self.over_calls,
                    context_tokens: self.over_context,
                    estimated_composition: PARTS
                        .iter()
                        .zip(self.over_parts)
                        .map(|(&name, tokens)| Part {
                            name,
                            tokens,
                            percent: percent(tokens as f64, self.over_context as f64),
                        })
                        .collect(),
                },
                estimated_compaction_upper_bound: upper_bound,
            },
            cache_rewrites: rewrites,
        }
    }
}

#[derive(Serialize)]
pub struct Tables {
    sessions: Vec<SessionsRow>,
    long_context: Long,
    cache_rewrites: Vec<Rewrite>,
}

#[derive(Serialize)]
struct SessionsRow {
    kind: &'static str,
    calls: &'static str,
    sessions: u64,
    input_percent: f64,
    beyond_100k_percent: f64,
}

#[derive(Serialize)]
struct Long {
    compactions: Compactions,
    over_100k: Over,
    estimated_compaction_upper_bound: Vec<Hypothetical>,
}

#[derive(Serialize)]
struct Compactions {
    auto: u64,
    manual: u64,
    unknown: u64,
    pre_tokens_median: Option<u64>,
    post_tokens_median: Option<u64>,
}

#[derive(Serialize)]
struct Over {
    calls: u64,
    context_tokens: u64,
    estimated_composition: Vec<Part>,
}

#[derive(Serialize)]
struct Part {
    name: &'static str,
    tokens: u64,
    percent: f64,
}

#[derive(Serialize)]
struct Hypothetical {
    threshold: u64,
    compactions: u64,
    input_percent: f64,
    cost_percent: f64,
}

#[derive(Serialize)]
struct Rewrite {
    kind: &'static str,
    cause: &'static str,
    calls: u64,
    tokens: u64,
    cost_percent: f64,
}

fn shown(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |v| v.to_string())
}

pub fn render(out: &mut impl Write, t: &Tables) -> io::Result<()> {
    writeln!(
        out,
        "\nSessions by call count\n{:<10} {:<10} {:>8} {:>8} {:>14}",
        "Kind", "Calls", "Sessions", "Input %", "Over 100k, %"
    )?;
    for r in &t.sessions {
        writeln!(
            out,
            "{:<10} {:<10} {:>8} {:>7.1}% {:>13.1}%",
            r.kind, r.calls, r.sessions, r.input_percent, r.beyond_100k_percent
        )?;
    }
    let c = &t.long_context.compactions;
    writeln!(
        out,
        "\nCompactions: {} auto, {} manual, {} without a trigger; median tokens before {}, after {}",
        c.auto,
        c.manual,
        c.unknown,
        shown(c.pre_tokens_median),
        shown(c.post_tokens_median)
    )?;
    let o = &t.long_context.over_100k;
    writeln!(
        out,
        "\nContext of calls over 100k (estimated: tool results counted with o200k)\n{} calls, {} context tokens\n{:<32} {:>15} {:>10}",
        o.calls, o.context_tokens, "Part", "Tokens", "Context %"
    )?;
    for p in &o.estimated_composition {
        writeln!(out, "{:<32} {:>15} {:>9.1}%", p.name, p.tokens, p.percent)?;
    }
    writeln!(
        out,
        "\nEarlier compaction (estimated upper bound: size after compaction is the observed median {}, rereads after it are not counted)\n{:<12} {:>12} {:>14} {:>13}",
        shown(c.post_tokens_median),
        "Threshold",
        "Compactions",
        "Input saved %",
        "Cost saved %"
    )?;
    for h in &t.long_context.estimated_compaction_upper_bound {
        writeln!(
            out,
            "{:<12} {:>12} {:>13.1}% {:>12.1}%",
            h.threshold, h.compactions, h.input_percent, h.cost_percent
        )?;
    }
    writeln!(
        out,
        "\nCache rewrites (context 20k or more, writes at least half of it)\n{:<10} {:<28} {:>8} {:>15} {:>8}",
        "Kind", "Cause", "Calls", "Tokens", "Cost %"
    )?;
    for r in &t.cache_rewrites {
        writeln!(
            out,
            "{:<10} {:<28} {:>8} {:>15} {:>7.2}%",
            r.kind, r.cause, r.calls, r.tokens, r.cost_percent
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_compaction_saves_nothing_below_the_threshold() {
        let runs = [vec![100_000, 140_000, 150_000]];
        assert_eq!(hypothetical(&runs, 150_000, 30_000, 2.0), (0, 0, 0.0));
    }

    #[test]
    fn earlier_compaction_subtracts_the_compaction_call() {
        let runs = [vec![100_000, 160_000, 170_000]];
        let (compactions, saved, extra) = hypothetical(&runs, 150_000, 30_000, 2.0);
        assert_eq!((compactions, saved), (1, 260_000));
        let cost = 160_000.0 * 0.1 + 5_000.0 * 5.0 + 30_000.0 * 2.0;
        assert!((extra - cost).abs() < 1e-9);
    }

    #[test]
    fn earlier_compaction_repeats_when_the_threshold_is_crossed_again() {
        let runs = [vec![160_000, 290_000]];
        let (compactions, saved, _) = hypothetical(&runs, 150_000, 30_000, 1.0);
        assert_eq!((compactions, saved), (2, 130_000 + 260_000));
    }

    #[test]
    fn no_saving_when_the_observed_size_after_compaction_is_over_the_threshold() {
        let runs = [vec![300_000]];
        assert_eq!(hypothetical(&runs, 150_000, 160_000, 2.0), (0, 0, 0.0));
    }
}
