//! The current branch, read from `.git` with bounded reads and no subprocess.
use std::path::{Path, PathBuf};

use crate::files;

/// The branch checked out in `cwd`, or a short commit ID for a detached HEAD.
pub fn branch(cwd: &Path) -> Option<String> {
    for ancestor in cwd.ancestors().take(8) {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return parse_git_head(&read_small_text(&dot_git.join("HEAD"))?);
        }
        if meta.is_file() {
            // A linked worktree: `.git` is a file that points at its real directory.
            let pointer = read_small_text(&dot_git)?;
            let gitdir = pointer.lines().next()?.strip_prefix("gitdir:")?.trim();
            let gitdir = if Path::new(gitdir).is_absolute() {
                PathBuf::from(gitdir)
            } else {
                ancestor.join(gitdir)
            };
            return parse_git_head(&read_small_text(&gitdir.join("HEAD"))?);
        }
    }
    None
}

fn read_small_text(path: &Path) -> Option<String> {
    String::from_utf8(files::read(path, 4096).ok()?).ok()
}

pub fn parse_git_head(head: &str) -> Option<String> {
    let line = head.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix("ref:") {
        let reference = rest.trim();
        let branch = reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.strip_prefix("refs/remotes/"))
            .unwrap_or(reference);
        let clean: String = branch.chars().filter(|c| !c.is_control()).collect();
        return (!clean.is_empty()).then_some(clean);
    }
    let sha: String = line.chars().take(7).filter(|c| !c.is_control()).collect();
    (!sha.is_empty()).then_some(sha)
}
