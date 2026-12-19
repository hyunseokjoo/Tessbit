use tessbit::Mode;

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::ReadBlocks, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// Independent decoder: expands every `… N lines: ` marker the way bash
/// expands `{a..b}` (zero-padded when an endpoint has a leading zero).
fn expand(output: &str) -> String {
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

#[test]
fn benchmark_cat_keeps_endpoints_literals_and_restores_exactly() {
    let mut source: String = (0..36)
        .map(|i| {
            format!("export const shortcut{i:02} = register(\"editor.shortcut.{i:02}\", {i});\n")
        })
        .collect();
    source += "export const label = \"한글  spacing\"; // keep both spaces\n";
    let out = filter(&source);
    assert_eq!(
        out,
        "export const shortcut00 = register(\"editor.shortcut.00\", 0);\n\
         … 34 lines: export const shortcut{01..34} = register(\"editor.shortcut.{01..34}\", {1..34});\n\
         export const shortcut35 = register(\"editor.shortcut.35\", 35);\n\
         export const label = \"한글  spacing\"; // keep both spaces\n"
    );
    assert_eq!(expand(&out), source);
    let (before, after) = (
        tessbit::count_tokens(&source).unwrap(),
        tessbit::count_tokens(&out).unwrap(),
    );
    assert!(after * 5 < before, "{before} -> {after}");
}

#[test]
fn descending_padded_constant_crlf_and_several_runs_restore_exactly() {
    let down: String = (95..=105)
        .rev()
        .map(|i| format!("| row {i:03} | v2 | {} |\r\n", 200 - i))
        .collect();
    let numbered: String = (1..=7)
        .map(|i| format!("{i:6}\tassert_eq!(f({i}), {i});\n"))
        .collect();
    let input = format!("head\n{down}middle\n{numbered}tail");
    let out = filter(&input);
    assert!(
        out.contains("… 9 lines: | row {104..096} | v2 | {96..104} |\r\n"),
        "{out}"
    );
    assert!(
        out.contains("… 5 lines:      {2..6}\tassert_eq!(f({2..6}), {2..6});\n"),
        "{out}"
    );
    assert_eq!(expand(&out), input);
}

#[test]
fn unsafe_or_unhelpful_input_passes_through() {
    let run = |f: &dyn Fn(usize) -> String| (1..=8).map(f).collect::<String>();
    for input in [
        // a line already starting with the marker
        format!("… 3 lines: x\n{}", run(&|i| format!("item {i}\n"))),
        // a literal brace range a reader would expand
        run(&|i| format!("echo {{1..3}} {i}\n")),
        // steps other than ±1
        run(&|i| format!("item {}\n", i * 2)),
        // mixed natural and padded widths in one column
        [
            "item 9\n",
            "item 10\n",
            "item 011\n",
            "item 12\n",
            "item 13\n",
        ]
        .concat(),
        // shorter than five lines
        run(&|i| format!("item {i}\n"))
            .lines()
            .take(4)
            .map(|l| format!("{l}\n"))
            .collect(),
        // numbers too large to step
        run(&|i| format!("id 99999999999999999999{i}\n")),
        // ordinary code
        "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n".to_owned(),
    ] {
        assert_eq!(filter(&input), input);
    }
    let invalid = b"\xff\xfe item 1\n";
    let mut out = Vec::new();
    tessbit::filter(Mode::ReadBlocks, &invalid[..], &mut out).unwrap();
    assert_eq!(out, invalid);
}
