fn template(line: &str) -> Option<(&str, usize)> {
    let (body, count) = line.trim_end_matches(['\r', '\n']).rsplit_once("  x")?;
    let count = count.parse().ok()?;
    let mut holes = body.split('{').skip(1).filter_map(|s| s.split_once('}'));
    holes
        .any(|(hole, _)| hole.is_empty() || hole.contains(".."))
        .then_some((body, count))
}

pub fn restore(output: &str) -> String {
    let mut restored = String::new();
    let mut lines = output.split_inclusive('\n');
    let newline = if output.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    while let Some(line) = lines.next() {
        let ending = &line[line.trim_end_matches(['\r', '\n']).len()..];
        if let Some((body, count)) = template(line) {
            for k in 0..count {
                let row = match body.contains("{}") {
                    true => lines.next().unwrap(),
                    false => ending,
                };
                let values = row.trim_end_matches(['\r', '\n']);
                let mut cells = values.split(' ');
                let mut rest = body;
                while let Some((literal, tail)) = rest.split_once('{') {
                    let (hole, tail) = tail.split_once('}').unwrap();
                    restored.push_str(literal);
                    match hole.split_once("..") {
                        Some((first, last)) => {
                            let first: u64 = first.parse().unwrap();
                            assert_eq!(first + count as u64 - 1, last.parse::<u64>().unwrap());
                            restored.push_str(&(first + k as u64).to_string());
                        }
                        None => restored.push_str(cells.next().unwrap()),
                    }
                    rest = tail;
                }
                assert!(cells.next().is_none_or(str::is_empty), "{row:?}");
                restored.push_str(rest);
                restored.push_str(&row[values.len()..]);
            }
            continue;
        }
        let body = line.trim_end_matches(['\r', '\n']);
        match body
            .rsplit_once(" ×")
            .and_then(|(body, count)| Some((body, count.parse::<usize>().ok()?)))
        {
            Some((body, count)) => {
                let middle = if ending.is_empty() { newline } else { ending };
                restored.push_str(&format!("{body}{middle}").repeat(count - 1));
                restored.push_str(&format!("{body}{ending}"));
            }
            None => restored.push_str(line),
        }
    }
    restored
}
