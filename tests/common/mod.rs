//! Helpers shared by integration tests.

/// Independent decoder: expands every `… N lines: ` marker the way bash
/// expands `{a..b}` (zero-padded when an endpoint has a leading zero).
pub fn expand(output: &str) -> String {
    let mut restored = String::new();
    for line in output.split_inclusive('\n') {
        let Some(rest) = line.strip_prefix("… ") else {
            restored.push_str(line);
            continue;
        };
        let (count, template) = rest.split_once(" lines: ").unwrap();
        let count: usize = count.parse().unwrap();
        let mut pieces = vec![String::new()];
        let mut ranges = Vec::new();
        let mut text = template;
        while let Some(open) = text.find('{') {
            let body = &text[open + 1..];
            let range = body.find('}').and_then(|close| {
                let (a, b) = body[..close].split_once("..")?;
                let width = if [a, b].iter().any(|n| n.len() > 1 && n.starts_with('0')) {
                    a.len().max(b.len())
                } else {
                    0
                };
                Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?, width, close))
            });
            match range {
                Some((a, b, width, close)) => {
                    pieces.last_mut().unwrap().push_str(&text[..open]);
                    pieces.push(String::new());
                    ranges.push((a, b, width));
                    text = &body[close + 1..];
                }
                None => {
                    pieces.last_mut().unwrap().push_str(&text[..=open]);
                    text = body;
                }
            }
        }
        pieces.last_mut().unwrap().push_str(text);
        for k in 0..count as i64 {
            restored.push_str(&pieces[0]);
            for (p, &(a, b, width)) in ranges.iter().enumerate() {
                assert_eq!((b - a).abs() + 1, count as i64, "{line}");
                let v = if b >= a { a + k } else { a - k };
                restored.push_str(&format!("{v:0width$}"));
                restored.push_str(&pieces[p + 1]);
            }
        }
    }
    restored
}

/// Space-separated tokens; `"..."` holds a token with spaces.
#[allow(dead_code)]
pub fn tokens(mut line: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    while !line.is_empty() {
        let (token, rest) = match line.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').expect("unterminated quote"),
            None => line.split_once(' ').unwrap_or((line, "")),
        };
        tokens.push(token);
        line = rest.strip_prefix(' ').unwrap_or(rest);
    }
    tokens
}

/// A `{a..b}` token is a run of names, expanded like the read-blocks marker.
#[allow(dead_code)]
pub fn names(token: &str) -> Vec<String> {
    let Some((_, range)) = token.split_once('{') else {
        return vec![token.to_string()];
    };
    let (a, b) = range.split_once('}').unwrap().0.split_once("..").unwrap();
    let count = b.parse::<i64>().unwrap() - a.parse::<i64>().unwrap() + 1;
    expand(&format!("… {count} lines: {token}\n"))
        .lines()
        .map(String::from)
        .collect()
}
