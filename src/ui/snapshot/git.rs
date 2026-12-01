//! Git text parsing and bounded `.git` reads. No store, process table, or Ghostty calls.
use std::path::{Path, PathBuf};

use crate::files;

use super::GitInfo;

/// Fast, bounded, zero-subprocess `.git/HEAD` and worktree inspection.
pub fn resolve_git_info(cwd: &Path) -> Option<GitInfo> {
    for ancestor in cwd.ancestors().take(8) {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            let head = read_small_text(&dot_git.join("HEAD"))?;
            let branch = parse_git_head(&head)?;
            return Some(GitInfo {
                branch,
                is_worktree: false,
            });
        }
        if meta.is_file() {
            let pointer = read_small_text(&dot_git)?;
            let gitdir = pointer.lines().next()?.strip_prefix("gitdir:")?.trim();
            let gitdir_path = if Path::new(gitdir).is_absolute() {
                PathBuf::from(gitdir)
            } else {
                ancestor.join(gitdir)
            };
            let head = read_small_text(&gitdir_path.join("HEAD"))?;
            let branch = parse_git_head(&head)?;
            return Some(GitInfo {
                branch,
                is_worktree: true,
            });
        }
    }
    None
}

fn read_small_text(path: &Path) -> Option<String> {
    let bytes = files::read(path, 4096).ok()?;
    String::from_utf8(bytes).ok()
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
