use tessbit::{Mode, count_tokens};

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::GitPush, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

const GITHUB_NEW_BRANCH: &str = "remote: \n\
remote: Create a pull request for 'feat/x' on GitHub by visiting:        \n\
remote:      https://github.com/acme/widgets/pull/new/feat/x        \n\
remote: \n\
To https://github.com/acme/widgets.git\n\
 * [new branch]      feat/x -> feat/x\n\
branch 'feat/x' set up to track 'origin/feat/x'.\n";

const KEPT: &str = "To https://github.com/acme/widgets.git\n\
 * [new branch]      feat/x -> feat/x\n\
branch 'feat/x' set up to track 'origin/feat/x'.\n";

#[test]
fn github_banner_and_empty_remote_rows_go() {
    let output = filter(GITHUB_NEW_BRANCH);
    assert_eq!(output, KEPT);
    let (before, after) = (
        count_tokens(GITHUB_NEW_BRANCH).unwrap(),
        count_tokens(&output).unwrap(),
    );
    assert!(after * 10 <= before * 7, "{before} -> {after} tokens");
}

#[test]
fn other_remote_rows_and_compound_output_stay() {
    let input = format!(
        "remote: \nremote: Bypassed rule violations for refs/heads/main:\nremote: \n\
         remote: - Changes must be made through a pull request.\nremote: \n\
         To https://github.com/acme/widgets.git\n   1a2b3c4..5d6e7f8  main -> main\n\
         {GITHUB_NEW_BRANCH}Everything up-to-date\n"
    );
    assert_eq!(
        filter(&input),
        format!(
            "remote: Bypassed rule violations for refs/heads/main:\n\
             remote: - Changes must be made through a pull request.\n\
             To https://github.com/acme/widgets.git\n   1a2b3c4..5d6e7f8  main -> main\n\
             {KEPT}Everything up-to-date\n"
        )
    );
    assert_eq!(
        filter(&format!(
            "remote:      https://github.com/acme/widgets/pull/new/feat/x        \nremote: \n{KEPT}https://github.com/acme/widgets/pull/7\n"
        )),
        format!("{KEPT}https://github.com/acme/widgets/pull/7\n")
    );
    let other = "remote:   https://gitlab.com/acme/widgets/-/merge_requests/new\nremote:https://github.com/acme/widgets/pull/new/x\n";
    assert_eq!(filter(other), other);
}

#[test]
fn local_pushes_without_remote_rows_pass_through() {
    for input in [
        "To ../remote.git\n * [new branch]      HEAD -> main\nbranch 'main' set up to track 'origin/main'.\n",
        "To ../remote.git\n   76c8928..93bd5d1  feat/x -> feat/x\n",
        "Everything up-to-date\n",
        "To ../remote.git\n + 93bd5d1...59a989f feat/x -> feat/x (forced update)\n",
        "To ../remote.git\n - [deleted]         feat/x\n",
        "To ../remote.git\n * [new tag]         v1 -> v1\n",
        "",
    ] {
        assert_eq!(filter(input), input);
    }
}

#[test]
fn rejected_pushes_pass_through_byte_for_byte() {
    let non_fast_forward = "To ../remote.git\n\
 ! [rejected]        feat/x -> feat/x (non-fast-forward)\n\
error: failed to push some refs to '../remote.git'\n\
hint: Updates were rejected because the tip of your current branch is behind\n\
hint: its remote counterpart. If you want to integrate the remote changes,\n\
hint: use 'git pull' before pushing again.\n\
hint: See the 'Note about fast-forwards' in 'git push --help' for details.\n";
    let protected = "remote: error: GH006: Protected branch update failed for refs/heads/main.        \n\
remote: \n\
remote: - Changes must be made through a pull request.        \n\
To https://github.com/acme/widgets.git\n\
 ! [remote rejected] main -> main (protected branch hook declined)\n\
error: failed to push some refs to 'https://github.com/acme/widgets.git'\n";
    let partial = format!(
        "{GITHUB_NEW_BRANCH} ! [rejected]        main -> main (fetch first)\n\
         error: failed to push some refs to 'https://github.com/acme/widgets.git'\n"
    );
    let fatal = "remote: \nfatal: unable to access 'https://github.com/acme/widgets.git/': The requested URL returned error: 403\n";
    for input in [non_fast_forward, protected, &partial, fatal] {
        assert_eq!(filter(input), input);
    }
}
