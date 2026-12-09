//! Files of a commit or tree: paths, changed files, text at a revision.

use super::{
    apply_numstat, blob, change, parse_numstat, run, run_text, validate_rev, validate_tree_rev,
    FileChange, FileText,
};
use std::path::Path;

/// Every file in a commit's tree (see `validate_tree_rev`), for the code view's links.
pub fn tree_paths(repo: &Path, rev: &str) -> Result<Vec<String>, String> {
    validate_tree_rev(rev)?;
    let out = run(
        repo,
        &["ls-tree", "-r", "-z", "--full-tree", "--name-only", rev],
    )?;
    Ok(out
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect())
}

/// A file as it is in a commit's tree (see `validate_tree_rev`); a missing one doesn't exist.
pub fn text_at(repo: &Path, rev: &str, path: &str) -> Result<FileText, String> {
    validate_tree_rev(rev)?;
    Ok(blob(repo, rev, path))
}

/// Files changed by a commit, compared with its first parent (so merges show what they brought in).
pub fn commit_files(repo: &Path, sha: &str) -> Result<Vec<FileChange>, String> {
    validate_rev(sha)?;
    let raw = run(
        repo,
        &[
            "log",
            "-1",
            "--format=",
            "--root",
            "-m",
            "--first-parent",
            "-z",
            "-M",
            "--raw",
            "--numstat",
            sha,
            "--",
        ],
    )?;
    Ok(parse_raw_and_numstat(&raw))
}

/// What `rev` is diffed against: its first parent, or the empty tree for a root commit.
pub fn parent_or_empty(repo: &Path, rev: &str) -> Result<String, String> {
    let parent = format!("{rev}^");
    if run(repo, &["rev-parse", "--verify", "-q", &parent]).is_ok() {
        return Ok(parent);
    }
    empty_tree(repo)
}

/// The repository's empty tree (its id depends on the object format).
pub fn empty_tree(repo: &Path) -> Result<String, String> {
    run_text(repo, &["hash-object", "-t", "tree", "/dev/null"]).map(|s| s.trim().to_string())
}

/// Files changed between two commits (e.g. a PR's merge base and its head).
pub fn range_files(repo: &Path, from: &str, to: &str) -> Result<Vec<FileChange>, String> {
    validate_rev(from)?;
    validate_rev(to)?;
    tree_files(repo, &[from, to])
}

fn tree_files(repo: &Path, range: &[&str]) -> Result<Vec<FileChange>, String> {
    let mut args = vec![
        "diff-tree",
        "-r",
        "-z",
        "-M",
        "--no-commit-id",
        "--raw",
        "--numstat",
    ];
    args.extend(range);
    Ok(parse_raw_and_numstat(&run(repo, &args)?))
}

/// Parses combined `--raw --numstat -z` output from a single `diff` / `diff-tree` call so
/// rename detection (`-M`) runs once. Every `--raw` record begins with `:` followed by NUL-separated
/// path(s); everything from the first non-`:` token onward is `--numstat -z`.
pub(super) fn parse_raw_and_numstat(raw: &[u8]) -> Vec<FileChange> {
    let mut files = vec![];
    let mut pos = 0;
    let next_token = |pos: &mut usize| -> Option<&[u8]> {
        if *pos >= raw.len() {
            return None;
        }
        let start = *pos;
        let end = raw[start..]
            .iter()
            .position(|&b| b == 0)
            .map_or(raw.len(), |i| start + i);
        *pos = (end + 1).min(raw.len());
        Some(&raw[start..end])
    };
    while pos < raw.len() {
        let start = pos;
        let Some(meta) = next_token(&mut pos) else {
            break;
        };
        if meta.is_empty() {
            continue;
        }
        if meta[0] != b':' {
            pos = start;
            break;
        }
        let meta = String::from_utf8_lossy(meta);
        let Some(letter) = meta.rsplit(' ').next().and_then(|s| s.chars().next()) else {
            continue;
        };
        if letter == 'R' || letter == 'C' {
            let (Some(old), Some(new)) = (next_token(&mut pos), next_token(&mut pos)) else {
                break;
            };
            files.push(change(
                &String::from_utf8_lossy(new),
                Some(&String::from_utf8_lossy(old)),
                letter,
            ));
        } else if let Some(path) = next_token(&mut pos) {
            files.push(change(&String::from_utf8_lossy(path), None, letter));
        }
    }
    if pos < raw.len() {
        apply_numstat(&mut files, &parse_numstat(&raw[pos..]));
    }
    files
}

pub fn merge_base(repo: &Path, a: &str, b: &str) -> Result<String, String> {
    validate_rev(a)?;
    validate_rev(b)?;
    run_text(repo, &["merge-base", a, b]).map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_combined_raw_and_numstat_with_renames_binary_and_colons() {
        let raw = concat!(
            ":100644 100644 aaaaaaa bbbbbbb M\0src/a:b.rs\0",
            ":100644 100644 ccccccc ddddddd R085\0old name.txt\0new name.txt\0",
            ":000000 100644 0000000 eeeeeee A\0bin.dat\0",
            "12\t3\tsrc/a:b.rs\0",
            "4\t1\t\0old name.txt\0new name.txt\0",
            "-\t-\tbin.dat\0",
        );
        let files = parse_raw_and_numstat(raw.as_bytes());
        assert_eq!(files.len(), 3);
        assert_eq!(
            (
                files[0].path.as_str(),
                files[0].status.as_str(),
                files[0].additions,
                files[0].deletions
            ),
            ("src/a:b.rs", "M", Some(12), Some(3))
        );
        assert_eq!(
            (
                files[1].path.as_str(),
                files[1].old_path.as_deref(),
                files[1].status.as_str(),
                files[1].additions,
                files[1].deletions
            ),
            ("new name.txt", Some("old name.txt"), "R", Some(4), Some(1))
        );
        assert_eq!(
            (
                files[2].path.as_str(),
                files[2].status.as_str(),
                files[2].additions,
                files[2].deletions
            ),
            ("bin.dat", "A", None, None)
        );
        assert!(parse_raw_and_numstat(b"").is_empty());
    }
}
