//! JSON summary: whitespace-free JSON. An array of 4+ objects with the same
//! keys becomes a table, `[[keys],[values],"…N more",[values]]`. The first and
//! last rows stay, and so does any row with an outlier in a categorical or
//! status-like column. Scalars, strings and key order are copied verbatim.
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

fn string_end(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while b[i] != b'"' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

/// End of the value starting at `i`. The text is validated, whitespace-free JSON.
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

/// `(key, value)` source slices of an object's members.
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

/// Rows holding an outlier in a categorical column, such as one "failed"
/// among "ready". A column varies freely only if it is not status-like and
/// its values never decrease (counters) or take many values (IDs, names).
fn outliers(rows: &[Vec<(&str, &str)>]) -> Vec<bool> {
    let mut out = vec![false; rows.len()];
    for (p, (key, _)) in rows[0].iter().enumerate() {
        let column: Vec<_> = rows.iter().map(|row| row[p].1).collect();
        let numbers: Option<Vec<f64>> = column.iter().map(|v| v.parse().ok()).collect();
        if !STATUS.contains(key) && numbers.as_ref().is_some_and(|v| v.is_sorted()) {
            continue;
        }
        // A spike over 10x the median (a 9000 ms duration among 20s) stays.
        if let Some(values) = numbers {
            let mut sorted = values.clone();
            sorted.sort_by(f64::total_cmp);
            let median = sorted[sorted.len() / 2];
            for (flag, value) in out.iter_mut().zip(values) {
                *flag |= median > 0.0 && value > median * 10.0;
            }
        }
        let mut counts = std::collections::HashMap::new();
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

fn write(value: &str, out: &mut String, omitted: &mut usize) {
    if value.starts_with('{') {
        out.push('{');
        for (n, (key, member)) in members(value).into_iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            out.push_str(key);
            out.push(':');
            write(member, out, omitted);
        }
        out.push('}');
        return;
    }
    if !value.starts_with('[') {
        out.push_str(value);
        return;
    }
    let items = elements(value);
    let rows: Option<Vec<_>> = items.iter().map(|item| shape(item)).collect();
    let header = rows.as_ref().and_then(|rows| rows.first()).map(|f| keys(f));
    let Some((rows, header)) = rows
        .zip(header)
        .filter(|(rows, header)| rows.len() >= 4 && rows.iter().all(|r| keys(r) == *header))
    else {
        out.push('[');
        for (n, item) in items.iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            write(item, out, omitted);
        }
        out.push(']');
        return;
    };
    // Uniform objects become a key row and value rows. Middle rows whose
    // status-like values match the first row fold into one `"…N more"`.
    out.push('[');
    out.push('[');
    out.push_str(&header.join(","));
    out.push(']');
    let outliers = outliers(&rows);
    let foldable = |n: usize| n > 0 && n + 1 < rows.len() && !outliers[n];
    let mut n = 0;
    while n < rows.len() {
        out.push(',');
        let run = (n..rows.len()).take_while(|&m| foldable(m)).count();
        if run >= 2 {
            out.push_str(&format!("\"…{run} more\""));
            *omitted += run;
            n += run;
            continue;
        }
        out.push('[');
        for (m, (_, member)) in rows[n].iter().enumerate() {
            if m > 0 {
                out.push(',');
            }
            write(member, out, omitted);
        }
        out.push(']');
        n += 1;
    }
    out.push(']');
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let mut compact = Vec::new();
    tessbit::JsonBit
        .filter(text.as_bytes(), &mut compact)
        .ok()?;
    let compact = String::from_utf8(compact).ok()?;
    serde_json::from_str::<&serde_json::value::RawValue>(&compact).ok()?;
    let (mut out, mut omitted) = (String::new(), 0);
    write(&compact, &mut out, &mut omitted);
    out.push('\n');
    Some((out, omitted))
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
}
