const STATES: [&str; 5] = ["fail", "cancel", "pending", "pass", "skipping"];

struct Check<'a> {
    name: &'a str,
    state: &'a str,
    elapsed: &'a str,
    url: &'a str,
    description: &'a str,
    run: Option<&'a str>,
}

fn check(line: &str) -> Option<Check<'_>> {
    let fields: [&str; 5] = line.split('\t').collect::<Vec<_>>().try_into().ok()?;
    let [name, state, elapsed, url, description] = fields;
    (!name.trim().is_empty()
        && STATES.contains(&state)
        && !elapsed.is_empty()
        && !elapsed.contains(char::is_whitespace)
        && !url.contains(char::is_whitespace))
    .then_some(Check {
        name,
        state,
        elapsed,
        url,
        description,
        run: run(url).filter(|_| state != "fail"),
    })
}

fn run(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://github.com/")?;
    let [_, _, "actions", "runs", run, "job", job] = rest.split('/').collect::<Vec<_>>()[..] else {
        return None;
    };
    let id = |text: &str| !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit());
    (id(run) && id(job)).then_some(run)
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    if !text.ends_with('\n') {
        return None;
    }
    let checks = text.lines().map(check).collect::<Option<Vec<_>>>()?;
    let mut output = String::new();
    for state in STATES {
        let group: Vec<_> = checks.iter().filter(|check| check.state == state).collect();
        if group.is_empty() {
            continue;
        }
        output.push_str(state);
        output.push_str(":\n");
        let mut runs = vec![None];
        for check in &group {
            if !runs.contains(&check.run) {
                runs.push(check.run);
            }
        }
        for key in runs {
            if let Some(id) = key {
                output.push_str(&format!("run {id}:\n"));
            }
            for check in group.iter().filter(|check| check.run == key) {
                output.push_str(check.name);
                output.push(' ');
                output.push_str(check.elapsed);
                if key.is_none() && !check.url.is_empty() {
                    output.push(' ');
                    output.push_str(check.url);
                }
                if !check.description.is_empty() {
                    output.push_str(" - ");
                    output.push_str(check.description);
                }
                output.push('\n');
            }
        }
    }
    let omitted = checks.iter().filter(|check| check.run.is_some()).count();
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    #[test]
    fn groups_by_state_then_run_and_keeps_other_urls() {
        let input = "lint\tfail\t1m2s\thttps://github.com/o/r/actions/runs/7/job/8\t\n\
            build\tpass\t3s\thttps://github.com/o/r/actions/runs/7/job/9\t\n\
            test\tpass\t9s\thttps://github.com/o/r/actions/runs/6/job/4\t\n\
            CodeQL\tpass\t1s\thttps://github.com/o/r/runs/5\t\n\
            docs\tpass\t2s\thttps://github.com/o/r/actions/runs/7/job/3\t\n\
            deploy\tpending\t0\t\tWaiting\n";
        assert_eq!(
            summarize(input),
            Some((
                "fail:\nlint 1m2s https://github.com/o/r/actions/runs/7/job/8\n\
                 pending:\ndeploy 0 - Waiting\n\
                 pass:\nCodeQL 1s https://github.com/o/r/runs/5\n\
                 run 7:\nbuild 3s\ndocs 2s\nrun 6:\ntest 9s\n"
                    .to_owned(),
                3
            ))
        );
    }

    #[test]
    fn failed_jobs_omit_nothing() {
        let input = "lint\tfail\t1s\thttps://github.com/o/r/actions/runs/7/job/8\t\n";
        assert_eq!(summarize(input).map(|(_, omitted)| omitted), Some(0));
    }
}
