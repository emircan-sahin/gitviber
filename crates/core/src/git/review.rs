//! Reviewing a branch: everything it changed since it left its base, uncommitted work included.

use super::{
    both, change, count_lines_and_oid, disk_oid, parse_raw_and_numstat, parted_at, run, run_text,
    untracked_nested_root_cached, validate_rev, CountBudget, FileChange,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchReview {
    /// The merge base (or the commit compared with): each file's old side (`diff_pair` kind "base").
    pub base: String,
    pub files: Vec<FileChange>,
}

/// What HEAD's branch changed since it parted from `base` (a full ref): its commits, staged and
/// unstaged edits and untracked files, as one diff from the merge base to the working tree.
/// From the merge base, so what `base` gained since doesn't show up here as undone.
pub fn branch_review(repo: &Path, base: &str) -> Result<BranchReview, String> {
    review_from(repo, parted_at(repo, base)?)
}

/// The working tree against commit `sha` itself, uncommitted work included: what changed since
/// it, or what it has that the working tree doesn't when it isn't an ancestor.
pub fn worktree_review(repo: &Path, sha: &str) -> Result<BranchReview, String> {
    validate_rev(sha)?;
    let full = run_text(
        repo,
        &["rev-parse", "--verify", "-q", &format!("{sha}^{{commit}}")],
    )
    .map_err(|_| format!("No commit {sha} here."))?;
    review_from(repo, full.trim().to_string())
}

fn review_from(repo: &Path, merge_base: String) -> Result<BranchReview, String> {
    let (diff_raw, untracked_raw) = both(
        || {
            run(
                repo,
                &["diff", "-z", "-M", "--raw", "--numstat", &merge_base, "--"],
            )
        },
        || run(repo, &["ls-files", "-z", "--others", "--exclude-standard"]),
    );
    let mut files = parse_raw_and_numstat(&diff_raw?);
    let raw = untracked_raw?;
    let mut dot_git_cache: HashMap<PathBuf, bool> = HashMap::new();
    let untracked: HashSet<String> = raw
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        // Another repository (a worktree kept inside this one) has no diff to review.
        .filter(|p| untracked_nested_root_cached(repo, p, &mut dot_git_cache).is_none())
        .collect();
    // Untracked again after its deletion was staged or committed (`git rm --cached`): the file
    // is on disk, so it's one row, the untracked one, not a deletion too.
    files.retain(|f| f.status != "D" || !untracked.contains(&f.path));
    // The new side is always the working tree, so its size and mtime tell a new edit apart.
    for f in &mut files {
        f.oid = disk_oid(repo, &f.path);
    }
    let mut budget = CountBudget::default();
    for path in untracked {
        let mut f = change(&path, None, '?');
        let (counted, oid) = count_lines_and_oid(repo, &path, &mut budget);
        if let Some(n) = counted {
            f.additions = n;
            f.deletions = Some(0);
        }
        f.oid = oid;
        files.push(f);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(BranchReview {
        base: merge_base,
        files,
    })
}
