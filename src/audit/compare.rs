use super::{
    Reader, Tally, WEIGHTS, percent, seconds,
    transcript::{paths, rows},
};
use crate::installs::{self, Entry, Hook};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tessbit::Result;

const GOAL: f64 = -10.0;
const SMALL_SAMPLE: u64 = 10;
const MIX_DISTANCE: f64 = 0.25;
const RESAMPLES: usize = 1000;
const OPEN: Duration = Duration::from_secs(3600);
const TOP_TOOLS: usize = 15;
const UNITS: [&str; 5] = ["input", "cache_read", "cache_write", "output", "weighted"];

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    days: u64,
    basis: Basis,
    providers: Vec<Provider>,
}

#[derive(Serialize)]
struct Basis {
    arg: String,
    at: i64,
}

#[derive(Serialize)]
struct Provider {
    provider: &'static str,
    before: Side,
    after: Side,
    per_call: Vec<Change>,
    per_session: Vec<Change>,
    tool_results: Vec<ToolChange>,
    notes: Vec<&'static str>,
    goal: Goal,
}

#[derive(Serialize)]
struct Side {
    from: Option<i64>,
    to: Option<i64>,
    state: Option<Entry>,
    sessions: u64,
    open_sessions: u64,
    spanning_sessions: u64,
    calls: u64,
    tool_results: u64,
}

#[derive(Serialize)]
struct Change {
    kind: &'static str,
    before: f64,
    after: f64,
    change_percent: Option<f64>,
}

#[derive(Serialize)]
struct ToolChange {
    name: String,
    before_results: u64,
    after_results: u64,
    before_tokens: f64,
    after_tokens: f64,
    tokens_change_percent: Option<f64>,
    before_lifetime: f64,
    after_lifetime: f64,
    lifetime_change_percent: Option<f64>,
}

#[derive(Serialize)]
struct Goal {
    metric: &'static str,
    target_percent: f64,
    change_percent: Option<f64>,
    interval_percent: Option<[f64; 2]>,
    progress_percent: Option<f64>,
    verdict: Option<&'static str>,
}

#[derive(Default)]
struct Part {
    tally: Tally,
    open: u64,
    spanning: u64,
    sessions: Vec<(u64, f64)>,
}

fn basis(entries: &[Entry], arg: &str) -> Option<i64> {
    entries
        .iter()
        .find(|e| e.version == arg || (arg.len() >= 4 && e.commit.starts_with(arg)))
        .map(|e| e.at)
        .or_else(|| arg.parse().ok())
        .or_else(|| seconds(Some(arg)))
        .or_else(|| seconds(Some(&format!("{arg}T00:00:00Z"))))
}

fn change(before: f64, after: f64, counts: [u64; 2]) -> Option<f64> {
    (before > 0.0 && counts.iter().all(|&n| n > 0)).then(|| percent(after - before, before))
}

fn units(tally: &Tally) -> [f64; 5] {
    let [input, write_5m, write_1h, read, output] = tally.usage.map(|n| n as f64);
    let weighted = tally
        .usage
        .iter()
        .zip(WEIGHTS)
        .map(|(&n, w)| n as f64 * w)
        .sum();
    [input, read, write_5m + write_1h, output, weighted]
}

fn per(totals: [f64; 5], count: u64) -> [f64; 5] {
    totals.map(|n| if count > 0 { n / count as f64 } else { 0.0 })
}

fn changes(totals: [[f64; 5]; 2], counts: [u64; 2]) -> Vec<Change> {
    let [before, after] = [per(totals[0], counts[0]), per(totals[1], counts[1])];
    UNITS
        .iter()
        .zip(before.into_iter().zip(after))
        .map(|(&kind, (before, after))| Change {
            kind,
            before,
            after,
            change_percent: change(before, after, counts),
        })
        .collect()
}

fn tool_changes(before: &Tally, after: &Tally) -> Vec<ToolChange> {
    let mean = |row: Option<&[u64; 3]>, i: usize| match row {
        Some(row) if row[0] > 0 => row[i] as f64 / row[0] as f64,
        _ => 0.0,
    };
    let sum = |tally: &Tally| {
        tally.tools.values().fold([0; 3], |mut sum, row| {
            sum.iter_mut().zip(row).for_each(|(s, n)| *s += n);
            sum
        })
    };
    let all = [sum(before), sum(after)];
    let names: BTreeSet<&String> = before.tools.keys().chain(after.tools.keys()).collect();
    let mut rows: Vec<(String, [Option<&[u64; 3]>; 2])> = names
        .into_iter()
        .map(|name| {
            (
                name.clone(),
                [before.tools.get(name), after.tools.get(name)],
            )
        })
        .collect();
    rows.sort_by_key(|(_, [b, a])| {
        std::cmp::Reverse(b.map_or(0, |r| r[2]) + a.map_or(0, |r| r[2]))
    });
    rows.truncate(TOP_TOOLS);
    rows.insert(0, ("all".to_owned(), [Some(&all[0]), Some(&all[1])]));
    rows.into_iter()
        .map(|(name, [b, a])| {
            let counts = [b, a].map(|r| r.map_or(0, |r| r[0]));
            let (before_tokens, after_tokens) = (mean(b, 1), mean(a, 1));
            let (before_lifetime, after_lifetime) = (mean(b, 2), mean(a, 2));
            ToolChange {
                name,
                before_results: counts[0],
                after_results: counts[1],
                before_tokens,
                after_tokens,
                tokens_change_percent: change(before_tokens, after_tokens, counts),
                before_lifetime,
                after_lifetime,
                lifetime_change_percent: change(before_lifetime, after_lifetime, counts),
            }
        })
        .collect()
}

fn mix_distance(before: &Tally, after: &Tally) -> f64 {
    let total = |t: &Tally| t.tools.values().map(|r| r[0]).sum::<u64>().max(1) as f64;
    let (b, a) = (total(before), total(after));
    let names: BTreeSet<&String> = before.tools.keys().chain(after.tools.keys()).collect();
    names
        .into_iter()
        .map(|name| {
            let share = |t: &Tally, n: f64| t.tools.get(name).map_or(0, |r| r[0]) as f64 / n;
            (share(before, b) - share(after, a)).abs()
        })
        .sum::<f64>()
        / 2.0
}

fn side(part: &Part, from: i64, to: i64, state: Option<&Entry>) -> Side {
    Side {
        from: (from > i64::MIN).then_some(from),
        to: (to < i64::MAX).then_some(to),
        state: state.cloned(),
        sessions: part.tally.sessions,
        open_sessions: part.open,
        spanning_sessions: part.spanning,
        calls: part.tally.contexts.len() as u64,
        tool_results: part.tally.tools.values().map(|r| r[0]).sum(),
    }
}

fn lineage(path: &Path) -> (Option<i64>, PathBuf, Option<PathBuf>) {
    let mut start = None;
    let mut meta = None;
    for row in rows(path, &mut 0) {
        if row["type"] == "session_meta" {
            meta = Some(row["payload"].clone());
        }
        start = seconds(row["timestamp"].as_str());
        if start.is_some() {
            break;
        }
    }
    let (id, parent) = match &meta {
        Some(payload) => (
            payload["id"].as_str().map(PathBuf::from),
            payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"]
                .as_str()
                .map(PathBuf::from),
        ),
        None => (
            Some(path.with_extension("")),
            (path.parent().and_then(Path::file_name) == Some("subagents".as_ref()))
                .then(|| path.parent()?.parent().map(Path::to_path_buf))
                .flatten(),
        ),
    };
    (start, id.unwrap_or_else(|| path.to_owned()), parent)
}

fn split(paths: &BTreeSet<PathBuf>, read: Reader, bounds: [i64; 3]) -> [Part; 2] {
    let files: Vec<_> = paths.iter().map(|path| (path, lineage(path))).collect();
    let parents: HashMap<PathBuf, PathBuf> = files
        .iter()
        .filter_map(|(_, (_, id, parent))| Some((id.clone(), parent.clone()?)))
        .collect();
    let root = |id: &PathBuf| {
        let mut id = id.clone();
        for _ in 0..files.len() {
            match parents.get(&id) {
                Some(parent) => id = parent.clone(),
                None => break,
            }
        }
        id
    };
    let mut sessions: BTreeMap<PathBuf, (Option<i64>, Vec<&PathBuf>)> = BTreeMap::new();
    for (path, (start, id, parent)) in &files {
        let session = sessions.entry(root(id)).or_default();
        session.1.push(path);
        if parent.is_none() || session.0.is_none() {
            session.0 = start.or(session.0);
        }
    }
    let mut parts = [Part::default(), Part::default()];
    let mut unparsed = 0;
    let recent = SystemTime::now() - OPEN;
    for (start, members) in sessions.into_values() {
        let Some(start) = start.filter(|&s| bounds[0] <= s && s < bounds[2]) else {
            continue;
        };
        let side = usize::from(start >= bounds[1]);
        let part = &mut parts[side];
        let modified: Vec<_> = members
            .iter()
            .filter_map(|path| fs::metadata(path).and_then(|m| m.modified()).ok())
            .collect();
        if modified.iter().any(|&m| m > recent) {
            part.open += 1;
            continue;
        }
        let end = modified
            .iter()
            .filter_map(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .max();
        if end.is_some_and(|end| end >= bounds[side + 1]) {
            part.spanning += 1;
            continue;
        }
        let before = (part.tally.contexts.len(), units(&part.tally)[4]);
        for path in members {
            read(path, &mut part.tally, &mut unparsed);
        }
        part.sessions.push((
            (part.tally.contexts.len() - before.0) as u64,
            units(&part.tally)[4] - before.1,
        ));
    }
    parts
}

fn interval(sides: [&[(u64, f64)]; 2]) -> Option<[f64; 2]> {
    let mut seed = 0_u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    };
    let mut changes = Vec::with_capacity(RESAMPLES);
    for _ in 0..RESAMPLES {
        let [before, after] = sides.map(|sessions| {
            (0..sessions.len()).fold((0, 0.0), |(calls, weighted), _| {
                let (c, w) = sessions[next(sessions.len())];
                (calls + c, weighted + w)
            })
        });
        let per = |(calls, weighted): (u64, f64)| weighted / calls.max(1) as f64;
        changes.extend(change(per(before), per(after), [before.0, after.0]));
    }
    changes.sort_by(f64::total_cmp);
    let tail = changes.len() / 40;
    Some([*changes.get(tail)?, changes[changes.len() - 1 - tail]])
}

fn same_state(before: Option<&Entry>, after: Option<&Entry>) -> bool {
    let config = |e: Option<&Entry>| {
        e.map(|e| Entry {
            at: 0,
            event: String::new(),
            ..e.clone()
        })
    };
    config(before) == config(after)
}

fn provider(name: &'static str, parts: [Part; 2], sides: [Side; 2]) -> Provider {
    let [(before, b_sessions), (after, a_sessions)] = parts.map(|p| (p.tally, p.sessions));
    let [b, a] = [&before, &after].map(units);
    let per_session = changes([b, a], [before.sessions, after.sessions]);
    let mut notes = Vec::new();
    if before.sessions.min(after.sessions) < SMALL_SAMPLE {
        notes.push("small_sample");
    }
    if mix_distance(&before, &after) > MIX_DISTANCE {
        notes.push("work_mix_differs");
    }
    if same_state(sides[0].state.as_ref(), sides[1].state.as_ref()) {
        notes.push("same_state");
    }
    let per_call = changes(
        [b, a],
        [before.contexts.len() as u64, after.contexts.len() as u64],
    );
    let change_percent = per_call[4].change_percent;
    let interval_percent = change_percent.and(interval([&b_sessions, &a_sessions]));
    let verdict = change_percent.map(|_| {
        if !notes.is_empty() {
            "held"
        } else if interval_percent.is_some_and(|[_, high]| high <= GOAL) {
            "met"
        } else {
            "not_met"
        }
    });
    let [before_side, after_side] = sides;
    Provider {
        provider: name,
        per_call,
        tool_results: tool_changes(&before, &after),
        per_session,
        notes,
        goal: Goal {
            metric: "weighted_per_call",
            target_percent: GOAL,
            change_percent,
            interval_percent,
            progress_percent: change_percent.map(|c| 100.0 * c / GOAL),
            verdict,
        },
        before: before_side,
        after: after_side,
    }
}

pub(super) fn run(
    home: &Path,
    sources: &[(&'static str, Vec<PathBuf>, Reader)],
    since: SystemTime,
    arg: &str,
    days: u64,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let entries = installs::read(home);
    let at = basis(&entries, arg).ok_or_else(|| {
        format!("--compare {arg:?} is not a commit, version or time in the install history")
    })?;
    let from = entries
        .iter()
        .map(|e| e.at)
        .filter(|&t| t < at)
        .max()
        .unwrap_or(i64::MIN);
    let to = entries
        .iter()
        .map(|e| e.at)
        .filter(|&t| t > at)
        .min()
        .unwrap_or(i64::MAX);
    let state = |t: i64| entries.iter().rfind(|e| e.at <= t);
    let report = Report {
        schema_version: 1,
        days,
        basis: Basis {
            arg: arg.to_owned(),
            at,
        },
        providers: sources
            .iter()
            .map(|&(name, ref roots, read)| {
                let parts = split(&paths(roots, since), read, [from, at, to]);
                let sides = [
                    side(&parts[0], from, at, state(at.saturating_sub(1))),
                    side(&parts[1], at, to, state(at)),
                ];
                provider(name, parts, sides)
            })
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

fn utc(seconds: i64) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60
    )
}

fn state(entry: &Option<Entry>) -> String {
    let hook = |hook: Option<Hook>| match hook {
        None => "off",
        Some(Hook { store: true }) => "store",
        Some(Hook { store: false }) => "on",
    };
    match entry {
        None => "unknown".to_owned(),
        Some(e) => format!(
            "{} {} claude={} codex={}",
            e.version,
            e.commit,
            hook(e.claude),
            hook(e.codex)
        ),
    }
}

fn pct(change: Option<f64>) -> String {
    change.map_or_else(|| "-".to_owned(), |c| format!("{c:+.1}%"))
}

fn render(out: &mut impl Write, report: &Report) -> io::Result<()> {
    writeln!(
        out,
        "Compare at {} ({:?}), files modified in the last {} days",
        utc(report.basis.at),
        report.basis.arg,
        report.days
    )?;
    for p in &report.providers {
        writeln!(out, "\n{}", p.provider)?;
        for (label, s) in [("before", &p.before), ("after", &p.after)] {
            writeln!(
                out,
                "{label:<7} {} .. {}  {}  {} sessions, {} calls, {} tool results{}",
                s.from.map_or_else(|| "start".to_owned(), utc),
                s.to.map_or_else(|| "now".to_owned(), utc),
                state(&s.state),
                s.sessions,
                s.calls,
                s.tool_results,
                [(s.open_sessions, "open"), (s.spanning_sessions, "spanning")]
                    .iter()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, kind)| format!(", {n} {kind} sessions left out"))
                    .collect::<String>()
            )?;
        }
        for (title, rows) in [
            ("Per API call", &p.per_call),
            ("Per session", &p.per_session),
        ] {
            writeln!(
                out,
                "\n{title:<24} {:>12} {:>12} {:>8}",
                "Before", "After", "Change"
            )?;
            for c in rows {
                writeln!(
                    out,
                    "{:<24} {:>12.0} {:>12.0} {:>8}",
                    c.kind,
                    c.before,
                    c.after,
                    pct(c.change_percent)
                )?;
            }
        }
        writeln!(
            out,
            "\nPer tool result {:<13} {:>15} {:>15} {:>8} {:>17} {:>8}",
            "", "Results", "Tokens", "Change", "Lifetime", "Change"
        )?;
        for t in &p.tool_results {
            writeln!(
                out,
                "{:<29} {:>7}/{:<7} {:>7.0}/{:<7.0} {:>8} {:>8.0}/{:<8.0} {:>8}",
                t.name,
                t.before_results,
                t.after_results,
                t.before_tokens,
                t.after_tokens,
                pct(t.tokens_change_percent),
                t.before_lifetime,
                t.after_lifetime,
                pct(t.lifetime_change_percent)
            )?;
        }
        if !p.notes.is_empty() {
            writeln!(out, "Notes: {}", p.notes.join(", "))?;
        }
    }
    writeln!(out)?;
    for p in &report.providers {
        match (
            p.goal.change_percent,
            p.goal.interval_percent,
            p.goal.progress_percent,
            p.goal.verdict,
        ) {
            (Some(change), Some([low, high]), Some(progress), Some(verdict)) => writeln!(
                out,
                "Goal ({}): real use {:.0}%. Weighted tokens per API call {change:+.1}% (95% interval {low:+.1}% .. {high:+.1}%), {progress:.0}% of the goal, {}",
                p.provider,
                p.goal.target_percent,
                match verdict {
                    "held" => format!("held: {}", p.notes.join(", ")),
                    v => v.replace('_', " "),
                }
            )?,
            _ => writeln!(
                out,
                "Goal ({}): no sessions on one side of the basis, nothing to compare",
                p.provider
            )?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::{
        fs,
        path::Path,
        time::{Duration, SystemTime},
    };
    use tessbit::count_tokens;

    fn write(path: &Path, rows: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let end = rows
            .iter()
            .rev()
            .find_map(|r| super::super::seconds(r["timestamp"].as_str()))
            .map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s as u64 + 60));
        touch(
            path,
            end.unwrap_or_else(|| SystemTime::now() - Duration::from_secs(86_400)),
        );
    }

    fn touch(path: &Path, at: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn calls(path: &Path, day: u32, calls: u32, read: u64, growth: u64) {
        let id = path.file_stem().unwrap().to_str().unwrap();
        let rows: Vec<Value> = (0..calls)
            .map(|i| {
                json!({"type": "assistant",
                    "timestamp": format!("2026-12-{day:02}T{:02}:{:02}:00.000Z", i / 60, i % 60),
                    "message": {"id": format!("{id}-{i}"), "content": [],
                        "usage": {"input_tokens": 10, "cache_creation_input_tokens": 100,
                            "cache_read_input_tokens": read + growth * u64::from(i),
                            "output_tokens": 20}}})
            })
            .collect();
        write(path, &rows);
    }

    fn session(path: &Path, day: u32, output: &str, read: u64) {
        let at = |minute: u32| format!("2026-12-{day:02}T00:{minute:02}:00.000Z");
        let id = path.file_stem().unwrap().to_str().unwrap();
        let usage = |input: u64, write: u64, read: u64, output: u64| {
            json!({"input_tokens": input, "cache_creation_input_tokens": write,
                "cache_read_input_tokens": read, "output_tokens": output})
        };
        write(
            path,
            &[
                json!({"type": "assistant", "timestamp": at(0), "message": {"id": format!("{id}-1"),
                    "usage": usage(100, 1000, 0, 50),
                    "content": [{"type": "tool_use", "id": format!("{id}-t"), "name": "Bash",
                        "input": {"command": "cat src/main.rs"}}]}}),
                json!({"type": "user", "timestamp": at(1), "message": {"content": [
                    {"type": "tool_result", "tool_use_id": format!("{id}-t"), "content": output}]}}),
                json!({"type": "assistant", "timestamp": at(2), "message": {"id": format!("{id}-2"),
                    "usage": usage(10, 0, read, 20), "content": []}}),
            ],
        );
    }

    struct Home(std::path::PathBuf);

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(name: &str) -> Home {
        let home = Home(
            std::env::temp_dir().join(format!("tessbit-compare-{name}-{}", std::process::id())),
        );
        let _ = fs::remove_dir_all(&home.0);
        let projects = home.0.join(".claude/projects/p");
        session(
            &projects.join("b1.jsonl"),
            10,
            &"before line\n".repeat(40),
            1100,
        );
        session(
            &projects.join("b2.jsonl"),
            10,
            &"before line\n".repeat(40),
            1100,
        );
        session(&projects.join("a1.jsonl"), 12, "after line\n", 600);
        session(&projects.join("a2.jsonl"), 13, "after line\n", 600);
        session(&projects.join("later.jsonl"), 15, "later\n", 0);
        let entry = |at: &str, commit: &str| {
            json!({"at": super::super::seconds(Some(at)).unwrap(), "event": "init claude",
                "version": "0.1.0", "commit": commit, "claude": {"store": true}, "codex": null})
        };
        write(
            &home.0.join(".tessbit/installs.jsonl"),
            &[
                entry("2026-12-11T00:00:00Z", "abc1234def"),
                entry("2026-12-14T00:00:00Z", "fff9999"),
            ],
        );
        home
    }

    fn compare(home: &Home, basis: &str) -> Value {
        let mut out = Vec::new();
        super::super::run(&home.0, None, 3650, Some(basis), true, &mut out).unwrap();
        serde_json::from_slice(&out).unwrap()
    }

    fn row<'a>(rows: &'a Value, kind: &str) -> &'a Value {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == kind || r["name"] == kind)
            .unwrap_or_else(|| panic!("{kind} missing in {rows}"))
    }

    #[test]
    fn sessions_split_at_the_install_point_and_units_are_compared() {
        let home = fixture("split");
        let report = compare(&home, "abc1234");
        assert_eq!(
            report["basis"]["at"],
            super::super::seconds(Some("2026-12-11T00:00:00Z")).unwrap()
        );
        let claude = &report["providers"][0];
        assert_eq!(claude["provider"], "claude");
        let (before, after) = (&claude["before"], &claude["after"]);
        assert_eq!(before["state"], Value::Null);
        assert_eq!(after["state"]["commit"], "abc1234def");
        assert_eq!(
            after["to"],
            super::super::seconds(Some("2026-12-14T00:00:00Z")).unwrap()
        );
        for side in [before, after] {
            assert_eq!(
                (&side["sessions"], &side["calls"], &side["tool_results"]),
                (&json!(2), &json!(4), &json!(2))
            );
        }

        let per_session = &claude["per_session"];
        assert_eq!(row(per_session, "input")["before"], 110.0);
        assert_eq!(row(per_session, "cache_write")["after"], 1000.0);
        assert_eq!(row(per_session, "output")["after"], 70.0);
        let read = row(per_session, "cache_read");
        assert_eq!(
            (&read["before"], &read["after"]),
            (&json!(1100.0), &json!(600.0))
        );
        let weighted = row(per_session, "weighted");
        assert_eq!(
            (&weighted["before"], &weighted["after"]),
            (&json!(1820.0), &json!(1770.0))
        );
        let change = -50.0 / 1820.0 * 100.0;
        assert!((weighted["change_percent"].as_f64().unwrap() - change).abs() < 1e-9);
        assert_eq!(row(&claude["per_call"], "cache_read")["after"], 300.0);

        let cat = row(&claude["tool_results"], "Bash cat");
        let tokens = |text: &str| count_tokens(text).unwrap() as f64;
        assert_eq!(cat["before_tokens"], tokens(&"before line\n".repeat(40)));
        assert_eq!(cat["after_tokens"], tokens("after line\n"));
        assert_eq!(cat["after_lifetime"], tokens("after line\n"));
        assert_eq!(
            (&cat["before_results"], &cat["after_results"]),
            (&json!(2), &json!(2))
        );
        let all = row(&claude["tool_results"], "all");
        assert_eq!(all["before_results"], 2);

        let goal = &claude["goal"];
        assert_eq!(goal["target_percent"], -10.0);
        assert!((goal["progress_percent"].as_f64().unwrap() - change * -10.0).abs() < 1e-9);
        assert!(
            claude["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n == "small_sample")
        );
        assert_eq!(
            report["providers"][1]["goal"]["progress_percent"],
            Value::Null
        );
    }

    #[test]
    fn the_basis_is_a_commit_version_date_or_unix_time() {
        let home = fixture("basis");
        let at = |basis| compare(&home, basis)["basis"]["at"].clone();
        let install = json!(super::super::seconds(Some("2026-12-11T00:00:00Z")).unwrap());
        for basis in [
            "abc1234",
            "0.1.0",
            "2026-12-11",
            "2026-12-11T09:00:00+09:00",
        ] {
            assert_eq!(at(basis), install, "{basis}");
        }
        assert_eq!(at("1797000000"), json!(1_797_000_000));
        let report = compare(&home, "2026-12-12T12:00:00Z");
        let claude = &report["providers"][0];
        assert_eq!(claude["before"]["state"]["commit"], "abc1234def");
        assert!(
            claude["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n == "same_state")
        );
        assert_eq!(
            (&claude["before"]["sessions"], &claude["after"]["sessions"]),
            (&json!(1), &json!(1))
        );
        let mut out = Vec::new();
        assert!(super::super::run(&home.0, None, 3650, Some("nope"), true, &mut out).is_err());
    }

    #[test]
    fn an_empty_side_gives_no_change_and_no_verdict() {
        let home = fixture("empty");
        let report = compare(&home, "2026-12-20");
        let claude = &report["providers"][0];
        assert_eq!(
            (&claude["before"]["sessions"], &claude["after"]["sessions"]),
            (&json!(1), &json!(0))
        );
        assert_eq!(
            row(&claude["per_session"], "weighted")["change_percent"],
            Value::Null
        );
        assert_eq!(
            row(&claude["per_call"], "input")["change_percent"],
            Value::Null
        );
        assert_eq!(
            row(&claude["tool_results"], "Bash cat")["tokens_change_percent"],
            Value::Null
        );
        assert_eq!(claude["goal"]["progress_percent"], Value::Null);
    }

    #[test]
    fn the_text_report_ends_with_the_goal_line() {
        let home = fixture("text");
        let mut out = Vec::new();
        super::super::run(&home.0, None, 3650, Some("abc1234"), false, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Bash cat"), "{text}");
        assert!(text.contains("unknown"), "{text}");
        let last = text
            .lines()
            .find(|l| l.starts_with("Goal (claude)"))
            .unwrap();
        assert!(last.contains("-2.7%") && last.contains("27%"), "{text}");
    }

    #[derive(Default)]
    struct Case {
        before: Vec<u32>,
        after: Vec<u32>,
        after_cost: u64,
        spanning: Vec<u32>,
        open: bool,
    }

    fn verdict(name: &str, case: Case) -> (Value, String) {
        let home = Home(std::env::temp_dir().join(format!(
            "tessbit-compare-verdict-{name}-{}",
            std::process::id()
        )));
        let _ = fs::remove_dir_all(&home.0);
        let projects = home.0.join(".claude/projects/p");
        for (i, &n) in case.before.iter().enumerate() {
            calls(&projects.join(format!("b{i}.jsonl")), 5, n, 5000, 100);
        }
        for (i, &n) in case.after.iter().enumerate() {
            let cost = case.after_cost;
            calls(
                &projects.join(format!("a{i}.jsonl")),
                12,
                n,
                cost * 50,
                cost,
            );
        }
        for (i, &n) in case.spanning.iter().enumerate() {
            let path = projects.join(format!("s{i}.jsonl"));
            calls(&path, 9, n, 5000, 2000);
            touch(
                &path,
                SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_120_000),
            );
        }
        if case.open {
            let path = projects.join("open.jsonl");
            calls(&path, 19, 3, 0, 0);
            touch(&path, SystemTime::now());
        }
        let entry = |day: u32, commit: &str| {
            json!({"at": super::super::seconds(Some(&format!("2026-12-{day:02}T00:00:00Z"))).unwrap(),
                "event": "hook claude", "version": "0.1.0", "commit": commit,
                "claude": {"store": false}, "codex": null})
        };
        write(
            &home.0.join(".tessbit/installs.jsonl"),
            &[entry(10, "aaaa1111"), entry(20, "bbbb2222")],
        );
        let report = compare(&home, "aaaa1111");
        let mut out = Vec::new();
        super::super::run(&home.0, None, 3650, Some("aaaa1111"), false, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        (report["providers"][0].clone(), text)
    }

    fn goal(text: &str) -> &str {
        text.lines()
            .find(|l| l.starts_with("Goal (claude)"))
            .unwrap()
    }

    const SPREAD: [u32; 15] = [1, 2, 3, 4, 6, 8, 11, 15, 20, 27, 36, 48, 64, 85, 110];

    #[test]
    fn the_goal_is_met_only_when_the_sides_are_comparable() {
        let (cheaper, text) = verdict(
            "cheaper",
            Case {
                before: vec![20; 10],
                after: vec![20; 10],
                after_cost: 70,
                open: true,
                ..Case::default()
            },
        );
        assert_eq!(cheaper["after"]["sessions"], 10);
        assert_eq!(cheaper["after"]["open_sessions"], 1);
        assert_eq!(cheaper["notes"], json!([]));
        assert_eq!(cheaper["goal"]["metric"], "weighted_per_call");
        assert_eq!(cheaper["goal"]["verdict"], "met");
        let line = goal(&text);
        assert!(
            line.contains("95% interval") && line.ends_with(", met"),
            "{line}"
        );

        let (few, text) = verdict(
            "few",
            Case {
                before: vec![20; 10],
                after: vec![20; 3],
                after_cost: 70,
                ..Case::default()
            },
        );
        assert_eq!(few["goal"]["verdict"], "held");
        assert!(goal(&text).ends_with(", held: small_sample"), "{text}");
    }

    #[test]
    fn scattered_session_lengths_decide_the_goal_by_effect() {
        let before = SPREAD.repeat(2);
        let after = [&SPREAD[..13], &SPREAD[..13], &SPREAD[..4]].concat();
        let mean = |l: &[u32]| f64::from(l.iter().sum::<u32>()) / l.len() as f64;
        assert!((mean(&after) / mean(&before) - 1.0).abs() > 0.05);
        let decide = |name: &str, after_cost: u64| {
            let (claude, text) = verdict(
                name,
                Case {
                    before: before.clone(),
                    after: after.clone(),
                    after_cost,
                    ..Case::default()
                },
            );
            assert_eq!(claude["notes"], json!([]), "{text}");
            claude["goal"]["verdict"].clone()
        };
        assert_eq!(decide("same", 100), "not_met");
        assert_eq!(decide("lower", 70), "met");
    }

    #[test]
    fn sessions_running_past_the_basis_are_left_out() {
        let (claude, text) = verdict(
            "spanning",
            Case {
                before: vec![20; 30],
                after: vec![20; 30],
                after_cost: 100,
                spanning: vec![400; 5],
                ..Case::default()
            },
        );
        assert_eq!(claude["goal"]["verdict"], "not_met", "{text}");
        assert_eq!(claude["before"]["spanning_sessions"], 5);
        assert_eq!(claude["before"]["sessions"], 30);
        assert_eq!(row(&claude["per_call"], "weighted")["change_percent"], 0.0);
        assert!(text.contains(", 5 spanning sessions left out"), "{text}");
        assert!(goal(&text).ends_with(", not met"), "{text}");
    }

    const T: i64 = 1_797_000_000;

    fn timed(path: &Path, rows: &[Value], end: i64) {
        write(path, rows);
        touch(
            path,
            SystemTime::UNIX_EPOCH + Duration::from_secs(end as u64),
        );
    }

    fn leaked(name: &str, subagents: usize) -> Value {
        let home = Home(std::env::temp_dir().join(format!(
            "tessbit-compare-leak-{name}-{}",
            std::process::id()
        )));
        let _ = fs::remove_dir_all(&home.0);
        let at = |t: i64| super::utc(t).replace('Z', ":00Z");
        let claude = home.0.join(".claude/projects/p");
        let codex = home.0.join(".codex/sessions/2026/12");
        let session = |id: &str,
                       parent: Option<&str>,
                       start: i64,
                       calls: i64,
                       tokens: u64,
                       end: i64| {
            let ids = |n: i64| format!("{id}-{n}");
            let claude_rows: Vec<Value> = (0..calls)
                .map(|i| {
                    json!({"type": "assistant", "timestamp": at(start + 60 * i),
                    "message": {"id": ids(i), "content": [], "usage": {"input_tokens": tokens}}})
                })
                .collect();
            let source = match parent {
                Some(parent) => {
                    json!({"subagent": {"thread_spawn": {"parent_thread_id": parent, "depth": 1}}})
                }
                None => json!("cli"),
            };
            let codex_rows: Vec<Value> = std::iter::once(json!({"type": "session_meta",
                    "timestamp": at(start), "payload": {"id": id, "source": source}}))
            .chain((0..calls).map(|i| {
                json!({"type": "token_usage_record",
                    "timestamp": at(start + 60 * i),
                    "payload": {"response_id": ids(i), "usage": {"input_tokens": tokens}}})
            }))
            .collect();
            let claude_path = match parent {
                Some(parent) => claude.join(format!("{parent}/subagents/{id}.jsonl")),
                None => claude.join(format!("{id}.jsonl")),
            };
            timed(&claude_path, &claude_rows, end);
            timed(&codex.join(format!("rollout-{id}.jsonl")), &codex_rows, end);
        };
        for i in 0..10 {
            session(&format!("b{i}"), None, T - 86_400, 5, 1000, T - 86_000);
            session(&format!("a{i}"), None, T + 3600, 5, 1000, T + 4000);
        }
        session("long", None, T - 3600, 50, 1000, T + 7200);
        for i in 0..subagents {
            session(&format!("x{i}"), Some("long"), T + 3600, 5, 300, T + 4000);
        }
        let entry = |at: i64, commit: &str| {
            json!({"at": at, "event": "hook claude", "version": "0.1.0", "commit": commit,
                "claude": {"store": true}, "codex": {"store": true}})
        };
        write(
            &home.0.join(".tessbit/installs.jsonl"),
            &[entry(T - 9 * 86_400, "aaaa1111"), entry(T, "bbbb2222")],
        );
        compare(&home, "bbbb2222")
    }

    #[test]
    fn subagents_of_a_spanning_session_are_left_out_with_it() {
        let report = leaked("subagents", 10);
        for provider in report["providers"].as_array().unwrap() {
            let name = &provider["provider"];
            assert_eq!(provider["notes"], json!([]), "{name}");
            assert_eq!(
                (
                    &provider["before"]["sessions"],
                    &provider["after"]["sessions"]
                ),
                (&json!(10), &json!(10)),
                "{name}"
            );
            assert_eq!(provider["before"]["spanning_sessions"], 1, "{name}");
            assert_eq!(
                provider["after"]["calls"], 50,
                "{name}: {}",
                provider["goal"]
            );
            assert_eq!(provider["goal"]["change_percent"], 0.0, "{name}");
            assert_eq!(provider["goal"]["verdict"], "not_met", "{name}");
        }
    }

    #[test]
    fn the_goal_is_the_per_call_change_with_a_95_percent_interval() {
        let (claude, text) = verdict(
            "interval",
            Case {
                before: SPREAD.repeat(2),
                after: [&SPREAD[..13], &SPREAD[..13], &SPREAD[..4]].concat(),
                after_cost: 90,
                ..Case::default()
            },
        );
        let goal = &claude["goal"];
        let per_call = row(&claude["per_call"], "weighted")["change_percent"].clone();
        let per_session = row(&claude["per_session"], "weighted")["change_percent"].clone();
        assert_eq!(goal["change_percent"], per_call, "{text}");
        let change = per_call.as_f64().unwrap();
        assert!((-20.0..-19.0).contains(&change), "{text}");
        assert!(per_session.as_f64().unwrap() < -50.0, "{text}");
        let [low, high] = [0, 1].map(|i| goal["interval_percent"][i].as_f64().unwrap());
        assert!(
            low < -25.0 && low < change && change < high && high > -10.0,
            "{text}"
        );
        assert_eq!(goal["verdict"], "not_met", "{text}");
    }
}
