//! What git says about a coordinator's repository, for a note.

use crate::process;
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);
/// The most lines taken from one git answer.
const MAX_LINES: usize = 40;

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut all = vec!["-C", cwd.to_str()?];
    all.extend_from_slice(args);
    process::output("git", &all, TIMEOUT)
        .ok()
        .map(|text| text.trim_end().to_owned())
}

fn is_commit_id(text: &str) -> bool {
    text.len() >= 7 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The commit checked out in `cwd`, when it is a git repository with one.
pub fn head(cwd: &Path) -> Option<String> {
    git(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"]).filter(|sha| is_commit_id(sha))
}

/// A git answer as a block, cut to its first lines with a count of the rest.
fn block(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let shown = lines.len().min(MAX_LINES);
    let mut out = format!("```\n{}\n", lines[..shown].join("\n"));
    if lines.len() > shown {
        out.push_str(&format!("({} more lines)\n", lines.len() - shown));
    }
    out.push_str("```\n");
    out
}

/// What was committed between `since` and `now`, and which files that touched.
fn since_then(cwd: &Path, since: &str, now: &str) -> String {
    if since == now {
        return "No commit was made since you left.\n\n".to_owned();
    }
    let range = format!("{since}..{now}");
    let mut out = String::new();
    if let Some(log) =
        git(cwd, &["log", "--oneline", "--no-decorate", &range]).filter(|log| !log.is_empty())
    {
        out.push_str(&format!("Commits since you left:\n\n{}\n", block(&log)));
    }
    if let Some(stat) = git(cwd, &["diff", "--stat", &range]).filter(|stat| !stat.is_empty()) {
        out.push_str(&format!("Files changed by them:\n\n{}\n", block(&stat)));
    }
    out
}

/// Where the repository in `cwd` is now, what was committed since `since`, and
/// what is not committed. `None` when `cwd` is not in a git repository.
///
/// `since` is used only when it is a commit ID: nothing else reaches git as
/// an argument.
pub fn describe(cwd: &Path, since: Option<&str>) -> Option<String> {
    git(cwd, &["rev-parse", "--is-inside-work-tree"]).filter(|answer| answer == "true")?;
    let branch = git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let now = head(cwd);
    let mut out = match &now {
        Some(sha) => format!("Now at `{}` on `{branch}`.\n\n", &sha[..sha.len().min(12)]),
        None => "The repository has no commit yet.\n\n".to_owned(),
    };
    if let (Some(since), Some(now)) = (since.filter(|sha| is_commit_id(sha)), &now) {
        out.push_str(&since_then(cwd, since, now));
    }
    match git(cwd, &["status", "--short"]) {
        Some(status) if status.is_empty() => out.push_str("Nothing is uncommitted.\n"),
        Some(status) => out.push_str(&format!("Not committed:\n\n{}", block(&status))),
        None => {}
    }
    Some(out)
}
