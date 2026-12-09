//! The working tree's status: changed files, line counts, nested repos, the operation under way.

use super::{
    both, command, files_command, git_dirs, is_binary, operation_in, publish_config_in,
    publish_remote_among, push_target_as, read_regular, remote_urls, run, run_text, worktrees,
    ConfigList, GitDirs, PushTarget, MAX_TEXT_BYTES, PREPARED,
};
use crate::process::exec;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Line counts are a nicety: after a mass reformat `diff --numstat` can take longer than the rest
/// of status together, and status then comes back without them rather than not at all.
const NUMSTAT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    pub old_path: Option<String>,
    /// One of M A D R C T U ? (U = conflicted, ? = untracked)
    pub status: String,
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    /// Content identity for "viewed" marks: the index blob for staged entries, size+mtime
    /// for the working tree (cheap, and changes on every write), the checked-out commit for a
    /// submodule whose commit moved.
    pub oid: Option<String>,
    /// An unstaged entry's index blob, what its change is against: a mixed reset moves it
    /// with neither the status letter nor the file changing.
    pub index_oid: Option<String>,
    /// For conflicts, git's two-letter code: UU both modified, AA both added,
    /// UD deleted by them, DU deleted by us, AU/UA added by one side, DD both deleted.
    pub conflict: Option<String>,
    /// "100644 → 100755" when the mode changed (chmod +x), which the text diff doesn't show.
    pub mode: Option<String>,
    /// A submodule's unstaged entry: porcelain v2's `S<c><m><u>` (its commit moved, tracked
    /// changes, untracked files inside it, each a letter or `.`).
    pub submodule: Option<String>,
    /// Untracked entries that are another repository's root. This repo's own linked
    /// worktrees are left out of status: the worktree picker reaches them.
    pub nested: Option<Nested>,
}

impl FileChange {
    /// An untracked folder listed as one entry (status.showUntrackedFiles=normal, see
    /// `is_untracked_folder`), not a nested repository: no diff of its own, staged whole.
    pub fn untracked_folder(&self) -> bool {
        self.status == "?" && self.nested.is_none() && self.path.ends_with('/')
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Nested {
    /// Absolute path of the nested repository.
    pub path: String,
}

/// A merge, rebase, cherry-pick or revert that stopped and waits for the user.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    /// "merge" | "rebase" | "cherry-pick" | "revert"
    pub kind: String,
    /// Branch being rebased, or what is being merged in (from MERGE_MSG).
    pub subject: Option<String>,
    /// Rebase progress (1-based step of total).
    pub step: Option<u32>,
    pub total: Option<u32>,
    /// A rebase stopped on the commit a split took apart, for its pieces to be committed.
    pub split: bool,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatus {
    pub root: String,
    pub branch: Option<String>,
    /// HEAD's first 7 digits; `head_oid` has them all.
    pub head: Option<String>,
    pub head_oid: Option<String>,
    pub upstream: Option<String>,
    /// A checked-out pull request's number (`#7`) when the branch follows its
    /// `refs/pull/<n>/head`, which git names no upstream for.
    pub follows: Option<String>,
    /// The upstream is configured but isn't there: deleted on the remote and pruned, or never
    /// pushed (a clone of an empty repo). git prints no ahead/behind for it then.
    pub upstream_gone: bool,
    pub ahead: u32,
    pub behind: u32,
    /// Where `git push` sends this branch, which a fork can set apart from where it pulls
    /// (`remote.pushDefault`): pull from upstream/dev, push to origin/dev.
    pub push: Option<PushTarget>,
    /// Configured remotes, to pick where an unpublished branch goes.
    pub remotes: Vec<String>,
    /// Origin's URL (null: no origin, or none with a URL): after a `git remote set-url` the GitHub
    /// views read another repository. Left out when git couldn't say, which isn't "no origin".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Option<String>>,
    /// Where Publish sends a branch with no upstream; None when that's the user's choice.
    pub publish: Option<String>,
    /// origin's page on GitHub, from `origin` (commands::changes::status); None off github.com.
    /// Left out with `origin`, when git couldn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<Option<String>>,
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    pub conflicted: Vec<FileChange>,
    pub operation: Option<Operation>,
    /// Set while git has left a message for the next commit, which `commit_template` reads, and
    /// changes with it: the message files' sizes and mtimes.
    pub prepared_message: Option<String>,
    /// The user's status.showUntrackedFiles=no keeps untracked files out of `unstaged`.
    pub untracked_hidden: bool,
}

const UNTRACKED_ALL: &str = "--untracked-files=all";
const UNTRACKED_NORMAL: &str = "--untracked-files=normal";
const UNTRACKED_NO: &str = "--untracked-files=no";

/// The mode each repo's last status ran with.
fn untracked_modes() -> &'static std::sync::Mutex<HashMap<PathBuf, &'static str>> {
    static MODES: OnceLock<std::sync::Mutex<HashMap<PathBuf, &'static str>>> = OnceLock::new();
    MODES.get_or_init(Default::default)
}

/// status.showUntrackedFiles, which monorepos set to skip the walk. Unset (git's own default
/// would be `normal`) or a value git refuses: every file, one by one.
fn untracked_mode(config: &ConfigList) -> &'static str {
    let key = "status.showuntrackedfiles";
    match config.value(key).map(|v| v.to_ascii_lowercase()).as_deref() {
        Some("normal") => UNTRACKED_NORMAL,
        Some("all") => UNTRACKED_ALL,
        _ => match config.bool(key) {
            Some(false) => UNTRACKED_NO,
            Some(true) => UNTRACKED_NORMAL,
            None => UNTRACKED_ALL,
        },
    }
}

/// In `normal` mode a folder holding one of this repo's worktrees (`.claude/` holding an
/// agent's) is listed for the worktree alone. Listed file by file instead, as in `all` mode,
/// the worktree drops out and only the folder's own files stay.
fn list_worktree_folders(repo: &Path, records: &mut Vec<String>) {
    let folders: Vec<&str> = records
        .iter()
        .filter_map(|r| r.strip_prefix("? "))
        .filter(|p| is_untracked_folder(repo, p))
        .collect();
    if folders.is_empty() {
        return;
    }
    let Ok(list) = worktrees(repo) else { return };
    let real = |p: &Path| p.canonicalize().ok();
    let trees: Vec<PathBuf> = list
        .iter()
        .filter_map(|w| real(Path::new(&w.path)))
        .collect();
    let holding: Vec<String> = folders
        .into_iter()
        .filter(|f| real(&repo.join(f)).is_some_and(|d| trees.iter().any(|t| t.starts_with(&d))))
        .map(str::to_string)
        .collect();
    if holding.is_empty() {
        return;
    }
    let mut args = vec!["status", "--porcelain=v2", "-z", UNTRACKED_ALL, "--"];
    args.extend(holding.iter().map(String::as_str));
    let Ok(raw) = run_text(repo, &args) else {
        return;
    };
    records.retain(|r| {
        r.strip_prefix("? ")
            .is_none_or(|p| !holding.iter().any(|h| h == p))
    });
    records.extend(
        raw.split('\0')
            .filter(|r| r.starts_with("? "))
            .map(str::to_string),
    );
}

/// An untracked folder git listed as one entry (`dir/`), which it does only in `normal` mode;
/// a nested repository's root is listed so in every mode.
pub fn is_untracked_folder(repo: &Path, path: &str) -> bool {
    path.ends_with('/') && !is_nested_repo(repo, path)
}

pub(crate) fn change(path: &str, old_path: Option<&str>, status: char) -> FileChange {
    FileChange {
        path: path.to_string(),
        old_path: old_path.map(str::to_string),
        status: status.to_string(),
        additions: None,
        deletions: None,
        oid: None,
        index_oid: None,
        conflict: None,
        mode: None,
        submodule: None,
        nested: None,
    }
}

/// Parses `--numstat -z` into path -> (additions, deletions). Binary files report `-`.
/// Counts per path of `--numstat -z`; a path listed again (an mbox's commits) adds up.
pub(crate) fn parse_numstat(raw: &[u8]) -> HashMap<String, (Option<u32>, Option<u32>)> {
    let mut map = HashMap::new();
    let mut tokens = raw
        .split(|b| *b == 0)
        .map(|t| String::from_utf8_lossy(t).into_owned());
    while let Some(tok) = tokens.next() {
        let mut fields = tok.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        // Renames leave the path field empty and put old\0new in the next two tokens.
        let path = if path.is_empty() {
            tokens.next();
            match tokens.next() {
                Some(p) => p,
                None => break,
            }
        } else {
            path.to_string()
        };
        let (a, d): (Option<u32>, Option<u32>) = (a.parse().ok(), d.parse().ok());
        map.entry(path)
            .and_modify(|(x, y): &mut (Option<u32>, Option<u32>)| {
                *x = x.zip(a).map(|(x, a)| x + a);
                *y = y.zip(d).map(|(y, d)| y + d);
            })
            .or_insert((a, d));
    }
    map
}

pub(super) fn apply_numstat(
    list: &mut [FileChange],
    stats: &HashMap<String, (Option<u32>, Option<u32>)>,
) {
    for f in list {
        if let Some((a, d)) = stats.get(&f.path) {
            f.additions = *a;
            f.deletions = *d;
        }
    }
}

/// What one status may read to count lines of untracked files not counted before. A big
/// generated folder shows `?` for the rest instead of stalling the refresh; each refresh
/// counts more of it, as counts are cached.
pub(super) struct CountBudget {
    files: usize,
    bytes: u64,
}

impl Default for CountBudget {
    fn default() -> Self {
        CountBudget {
            files: 2_000,
            bytes: 64 << 20,
        }
    }
}

/// Line count of an untracked file (None: binary or unreadable), or None when it's past
/// the budget. Status runs on every change on disk, so counts are cached by size and mtime:
/// a big untracked folder is read once, not on each refresh.
#[cfg(test)]
fn count_lines(repo: &Path, rel: &str, budget: &mut CountBudget) -> Option<Option<u32>> {
    count_lines_and_oid(repo, rel, budget).0
}

/// `count_lines` together with the file's `disk_oid`, reusing the same `metadata` stat.
pub(super) fn count_lines_and_oid(
    repo: &Path,
    rel: &str,
    budget: &mut CountBudget,
) -> (Option<Option<u32>>, Option<String>) {
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<std::sync::Mutex<HashMap<Key, Option<u32>>>> = OnceLock::new();
    let path = repo.join(rel);
    let Ok(meta) = std::fs::metadata(&path) else {
        return (Some(None), None);
    };
    let oid = Some(meta_oid(&meta));
    let key = (path, meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(Default::default);
    if let Some(n) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return (Some(*n), oid);
    }
    // Past MAX_TEXT_BYTES nothing is read.
    let cost = if meta.len() > MAX_TEXT_BYTES as u64 {
        0
    } else {
        meta.len()
    };
    if budget.files == 0 || cost > budget.bytes {
        return (None, oid);
    }
    budget.files -= 1;
    budget.bytes -= cost;
    let Ok(Some(bytes)) = read_regular(&key.0) else {
        return (Some(None), oid);
    };
    let n = (!is_binary(&bytes)).then(|| {
        let n = bytes.iter().filter(|b| **b == b'\n').count();
        let trailing = !bytes.is_empty() && *bytes.last().unwrap() != b'\n';
        (n + trailing as usize) as u32
    });
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    // Stale keys (old mtimes) pile up as files change; start over rather than track them.
    if cache.len() > 50_000 {
        cache.clear();
    }
    cache.insert(key, n);
    (Some(n), oid)
}

pub fn status(repo: &Path) -> Result<RepoStatus, String> {
    status_in(repo, git_dirs(repo).as_ref())
}

/// `status` with the repo's git dirs known (the open repo's are kept: api::changes::status).
pub(crate) fn status_in(repo: &Path, dirs: Option<&GitDirs>) -> Result<RepoStatus, String> {
    let args = |untracked| ["status", "--porcelain=v2", "-z", "--branch", untracked];
    // The config is read alongside status, so status goes with the mode it had last time and
    // runs again only when that changed (the first refresh of a repo that sets it, an edit).
    let last = untracked_modes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(repo)
        .copied();
    let guess = last.unwrap_or(UNTRACKED_ALL);
    let (raw, config) = both(|| run(repo, &args(guess)), || ConfigList::read(repo));
    let config = config.ok();
    let mode = config.as_ref().map_or(guess, untracked_mode);
    untracked_modes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(repo.to_path_buf(), mode);
    let raw = if mode == guess {
        raw?
    } else {
        run(repo, &args(mode))?
    };
    let dir = dirs.map(|d| d.dir.as_path());
    let mut st = RepoStatus {
        root: repo.to_string_lossy().into_owned(),
        branch: None,
        head: None,
        head_oid: None,
        upstream: None,
        follows: None,
        upstream_gone: false,
        push: None,
        remotes: vec![],
        origin: None,
        publish: None,
        web_url: None,
        ahead: 0,
        behind: 0,
        staged: vec![],
        unstaged: vec![],
        conflicted: vec![],
        operation: dir.and_then(operation_in),
        prepared_message: dir.and_then(prepared_stamp),
        untracked_hidden: mode == UNTRACKED_NO,
    };

    let mut nested_roots = std::collections::HashSet::new();
    let mut dot_git_cache: HashMap<PathBuf, bool> = HashMap::new();
    let mut budget = CountBudget::default();
    let mut records: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|t| String::from_utf8_lossy(t).into_owned())
        .collect();
    if mode == UNTRACKED_NORMAL {
        list_worktree_folders(repo, &mut records);
    }
    let mut records = records.into_iter();
    while let Some(rec) = records.next() {
        if let Some(h) = rec.strip_prefix("# ") {
            let (key, val) = h.split_once(' ').unwrap_or((h, ""));
            match key {
                "branch.oid" if val != "(initial)" => {
                    st.head = Some(val.chars().take(7).collect());
                    st.head_oid = Some(val.to_string());
                }
                "branch.head" if val != "(detached)" => st.branch = Some(val.to_string()),
                "branch.upstream" => {
                    st.upstream = Some(val.to_string());
                    // Until branch.ab follows, which git leaves out for a gone upstream.
                    st.upstream_gone = true;
                }
                "branch.ab" => {
                    st.upstream_gone = false;
                    for part in val.split(' ') {
                        if let Some(n) = part.strip_prefix('+') {
                            st.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = part.strip_prefix('-') {
                            st.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let kind = rec.chars().next().unwrap_or(' ');
        match kind {
            '1' | '2' => {
                // 1 XY sub mH mI mW hH hI path  |  2 XY sub mH mI mW hH hI Xscore path \0 orig
                let fields: Vec<&str> = rec.splitn(if kind == '1' { 9 } else { 10 }, ' ').collect();
                let Some(path) = fields.last() else { continue };
                let orig = if kind == '2' { records.next() } else { None };
                let xy: Vec<char> = fields.get(1).copied().unwrap_or("..").chars().collect();
                let (x, y) = (xy[0], xy[1]);
                if x != '.' {
                    let mut f = change(path, orig.as_deref(), x);
                    f.oid = fields.get(7).map(|h| h.to_string());
                    f.mode = mode_change(&fields, 3, 4);
                    st.staged.push(f);
                }
                if y != '.' {
                    // In the worktree the rename is already recorded in the index, so show it as M.
                    let mut f = change(path, None, y);
                    f.index_oid = fields.get(7).map(|h| h.to_string());
                    f.mode = mode_change(&fields, 4, 5);
                    f.submodule = fields
                        .get(2)
                        .filter(|s| s.starts_with('S'))
                        .map(|s| s.to_string());
                    if new_gitlink(&fields) {
                        f.nested = Some(nested(repo, path));
                    }
                    st.unstaged.push(f);
                }
            }
            'u' => {
                // u XY sub m1 m2 m3 mW h1 h2 h3 path
                let fields: Vec<&str> = rec.splitn(11, ' ').collect();
                if let Some(path) = fields.last() {
                    let mut f = change(path, None, 'U');
                    f.conflict = fields.get(1).map(|xy| xy.to_string());
                    st.conflicted.push(f);
                }
            }
            '?' => {
                let path = &rec[2..];
                let mut f = change(path, None, '?');
                if is_untracked_folder(repo, path) {
                    // `normal` mode: one entry for a folder git didn't list file by file.
                } else if let Some(root) =
                    untracked_nested_root_cached(repo, path, &mut dot_git_cache)
                {
                    // Files of a broken worktree collapse into one entry for its folder.
                    if !nested_roots.insert(root.clone()) {
                        continue;
                    }
                    f.path = format!("{root}/");
                    f.nested = Some(nested(repo, &root));
                } else {
                    let (counted, oid) = count_lines_and_oid(repo, path, &mut budget);
                    if let Some(n) = counted {
                        f.additions = n;
                        f.deletions = Some(0);
                    }
                    f.oid = oid;
                }
                st.unstaged.push(f);
            }
            _ => {}
        }
    }

    for f in &mut st.unstaged {
        if f.oid.is_some() {
            continue;
        }
        // A submodule's folder keeps its size and mtime while its checkout moves between commits.
        let moved = f.submodule.as_deref().is_some_and(|s| s.starts_with("SC"));
        f.oid = moved
            .then(|| run_text(&repo.join(&f.path), &["rev-parse", "HEAD"]).ok())
            .flatten()
            .map(|h| h.trim().to_string())
            .or_else(|| disk_oid(repo, &f.path));
    }
    // `remote -v` where the list can't stand in for it.
    let remotes = config
        .as_ref()
        .and_then(ConfigList::remote_urls)
        .map_or_else(|| remote_urls(repo), Ok);
    if let Ok(remotes) = remotes {
        let origin = remotes.iter().find(|(name, _)| name == "origin");
        st.origin = Some(origin.and_then(|(_, url)| url.clone()));
        st.remotes = remotes.into_iter().map(|(name, _)| name).collect();
    }
    if st.branch.is_some() && !st.remotes.is_empty() && (st.upstream.is_none() || st.upstream_gone)
    {
        let config = config
            .as_ref()
            .map(|c| publish_config_in(c, st.branch.as_deref()))
            .unwrap_or_default();
        if st.upstream.is_none() {
            st.follows = config
                .merge
                .as_deref()
                .and_then(|m| m.strip_prefix("refs/pull/")?.strip_suffix("/head"))
                .map(|n| format!("#{n}"));
        }
        if st.follows.is_none() {
            st.publish = publish_remote_among(&st.remotes, &config).ok();
        }
    }
    if st.unstaged.iter().any(|f| f.nested.is_some()) {
        drop_worktrees(repo, &mut st.unstaged);
    }
    // None of these three waits on another.
    let mode = config.as_ref().and_then(|c| c.value("push.default"));
    let (branch, unstaged, staged) = (&st.branch, &mut st.unstaged, &mut st.staged);
    let (push, ()) = both(
        || branch.as_ref().and_then(|b| push_target_as(repo, b, mode)),
        || {
            both(
                || line_counts(repo, &["diff", "--numstat", "-z"], unstaged),
                || line_counts(repo, &["diff", "--cached", "--numstat", "-z", "-M"], staged),
            );
        },
    );
    st.push = push;
    Ok(st)
}

/// Counts `list`'s lines with `args` (a `diff --numstat`); nothing tracked to count, no git call.
fn line_counts(repo: &Path, args: &[&str], list: &mut [FileChange]) {
    if !list.iter().any(|f| f.status != "?") {
        return;
    }
    let cmd = command(repo, args);
    if let Ok(out) = exec(cmd, "git diff", &[], None, Some(NUMSTAT_TIMEOUT)) {
        apply_numstat(list, &parse_numstat(&out));
    }
}

/// "mA → mB" for a split porcelain v2 record's modes at `from` and `to` (mH 3, mI 4, mW 5)
/// when they differ; not for a side that has no file (000000), whose status says so.
fn mode_change(fields: &[&str], from: usize, to: usize) -> Option<String> {
    let (a, b) = (*fields.get(from)?, *fields.get(to)?);
    (a != b && a != "000000" && b != "000000").then(|| format!("{a} → {b}"))
}

/// `prepared_message` for git dir `dir`: an empty message file counts as none, as in `commit_template`.
fn prepared_stamp(dir: &Path) -> Option<String> {
    let stamps: Vec<String> = PREPARED
        .iter()
        .filter_map(|f| disk_oid(dir, f))
        .filter(|s| !s.starts_with("0:"))
        .collect();
    (!stamps.is_empty()).then(|| stamps.join(" "))
}

/// A working-tree file's `oid`: its size and mtime, None once it's gone.
pub(super) fn disk_oid(repo: &Path, path: &str) -> Option<String> {
    let meta = std::fs::metadata(repo.join(path)).ok()?;
    Some(meta_oid(&meta))
}

fn meta_oid(meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{}:{mtime}", meta.len())
}

/// With `--untracked-files=all` git lists a directory only when it is another repository's
/// root, which it won't descend into. The `.git` check confirms it.
pub(super) fn is_nested_repo(repo: &Path, path: &str) -> bool {
    path.ends_with('/') && repo.join(path).join(".git").exists()
}

/// Root of the nested repository an untracked path is, or lies in. The second case is a
/// worktree whose `.git` link broke (e.g. the main repo moved): git then lists its files
/// one by one as if they were ours, and `git worktree repair` would reconnect it.
pub(super) fn untracked_nested_root(repo: &Path, path: &str) -> Option<String> {
    if is_nested_repo(repo, path) {
        return Some(path.trim_end_matches('/').to_string());
    }
    Path::new(path)
        .ancestors()
        .skip(1)
        .filter(|a| !a.as_os_str().is_empty() && repo.join(a).join(".git").exists())
        .last()
        .map(|a| a.to_string_lossy().into_owned())
}

/// `untracked_nested_root` with ancestor `.git` checks memoized across a batch of untracked paths.
pub(super) fn untracked_nested_root_cached(
    repo: &Path,
    path: &str,
    cache: &mut HashMap<PathBuf, bool>,
) -> Option<String> {
    if is_nested_repo(repo, path) {
        return Some(path.trim_end_matches('/').to_string());
    }
    let mut found = None;
    for ancestor in Path::new(path).ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let has_git = if let Some(&v) = cache.get(ancestor) {
            v
        } else {
            let v = repo.join(ancestor).join(".git").exists();
            cache.insert(ancestor.to_path_buf(), v);
            v
        };
        if has_git {
            found = Some(ancestor);
        }
    }
    found.map(|a| a.to_string_lossy().into_owned())
}

/// A tracked path that became a repository with commits shows as a type change to a gitlink
/// (mode 160000); `git add` would record it. A submodule already has one in the index.
/// `fields` is a split porcelain v2 `1`/`2` record: mI at 4, mW at 5.
pub(super) fn new_gitlink(fields: &[&str]) -> bool {
    fields.get(5) == Some(&"160000") && fields.get(4) != Some(&"160000")
}

fn nested(repo: &Path, rel: &str) -> Nested {
    Nested {
        path: repo.join(rel).to_string_lossy().into(),
    }
}

/// Removes this repo's own linked worktrees, keeping unrelated nested repositories. A worktree
/// whose link broke (the repo moved) no longer matches its listed path, so it stays visible.
fn drop_worktrees(repo: &Path, files: &mut Vec<FileChange>) {
    let Ok(list) = worktrees(repo) else { return };
    let real = |p: &str| Path::new(p).canonicalize().ok();
    let known: Vec<_> = list.iter().filter_map(|w| real(&w.path)).collect();
    files.retain(|f| {
        f.nested
            .as_ref()
            .and_then(|n| real(&n.path))
            .is_none_or(|here| !known.contains(&here))
    });
}

/// Returns the subset of `paths` that .gitignore excludes.
pub fn ignored(repo: &Path, paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return vec![];
    }
    let input = paths.join("\0");
    // Exit code 1 just means "nothing ignored". These paths come from our own directory
    // listing, and literal pathspecs would break the trailing "/" that marks directories.
    let mut cmd = files_command(repo, &["check-ignore", "-z", "--stdin"]);
    cmd.env("GIT_LITERAL_PATHSPECS", "0");
    exec(cmd, "git check-ignore", &[1], Some(input.as_bytes()), None)
        .map(|raw| {
            raw.split(|b| *b == 0)
                .filter(|t| !t.is_empty())
                .map(|t| String::from_utf8_lossy(t).trim_end_matches('/').to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn line_counts_stop_at_the_budget() {
        // Counting reads the disk only, so any folder does.
        let repo =
            std::env::temp_dir().join(format!("gitviber-test-budget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&repo);
        fs::create_dir_all(&repo).unwrap();
        for i in 0..3 {
            fs::write(repo.join(format!("f{i}.txt")), "a\nb\n").unwrap();
        }
        let mut budget = CountBudget {
            files: 2,
            bytes: u64::MAX,
        };
        let got: Vec<_> = (0..3)
            .map(|i| count_lines(&repo, &format!("f{i}.txt"), &mut budget))
            .collect();
        assert_eq!(got, [Some(Some(2)), Some(Some(2)), None]);
        // Counted once, they cost nothing on the next refresh.
        let mut none = CountBudget { files: 0, bytes: 0 };
        assert_eq!(count_lines(&repo, "f1.txt", &mut none), Some(Some(2)));
        let _ = fs::remove_dir_all(&repo);
    }
}
