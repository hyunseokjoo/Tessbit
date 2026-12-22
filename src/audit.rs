mod command;
mod compare;
mod longctx;
mod prefix;
mod render;
mod transcript;

use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tessbit::Result;
use transcript::{claude, codex, paths, seconds};

const KINDS: [&str; 5] = [
    "input",
    "cache_write_5m",
    "cache_write_1h",
    "cache_read",
    "output",
];
const WEIGHTS: [f64; 5] = [1.0, 1.25, 2.0, 0.1, 5.0];
const WRITES: [&str; 5] = [
    "session_start",
    "subagent_start",
    "idle_5m",
    "idle_1h",
    "other",
];
const THRESHOLDS: [u64; 3] = [100_000, 150_000, 200_000];
const TOP_TOOLS: usize = 15;

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    days: u64,
    providers: Vec<Provider>,
}

#[derive(Serialize)]
struct Provider {
    provider: &'static str,
    files: usize,
    calls: usize,
    input_tokens: u64,
    skipped: Skipped,
    cost: Vec<Cost>,
    input_composition: Vec<Share>,
    tool_results: Vec<Tool>,
    context: Context,
    cache_writes: Vec<Share>,
    prefix_composition: prefix::PrefixComposition,
    #[serde(flatten)]
    long_context: longctx::Tables,
}

#[derive(Clone, Copy, Default, Serialize)]
struct Skipped {
    unparsed_lines: u64,
    uncounted_results: u64,
    undated_calls: u64,
}

#[derive(Serialize)]
struct Cost {
    kind: &'static str,
    tokens: u64,
    weight: f64,
    percent: f64,
}

#[derive(Serialize)]
struct Share {
    name: &'static str,
    tokens: u64,
    percent: f64,
}

#[derive(Serialize)]
struct Tool {
    name: String,
    results: u64,
    tokens: u64,
    lifetime_tokens: u64,
    percent: f64,
}

#[derive(Serialize)]
struct Context {
    median: u64,
    p90: u64,
    over: Vec<Over>,
}

#[derive(Serialize)]
struct Over {
    threshold: u64,
    calls_percent: f64,
    tokens_beyond_percent: f64,
}

#[derive(Default)]
struct Tally {
    since: i64,
    sessions: u64,
    seen: HashSet<String>,
    skipped: Skipped,
    usage: [u64; 5],
    prefix: u64,
    contexts: Vec<u64>,
    writes: [u64; 5],
    tools: BTreeMap<String, [u64; 3]>,
    composition: prefix::Composition,
    long: longctx::LongContext,
}

fn percent(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        100.0 * part / whole
    } else {
        0.0
    }
}

impl Tally {
    fn report(mut self, provider: &'static str, files: usize) -> Provider {
        let input = self.usage[..4].iter().sum::<u64>();
        let cost_total = self
            .usage
            .iter()
            .zip(WEIGHTS)
            .map(|(&t, w)| t as f64 * w)
            .sum();
        let lifetime = self.tools.values().map(|r| r[2]).sum::<u64>();
        let share = |name, tokens: u64, whole: u64| Share {
            name,
            tokens,
            percent: percent(tokens as f64, whole as f64),
        };
        let mut tools = std::mem::take(&mut self.tools)
            .into_iter()
            .map(|(name, [results, tokens, lifetime_tokens])| Tool {
                name,
                results,
                tokens,
                lifetime_tokens,
                percent: percent(lifetime_tokens as f64, input as f64),
            })
            .collect::<Vec<_>>();
        tools.sort_by_key(|t| std::cmp::Reverse(t.lifetime_tokens));
        tools.truncate(TOP_TOOLS);
        let contexts = &mut self.contexts;
        contexts.sort_unstable();
        let n = contexts.len();
        let at = |i: usize| contexts.get(i).copied().unwrap_or(0);
        let writes = self.writes.iter().sum();
        let composition = std::mem::take(&mut self.composition);
        let long = std::mem::take(&mut self.long);
        Provider {
            provider,
            files,
            calls: n,
            input_tokens: input,
            skipped: self.skipped,
            cost: KINDS
                .iter()
                .zip(WEIGHTS)
                .zip(self.usage)
                .map(|((&kind, weight), tokens)| Cost {
                    kind,
                    tokens,
                    weight,
                    percent: percent(tokens as f64 * weight, cost_total),
                })
                .collect(),
            input_composition: vec![
                share("fixed_prefix", self.prefix, input),
                share("tool_results", lifetime, input),
                share("other", input.saturating_sub(self.prefix + lifetime), input),
            ],
            tool_results: tools,
            context: Context {
                median: at(n / 2),
                p90: at(n * 9 / 10),
                over: THRESHOLDS
                    .iter()
                    .map(|&threshold| Over {
                        threshold,
                        calls_percent: percent(
                            contexts.iter().filter(|&&c| c > threshold).count() as f64,
                            n as f64,
                        ),
                        tokens_beyond_percent: percent(
                            contexts
                                .iter()
                                .map(|&c| c.saturating_sub(threshold))
                                .sum::<u64>() as f64,
                            input as f64,
                        ),
                    })
                    .collect(),
            },
            cache_writes: WRITES
                .iter()
                .zip(self.writes)
                .map(|(&name, tokens)| share(name, tokens, writes))
                .collect(),
            prefix_composition: composition.report(input, self.prefix, cost_total),
            long_context: long.report(input, cost_total, self.usage),
        }
    }
}

type Reader = fn(&Path, &mut Tally, &mut u64);

fn scan(provider: &'static str, roots: &[PathBuf], since: SystemTime, read: Reader) -> Provider {
    let paths = paths(roots, since);
    let mut tally = Tally {
        since: since
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64),
        ..Tally::default()
    };
    let mut unparsed = 0;
    for path in &paths {
        read(path, &mut tally, &mut unparsed);
    }
    tally.skipped.unparsed_lines = unparsed;
    tally.report(provider, paths.len())
}

pub fn run(
    home: &Path,
    claude_config: Option<PathBuf>,
    days: u64,
    compare: Option<&str>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let since = SystemTime::now()
        .checked_sub(Duration::from_secs(days.saturating_mul(86_400)))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut claude_roots = vec![home.join(".claude/projects")];
    claude_roots.extend(claude_config.map(|dir| dir.join("projects")));
    let sources: [(&'static str, Vec<PathBuf>, Reader); 2] = [
        ("claude", claude_roots, claude),
        ("codex", vec![home.join(".codex/sessions")], codex),
    ];
    if let Some(basis) = compare {
        return compare::run(home, &sources, since, basis, days, json, out);
    }
    let report = Report {
        schema_version: 1,
        days,
        providers: sources
            .iter()
            .map(|(name, roots, read)| scan(name, roots, since, *read))
            .collect(),
    };
    if json {
        serde_json::to_writer(&mut *out, &report)?;
        writeln!(out)?;
    } else {
        render::render(out, &report)?;
    }
    Ok(())
}
