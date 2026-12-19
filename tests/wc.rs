use tessbit::{Mode, count_tokens};

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::Wc, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// Independent decoder: `dir/` lines set the directory of the files below,
/// the last line is the total, and padding is not restored. Returns
/// (counts, full path) per line.
fn restore(output: &str) -> Vec<(String, String)> {
    let lines: Vec<_> = output.lines().collect();
    let (total, files) = lines.split_last().unwrap();
    let mut directory = "";
    let mut restored = Vec::new();
    for line in files {
        if line.ends_with('/') {
            directory = line;
            continue;
        }
        let (counts, name) = line.rsplit_once(' ').unwrap();
        restored.push((counts.to_string(), format!("{directory}{name}")));
    }
    let (counts, name) = total.rsplit_once(' ').unwrap();
    restored.push((counts.to_string(), name.to_string()));
    restored
}

/// The same pairs read straight from wc output.
fn original(input: &str) -> Vec<(String, String)> {
    input
        .lines()
        .map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let (path, counts) = fields.split_last().unwrap();
            (counts.join(" "), path.to_string())
        })
        .collect()
}

#[test]
fn files_across_directories_restore_with_every_count_and_total() {
    let input = "\
     453 Cargo.toml
     127 build.rs
      94 src/display.rs
     582 src/gateway.rs
      18 src/lib.rs
     373 src/bits/diff.rs
     249 src/bits/engine.rs
     127 src/gateway/sse.rs
     156 ./tests/0.rs
    2179 total
";
    let output = filter(input);
    assert_eq!(restore(&output), original(input));
    assert_eq!(output.matches("src/bits/").count(), 1);
    assert!(output.starts_with("453 Cargo.toml\n127 build.rs\nsrc/\n94 display.rs\n"));
    assert!(output.ends_with("./tests/\n156 0.rs\n2179 total\n"));
    assert!(count_tokens(&output).unwrap() < count_tokens(input).unwrap());
}

#[test]
fn lines_words_and_bytes_columns_keep_their_order() {
    let input = "\
      12      40     300 src/a.rs
     120     400    3000 src/b.rs
       1       1       9 src/c.rs
     133     441    3309 total
";
    let output = filter(input);
    assert_eq!(restore(&output), original(input));
    assert!(output.contains("\n120 400 3000 b.rs\n"));
}

#[test]
fn unsafe_or_single_file_inputs_pass_through() {
    for input in [
        "",
        "      12 src/a.rs\n",
        "      12\n",
        "      12 src/a.rs\n      13 src/b.rs\n",
        "      12 src/a.rs\n      13 b.rs\n      25 total\n",
        "      12 src/my file.rs\n      13 src/b.rs\n      25 total\n",
        "      12 src/a.rs\r\n      13 src/b.rs\r\n      25 total\r\n",
        "      12 src/a.rs\n      13 src/b.rs\n      25 total",
        "      12 src/a.rs\nwc: src/x: open: No such file or directory\n      12 total\n",
        "      12 src/a.rs\n      13 src/b.rs\n      25 total\n      14 src/c.rs\n      14 total\n",
    ] {
        assert_eq!(filter(input), input, "{input:?}");
    }
}
