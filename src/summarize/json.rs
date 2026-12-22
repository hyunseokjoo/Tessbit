use std::collections::{HashMap, HashSet};
use tessbit::Bit;

const STATUS: [&str; 8] = [
    "\"status\"",
    "\"state\"",
    "\"error\"",
    "\"errors\"",
    "\"code\"",
    "\"level\"",
    "\"ok\"",
    "\"success\"",
];
const KEPT_URLS: [&str; 4] = ["\"url\"", "\"html_url\"", "\"href\"", "\"link\""];
const URL_COUNT: &str = "\"…urls\"";
const MIN_URLS: usize = 3;
const MIN_SHARED_BYTES: usize = 60;
const MIN_ROW_BYTES: usize = 200;
const MAX_STRING_CHARS: usize = 200;
const KEPT_STRING_CHARS: usize = 120;
const MIN_TABLE_ROWS: usize = 4;
const MIN_WIDE_ARRAY: usize = 8;
const KEPT_ARRAY_HEAD: usize = 3;
const MAX_DEPTH: usize = 128;

fn string_end(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while b[i] != b'"' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

fn value_end(b: &[u8], i: usize) -> usize {
    match b[i] {
        b'"' => string_end(b, i),
        b'{' | b'[' => {
            let (mut depth, mut j) = (0, i);
            loop {
                match b[j] {
                    b'"' => {
                        j = string_end(b, j);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return j + 1;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']') {
                j += 1;
            }
            j
        }
    }
}

fn members(text: &str) -> Vec<(&str, &str)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    while b[i] != b'}' {
        let key_end = string_end(b, i);
        let value = key_end + 1;
        let end = value_end(b, value);
        out.push((&text[i..key_end], &text[value..end]));
        i = if b[end] == b',' { end + 1 } else { end };
    }
    out
}

fn elements(text: &str) -> Vec<&str> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    while b[i] != b']' {
        let end = value_end(b, i);
        out.push(&text[i..end]);
        i = if b[end] == b',' { end + 1 } else { end };
    }
    out
}

fn shape(item: &str) -> Option<Vec<(&str, &str)>> {
    item.starts_with('{').then(|| members(item))
}

type Members<'a> = [(&'a str, &'a str)];

fn keys<'a>(s: &Members<'a>) -> Vec<&'a str> {
    s.iter().map(|(k, _)| *k).collect()
}

fn outliers(rows: &[Vec<(&str, &str)>]) -> Vec<bool> {
    let mut out = vec![false; rows.len()];
    for (p, (key, _)) in rows[0].iter().enumerate() {
        let column: Vec<_> = rows.iter().map(|row| row[p].1).collect();
        let numbers: Option<Vec<f64>> = column.iter().map(|v| v.parse().ok()).collect();
        if !STATUS.contains(key) && numbers.as_ref().is_some_and(|v| v.is_sorted()) {
            continue;
        }
        if let Some(values) = numbers {
            let mut sorted = values.clone();
            sorted.sort_by(f64::total_cmp);
            let median = sorted[sorted.len() / 2];
            for (flag, value) in out.iter_mut().zip(values) {
                *flag |= median > 0.0 && value > median * 10.0;
            }
        }
        let mut counts = HashMap::new();
        for value in &column {
            *counts.entry(*value).or_insert(0usize) += 1;
        }
        let (mode, most) = counts
            .iter()
            .max_by_key(|(value, count)| (**count, std::cmp::Reverse(**value)))
            .map(|(value, count)| (*value, *count))
            .unwrap_or_default();
        if STATUS.contains(key) || most * 2 > rows.len() || counts.len() <= 3 {
            for (flag, value) in out.iter_mut().zip(&column) {
                *flag |= *value != mode;
            }
        }
    }
    out
}

fn signals<'a>(items: &[&'a str]) -> Vec<Vec<(&'a str, &'a str)>> {
    if !items.iter().any(|item| item.starts_with('{')) {
        return items.iter().map(|item| vec![("", *item)]).collect();
    }
    items
        .iter()
        .map(|item| {
            let members = shape(item).unwrap_or_default();
            let value = |key| members.iter().find(|(k, _)| *k == key).map_or("", |m| m.1);
            STATUS.map(|key| (key, value(key))).to_vec()
        })
        .collect()
}

fn decode(text: &str) -> Option<String> {
    serde_json::from_str(text).ok()
}

fn is_url(value: &str) -> bool {
    (value.starts_with("\"https://") || value.starts_with("\"http://")) && !value.contains(' ')
}

fn depth(text: &str) -> usize {
    let b = text.as_bytes();
    let (mut i, mut open, mut deepest) = (0, 0usize, 0);
    while i < b.len() {
        match b[i] {
            b'"' => {
                i = string_end(b, i);
                continue;
            }
            b'{' | b'[' => {
                open += 1;
                deepest = deepest.max(open);
            }
            b'}' | b']' => open -= 1,
            _ => {}
        }
        i += 1;
    }
    deepest
}

fn has_unique_paths(value: &str) -> bool {
    match value.as_bytes()[0] {
        b'{' => {
            let mut names = HashSet::new();
            members(value).into_iter().all(|(key, member)| {
                decode(key).is_some_and(|name| name != "$same" && names.insert(name))
                    && has_unique_paths(member)
            })
        }
        b'[' => elements(value).into_iter().all(has_unique_paths),
        _ => true,
    }
}

struct Fold<'a> {
    seen: Option<HashMap<&'a str, String>>,
    path: String,
    lossy: bool,
    document_bytes: usize,
    out: String,
    omitted: usize,
    shared: usize,
}

impl<'a> Fold<'a> {
    fn write(&mut self, value: &'a str, protected: bool) {
        if value.starts_with('"') {
            return self.string(value, protected);
        }
        if !value.starts_with(['{', '[']) {
            return self.out.push_str(value);
        }
        if value.len() >= MIN_SHARED_BYTES
            && let Some(seen) = &mut self.seen
        {
            if let Some(path) = seen.get(value) {
                let reference = serde_json::json!({ "$same": path }).to_string();
                if reference.len() < value.len() {
                    self.shared += 1;
                    return self.out.push_str(&reference);
                }
            } else if self.path.len() < value.len() {
                seen.insert(value, self.path.clone());
            }
        }
        if value.starts_with('{') {
            self.object(value, protected);
        } else {
            self.array(value, protected);
        }
    }

    fn string(&mut self, value: &str, protected: bool) {
        if self.lossy
            && !protected
            && value.len() > MAX_STRING_CHARS
            && value.len() * 2 <= self.document_bytes
            && let Some(text) = decode(value)
            && let Some(rest) = text.chars().count().checked_sub(KEPT_STRING_CHARS)
            && rest > MAX_STRING_CHARS - KEPT_STRING_CHARS
        {
            let head: String = text.chars().take(KEPT_STRING_CHARS).collect();
            let short = serde_json::Value::from(format!("{head}…{rest} more chars"));
            self.out.push_str(&short.to_string());
            self.omitted += 1;
        } else {
            self.out.push_str(value);
        }
    }

    fn child(&mut self, name: &str, value: &'a str, protected: bool) {
        let parent = self.path.len();
        self.path.push('/');
        self.path
            .push_str(&name.replace('~', "~0").replace('/', "~1"));
        self.write(value, protected);
        self.path.truncate(parent);
    }

    fn member(&mut self, key: &str, value: &'a str, has_status: bool, protected: bool) {
        let protected = protected || STATUS.contains(&key) || (has_status && key == "\"message\"");
        self.child(&decode(key).unwrap_or_default(), value, protected);
    }

    fn object(&mut self, value: &'a str, protected: bool) {
        let members = members(value);
        let has_status = members.iter().any(|(key, _)| STATUS.contains(key));
        let fold_urls = self.lossy
            && members.iter().filter(|(_, value)| is_url(value)).count() >= MIN_URLS
            && members.iter().all(|(key, _)| *key != URL_COUNT);
        let mut urls = 0;
        let mut separator = "";
        self.out.push('{');
        for (key, member) in members {
            if fold_urls && is_url(member) && !KEPT_URLS.contains(&key) {
                urls += 1;
                continue;
            }
            self.out.push_str(separator);
            self.out.push_str(key);
            self.out.push(':');
            self.member(key, member, has_status, protected);
            separator = ",";
        }
        if urls > 0 {
            self.out.push_str(&format!("{separator}{URL_COUNT}:{urls}"));
            self.omitted += urls;
        }
        self.out.push('}');
    }

    fn array(&mut self, value: &'a str, protected: bool) {
        let items = elements(value);
        let table = self.lossy.then(|| table(&items)).flatten();
        let (head, outliers) = match &table {
            Some(rows) => (1, outliers(rows)),
            None if self.lossy && !protected && items.len() >= MIN_WIDE_ARRAY => {
                (KEPT_ARRAY_HEAD, outliers(&signals(&items)))
            }
            None => (items.len(), Vec::new()),
        };
        let foldable = |n: usize| n >= head && n + 1 < items.len() && !outliers[n];
        self.out.push('[');
        if let Some(rows) = &table {
            self.out
                .push_str(&format!("[{}]", keys(&rows[0]).join(",")));
        }
        let mut n = 0;
        while n < items.len() {
            if n > 0 || table.is_some() {
                self.out.push(',');
            }
            let run = (n..items.len()).take_while(|&m| foldable(m)).count();
            if run >= 2 {
                self.out.push_str(&format!("\"…{run} more\""));
                self.omitted += run;
                n += run;
                continue;
            }
            match &table {
                Some(rows) => self.row(n, &rows[n], protected),
                None => self.child(&n.to_string(), items[n], protected),
            }
            n += 1;
        }
        self.out.push(']');
    }

    fn row(&mut self, n: usize, row: &Members<'a>, protected: bool) {
        let has_status = row.iter().any(|(key, _)| STATUS.contains(key));
        let parent = self.path.len();
        self.path.push_str(&format!("/{n}"));
        self.out.push('[');
        for (m, (key, member)) in row.iter().enumerate() {
            if m > 0 {
                self.out.push(',');
            }
            self.member(key, member, has_status, protected);
        }
        self.out.push(']');
        self.path.truncate(parent);
    }
}

fn table<'a>(items: &[&'a str]) -> Option<Vec<Vec<(&'a str, &'a str)>>> {
    let rows: Vec<_> = items
        .iter()
        .map(|item| shape(item))
        .collect::<Option<_>>()?;
    let header = keys(rows.first()?);
    (rows.len() >= MIN_TABLE_ROWS && rows.iter().all(|row| keys(row) == header)).then_some(rows)
}

struct Folded {
    text: String,
    omitted: usize,
    shared: usize,
}

fn document(text: &str, lossy: bool) -> Option<Folded> {
    let body = text.trim_matches([' ', '\t', '\r', '\n']);
    if !body.starts_with(['{', '[']) {
        return None;
    }
    let mut compact = Vec::new();
    tessbit::JsonBit
        .filter(body.as_bytes(), &mut compact)
        .ok()?;
    let compact = String::from_utf8(compact).ok()?;
    serde_json::from_str::<&serde_json::value::RawValue>(&compact).ok()?;
    if depth(&compact) > MAX_DEPTH {
        return None;
    }
    let mut fold = Fold {
        seen: has_unique_paths(&compact).then(HashMap::new),
        path: String::new(),
        lossy,
        document_bytes: compact.len(),
        out: String::new(),
        omitted: 0,
        shared: 0,
    };
    fold.write(&compact, false);
    let (before, after) = text.split_once(body)?;
    Some(Folded {
        text: format!("{before}{}{after}", fold.out),
        omitted: fold.omitted,
        shared: fold.shared,
    })
}

fn fold(text: &str, lossy: bool) -> Option<Folded> {
    if let Some(whole) = document(text, lossy) {
        return Some(whole);
    }
    let mut all = Folded {
        text: String::new(),
        omitted: 0,
        shared: 0,
    };
    for line in text.split_inclusive('\n') {
        let folded = (line.trim().len() >= MIN_ROW_BYTES)
            .then(|| document(line, lossy))
            .flatten()
            .filter(|row| row.omitted + row.shared > 0);
        match folded {
            Some(row) => {
                all.text.push_str(&row.text);
                all.omitted += row.omitted;
                all.shared += row.shared;
            }
            None => all.text.push_str(line),
        }
    }
    (all.omitted + all.shared > 0).then_some(all)
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    fold(text, true).map(|folded| (folded.text, folded.omitted))
}

pub(super) fn lossless(text: &str) -> Option<String> {
    fold(text, false)
        .filter(|folded| folded.shared > 0)
        .map(|folded| folded.text)
}

#[cfg(test)]
mod tests {
    use super::summarize;

    fn items(n: usize, status: impl Fn(usize) -> &'static str) -> String {
        (0..n)
            .map(|i| {
                format!(
                    "{{\"key\":\"K{i:02}\",\"status\":\"{}\",\"ttl\":{i}}}",
                    status(i)
                )
            })
            .collect::<Vec<_>>()
            .join(",\n  ")
    }

    #[test]
    fn folds_the_middle_of_uniform_object_arrays() {
        let input = format!(
            "{{\"results\": [\n  {}\n], \"error\": {{\"code\": \"E_AUTH_401\", \"detail\": \"keep  spaces\", \"n\": 1.50e3}}}}\n",
            items(24, |_| "ready")
        );
        let (out, omitted) = summarize(&input).unwrap();
        assert_eq!(omitted, 22);
        assert_eq!(
            out,
            "{\"results\":[[\"key\",\"status\",\"ttl\"],[\"K00\",\"ready\",0],\
             \"…22 more\",[\"K23\",\"ready\",23]],\
             \"error\":{\"code\":\"E_AUTH_401\",\"detail\":\"keep  spaces\",\"n\":1.50e3}}\n"
        );
    }

    #[test]
    fn different_status_items_and_short_or_mixed_arrays_stay() {
        let input = format!("[{}]", items(8, |i| if i == 4 { "failed" } else { "ok" }));
        let (out, omitted) = summarize(&input).unwrap();
        assert_eq!(omitted, 5);
        assert!(out.contains("\"…3 more\",[\"K04\",\"failed\",4],\"…2 more\",[\"K07\""));
        let mergeable: String = (0..10)
            .map(|i| {
                format!(
                    "{{\"n\":{i},\"mergeable\":\"{}\"}}",
                    if i == 6 { "CONFLICTING" } else { "MERGEABLE" }
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let (out, _) = summarize(&format!("[{mergeable}]")).unwrap();
        assert!(out.contains("[6,\"CONFLICTING\"]"), "{out}");
        let durations: String = (0..10)
            .map(|i| {
                format!(
                    "{{\"id\":\"r{i}\",\"ms\":{}}}",
                    if i == 5 { 9000 } else { 20 + i % 3 }
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let (out, _) = summarize(&format!("[{durations}]")).unwrap();
        assert!(out.contains("[\"r5\",9000]"), "{out}");
        for input in [
            format!("[{}]", items(3, |_| "ok")),
            format!("[{},{{\"other\":1}}]", items(6, |_| "ok")),
            "[1,2,3,4,5,6]".to_owned(),
        ] {
            assert_eq!(summarize(&input).unwrap().1, 0, "{input}");
        }
        assert!(summarize("{\"a\":").is_none());
    }

    #[test]
    fn wide_arrays_keep_the_ends_and_different_status_items() {
        let list = |items: Vec<String>| format!("[{}]", items.join(","));
        let numbers = list((1..=20).map(|n| n.to_string()).collect());
        assert_eq!(
            summarize(&numbers).unwrap(),
            ("[1,2,3,\"…16 more\",20]".to_owned(), 16)
        );
        let jobs = list(
            (0..12)
                .map(|n| match n {
                    6 => "{\"id\":6,\"status\":\"failed\"}".to_owned(),
                    8 => "{\"id\":8,\"error\":\"E_IO\",\"status\":\"ok\"}".to_owned(),
                    _ => format!("{{\"id\":{n},\"status\":\"ok\",\"k{}\":1}}", n % 2),
                })
                .collect(),
        );
        let (out, omitted) = summarize(&jobs).unwrap();
        assert_eq!(omitted, 5);
        assert!(
            out.contains(
                "\"…3 more\",{\"id\":6,\"status\":\"failed\"},\
                 {\"id\":7,\"status\":\"ok\",\"k1\":1},\
                 {\"id\":8,\"error\":\"E_IO\",\"status\":\"ok\"},\"…2 more\",{\"id\":11"
            ),
            "{out}"
        );
        let errors = format!("{{\"errors\":{numbers}}}");
        assert_eq!(summarize(&errors).unwrap(), (errors.clone(), 0));
    }
}
