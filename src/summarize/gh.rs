//! Piped `gh issue list` and `gh pr list`: tab-separated rows. Every number,
//! title, state, label and branch stays; dates become run headers and the
//! time of day goes, so one count per row is omitted.

const STATES: [&str; 4] = ["OPEN", "CLOSED", "MERGED", "DRAFT"];

struct Row<'a> {
    number: &'a str,
    state: &'a str,
    title: &'a str,
    // ` [labels]` for issues, ` <branch>` for pull requests.
    extra: String,
    date: &'a str,
}

/// `2026-12-19T00:20:38Z` gives `2026-12-19`.
fn date(field: &str) -> Option<&str> {
    let (day, time) = field.split_once('T')?;
    let digits = |text: &str, layout: &str| {
        text.len() == layout.len()
            && text.bytes().zip(layout.bytes()).all(|(c, l)| match l {
                b'0' => c.is_ascii_digit(),
                _ => c == l,
            })
    };
    (digits(day, "0000-00-00") && digits(time, "00:00:00Z")).then_some(day)
}

fn row<'a>(line: &'a str, issue: bool) -> Option<Row<'a>> {
    let fields: [&str; 5] = line.split('\t').collect::<Vec<_>>().try_into().ok()?;
    let [number, a, b, c, time] = fields;
    let (state, title, extra) = if issue {
        // An empty `[]` keeps a title ending in `]` from reading as labels.
        let labels = if c.is_empty() && !b.ends_with(']') {
            String::new()
        } else {
            format!(" [{c}]")
        };
        (a, b, labels)
    } else {
        if b.is_empty() || b.contains(char::is_whitespace) {
            return None;
        }
        (c, a, format!(" <{b}>"))
    };
    (!number.is_empty()
        && number.bytes().all(|c| c.is_ascii_digit())
        && STATES.contains(&state)
        && !title.trim().is_empty())
    .then_some(Row {
        number,
        state,
        title,
        extra,
        date: date(time)?,
    })
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    if !text.ends_with('\n') {
        return None;
    }
    // Issue rows carry the state second; pull request rows carry the title.
    let issue = text
        .lines()
        .all(|line| matches!(line.split('\t').nth(1), Some("OPEN" | "CLOSED")));
    let rows = text
        .lines()
        .map(|line| row(line, issue))
        .collect::<Option<Vec<_>>>()?;
    let common = STATES
        .into_iter()
        .max_by_key(|state| rows.iter().filter(|row| row.state == *state).count())?;
    let mut output = format!("{common} unless noted\n");
    let mut day = "";
    for row in &rows {
        if row.date != day {
            day = row.date;
            output.push_str(day);
            output.push_str(":\n");
        }
        output.push_str(row.number);
        // A title starting with a state word would read as that state.
        let looks_stated = STATES.iter().any(|state| {
            row.title
                .strip_prefix(state)
                .is_some_and(|rest| rest.starts_with(' '))
        });
        if row.state != common || looks_stated {
            output.push(' ');
            output.push_str(row.state);
        }
        output.push(' ');
        output.push_str(row.title);
        output.push_str(&row.extra);
        output.push('\n');
    }
    Some((output, rows.len()))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    #[test]
    fn issues_group_dates_and_keep_labels() {
        let input = "182\tOPEN\t[TB-122] 같은 출력\tready-for-agent, bug\t2026-12-19T00:20:38Z\n\
            177\tCLOSED\tFix\t\t2026-12-19T00:22:06Z\n\
            176\tOPEN\tKeep [x]\t\t2026-12-19T00:21:00Z\n\
            171\tOPEN\tOld one\t\t2026-12-18T23:01:00Z\n";
        assert_eq!(
            summarize(input),
            Some((
                "OPEN unless noted\n2026-12-19:\n182 [TB-122] 같은 출력 [ready-for-agent, bug]\n\
                 177 CLOSED Fix\n176 Keep [x] []\n2026-12-18:\n171 Old one\n"
                    .to_owned(),
                4
            ))
        );
    }

    #[test]
    fn pull_requests_keep_branch_and_state() {
        let input = "183\tVitest report\tfeat/tb113-vitest-report\tOPEN\t2026-12-19T00:28:43Z\n\
            181\tOPEN diff\tfeat/tb116\tMERGED\t2026-12-19T00:18:37Z\n\
            180\tdocs\tbench\tMERGED\t2026-12-19T00:16:50Z\n";
        let (output, omitted) = summarize(input).unwrap();
        assert_eq!(omitted, 3);
        assert_eq!(
            output,
            "MERGED unless noted\n2026-12-19:\n183 OPEN Vitest report <feat/tb113-vitest-report>\n\
             181 MERGED OPEN diff <feat/tb116>\n180 docs <bench>\n"
        );
    }

    #[test]
    fn other_shapes_pass_through() {
        let good = "1\tOPEN\tTitle\t\t2026-12-19T00:20:38Z\n";
        for input in [
            good.trim_end().to_owned(),
            good.replace("OPEN", "open"),
            good.replace("1\t", "#1\t"),
            good.replace("T00:20:38Z", " 00:20"),
            good.replace("\tTitle", "\t "),
            good.replace("\t\t", "\t"),
            format!("{good}no issues match your search\n"),
            "2\tTitle\tmy branch\tOPEN\t2026-12-19T00:20:38Z\n".to_owned(),
            String::new(),
        ] {
            assert_eq!(summarize(&input), None, "{input:?}");
        }
    }
}
