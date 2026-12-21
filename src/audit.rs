mod compare;
mod longctx;
mod prefix;

use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tessbit::{Result, check_token_spans, count_tokens};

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

const PROGRAMS: &str = "cat sed head tail awk cut wc nl sort uniq tr jq rg grep ag fd ls find tree du
    stat cargo rustc npm npx pnpm yarn bun node jest vitest tsc eslint pytest make go gradle git gh docker
    kubectl curl wget python ruby bash sh zsh echo printf env cd pwd xargs pip uv brew orca codex claude
    tessbit rtk swift xcodebuild git-lfs ps lsof kill sleep rm cp mv mkdir chmod touch open defaults osascript ffmpeg";

fn subcommands(program: &str) -> &'static [&'static str] {
    match program {
        "git" => &[
            "diff", "status", "log", "show", "grep", "branch", "add", "commit", "push", "checkout",
            "fetch", "worktree",
        ],
        "cargo" => &["test", "build", "clippy", "check", "run", "fmt"],
        "gh" => &["api", "issue", "pr", "run"],
        "npm" => &["test", "run", "install"],
        _ => &[],
    }
}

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

struct Session<'a> {
    tally: &'a mut Tally,
    subagent: bool,
    segment: u32,
    calls: Vec<u32>,
    first: Option<u64>,
    last_at: Option<i64>,
    labels: HashMap<String, String>,
    seen_results: HashSet<String>,
    results: Vec<(usize, u32, String, u64)>,
    head: prefix::Head,
    track: longctx::Track,
    prefix: u64,
    prefix_cost: f64,
}

impl<'a> Session<'a> {
    fn new(tally: &'a mut Tally, subagent: bool) -> Self {
        Self {
            tally,
            subagent,
            segment: 0,
            calls: Vec::new(),
            first: None,
            last_at: None,
            labels: HashMap::new(),
            seen_results: HashSet::new(),
            results: Vec::new(),
            head: prefix::Head::default(),
            track: longctx::Track::default(),
            prefix: 0,
            prefix_cost: 0.0,
        }
    }

    fn recent(&self, at: Option<i64>) -> bool {
        at.is_some_and(|at| at >= self.tally.since)
    }

    fn call(&mut self, id: &str, usage: [u64; 5], at: Option<i64>, model: Option<&str>) {
        if usage == [0; 5] || !self.tally.seen.insert(id.to_owned()) {
            return;
        }
        let Some(at) = at else {
            self.tally.skipped.undated_calls += 1;
            return;
        };
        let context = usage[..4].iter().sum::<u64>();
        let first = *self.first.get_or_insert(context);
        let gap = self.last_at.replace(at).map(|then| at - then);
        let prefix = first.min(context);
        let call = longctx::Call {
            context,
            prefix,
            usage,
            gap,
            model,
            segment: self.segment,
            recent: at >= self.tally.since,
        };
        self.track.call(&mut self.tally.long, call, self.subagent);
        if at < self.tally.since {
            return;
        }
        let reason = match gap {
            None => usize::from(self.subagent),
            Some(gap) if gap > 3600 => 3,
            Some(gap) if gap > 300 => 2,
            _ => 4,
        };
        let tally = &mut *self.tally;
        tally.usage.iter_mut().zip(usage).for_each(|(t, n)| *t += n);
        tally.prefix += prefix;
        self.prefix += prefix;
        let mut left = prefix;
        for kind in [3, 2, 1, 0] {
            let filled = left.min(usage[kind]);
            self.prefix_cost += filled as f64 * WEIGHTS[kind];
            left -= filled;
        }
        tally.contexts.push(context);
        tally.writes[reason] += usage[1] + usage[2];
        self.calls.push(self.segment);
    }

    fn label(&mut self, id: Option<&str>, label: String) {
        if let Some(id) = id {
            self.labels.insert(id.to_owned(), label);
        }
    }

    fn result(&mut self, id: Option<&str>, text: &str) {
        if id.is_some_and(|id| !self.seen_results.insert(id.to_owned())) {
            return;
        }
        let Ok(tokens) = check_token_spans(text, "").and_then(|()| count_tokens(text)) else {
            self.tally.skipped.uncounted_results += 1;
            return;
        };
        let label = id
            .and_then(|id| self.labels.get(id))
            .cloned()
            .unwrap_or_else(|| "unknown".to_owned());
        self.results
            .push((self.calls.len(), self.segment, label, tokens));
    }

    fn compact(
        &mut self,
        at: Option<i64>,
        trigger: Option<&str>,
        pre: Option<u64>,
        post: Option<u64>,
    ) {
        self.segment += 1;
        let recent = self.recent(at);
        self.track
            .compact(&mut self.tally.long, recent, trigger, pre, post);
    }

    fn finish(self) {
        if !self.subagent && !self.calls.is_empty() {
            self.tally.sessions += 1;
        }
        self.track
            .finish(&mut self.tally.long, &self.results, self.subagent);
        if let Some(first) = self.first
            && !self.calls.is_empty()
        {
            self.tally
                .composition
                .add(self.head, first, self.prefix, self.prefix_cost);
        }
        for (at, segment, label, tokens) in self.results {
            let later = self.calls[at..]
                .iter()
                .take_while(|&&s| s == segment)
                .count() as u64;
            let row = self.tally.tools.entry(label).or_default();
            row[0] += 1;
            row[1] += tokens;
            row[2] += tokens * later;
        }
    }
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

fn rows<'a>(path: &Path, unparsed: &'a mut u64) -> impl Iterator<Item = Value> + 'a {
    fs::File::open(path)
        .ok()
        .map(io::BufReader::new)
        .into_iter()
        .flat_map(|reader| reader.split(b'\n'))
        .map_while(io::Result::ok)
        .filter(|line| !line.trim_ascii().is_empty())
        .filter_map(|line| {
            serde_json::from_slice(&line)
                .inspect_err(|_| *unparsed += 1)
                .ok()
        })
}

fn blocks(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => blocks(value)
            .iter()
            .filter_map(|item| item["text"].as_str())
            .collect(),
    }
}

fn seconds(timestamp: Option<&str>) -> Option<i64> {
    let ts = timestamp?;
    let field = |range: std::ops::Range<usize>| ts.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (hour, minute, second) = (field(11..13)?, field(14..16)?, field(17..19)?);
    let zone = &ts[19..];
    let zone = zone.strip_prefix('.').map_or(zone, |fraction| {
        fraction.trim_start_matches(|c: char| c.is_ascii_digit())
    });
    let offset = match *zone.as_bytes() {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2]
            if [h1, h2, m1, m2].iter().all(u8::is_ascii_digit) =>
        {
            let digit = |b: u8| i64::from(b - b'0');
            let minutes = (digit(h1) * 10 + digit(h2)) * 60 + digit(m1) * 10 + digit(m2);
            if sign == b'-' { -minutes } else { minutes }
        }
        _ => return None,
    };
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(
        (era * 146_097 + doe - 719_468) * 86_400 + hour * 3600 + minute * 60 + second - offset * 60,
    )
}

fn words(command: &str) -> Option<Vec<Option<String>>> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut separated = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if "|;&\n".contains(c) {
            out.extend(word.take().map(Some));
            separated = true;
            continue;
        }
        if std::mem::take(&mut separated) {
            out.push(None);
        }
        match c {
            ' ' | '\t' | '\r' => out.extend(word.take().map(Some)),
            '#' => {
                out.extend(word.take().map(Some));
                chars.by_ref().find(|&c| c == '\n');
            }
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.push(word);
    Some(out)
}

fn classify(command: &str) -> String {
    let Some(tokens) = words(command) else {
        return "other".to_owned();
    };
    let mut chunks = Vec::new();
    let mut args = Vec::new();
    for token in tokens.into_iter().chain([None]) {
        match token {
            Some(token) => args.push(token),
            None if !args.is_empty() => chunks.push(std::mem::take(&mut args)),
            None => {}
        }
    }
    let assignment = |word: &str| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
    };
    for args in &chunks {
        let mut args = args.as_slice();
        while let Some((first, rest)) = args.split_first()
            && (assignment(first) || first == "env" || first == "command")
        {
            args = rest;
        }
        let Some(first) = args.first() else {
            continue;
        };
        let mut program = first.rsplit('/').next().unwrap_or(first).to_owned();
        if chunks.len() > 1 && matches!(program.as_str(), "cd" | "export" | "set") {
            continue;
        }
        if matches!(program.as_str(), "python3" | "python3.12") {
            program = "python".to_owned();
        }
        if matches!(program.as_str(), "npx" | "pnpm" | "yarn" | "bun" | "uv")
            && let Some(tool) = args.get(1)
            && matches!(
                tool.as_str(),
                "tsc" | "eslint" | "vitest" | "jest" | "pytest"
            )
        {
            program = tool.clone();
        }
        if !PROGRAMS.split_whitespace().any(|p| p == program) {
            return "other".to_owned();
        }
        if program == "rg" && args.iter().any(|a| a == "--files") {
            return "rg --files".to_owned();
        }
        if let Some(sub) = args[1..]
            .iter()
            .find(|a| subcommands(&program).contains(&a.as_str()))
        {
            program = format!("{program} {sub}");
        }
        return program;
    }
    "other".to_owned()
}

fn claude(path: &Path, tally: &mut Tally, unparsed: &mut u64) {
    let subagent = path.parent().and_then(Path::file_name) == Some("subagents".as_ref());
    let mut session = Session::new(tally, subagent);
    for row in rows(path, unparsed) {
        session.head.claude(&row);
        let at = seconds(row["timestamp"].as_str());
        let message = &row["message"];
        match row["type"].as_str() {
            Some("system") if row["subtype"] == "compact_boundary" => {
                let meta = &row["compactMetadata"];
                session.compact(
                    at,
                    meta["trigger"].as_str(),
                    meta["preTokens"].as_u64(),
                    meta["postTokens"].as_u64(),
                );
            }
            Some("api-request") => {
                session.track.shape = row["shapeHash"].as_str().map(str::to_owned)
            }
            Some("assistant") => {
                for block in blocks(&message["content"]) {
                    if block["type"] == "tool_use" {
                        let name = block["name"].as_str().unwrap_or("unknown");
                        let label = match block["input"]["command"].as_str() {
                            Some(command) if name == "Bash" => {
                                format!("Bash {}", classify(command))
                            }
                            _ => name.to_owned(),
                        };
                        session.label(block["id"].as_str(), label);
                        if session.recent(at) {
                            session.tally.composition.claude_call(block);
                        }
                    }
                }
                let usage = &message["usage"];
                if let Some(id) = message["id"].as_str()
                    && usage.is_object()
                {
                    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
                    let write = n("cache_creation_input_tokens");
                    let hour = usage["cache_creation"]["ephemeral_1h_input_tokens"]
                        .as_u64()
                        .unwrap_or(0)
                        .min(write);
                    let usage = [
                        n("input_tokens"),
                        write - hour,
                        hour,
                        n("cache_read_input_tokens"),
                        n("output_tokens"),
                    ];
                    session.call(id, usage, at, message["model"].as_str());
                }
            }
            Some("user") => {
                if session.recent(at)
                    && let Some(text) = message["content"].as_str()
                {
                    session.tally.composition.claude_command(
                        &mut session.head,
                        row["uuid"].as_str(),
                        text,
                    );
                }
                for block in blocks(&message["content"]) {
                    if block["type"] == "tool_result" {
                        session.result(block["tool_use_id"].as_str(), &text(&block["content"]));
                    }
                }
            }
            _ => {}
        }
    }
    session.finish();
}

fn codex(path: &Path, tally: &mut Tally, unparsed: &mut u64) {
    let mut session = Session::new(tally, false);
    for row in rows(path, unparsed) {
        session.head.codex(&row);
        let at = seconds(row["timestamp"].as_str());
        let payload = &row["payload"];
        match row["type"].as_str() {
            Some("session_meta") => session.subagent = payload["source"].get("subagent").is_some(),
            Some("compacted") => session.compact(
                at,
                None,
                payload["latest_token_usage_record"]["usage"]["input_tokens"].as_u64(),
                None,
            ),
            Some("token_usage_record") => {
                if let Some(id) = payload["response_id"].as_str() {
                    let n = |key: &str| payload["usage"][key].as_u64().unwrap_or(0);
                    let (read, write) = (n("cached_input_tokens"), n("cache_write_input_tokens"));
                    let usage = [
                        n("input_tokens").saturating_sub(read + write),
                        write,
                        0,
                        read,
                        n("output_tokens"),
                    ];
                    session.call(id, usage, at, payload["model"].as_str());
                }
            }
            Some("response_item") => match payload["type"].as_str() {
                Some("function_call" | "custom_tool_call") => {
                    let name = payload["name"].as_str().unwrap_or("unknown");
                    let id = payload["call_id"].as_str();
                    session.label(id, name.to_owned());
                    if session.recent(at) {
                        let group = payload["namespace"]
                            .as_str()
                            .unwrap_or_else(|| session.head.group(name));
                        let input = payload["input"]
                            .as_str()
                            .or(payload["arguments"].as_str())
                            .unwrap_or("");
                        session
                            .tally
                            .composition
                            .codex_call(&session.head, id, group, input);
                    }
                }
                Some("message") if payload["role"] == "user" && session.recent(at) => {
                    for block in blocks(&payload["content"]) {
                        session
                            .tally
                            .composition
                            .codex_skill(block["text"].as_str().unwrap_or(""));
                    }
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    session.result(payload["call_id"].as_str(), &text(&payload["output"]))
                }
                _ => {}
            },
            _ => {}
        }
    }
    session.finish();
}

fn collect(dir: &Path, since: SystemTime, out: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => collect(&path, since, out),
            Ok(kind)
                if kind.is_file()
                    && path.extension() == Some("jsonl".as_ref())
                    && entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .is_ok_and(|m| m >= since) =>
            {
                out.insert(path);
            }
            _ => {}
        }
    }
}

type Reader = fn(&Path, &mut Tally, &mut u64);

fn paths(roots: &[PathBuf], since: SystemTime) -> BTreeSet<PathBuf> {
    let roots = roots
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<BTreeSet<_>>();
    let mut paths = BTreeSet::new();
    for root in &roots {
        collect(root, since, &mut paths);
    }
    paths
}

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
        render(out, &report)?;
    }
    Ok(())
}

fn render(out: &mut impl Write, report: &Report) -> io::Result<()> {
    for p in &report.providers {
        writeln!(
            out,
            "{}: {} files, {} API calls, {} input tokens, last {} days",
            p.provider, p.files, p.calls, p.input_tokens, report.days
        )?;
        writeln!(
            out,
            "Skipped: {} unparsed lines, {} tool results the tokenizer could not count, {} calls without a timestamp",
            p.skipped.unparsed_lines, p.skipped.uncounted_results, p.skipped.undated_calls
        )?;
        writeln!(
            out,
            "\nCost share\n{:<24} {:>15} {:>7} {:>8}",
            "Kind", "Tokens", "Weight", "Cost %"
        )?;
        for c in &p.cost {
            writeln!(
                out,
                "{:<24} {:>15} {:>7} {:>7.1}%",
                c.kind, c.tokens, c.weight, c.percent
            )?;
        }
        writeln!(
            out,
            "\nInput composition\n{:<24} {:>15} {:>8}",
            "Part", "Tokens", "Input %"
        )?;
        for s in &p.input_composition {
            writeln!(out, "{:<24} {:>15} {:>7.1}%", s.name, s.tokens, s.percent)?;
        }
        writeln!(
            out,
            "\nTool result lifetime (top {TOP_TOOLS})\n{:<24} {:>8} {:>12} {:>15} {:>8}",
            "Tool", "Results", "Tokens", "Lifetime", "Input %"
        )?;
        for t in &p.tool_results {
            writeln!(
                out,
                "{:<24} {:>8} {:>12} {:>15} {:>7.1}%",
                t.name, t.results, t.tokens, t.lifetime_tokens, t.percent
            )?;
        }
        writeln!(
            out,
            "\nContext per call\nmedian {}  p90 {}\n{:<24} {:>8} {:>15}",
            p.context.median, p.context.p90, "Over", "Calls %", "Beyond, input %"
        )?;
        for o in &p.context.over {
            writeln!(
                out,
                "{:<24} {:>7.1}% {:>14.1}%",
                o.threshold, o.calls_percent, o.tokens_beyond_percent
            )?;
        }
        writeln!(
            out,
            "\nCache writes\n{:<24} {:>15} {:>8}",
            "Reason", "Tokens", "Writes %"
        )?;
        for s in &p.cache_writes {
            writeln!(out, "{:<24} {:>15} {:>7.1}%", s.name, s.tokens, s.percent)?;
        }
        prefix::render(out, &p.prefix_composition)?;
        longctx::render(out, &p.long_context)?;
        writeln!(out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_matches_usage_py() {
        for (command, label) in [
            ("# note\ngit status", "git status"),
            ("echo a#b; ls", "echo"),
            ("cd x && git diff --stat", "git diff"),
            ("FOO=1 env cargo test -q", "cargo test"),
            ("npx tsc -p .", "tsc"),
            ("python3 x.py", "python"),
            ("rg --files src", "rg --files"),
            ("\"unterminated", "other"),
            ("git -C /p log", "git log"),
            ("a | b", "other"),
            ("orca orchestration check", "orca"),
            ("ls \"a|b\"", "ls"),
            ("cd x && export Y=1 && gh pr view 3", "gh pr"),
            ("/usr/bin/git push", "git push"),
            ("echo \"a\\\"b\" && ls", "echo"),
            ("time cargo build", "other"),
            ("", "other"),
        ] {
            assert_eq!(classify(command), label, "{command:?}");
        }
    }

    #[test]
    fn seconds_counts_across_month_and_year() {
        let at = |ts| seconds(Some(ts)).unwrap();
        assert_eq!(at("1970-01-01T00:00:00Z"), 0);
        assert_eq!(
            at("2026-03-01T00:00:00.5Z") - at("2026-02-28T23:59:00Z"),
            60
        );
        assert_eq!(
            at("2027-01-01T00:00:00Z") - at("2026-12-31T23:00:00Z"),
            3600
        );
        assert_eq!(
            at("2026-12-05T21:08:42+09:00"),
            at("2026-12-05T12:08:42.000Z")
        );
        assert_eq!(at("2026-12-05T13:08:42-05:00"), at("2026-12-05T18:08:42Z"));
        assert_eq!(at("2026-12-05T18:08:42+05:30"), at("2026-12-05T12:38:42Z"));
        assert_eq!(seconds(Some("2026-12-19 10:00:00")), None);
        assert_eq!(seconds(Some("2026-12-19T10:00:00+0900")), None);
    }

    #[test]
    fn window_starts_at_since_and_earlier_calls_still_set_gap_and_prefix() {
        let mut tally = Tally {
            since: 1000,
            ..Tally::default()
        };
        let mut session = Session::new(&mut tally, false);
        session.call("a", [0, 50, 0, 0, 1], Some(999), None);
        session.call("b", [0, 10, 0, 90, 1], Some(1000), None);
        session.call("c", [0, 20, 0, 100, 1], Some(1400), None);
        session.finish();
        assert_eq!(tally.contexts, [100, 120]);
        assert_eq!(tally.prefix, 100);
        assert_eq!(tally.writes, [0, 0, 20, 0, 10]);
    }
}
