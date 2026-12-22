use super::{Tally, WEIGHTS, command::classify, longctx, prefix};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tessbit::{check_token_spans, count_tokens};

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

pub(super) fn rows<'a>(path: &Path, unparsed: &'a mut u64) -> impl Iterator<Item = Value> + 'a {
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

pub(super) fn blocks(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => blocks(value)
            .iter()
            .filter_map(|item| item["text"].as_str())
            .collect(),
    }
}

pub(super) fn seconds(timestamp: Option<&str>) -> Option<i64> {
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

pub(super) fn claude(path: &Path, tally: &mut Tally, unparsed: &mut u64) {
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

pub(super) fn codex(path: &Path, tally: &mut Tally, unparsed: &mut u64) {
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

pub(super) fn paths(roots: &[PathBuf], since: SystemTime) -> BTreeSet<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
