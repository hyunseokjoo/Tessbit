use super::{Workspace, original::REFERENCE_PLACEHOLDER};
use crate::Result;
use sha2::{Digest, Sha256};
use sqlx_core::{
    connection::Connection, query::query, query_as::query_as, query_scalar::query_scalar,
};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

pub const REPEAT_MARKER: &str = "[= ";
const WINDOW: usize = 6;
const MIN_LINES: usize = 12;
const RECENT: i64 = 20;
const KEEP_OUTPUTS: i64 = 1024;
const MAX_SHOWN: usize = 30_000;
const SEEDS: usize = 8;
pub const MAX_LABEL: usize = 120;

type Earlier = (Option<String>, Vec<u8>, Vec<u64>);

struct Span {
    start: usize,
    end: usize,
    earlier: usize,
    from: usize,
}

impl Workspace {
    pub async fn repeat(
        &self,
        agent: &str,
        external_id: &str,
        label: Option<&str>,
        output: &[u8],
        visible: impl FnOnce() -> Vec<String>,
        shorter: impl Fn(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>> {
        if agent.trim().is_empty() || external_id.trim().is_empty() || output.len() > MAX_SHOWN {
            return Ok(None);
        }
        let Some(mut conn) = self.existing().await? else {
            return Ok(None);
        };
        let lines: Vec<&[u8]> = output.split_inclusive(|&b| b == b'\n').collect();
        let label = label.and_then(clean);
        let windows = windows(&lines);
        let sha256 = Sha256::digest(output).to_vec();
        let earlier: Vec<Earlier> = query_as::<_, (Option<String>, Vec<u8>, Vec<u8>)>(
            "SELECT command, sha256, windows FROM session_output
             WHERE session_id = (SELECT id FROM local_session
                 WHERE scope_id = ? AND agent = ? AND external_id = ?)
             ORDER BY id DESC LIMIT ?",
        )
        .bind(self.scope_id())
        .bind(agent)
        .bind(external_id)
        .bind(RECENT)
        .fetch_all(&mut conn)
        .await?
        .into_iter()
        .map(|(label, sha256, windows)| {
            let windows = windows
                .as_chunks::<8>()
                .0
                .iter()
                .map(|w| u64::from_le_bytes(*w))
                .collect();
            (label, sha256, windows)
        })
        .collect();
        let current: HashSet<u64> = windows.iter().copied().collect();
        let results = match earlier
            .iter()
            .any(|e| e.2.iter().any(|w| current.contains(w)))
        {
            true => Visible::new(visible()),
            false => Visible::default(),
        };
        let shown = |text: &[u8]| {
            results.holds(text) || shorter(text).is_some_and(|text| results.holds(&text))
        };
        let spans = spans(&lines, &windows, &sha256, &earlier, &results.windows, shown);
        let replaced = !spans.is_empty()
            && !lines
                .iter()
                .any(|l| l.starts_with(REPEAT_MARKER.as_bytes()))
            && {
                let candidate = render(&lines, &spans, &earlier, REFERENCE_PLACEHOLDER);
                candidate.len() < output.len()
                    && shorter(&candidate)
                        .zip(shorter(output))
                        .is_some_and(|(candidate, plain)| candidate.len() < plain.len())
            };
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let session = self.session_id(&mut tx, agent, external_id).await?;
        let replaced = match replaced {
            true => {
                let reference = self.insert_original(&mut tx, output).await?;
                Some(render(&lines, &spans, &earlier, &reference))
            }
            false => None,
        };
        let indexed = match replaced {
            Some(_) => Vec::new(),
            None => windows.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let id: i64 = query_scalar(
            "INSERT INTO session_output(session_id, command, sha256, windows)
             VALUES (?, ?, ?, ?) RETURNING id",
        )
        .bind(session)
        .bind(label.as_deref())
        .bind(&sha256)
        .bind(indexed)
        .fetch_one(&mut *tx)
        .await?;
        query(
            "DELETE FROM session_output WHERE id <= ?1 - ?3 OR id IN (
                 SELECT id FROM session_output WHERE session_id = ?2
                 ORDER BY id DESC LIMIT -1 OFFSET ?4)",
        )
        .bind(id)
        .bind(session)
        .bind(KEEP_OUTPUTS)
        .bind(RECENT)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(replaced)
    }
}

fn clean(label: &str) -> Option<String> {
    let label = label.trim().lines().next()?.trim();
    if label.is_empty() || label.contains(char::is_control) {
        return None;
    }
    let mut end = label.len().min(MAX_LABEL);
    while !label.is_char_boundary(end) {
        end -= 1;
    }
    Some(match end < label.len() {
        true => format!("{}…", &label[..end]),
        false => label.to_owned(),
    })
}

fn digest(bytes: &[u8]) -> [u8; 8] {
    Sha256::digest(bytes)[..8].try_into().unwrap()
}

fn windows(lines: &[&[u8]]) -> Vec<u64> {
    let digests: Vec<[u8; 8]> = lines.iter().map(|line| digest(line)).collect();
    digests
        .windows(WINDOW)
        .map(|window| u64::from_le_bytes(digest(window.as_flattened())))
        .collect()
}

fn spans(
    lines: &[&[u8]],
    windows: &[u64],
    sha256: &[u8],
    earlier: &[Earlier],
    seen: &HashSet<u64>,
    shown: impl Fn(&[u8]) -> bool,
) -> Vec<Span> {
    if lines.len() >= MIN_LINES
        && lines.iter().any(|l| !l.trim_ascii().is_empty())
        && let Some(index) = earlier
            .iter()
            .position(|e| e.1 == sha256 && !e.2.is_empty())
        && shown(&lines.concat())
    {
        return vec![Span {
            start: 0,
            end: lines.len(),
            earlier: index,
            from: 0,
        }];
    }
    let mut seeds: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    for (index, (_, _, old)) in earlier.iter().enumerate() {
        for (at, &window) in old.iter().enumerate() {
            seeds.entry(window).or_default().push((index, at));
        }
    }
    let blank = |at: usize| {
        lines[at..at + WINDOW]
            .iter()
            .all(|l| l.trim_ascii().is_empty())
    };
    let longest = |at: usize, usable: &dyn Fn(&u64) -> bool| {
        let (run, index, from) = seeds
            .get(&windows[at])
            .filter(|_| !blank(at))
            .into_iter()
            .flatten()
            .take(SEEDS)
            .map(|&(index, from)| {
                let old = &earlier[index].2;
                let run = windows[at..]
                    .iter()
                    .zip(&old[from..])
                    .take_while(|(new, old)| new == old && usable(new))
                    .count();
                (run, index, from)
            })
            .max_by_key(|&(run, index, _)| (run, Reverse(index)))?;
        (run + WINDOW > MIN_LINES).then_some(Span {
            start: at,
            end: at + run + WINDOW - 1,
            earlier: index,
            from,
        })
    };
    let mut spans = Vec::new();
    let mut at = 0;
    let mut unseen = 0;
    while at < windows.len() {
        let mut best = longest(at, &|_| at >= unseen);
        if let Some(span) = &best
            && !shown(&lines[span.start..span.end].concat())
        {
            unseen = span.end;
            best = None;
        }
        match best.or_else(|| longest(at, &|window| seen.contains(window))) {
            Some(span) => {
                at = span.end;
                spans.push(span);
            }
            None => at += 1,
        }
    }
    spans
}

#[derive(Default)]
struct Visible {
    results: Vec<String>,
    windows: HashSet<u64>,
}

impl Visible {
    fn new(results: Vec<String>) -> Self {
        let results: Vec<String> = results
            .iter()
            .map(|result| format!("\n{}\n", result.trim_matches('\n')))
            .collect();
        let windows = results
            .iter()
            .flat_map(|result| {
                let lines: Vec<&[u8]> =
                    result.as_bytes().split_inclusive(|&b| b == b'\n').collect();
                windows(&lines)
            })
            .collect();
        Self { results, windows }
    }

    fn holds(&self, text: &[u8]) -> bool {
        std::str::from_utf8(text).is_ok_and(|text| {
            let text = format!("\n{}\n", text.trim_matches('\n'));
            let lines: Vec<&[u8]> = text.as_bytes()[1..]
                .split_inclusive(|&b| b == b'\n')
                .collect();
            windows(&lines).iter().all(|w| self.windows.contains(w))
                && self.results.iter().any(|result| result.contains(&text))
        })
    }
}

fn render(lines: &[&[u8]], spans: &[Span], earlier: &[Earlier], reference: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    for span in spans {
        out.extend(lines[at..span.start].concat());
        let count = span.end - span.start;
        let source = match &earlier[span.earlier].0 {
            Some(label) => format!(": {label}"),
            None => String::new(),
        };
        out.extend(
            format!(
                "{REPEAT_MARKER}{count} lines shown earlier{source}, lines {}-{} | tessbit recall {reference}]\n",
                span.from + 1,
                span.from + count
            )
            .into_bytes(),
        );
        at = span.end;
    }
    out.extend(lines[at..].concat());
    out
}
