mod common;

use common::expand;
use tessbit::Mode;

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::ReadBlocks, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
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
