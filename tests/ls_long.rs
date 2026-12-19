use tessbit::{Mode, count_tokens};

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::LsLong, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// A prefix line: permissions, link count, owner and group, nothing else.
fn is_prefix(line: &str) -> bool {
    let fields: Vec<_> = line.split_whitespace().collect();
    fields.len() == 4
        && fields[0].len() >= 10
        && fields[0][..10]
            .bytes()
            .all(|b| b"-dlcbpsrwxStT".contains(&b))
        && fields[1].bytes().all(|b| b.is_ascii_digit())
}

/// Independent decoder: a line starting with a space continues the prefix
/// line right above its run; every other line is literal.
fn restore(output: &str) -> String {
    let mut prefix = None;
    let mut restored = String::new();
    for line in output.split_inclusive('\n') {
        if line.starts_with(' ') {
            restored.push_str(prefix.expect("remainder without prefix"));
        } else if is_prefix(line) {
            prefix = Some(line.trim_end_matches('\n'));
            continue;
        } else {
            prefix = None;
        }
        restored.push_str(line);
    }
    restored
}

fn file(perms: &str, links: u32, owner: &str, size: u32, name: &str) -> String {
    format!("{perms} {links:>2} {owner}  staff  {size:>6} Dec 19 08:40 {name}\n")
}

#[test]
fn forty_files_dirs_links_owner_switch_and_spaced_names_restore() {
    let mut input = String::from("total 320\n");
    input += &file("drwxr-xr-x", 5, "sam", 160, "src");
    for i in 0..40 {
        input += &file(
            "-rw-r--r--",
            1,
            "sam",
            1000 + i * 37,
            &format!("panel {i:02}.rs"),
        );
    }
    input += &file("lrwxr-xr-x", 1, "sam", 9, "latest -> panel 39.rs");
    input += &file("-rw-r--r--", 1, "kim", 52, "README.md");
    input += &file(
        "-rw-r--r--",
        1,
        "kim",
        4096,
        "a very long name with  two spaces.txt",
    );
    let out = filter(&input);
    assert_eq!(restore(&out), input);
    assert!(out.starts_with("total 320\ndrwxr-xr-x  5 sam  staff     160 Dec 19 08:40 src\n-rw-r--r--  1 sam  staff\n    1000 Dec 19 08:40 panel 00.rs\n"), "{out}");
    assert!(out.contains("-rw-r--r--  1 kim  staff\n      52 Dec 19 08:40 README.md\n    4096 Dec 19 08:40 a very long name with  two spaces.txt\n"), "{out}");
    let (before, after) = (count_tokens(&input).unwrap(), count_tokens(&out).unwrap());
    assert!(after * 100 <= before * 85, "{before} -> {after}");
}

#[test]
fn macos_markers_gnu_spacing_and_directory_headers_restore() {
    let input = "src:\ntotal 16\n\
        -rw-r--r--@ 1 hyun  staff  4510 Dec 19 10:01 cli.rs\n\
        -rw-r--r--@ 1 hyun  staff  3107 Dec 19 07:32 display.rs\n\
        \n\
        tests:\ntotal 8\n\
        -rw-r--r-- 1 hyun staff 120 Dec 19 10:01 a.rs\n\
        -rw-r--r-- 1 hyun staff 98 Dec 19 10:01 b.rs\n";
    let out = filter(input);
    assert_ne!(out, input);
    assert_eq!(restore(&out), input);
}

#[test]
fn ansi_acl_mixed_and_unparseable_listings_pass_through() {
    let two = "-rw-r--r--  1 sam  staff  10 Dec 19 08:40 a\n-rw-r--r--  1 sam  staff  11 Dec 19 08:40 b\n";
    for input in [
        // ANSI colour
        format!("\x1b[34m{two}\x1b[0m"),
        // ls -le ACL lines
        format!("{two} 0: group:everyone deny delete\n"),
        // missing fields, bad link count, bad permissions
        "-rw-r--r--  1 sam\n-rw-r--r--  1 sam\n".to_owned(),
        "-rw-r--r--  x sam  staff  10 Dec 19 08:40 a\n".repeat(2),
        "-rw-r--r-Q  1 sam  staff  10 Dec 19 08:40 a\n".repeat(2),
        // CRLF
        two.replace('\n', "\r\n"),
        // a bare prefix-shaped line in the input would decode as a prefix
        format!("{two}-rw-r--r--  1 sam  staff\n   x\n"),
    ] {
        assert_eq!(filter(&input), input, "{input:?}");
    }
}

#[test]
fn ls_runs_inside_compound_output_fold_in_place() {
    let block = (0..6)
        .map(|i| file("-rw-r--r--", 1, "hyun", 100 + i, &format!("note {i}.md")))
        .collect::<String>();
    for (before, after) in [
        ("== listing\n", "      74 total\n"),
        ("", "# Title\nsome text\n"),
        ("$ ls -l\n", ""),
    ] {
        for ending in ["", "\n"] {
            let input = format!("{before}{block}{after}");
            let input = input.strip_suffix('\n').unwrap().to_owned() + ending;
            let out = filter(&input);
            if after.starts_with(' ') {
                // The run cannot end before an indented line: left as is.
                assert_eq!(out, input);
            } else {
                assert_ne!(out, input);
                assert!(
                    out.contains("-rw-r--r--  1 hyun  staff\n     100 Dec 19 08:40 note 0.md\n")
                );
                assert_eq!(restore(&out), input);
            }
        }
    }
}
