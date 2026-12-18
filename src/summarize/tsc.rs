//! Plain `tsc` diagnostics. Adjacent diagnostics with the same file, level,
//! code and full message become one line listing every position in order.

struct Diagnostic<'a> {
    path: &'a str,
    position: &'a str,
    // `error TS2322: message\n` plus any indented explanation lines.
    rest: String,
}

fn number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit())
}

// `path(line,col): error TS2322: message`
fn header(line: &str) -> Option<(&str, &str, &str)> {
    let close = line.find("): ")?;
    let open = line[..close].rfind('(')?;
    let (row, column) = line[open + 1..close].split_once(',')?;
    let path = &line[..open];
    let rest = &line[close + 3..];
    let (level, code) = rest.split_once(" TS")?;
    let (code, _) = code.split_once(": ")?;
    (number(row)
        && number(column)
        && !path.is_empty()
        && !path.starts_with(char::is_whitespace)
        && !path.contains(char::is_control)
        && ["error", "warning", "message"].contains(&level)
        && number(code))
    .then_some((path, &line[open..=close], rest))
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    // A cut-off last line could still parse with a shorter message.
    if !text.ends_with('\n') {
        return None;
    }
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    for line in text.split_inclusive('\n') {
        if let Some((path, position, rest)) = header(line) {
            diagnostics.push(Diagnostic {
                path,
                position,
                rest: rest.to_owned(),
            });
        } else if line.starts_with("  ") && !diagnostics.is_empty() {
            diagnostics.last_mut()?.rest.push_str(line);
        } else {
            return None;
        }
    }
    let mut output = String::with_capacity(text.len());
    let mut omitted = 0;
    let mut start = 0;
    while start < diagnostics.len() {
        let first = &diagnostics[start];
        let end = diagnostics[start..]
            .iter()
            .position(|next| next.path != first.path || next.rest != first.rest)
            .map_or(diagnostics.len(), |count| start + count);
        output.push_str(first.path);
        for merged in &diagnostics[start..end] {
            output.push_str(merged.position);
        }
        output.push_str(": ");
        output.push_str(&first.rest);
        omitted += (end - start - 1) * first.rest.lines().count();
        start = end;
    }
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    const MESSAGE: &str = ": error TS2322: Type 'string' is not assignable to type 'number'.\n";

    #[test]
    fn merges_adjacent_identical_diagnostics_in_order() {
        let input = format!(
            "src/a.ts(3,7){MESSAGE}src/a.ts(3,9){MESSAGE}src/a.ts(3,9){MESSAGE}\
             src/b/a.ts(1,1){MESSAGE}src/a.ts(9,1){MESSAGE}src/a.ts(10,1): error TS2345{}",
            &MESSAGE[14..]
        );
        let expected = format!(
            "src/a.ts(3,7)(3,9)(3,9){MESSAGE}src/b/a.ts(1,1){MESSAGE}src/a.ts(9,1){MESSAGE}\
             src/a.ts(10,1): error TS2345{}",
            &MESSAGE[14..]
        );
        assert_eq!(summarize(&input), Some((expected, 2)));
    }

    #[test]
    fn explanations_belong_to_the_message() {
        let chain =
            |inner: &str| format!("app/(auth)/page.tsx(2,5){MESSAGE}  Type '{inner}' is wrong.\n");
        let same = chain("x").repeat(2);
        let (output, omitted) = summarize(&same).unwrap();
        assert_eq!(output, chain("x").replacen("(2,5)", "(2,5)(2,5)", 1));
        assert_eq!(omitted, 2);
        let different = chain("x") + &chain("y");
        assert_eq!(summarize(&different), Some((different.clone(), 0)));
    }

    #[test]
    fn uncertain_input_passes_through() {
        for input in [
            format!("src/a.ts(1,7){MESSAGE}src/a.ts(2,7){}", MESSAGE.trim_end()),
            format!("src/a.ts(1,){MESSAGE}"),
            format!("src/a.ts(x,7){MESSAGE}"),
            "src/a.ts(1,7): fatal TS2322: x\n".to_owned(),
            "src/a.ts(1,7): error TS: x\n".to_owned(),
            format!("  src/a.ts(1,7){MESSAGE}"),
            "src/a.ts:1:7 - error TS2322: x\n".to_owned(),
            format!("\x1b[96msrc/a.ts\x1b[0m(1,7){MESSAGE}"),
            format!("[12:00:00 AM] Starting compilation in watch mode...\nsrc/a.ts(1,7){MESSAGE}"),
            format!("  Type 'x' is wrong.\nsrc/a.ts(1,7){MESSAGE}"),
        ] {
            assert_eq!(summarize(&input), None, "{input}");
        }
    }
}
