//! `git show` of one non-merge commit: the commit header as `summarize git-log`
//! prints it, then the patch as `summarize diff` prints it. Merges (`diff
//! --cc`), `--stat`, empty commits and anything else unclear pass through.

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let patch = text.find("\ndiff --git ")? + 1;
    let (header, diff) = text.split_at(patch);
    let (mut output, mut omitted) = super::git_log::summarize(header)?;
    let (diff, diff_omitted) = tessbit::diff_summary(diff)?;
    output.push_str(&diff);
    omitted += diff_omitted;
    Some((output, omitted))
}
