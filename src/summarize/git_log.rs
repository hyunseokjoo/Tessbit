//! Default `git log` output as one `<hash> <subject>` line per commit, with
//! body lines kept. `Author:` and `Date:` print only when they change. Runs of
//! body-less commits whose subjects differ only in digits fold like log lines.
use super::logs::{fold, template};

struct Commit<'a> {
    hash: &'a str,
    merge: Option<&'a str>,
    author: &'a str,
    date: &'a str,
    subject: &'a str,
    body: Vec<&'a str>,
}

fn parse(text: &str) -> Option<Vec<Commit<'_>>> {
    let mut lines = text.lines().peekable();
    let mut commits = Vec::new();
    while let Some(line) = lines.next() {
        let hash = line.strip_prefix("commit ")?;
        if !matches!(hash.len(), 40 | 64)
            || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        let merge = lines.next_if(|next| next.starts_with("Merge: "));
        let author = lines.next()?.strip_prefix("Author: ")?;
        let date = lines.next()?.strip_prefix("Date:   ")?;
        if !lines.next()?.is_empty() {
            return None;
        }
        let mut message = Vec::new();
        while let Some(next) = lines.next_if(|next| !next.starts_with("commit ")) {
            // Message lines are indented; patches, stats and signatures are not.
            if next.is_empty() {
                message.push("");
            } else {
                message.push(next.strip_prefix("    ")?);
            }
        }
        while message.last() == Some(&"") {
            message.pop();
        }
        let (&subject, rest) = message.split_first()?;
        let body = rest
            .iter()
            .copied()
            .filter(|line| !line.trim().is_empty())
            .collect();
        commits.push(Commit {
            hash,
            merge,
            author,
            date,
            subject,
            body,
        });
    }
    (!commits.is_empty()).then_some(commits)
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let commits = parse(text)?;
    // Like git: the shortest prefix of at least 7 that is unique here.
    let abbrev = (7..=64).find(|&n| {
        let prefixes: std::collections::HashSet<_> = commits
            .iter()
            .map(|c| &c.hash[..n.min(c.hash.len())])
            .collect();
        prefixes.len() == commits.len()
    })?;
    let line = |c: &Commit| format!("{} {}\n", &c.hash[..abbrev.min(c.hash.len())], c.subject);
    let mut output = String::new();
    let mut folded = 0;
    let (mut author, mut date) = (None, None);
    let mut i = 0;
    while i < commits.len() {
        let c = &commits[i];
        if author != Some(c.author) {
            output.push_str(&format!("Author: {}\n", c.author));
            author = Some(c.author);
        }
        if date != Some(c.date) {
            output.push_str(&format!("Date:   {}\n", c.date));
            date = Some(c.date);
        }
        let key = template(c.subject);
        let end = i + commits[i..]
            .iter()
            .take_while(|n| {
                n.author == c.author
                    && n.date == c.date
                    && n.merge.is_none()
                    && n.body.is_empty()
                    && template(n.subject) == key
            })
            .count();
        if end - i >= 3 {
            let display: Vec<_> = commits[i..end].iter().map(line).collect();
            let display: Vec<_> = display.iter().map(String::as_str).collect();
            let subjects: Vec<_> = commits[i..end].iter().map(|c| c.subject).collect();
            fold(&display, &subjects, &mut output, &mut folded);
            i = end;
            continue;
        }
        output.push_str(&line(c));
        if let Some(merge) = c.merge {
            output.push_str(merge);
            output.push('\n');
        }
        for body in &c.body {
            output.push_str("    ");
            output.push_str(body);
            output.push('\n');
        }
        i += 1;
    }
    let omitted = text.lines().count().checked_sub(output.lines().count())?;
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    fn commit(hash: &str, author: &str, date: &str, message: &str) -> String {
        let message: String = message
            .lines()
            .map(|l| {
                if l.is_empty() {
                    "\n".to_owned()
                } else {
                    format!("    {l}\n")
                }
            })
            .collect();
        format!("commit {hash}\nAuthor: {author}\nDate:   {date}\n\n{message}\n")
    }

    #[test]
    fn one_line_per_commit_with_bodies_and_changed_headers() {
        let input = [
            commit(
                &"a1".repeat(20),
                "Sam <s@x>",
                "Mon Jan 5 10:00:00 2026 +0000",
                "Add panel\n\nLonger body\nsecond line",
            ),
            commit(
                &"b2".repeat(20),
                "Sam <s@x>",
                "Mon Jan 5 11:00:00 2026 +0000",
                "Fix layout",
            ),
            commit(
                &"c3".repeat(20),
                "Kim <k@x>",
                "Mon Jan 5 11:00:00 2026 +0000",
                "한글 제목",
            ),
        ]
        .concat();
        let (out, omitted) = summarize(&input).unwrap();
        assert_eq!(
            out,
            "Author: Sam <s@x>\nDate:   Mon Jan 5 10:00:00 2026 +0000\na1a1a1a Add panel\n    Longer body\n    second line\n\
             Date:   Mon Jan 5 11:00:00 2026 +0000\nb2b2b2b Fix layout\nAuthor: Kim <k@x>\nc3c3c3c 한글 제목\n"
        );
        assert_eq!(omitted, input.lines().count() - out.lines().count());
        let merge = input.replacen("Author: Kim", "Merge: a1a1a1a b2b2b2b\nAuthor: Kim", 1);
        let (out, _) = summarize(&merge).unwrap();
        assert!(
            out.ends_with("c3c3c3c 한글 제목\nMerge: a1a1a1a b2b2b2b\n"),
            "{out}"
        );
    }

    #[test]
    fn digit_only_subject_runs_fold_and_ambiguous_input_passes() {
        let input: String = (1..=18)
            .rev()
            .map(|i| {
                commit(
                    &format!("{i:040x}"),
                    "Sam <s@x>",
                    "Mon Jan 5 10:00:00 2026 +0000",
                    &format!("Fix panel {i:02}"),
                )
            })
            .collect();
        let (out, _) = summarize(&input).unwrap();
        assert!(
            out.contains("0000000000000000000000000000000000000012 Fix panel 18\n… 16 similar\n"),
            "{out}"
        );
        assert!(out.ends_with("0000000000000000000000000000000000000001 Fix panel 01\n"));
        for bad in [
            input.replacen("commit 0000", "commit 0000 (HEAD -> main)", 1),
            input.replacen("Author:", "Merge: a b\nMerge: c d\nAuthor:", 1),
            format!("{input}diff --git a/x b/x\n"),
            input.replacen("    Fix panel 18", "Fix panel 18", 1),
        ] {
            assert!(summarize(&bad).is_none());
        }
    }
}
