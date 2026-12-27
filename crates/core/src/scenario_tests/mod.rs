//! End-to-end git scenarios against real repositories and a local bare "remote".

mod branches;
mod changes;
mod clean_up;
mod commits;
mod compare;
mod compare_edges;
mod content;
mod conversations;
// `sh` recorders stand in for the credential helper and askpass.
#[cfg(unix)]
mod github_token;
mod history;
mod history_more;
mod journal;
mod lines;
mod main_back;
mod main_back_edges;
mod obsidian;
// A `sh` recorder stands in for the editor.
#[cfg(unix)]
mod open_in;
mod operations;
mod patch;
mod patch_edges;
mod pr_checkout;
mod refresh;
mod review;
mod rewrite;
mod search;
// zsh on a pty.
#[cfg(unix)]
mod shell_marks;
// zsh and bash with the integration.
#[cfg(unix)]
mod shell_path;
mod stash;
mod stash_edges;
mod suggest;
mod suggest_changes;
mod suggest_guide;
mod sync;
mod terminal_links;
mod watcher;
mod worktrees;

use crate::journal::{Action, Journal, Mode};
use crate::network::Net;
use crate::{fs as vfs, git::*};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gitviber-scn-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Sandbox(dir)
    }
    fn path(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
    /// A bare origin with one commit on main, plus `n` clones.
    fn remote_with_clones(&self, n: usize) -> Vec<PathBuf> {
        let origin = self.path("origin.git");
        run(
            &self.0,
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        )
        .unwrap();
        let seed = self.clone_of("seed");
        write_commit(&seed, "a.txt", "one\ntwo\nthree\n", "base");
        run(&seed, &["push", "-q", "-u", "origin", "main"]).unwrap();
        (0..n).map(|i| self.clone_of(&format!("c{i}"))).collect()
    }
    fn clone_of(&self, name: &str) -> PathBuf {
        let dir = self.path(name);
        run(
            &self.0,
            &[
                "clone",
                "-q",
                self.path("origin.git").to_str().unwrap(),
                dir.to_str().unwrap(),
            ],
        )
        .unwrap();
        identity(&dir);
        dir
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Clean up as the command runs it: the worktrees, then their branches (journaled there).
fn clean_up_worktrees(repo: &Path, list: &[CleanUp]) -> CleanedUp {
    let (mut out, branches) = remove_merged_worktrees(repo, list);
    delete_merged_branches(repo, &mut out, branches);
    out
}

/// Who commits, nothing signed, and no `git maintenance` started after each commit, written into
/// the config file itself: a `git config` run per key, for every repository, added up.
fn identity(repo: &Path) {
    let set = [
        ("user", "name", "T"),
        ("user", "email", "t@example.com"),
        ("commit", "gpgsign", "false"),
        ("pull", "rebase", "false"),
        ("maintenance", "auto", "false"),
    ];
    let config = repo.join(".git/config");
    let Ok(mut text) = fs::read_to_string(&config) else {
        // A submodule's checkout, whose `.git` is a file.
        for (section, key, value) in set {
            run(repo, &["config", &format!("{section}.{key}"), value]).unwrap();
        }
        return;
    };
    for (section, key, value) in set {
        text += &format!("[{section}]\n\t{key} = {value}\n");
    }
    fs::write(&config, text).unwrap();
}

fn init(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    run(dir, &["init", "-q", "-b", "main"]).unwrap();
    identity(dir);
}

/// Setup, so plain git: the app's `stage` and `commit` run six processes where two do, and have
/// tests of their own.
fn write_commit(repo: &Path, path: &str, content: &str, msg: &str) {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(repo.join(parent)).unwrap();
    }
    fs::write(repo.join(path), content).unwrap();
    run(repo, &["add", "-A", "--", path]).unwrap();
    run(repo, &["commit", "-q", "-m", msg]).unwrap();
}

/// Commits `files` on top of `branch` (`from` a commit) through `git fast-import`: for tests
/// that need thousands, which writing and adding one by one made slow. The working tree stays.
fn import_files(
    repo: &Path,
    branch: &str,
    from: &str,
    files: impl Iterator<Item = (String, String)>,
) {
    let mut stream = format!(
        "commit refs/heads/{branch}\ncommitter T <t@example.com> 1700000000 +0000\ndata 4\nmany\nfrom {from}\n"
    );
    for (path, content) in files {
        stream += &format!(
            "M 100644 inline {path}\ndata {}\n{content}\n",
            content.len()
        );
    }
    run_with(
        repo,
        &["fast-import", "--quiet"],
        &[],
        Some(stream.as_bytes()),
    )
    .unwrap();
}

const AMEND: CommitOptions = CommitOptions {
    amend: true,
    sign_off: false,
    no_verify: false,
    co_authors: Vec::new(),
};

/// A repo with an agent-style worktree inside it (.claude/worktrees/agent), a detached one
/// next to it, and one whose folder was deleted (prunable).
fn repo_with_worktrees(sb: &Sandbox) -> PathBuf {
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let add = |args: &[&str]| {
        let mut all = vec!["worktree", "add", "-q"];
        all.extend(args);
        run(&r, &all).unwrap();
    };
    add(&["-b", "agent", ".claude/worktrees/agent"]);
    add(&["--detach", sb.path("det").to_str().unwrap()]);
    add(&["-b", "gone", sb.path("gone").to_str().unwrap()]);
    fs::remove_dir_all(sb.path("gone")).unwrap();
    r
}

fn git_url(repo: &Path) -> String {
    git_url_of(repo, "origin")
}

fn git_url_of(repo: &Path, remote: &str) -> String {
    let out = run(repo, &["remote", "get-url", remote]).unwrap();
    String::from_utf8_lossy(&out).trim().to_string()
}

fn same_dir(a: &str, b: &Path) -> bool {
    Path::new(a)
        .canonicalize()
        .is_ok_and(|a| a == b.canonicalize().unwrap())
}

/// `r` with a submodule at `sub` (its `.git` is a file pointing into .git/modules/).
fn repo_with_submodule(sb: &Sandbox) -> PathBuf {
    let lib = sb.path("lib");
    init(&lib);
    write_commit(&lib, "l.txt", "l\n", "lib");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let url = lib.to_str().unwrap();
    let add = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        url,
        "sub",
    ];
    run(&r, &add).unwrap();
    // A clone made by git, not `clone_of`: without its own identity a commit in it
    // fails where the machine has none (the Linux CI runner).
    identity(&r.join("sub"));
    commit(&r, "add sub", &CommitOptions::default(), &Net::default()).unwrap();
    r
}

fn rev(repo: &Path, spec: &str) -> String {
    run_text(repo, &["rev-parse", spec])
        .unwrap()
        .trim()
        .to_string()
}

fn exists(repo: &Path, branch: &str) -> bool {
    let full = format!("refs/heads/{branch}");
    run(repo, &["rev-parse", "--verify", "-q", &full]).is_ok()
}

fn on_branch(repo: &Path) -> String {
    run_text(repo, &["symbolic-ref", "--short", "HEAD"])
        .unwrap()
        .trim()
        .to_string()
}

/// Undo (`forward` false) or redo the next entry.
fn step(j: &Journal, repo: &Path, forward: bool) -> Result<(), String> {
    j.step(repo, forward, None, &Mutex::new(())).map(|_| ())
}
