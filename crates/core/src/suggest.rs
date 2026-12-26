//! Commit messages, pull request descriptions and guided reviews from the user's own agent CLI
//! (`claude -p`, `codex exec`, …).
//! GitViber itself sends nothing anywhere: it runs the command the user picked, in the repo,
//! with the prompt and the diff on stdin. Where that goes is up to the command.

mod agy;
mod manifest;

use crate::scratch::ScratchDir;
use crate::{git, process};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Enough for a focused change; past it the model gets the file list and the start of the diff.
pub const MAX_DIFF: usize = 100 * 1024;
const TIMEOUT: Duration = Duration::from_secs(90);
/// An agent's task can think for minutes, and has a Stop button.
const TASK_TIMEOUT: Duration = Duration::from_secs(600);
/// Rewriting an agent's instructions: longer than a commit message, and also stoppable.
const DRAFT_TIMEOUT: Duration = Duration::from_secs(300);
/// A guide is a much longer answer than a commit message: a section per part of the change.
/// An agent reading a big change's patch file takes longer: a second more per 4 KB of it, up to
/// MAX_GUIDE_TIMEOUT.
const GUIDE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_GUIDE_TIMEOUT: Duration = Duration::from_secs(600);
/// What a guide's prompt gets of the change, its file list included: about 100k tokens, room
/// in any current model's context for the answer and for what an agent reads besides.
pub const MAX_GUIDE_INPUT: usize = 400 * 1024;
/// A pull request's commit subjects past this many go: the newest are kept, and room for the diff.
const MAX_SUBJECTS: usize = 200;
/// The file list kept whole past MAX_DIFF, when it alone is: about 3,000 files.
const MAX_LIST: usize = 2 * MAX_DIFF;
/// No answer asked for comes near this; past it the command is reading something back to us.
const MAX_OUTPUT: usize = 1024 * 1024;
/// How every diff sent is written: no colors or external tools, renames found.
const DIFF_OPTS: [&str; 3] = ["--no-color", "--no-ext-diff", "-M"];
/// A file list ahead of the patch, with whole paths: git shortens them to fit 80 columns.
const WITH_STAT: [&str; 3] = ["--patch-with-stat", "--stat=1000", "--stat-graph-width=20"];
pub const CANCELLED: &str = "cancelled";

/// The process groups of the commands running now: their own loops stop them on a cancel or a
/// timeout, but those loops end with the app, and the commands would run on.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// A running command's group in RUNNING while it's there.
struct Registered(u32);

impl Registered {
    fn new(group: u32) -> Self {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(group);
        Registered(group)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|g| *g != self.0);
    }
}

/// Kills every suggestion's command still running and everything each started, now: for
/// quitting. Their runs end with "failed with a signal".
pub fn kill_all() {
    let groups = std::mem::take(&mut *RUNNING.lock().unwrap_or_else(|e| e.into_inner()));
    #[cfg(unix)]
    for group in groups {
        let group = group as libc::pid_t;
        // 0 is our own group, 1 init's; neither is ever a command's.
        if group > 1 && group != unsafe { libc::getpgrp() } {
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
    #[cfg(not(unix))]
    let _ = groups;
}

/// What the commit would contain, as the commit button decides it.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Staged,
    /// Nothing staged: "Commit all" stages every change, untracked files too.
    All,
    /// HEAD's own changes plus whatever is staged, from HEAD's parent.
    Amend,
}

/// Which suggestion a run is for: the commit box's, the pull request dialog's, a guided review's
/// and its risks' run side by side.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Message,
    Pull,
    Guide,
    Risks,
}

/// The run in progress of each kind, so Cancel (or starting another of that kind) can stop it.
#[derive(Default)]
pub struct Suggester {
    message: Mutex<Option<Arc<AtomicBool>>>,
    pull: Mutex<Option<Arc<AtomicBool>>>,
    guide: Mutex<Option<Arc<AtomicBool>>>,
    risks: Mutex<Option<Arc<AtomicBool>>>,
}

impl Suggester {
    fn slot(&self, kind: Kind) -> MutexGuard<'_, Option<Arc<AtomicBool>>> {
        match kind {
            Kind::Message => &self.message,
            Kind::Pull => &self.pull,
            Kind::Guide => &self.guide,
            Kind::Risks => &self.risks,
        }
        .lock()
        .unwrap()
    }

    pub fn start(&self, kind: Kind) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Some(old) = self.slot(kind).replace(flag.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        flag
    }

    pub fn finish(&self, kind: Kind, flag: &Arc<AtomicBool>) {
        let mut cur = self.slot(kind);
        if cur.as_ref().is_some_and(|c| Arc::ptr_eq(c, flag)) {
            *cur = None;
        }
    }

    pub fn cancel(&self, kind: Kind) {
        if let Some(flag) = self.slot(kind).take() {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

/// `git diff` as sent: paths unquoted, as the app's own file lists have them, so the names the
/// model writes back match; none of the user's diff settings (PINS, an order file) shaping it,
/// so a guide's diffs line up with its file list.
fn pinned_diff(repo: &Path, args: &[&str]) -> Result<String, String> {
    let diff = ["-c", "core.quotePath=false", "diff", "-O/dev/null"];
    git::run_text(repo, &[&git::PINS[..], &diff, &DIFF_OPTS, args].concat())
}

/// `pinned_diff` with the file list first.
fn git_diff(repo: &Path, args: &[&str]) -> Result<String, String> {
    pinned_diff(repo, &[&WITH_STAT[..], args].concat())
}

/// The diff to describe, cut as `cut` does.
fn diff(repo: &Path, scope: Scope) -> Result<(String, Option<&'static str>), String> {
    let run = |args: &[&str]| git_diff(repo, args);
    let text = match scope {
        Scope::Staged => run(&["--cached"])?,
        Scope::Amend => {
            let base = git::parent_or_empty(repo, "HEAD")?;
            run(&["--cached", &base])?
        }
        Scope::All => {
            let mut text = run(&[])?;
            // `git diff` leaves out untracked files, which "Commit all" takes too.
            let list = git::run(repo, &["ls-files", "--others", "--exclude-standard", "-z"])?;
            let list = String::from_utf8_lossy(&list);
            // A trailing slash is a nested repository, which is never staged.
            for path in list
                .split('\0')
                .filter(|p| !p.is_empty() && !p.ends_with('/'))
            {
                if text.len() > MAX_DIFF {
                    break;
                }
                let args = [
                    &["-c", "core.quotePath=false", "diff", "--no-index"],
                    &DIFF_OPTS[..],
                    &["--", "/dev/null", path],
                ]
                .concat();
                let out = git::run_with(repo, &args, &[1], None)?;
                text.push_str(&String::from_utf8_lossy(&out));
            }
            text
        }
    };
    if text.trim().is_empty() {
        return Err("There are no changes to describe.".into());
    }
    Ok(cut(text))
}

/// `text` cut to MAX_DIFF at a line end, and when it was, what of it is whole, for the prompt to
/// say. The file list ahead of the patch stays whole past MAX_DIFF, up to MAX_LIST.
fn cut(mut text: String) -> (String, Option<&'static str>) {
    if text.len() <= MAX_DIFF {
        return (text, None);
    }
    let list = stat_end(&text).filter(|&end| end <= MAX_LIST);
    let mut end = list.map_or(MAX_DIFF, |end| end.max(MAX_DIFF));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end = text[..end].rfind('\n').map_or(end, |i| i + 1);
    text.truncate(end);
    let whole = match list {
        Some(_) => "everything ahead of the patch, its file list included, is whole",
        None => "the file list ahead of the patch isn't whole either",
    };
    (text, Some(whole))
}

/// Where the first `--stat` list ends: after its " 3 files changed, …" line.
fn stat_end(text: &str) -> Option<usize> {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        at += line.len();
        let mut words = line.trim_start().split(' ');
        if line.starts_with(' ')
            && words.next().is_some_and(|n| n.parse::<u32>().is_ok())
            && matches!(words.next(), Some("file" | "files"))
            && words.next().is_some_and(|w| w.starts_with("changed"))
        {
            return Some(at);
        }
    }
    None
}

/// What a pull request from HEAD into `base` (a remote-tracking branch) brings: see
/// `range_input`, with the repository's PR template if it has one.
fn pull_input(repo: &Path, base: &str) -> Result<(String, Option<&'static str>), String> {
    git::check_pull_base(repo, base)?;
    let template = pull_template(repo, base).map(|t| {
        format!(
            "The repository's pull request template; follow its sections:\n{}\n\n",
            t.trim_end()
        )
    });
    range_input(repo, base, "HEAD", &template.unwrap_or_default())
}

/// What `to` brings over `from`: its commits' subjects, `extra`, then the diff from where it
/// left `from`, cut as `cut` does.
fn range_input(
    repo: &Path,
    from: &str,
    to: &str,
    extra: &str,
) -> Result<(String, Option<&'static str>), String> {
    let mut text = format!("{}\n\n{extra}", subjects(repo, from, to)?);
    text.push_str(&git_diff(repo, &[&format!("{from}...{to}"), "--"])?);
    Ok(cut(text))
}

/// The subjects of the commits `to` has over `from`, oldest first, under a heading.
fn subjects(repo: &Path, from: &str, to: &str) -> Result<String, String> {
    let range = format!("{from}..{to}");
    // One past the cap, to tell a branch of exactly MAX_SUBJECTS from a longer one.
    let n = format!("-n{}", MAX_SUBJECTS + 1);
    let subjects = git::run_text(
        repo,
        &["log", "--reverse", &n, "--format=- %s", &range, "--"],
    )?;
    let mut subjects: Vec<&str> = subjects.lines().collect();
    if subjects.is_empty() {
        return Err("This branch has no commits the base doesn't have.".into());
    }
    let heading = if subjects.len() > MAX_SUBJECTS {
        subjects.remove(0);
        format!("The newest {MAX_SUBJECTS} commits, oldest first:")
    } else {
        "Commits, oldest first:".to_string()
    };
    Ok(format!("{heading}\n{}", subjects.join("\n")))
}

/// What a guided review is of: a commit, HEAD's branch since it left `base` (a full ref), a
/// pull request's commits (fetched already) since its head left `base`, whatever HEAD is, or the
/// worktree's uncommitted changes.
#[derive(Deserialize)]
#[serde(tag = "of", rename_all = "lowercase")]
pub enum Target {
    Changes,
    Commit {
        sha: String,
    },
    Branch {
        base: String,
    },
    Pull {
        base: String,
        head: String,
        title: String,
    },
}

/// A guided review as the command wrote it, and the range it read: `base..head`, a commit's
/// parent (or the empty tree) and the commit, or the merge base and HEAD.
#[derive(Serialize, Debug)]
pub struct Guided {
    pub text: String,
    pub base: String,
    pub head: String,
    /// Uncommitted changes' `git::changes_stamp` as they were read, to tell when they've moved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
}

/// What a guide's agent gets besides its command line: arguments to add as they are (the
/// guide's JSON schema), and the CLI to let read the patch file outside the repository.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub reads: Option<Reads>,
}

/// CLIs that read only inside the repository until told of another folder: Claude Code, Codex and
/// Antigravity CLI (`--add-dir`) and opencode (`external_directory`, which `opencode run` rejects).
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Reads {
    Claude,
    Codex,
    Agy,
    Opencode,
}

/// What a guide covers: a commit from its first parent (or the empty tree), or the branch's
/// commits since it left its base (only what's committed, so `base..head` names it).
struct Range {
    /// As the view reads them back: a commit's `sha^`, or the merge base, and the head.
    base: String,
    head: String,
    /// The commit's message, or the branch's subjects.
    header: String,
    /// `base` and `head` as object ids, for the diff and the note.
    from: String,
    to: String,
    stamp: Option<String>,
}

fn guide_range(repo: &Path, target: &Target) -> Result<Range, String> {
    let oid = |rev: &str| {
        git::run_text(repo, &["rev-parse", "--verify", "-q", rev]).map(|s| s.trim().to_string())
    };
    match target {
        Target::Changes => {
            // Before the snapshot: an edit between the two marks the review outdated early, never
            // late.
            let stamp = git::changes_stamp(repo)?;
            let snap = git::reading(|| git::worktree_snapshot(repo))?;
            if snap.is_empty(repo)? {
                return Err(if snap.left_out.is_empty() {
                    "There are no uncommitted changes.".into()
                } else {
                    "The only changes are new files too big or too many to review, or nested repositories.".into()
                });
            }
            Ok(Range {
                base: snap.base.clone(),
                head: snap.tree.clone(),
                header: changes_header(repo, &snap),
                from: snap.base,
                to: snap.tree,
                stamp: Some(stamp),
            })
        }
        Target::Commit { sha } => {
            git::validate_rev(sha)?;
            let base = git::parent_or_empty(repo, sha)?;
            let message = git::run_text(repo, &["log", "-1", "--format=%B", sha, "--"])?;
            let header = format!("The commit's message:\n{}", message.trim_end());
            let (from, to) = (oid(&base)?, oid(sha)?);
            Ok(Range {
                base,
                head: sha.clone(),
                header,
                from,
                to,
                stamp: None,
            })
        }
        Target::Branch { base } => {
            let head = oid("HEAD").map_err(|_| "There are no commits yet.".to_string())?;
            let from = git::parted(repo, &head, base)?;
            let header = subjects(repo, &from, &head)?;
            Ok(Range {
                base: from.clone(),
                head: head.clone(),
                header,
                from,
                to: head,
                stamp: None,
            })
        }
        Target::Pull { base, head, title } => {
            git::validate_rev(base)?;
            git::validate_rev(head)?;
            let to = oid(head)?;
            let from = git::merge_base(repo, base, &to)?;
            let header = format!(
                "The pull request's title: {title}\n\n{}",
                subjects(repo, &from, &to)?
            );
            Ok(Range {
                base: from.clone(),
                head: to.clone(),
                header,
                from,
                to,
                stamp: None,
            })
        }
    }
}

/// What uncommitted changes are against, and what of them the review can't see.
fn changes_header(repo: &Path, snap: &git::Snapshot) -> String {
    let text = |args: &[&str]| {
        git::run_text(repo, args)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let branch = text(&["symbolic-ref", "--short", "-q", "HEAD"]);
    let on = if branch.is_empty() {
        String::new()
    } else {
        format!(" on the branch {branch}")
    };
    let against = if snap.born {
        let subject = text(&["log", "-1", "--format=%s", "HEAD", "--"]);
        format!("HEAD {} \"{subject}\"", crate::state::short(&snap.base))
    } else {
        "no commit yet, so every file is new".to_string()
    };
    let mut header = format!("Uncommitted changes in the worktree{on}, staged and not, new files included, against {against}.");
    if git::run(repo, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok() {
        header.push_str(
            " A merge is in progress: conflicted files are as they are on disk, markers and all.",
        );
    }
    if repo.join(".gitmodules").exists() {
        header.push_str(
            " A submodule shows only when its commit moved, not its own uncommitted edits.",
        );
    }
    if !snap.left_out.is_empty() {
        let left: Vec<&str> = snap.left_out.iter().map(String::as_str).collect();
        let shown = crate::state::some_of(&left, 20);
        header.push_str(&format!(
            " Left out, as new files too big or too many to read, or nested repositories: {shown}."
        ));
    }
    header
}

/// The prompt's input for a guide: the header, the list of changed files, and the diffs that fit;
/// with the note for the prompt and, when some diff isn't inline, the whole patch to put in a file.
struct GuideInput {
    base: String,
    head: String,
    stamp: Option<String>,
    text: String,
    note: String,
    patch: Option<String>,
    timeout: Duration,
}

/// What the prompt says of a guide's input, ahead of what its diffs are (one of the next three).
const LIST_NOTE: &str = "Below is what the change is (a commit's message, the branch's or pull request's commits, or the uncommitted changes), then a list of every changed file, a line each: its status letter, lines added and removed, its path (after \"←\", the path it was renamed from), tags, and after \"@@\" the functions or sections its changes are in";
const PREFIX_NOTE: &str = "; then the start of the patch, cut at a line's end.";
const SOME_NOTE: &str = "; then the whole diffs of the files not tagged [file only], [generated] or [binary] (binary files have none).";
const ALL_NOTE: &str = "; then every file's whole diff, except for [generated] and [binary] files.";
/// After those when there's a patch file: its range, its size in KB and PATCH, its path.
const PATCH_NOTE: &str = " The whole patch, `git diff {range}` ({size} KB), is in the file {patch}. If you can read files, read the diffs you need from it and open the repository's files for context, but never modify anything. If you can't, work from the list and the diffs here.";
/// The patch file's path in the note, unknown until it's written.
const PATCH: &str = "{patch}";

fn guide_input(repo: &Path, target: &Target) -> Result<GuideInput, String> {
    let Range {
        base,
        head,
        header,
        from,
        to,
        stamp,
    } = guide_range(repo, target)?;
    let files = git::range_files(repo, &from, &to)?;
    let patch = pinned_diff(repo, &[&from, &to, "--"])?;
    let m = manifest::build(&files, &patch, MAX_GUIDE_INPUT.saturating_sub(header.len()));
    let mut note = LIST_NOTE.to_string();
    note.push_str(if m.prefix {
        PREFIX_NOTE
    } else if m.file_only > 0 {
        SOME_NOTE
    } else {
        ALL_NOTE
    });
    if m.listed < files.len() {
        note.push_str(&format!(
            " The list stops after {} of the {} files, at {} KB.",
            m.listed,
            files.len(),
            manifest::MAX_LIST / 1024
        ));
    }
    let generated = files
        .iter()
        .any(|f| f.additions.is_some() && manifest::is_generated(&f.path));
    let patch = (m.prefix || m.file_only > 0 || generated).then(|| {
        note.push_str(
            &PATCH_NOTE
                .replace("{range}", &format!("{from} {to}"))
                .replace("{size}", &patch.len().div_ceil(1024).to_string()),
        );
        patch
    });
    let extra = Duration::from_secs((m.reading / 4096) as u64);
    let text = format!(
        "{header}\n\nChanged files ({}):\n{}\n\n{}",
        files.len(),
        m.list,
        m.inline
    );
    Ok(GuideInput {
        base,
        head,
        stamp,
        text,
        note,
        patch,
        timeout: (GUIDE_TIMEOUT + extra).min(MAX_GUIDE_TIMEOUT),
    })
}

/// The PR template GitHub would use from `base`: in .github/, the root or docs/, any case.
fn pull_template(repo: &Path, base: &str) -> Option<String> {
    let names = git::run_text(
        repo,
        &[
            "ls-tree",
            "--name-only",
            base,
            "--",
            ".",
            ".github/",
            "docs/",
        ],
    )
    .ok()?;
    let name = [".github/", "", "docs/"].iter().find_map(|dir| {
        names
            .lines()
            .find(|n| n.eq_ignore_ascii_case(&format!("{dir}pull_request_template.md")))
    })?;
    git::run_text(repo, &["cat-file", "blob", &format!("{base}:{name}")]).ok()
}

/// A command ready to run: its argv, what goes on its stdin, and whether it answers in agy's
/// stream-json.
struct Prepared {
    argv: Vec<String>,
    input: String,
    stream: bool,
}

/// What goes to the command: the prompt as `{prompt}` in its arguments, or ahead of the diff
/// on stdin when the template has no `{prompt}` (`codex exec` reads stdin only without one).
/// An `agy` print run takes both as a stream-json message instead (see `agy`).
fn prepare(template: &str, prompt: &str, diff: &str) -> Result<Prepared, String> {
    let mut argv = process::split_command(template)?;
    if argv.is_empty() {
        return Err("No command is set. Pick one in Settings → Commit Messages.".into());
    }
    let placed = argv.iter().any(|a| a.contains("{prompt}"));
    let streaming = agy::is_agy(&argv[0])
        .then(|| agy::stream_argv(&argv))
        .flatten();
    let stream = streaming.is_some();
    let mut said = String::new();
    if let Some((with_stream, carried)) = streaming {
        argv = with_stream;
        said = carried;
    }
    for a in argv.iter_mut().chain([&mut said]) {
        *a = a.replace("{prompt}", prompt);
    }
    let mut input = if placed {
        diff.to_string()
    } else {
        format!("{prompt}\n\n{diff}")
    };
    if stream {
        if !said.is_empty() {
            input = format!("{said}\n\n{input}");
        }
        input = agy::message(&input);
    }
    Ok(Prepared {
        argv,
        input,
        stream,
    })
}

/// `~/bin/claude` as typed in Settings; no shell expands it for us.
pub fn expand_home(program: &str) -> String {
    match (program.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => program.to_string(),
    }
}

/// A commit message for what `scope` would commit: see `ask`.
pub fn run(
    repo: &Path,
    template: &str,
    prompt: &str,
    scope: Scope,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let (diff, whole) = diff(repo, scope)?;
    ask(
        repo,
        template,
        prompt,
        &diff,
        cancel,
        &Options::new(TIMEOUT, whole),
    )
}

/// A pull request's title and description, for HEAD into `base`: see `ask`.
pub fn run_pull(
    repo: &Path,
    template: &str,
    prompt: &str,
    base: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let (input, whole) = pull_input(repo, base)?;
    ask(
        repo,
        template,
        prompt,
        &input,
        cancel,
        &Options::new(TIMEOUT, whole),
    )
}

/// A guided review of `target`: see `ask`.
pub fn run_guide(
    repo: &Path,
    template: &str,
    prompt: &str,
    target: &Target,
    agent: &Agent,
    cancel: &AtomicBool,
) -> Result<Guided, String> {
    guide_within(repo, template, prompt, target, agent, cancel, None)
}

/// What a command prints as it prints it (stdout and stderr, as they come), for a view to show
/// while it runs; the answer is still the whole stdout.
pub type Output = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// `run_guide`, with what the command prints handed to `output` as it goes.
pub fn run_guide_streaming(
    repo: &Path,
    template: &str,
    prompt: &str,
    target: &Target,
    agent: &Agent,
    cancel: &AtomicBool,
    output: Output,
) -> Result<Guided, String> {
    guide_with(
        repo,
        template,
        prompt,
        target,
        agent,
        cancel,
        None,
        Some(output),
    )
}

/// `run_guide`, stopped after `timeout` instead of the one the change's size gives.
pub(crate) fn guide_within(
    repo: &Path,
    template: &str,
    prompt: &str,
    target: &Target,
    agent: &Agent,
    cancel: &AtomicBool,
    timeout: Option<Duration>,
) -> Result<Guided, String> {
    guide_with(repo, template, prompt, target, agent, cancel, timeout, None)
}

#[allow(clippy::too_many_arguments)]
fn guide_with(
    repo: &Path,
    template: &str,
    prompt: &str,
    target: &Target,
    agent: &Agent,
    cancel: &AtomicBool,
    timeout: Option<Duration>,
    output: Option<Output>,
) -> Result<Guided, String> {
    let input = guide_input(repo, target)?;
    let mut options = Options::new(timeout.unwrap_or(input.timeout), None);
    options.output = output;
    options.args = agent.args.clone();
    // Removed with the patch in it however the run ends: answered, failed, cancelled or timed out.
    let mut scratch = None;
    let mut note = input.note;
    if let Some(patch) = &input.patch {
        // A run cut short by quitting left its folder: none lasts past the longest run.
        let (dir, path) = ScratchDir::fresh("guide", MAX_GUIDE_TIMEOUT + Duration::from_secs(60))?;
        let file = path.join("changes.patch");
        crate::scratch::write_private(&file, patch)
            .map_err(|e| format!("Couldn't write the patch for the agent: {e}"))?;
        let shown = file.to_string_lossy();
        note = note.replace(PATCH, &format!("`{shown}`"));
        apply_reads(agent.reads, &path, &mut options);
        scratch = Some(dir);
    }
    let prompt = format!("{prompt}\n\n{note}");
    let text = ask(repo, template, &prompt, &input.text, cancel, &options);
    drop(scratch);
    Ok(Guided {
        text: text?,
        base: input.base,
        head: input.head,
        stamp: input.stamp,
    })
}

/// Grants the agent CLI read access to the temporary directory holding `changes.patch`.
fn apply_reads(reads: Option<Reads>, dir: &Path, options: &mut Options) {
    let dir_str = dir.to_string_lossy();
    match reads {
        Some(Reads::Claude) => options.args.push(format!("--add-dir={dir_str}")),
        Some(Reads::Codex | Reads::Agy) => {
            options.args.push("--add-dir".into());
            options.args.push(dir_str.into_owned());
        }
        Some(Reads::Opencode) => {
            let own = std::env::var("OPENCODE_PERMISSION").ok();
            let rules = opencode_reads(own.as_deref(), &dir_str);
            options.env.push(("OPENCODE_PERMISSION", rules));
        }
        None => {}
    }
}

/// opencode's permission rules (`own`: the user's OPENCODE_PERMISSION, which ours would replace)
/// with reads under `dir` allowed: an `external_directory` of one action keeps it for the rest.
fn opencode_reads(own: Option<&str>, dir: &str) -> String {
    use serde_json::{json, Value};
    let mut rules = own
        .and_then(|o| serde_json::from_str::<Value>(o).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let external = &mut rules["external_directory"];
    if !external.is_object() {
        *external = match external.take() {
            Value::String(action) => json!({ "*": action }),
            _ => json!({}),
        };
    }
    external[format!("{dir}/*")] = json!("allow");
    rules.to_string()
}

/// How a run goes: stopped after `timeout`; `cut`: the diff was cut, and what of it is whole;
/// `args` after the template's own, `env` added to its environment; `output` hears what it
/// prints as it does.
struct Options {
    timeout: Duration,
    cut: Option<&'static str>,
    args: Vec<String>,
    env: Vec<(&'static str, String)>,
    output: Option<Output>,
}

impl Options {
    fn new(timeout: Duration, cut: Option<&'static str>) -> Self {
        Options {
            timeout,
            cut,
            args: vec![],
            env: vec![],
            output: None,
        }
    }
}

/// Keep arbitrary task text on stdin and start in an empty, per-request working directory.
pub fn run_skill(
    command: &str,
    instructions: &str,
    task: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let prompt=format!("Follow the following role for this single request. Respond directly with the result. Do not use tools or modify files.\n\n{instructions}\n\nUser request:");
    skill_request(command, &prompt, task, cancel, TASK_TIMEOUT)
}

pub fn draft_skill(command: &str, brief: &str, cancel: &AtomicBool) -> Result<String, String> {
    let prompt=concat!("Write only the body of a reusable agent skill in the language of the brief. ",
 "Address the agent directly. Include purpose, concrete steps, constraints, clarification rules and expected output. ",
 "Preserve the user's intent. No front matter, wrapping fences or commentary. ",
 "Do not execute the task or use tools. Brief:");
    skill_request(command, prompt, brief, cancel, DRAFT_TIMEOUT)
}

/// What `agy models` prints: the ids it takes and their names.
pub fn agy_models() -> Result<String, String> {
    let dir = ScratchDir::new("models")?;
    ask(
        dir.path(),
        "agy models",
        "",
        "",
        &AtomicBool::new(false),
        &Options::new(Duration::from_secs(30), None),
    )
}

fn skill_request(
    command: &str,
    prompt: &str,
    text: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    let dir = ScratchDir::new("skill")?;
    let answer = ask(
        dir.path(),
        command,
        prompt,
        text,
        cancel,
        &Options::new(timeout, None),
    )?;
    if answer.trim().is_empty() {
        return Err("The model returned an empty response.".into());
    }
    Ok(answer.trim().into())
}

/// Runs the template with the prompt and the diff, returning what it printed. Stops on `cancel`
/// or after the timeout, killing the command and anything it started.
fn ask(
    repo: &Path,
    template: &str,
    prompt: &str,
    diff: &str,
    cancel: &AtomicBool,
    options: &Options,
) -> Result<String, String> {
    let timeout = options.timeout;
    let prompt = match options.cut {
        Some(whole) => format!(
            "{prompt}\n\nThe diff was cut off at {} KB; {whole}.",
            MAX_DIFF / 1024
        ),
        None => prompt.to_string(),
    };
    let Prepared {
        argv,
        input,
        stream,
    } = prepare(template, &prompt, diff)?;
    // The events around an answer take several times its size.
    let limit = if stream { 8 * MAX_OUTPUT } else { MAX_OUTPUT };
    let program = expand_home(&argv[0]);
    let mut cmd = Command::new(&program);
    cmd.args(&argv[1..])
        .args(&options.args)
        .envs(options.env.iter().map(|(k, v)| (k, v)))
        .current_dir(repo)
        // The same PATH git runs with; a Finder-launched app's own is bare.
        .env("PATH", process::search_path())
        // Set when GitViber was started from a Claude Code terminal; `claude` then refuses to
        // run, taking itself for a nested session.
        .env_remove("CLAUDECODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so a cancel also stops what an agent CLI spawned (MCP servers,
    // tools) and nothing is left holding the output pipes open.
    process::in_own_group(&mut cmd);
    let mut child = process::spawn(&mut cmd).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!(
            "Couldn't find \"{}\". Put its full path in Settings → Commit Messages (`which {}` in Terminal shows it).",
            argv[0],
            argv[0].rsplit('/').next().unwrap_or(&argv[0])
        ),
        _ => format!("Couldn't run \"{}\": {e}", argv[0]),
    })?;
    // Out of RUNNING as this returns, before anything else can take the group's id.
    let _registered = Registered::new(child.id());

    // Written on a thread: a command that prints before it reads would block on a full pipe.
    // One that never reads stdin just gets a broken pipe, which is fine.
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    // Each output is read on a thread, kept up to MAX_OUTPUT and read past after that, so the
    // command never blocks on a full pipe; it comes back over a channel, which can be given up on.
    let drain = |r: Option<Box<dyn Read + Send>>, output: Option<Output>| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            match (r, output) {
                (Some(mut r), None) => {
                    let _ = r.by_ref().take(limit as u64 + 1).read_to_end(&mut buf);
                    let _ = std::io::copy(&mut r, &mut std::io::sink());
                }
                // Chunk by chunk, each told as it comes; past MAX_OUTPUT only read past.
                (Some(mut r), Some(output)) => {
                    let mut chunk = [0u8; 8192];
                    loop {
                        match r.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) if buf.len() <= limit => {
                                output(&chunk[..n]);
                                let room = (limit + 1).saturating_sub(buf.len());
                                buf.extend_from_slice(&chunk[..n.min(room)]);
                            }
                            Ok(_) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                    }
                }
                (None, _) => {}
            }
            let _ = tx.send(buf);
        });
        rx
    };
    let heard = options.output.clone();
    let out = drain(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        if stream {
            heard.map(agy::readable)
        } else {
            heard
        },
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        options.output.clone(),
    );

    let deadline = Instant::now() + timeout;
    let stop = || {
        let cancelled = cancel.load(Ordering::Relaxed);
        (cancelled || Instant::now() > deadline).then(|| {
            if cancelled {
                CANCELLED.to_string()
            } else {
                format!(
                    "\"{}\" gave no answer within {} seconds.",
                    argv[0],
                    timeout.as_secs()
                )
            }
        })
    };
    while !process::exited(&mut child) {
        if let Some(why) = stop() {
            process::kill_group(&mut child, Duration::ZERO);
            return Err(why);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Done: what it left running in its group goes too, or a child of it still holding stdout
    // would keep the answer from ending. Not reaped yet, so the group's id is still its own.
    process::kill_group(&mut child, Duration::ZERO);
    let status = child.wait().map_err(|e| e.to_string())?;
    // One that left the group can still hold the pipes: waiting for it stops as the run does.
    let read = |rx: mpsc::Receiver<Vec<u8>>| loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(buf) => return Ok(String::from_utf8_lossy(&buf).into_owned()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(String::new()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(why) = stop() {
                    return Err(why);
                }
            }
        }
    };
    let stdout = read(out)?;
    let stderr = read(err)?;
    if status.success() && stdout.len() > limit {
        return Err(format!(
            "\"{}\" printed over {} MB, far more than an answer; none of it was kept.",
            argv[0],
            limit / (1024 * 1024)
        ));
    }
    if stream {
        match agy::result(&stdout) {
            // A failed run's own words, whatever its exit status says.
            Some(Err(why)) => return Err(why),
            Some(Ok(answer)) if status.success() => return Ok(answer),
            None if status.success() => {
                let why = said(&stderr, "");
                return Err(if why.is_empty() {
                    format!("\"{}\" printed no answer.", argv[0])
                } else {
                    why
                });
            }
            _ => {}
        }
    }
    if status.success() {
        return Ok(stdout);
    }
    let tail = said(&stderr, &stdout);
    let code = status
        .code()
        .map_or("a signal".to_string(), |c| format!("code {c}"));
    Err(if tail.is_empty() {
        format!("\"{}\" failed with {code}.", argv[0])
    } else {
        format!("\"{}\" failed with {code}:\n{tail}", argv[0])
    })
}

/// What a failed command said: the last lines of its stderr, or of its stdout when that's empty.
/// Agent CLIs explain a missing login or an unknown flag there; the usage page some print after a
/// flag error is left out, as it would push the error itself out of the lines kept.
fn said(stderr: &str, stdout: &str) -> String {
    let why = Some(stderr.trim())
        .filter(|e| !e.is_empty())
        .unwrap_or(stdout.trim());
    let lines: Vec<&str> = why.lines().collect();
    let usage = lines.iter().position(|l| {
        ["Usage:", "Usage of ", "usage:"]
            .iter()
            .any(|u| l.starts_with(u))
    });
    let end = usage.filter(|&i| i > 0).unwrap_or(lines.len());
    let tail: Vec<String> = lines[..end]
        .iter()
        .rev()
        .skip_while(|l| l.trim().is_empty())
        .take(8)
        .map(|l| l.chars().take(600).collect())
        .collect();
    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_sends_text_as_data_and_surfaces_cli_failures() {
        let task = "Hi, how are u?\n$(echo unexpected)";
        let cancel = AtomicBool::new(false);
        let out = run_skill("/usr/bin/tr a-z A-Z", "Translate", task, &cancel).unwrap();
        assert!(out.ends_with(&task.to_ascii_uppercase()));
        assert!(run_skill("/usr/bin/false", "role", task, &cancel).is_err());
        assert!(run_skill("/usr/bin/true", "role", task, &cancel).is_err());
        assert!(draft_skill("/usr/bin/true", task, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            run_skill("missing", "role", task, &cancel).unwrap_err(),
            CANCELLED
        );
    }
    #[test]
    fn each_kind_starts_and_cancels_its_own_run() {
        let s = Suggester::default();
        let message = s.start(Kind::Message);
        let pull = s.start(Kind::Pull);
        let guide = s.start(Kind::Guide);
        let risks = s.start(Kind::Risks);
        assert!(!message.load(Ordering::Relaxed));
        s.cancel(Kind::Pull);
        assert!(pull.load(Ordering::Relaxed));
        assert!(!message.load(Ordering::Relaxed) && !guide.load(Ordering::Relaxed));
        // A guide's risks run beside it.
        s.cancel(Kind::Risks);
        assert!(risks.load(Ordering::Relaxed) && !guide.load(Ordering::Relaxed));
        // A second of the same kind stops the first.
        s.start(Kind::Message);
        assert!(message.load(Ordering::Relaxed));
    }

    #[test]
    fn opencode_reads_keep_the_users_own_rules() {
        use serde_json::{json, Value};
        let read = |own: Option<&str>| {
            serde_json::from_str::<Value>(&opencode_reads(own, "/t/g")).unwrap()
        };
        assert_eq!(
            read(None),
            json!({ "external_directory": { "/t/g/*": "allow" } })
        );
        assert_eq!(read(Some("not json")), read(None));
        assert_eq!(read(Some("[1]")), read(None));
        assert_eq!(
            read(Some(r#"{"bash": "deny", "external_directory": "deny"}"#)),
            json!({ "bash": "deny", "external_directory": { "*": "deny", "/t/g/*": "allow" } })
        );
        assert_eq!(
            read(Some(r#"{"external_directory": {"~/src/*": "allow"}}"#)),
            json!({ "external_directory": { "~/src/*": "allow", "/t/g/*": "allow" } })
        );
    }

    #[test]
    fn rejects_bad_templates() {
        assert!(prepare("", "p", "d").is_err());
        assert!(prepare("   ", "p", "d").is_err());
        assert!(prepare("claude -p 'oops", "p", "d").is_err());
    }

    #[test]
    fn prompt_goes_where_the_template_says() {
        let run = prepare("claude -p", "Write it.", "DIFF").unwrap();
        assert_eq!(run.argv, ["claude", "-p"]);
        assert_eq!(run.input, "Write it.\n\nDIFF");
        let run = prepare("llm -s '{prompt} Be terse.' {prompt}", "Write it.", "DIFF").unwrap();
        assert_eq!(run.argv, ["llm", "-s", "Write it. Be terse.", "Write it."]);
        assert_eq!(run.input, "DIFF");
    }

    #[test]
    fn agys_prompt_and_diff_go_on_stdin_as_one_message() {
        let sent = |template: &str| {
            let run = prepare(template, "Write it.", "DIFF").unwrap();
            assert!(run.stream, "{template}");
            // Nothing of the change is in argv, which has a size limit.
            assert!(!run.argv.iter().any(|a| a.contains("DIFF")), "{template}");
            assert!(!run.argv.iter().any(|a| a == "-p"), "{template}");
            let line: serde_json::Value = serde_json::from_str(run.input.trim_end()).unwrap();
            assert_eq!(line["event"], "user");
            line["message"]["content"].as_str().unwrap().to_string()
        };
        assert_eq!(sent("agy -p"), "Write it.\n\nDIFF");
        assert_eq!(sent("agy --model m -p"), "Write it.\n\nDIFF");
        assert_eq!(sent("agy -p {prompt}"), "Write it.\n\nDIFF");
        assert_eq!(sent("agy -p 'Be terse.'"), "Be terse.\n\nWrite it.\n\nDIFF");
        assert!(!prepare("agy --model m", "p", "d").unwrap().stream);
        assert!(!prepare("claude -p", "p", "d").unwrap().stream);
    }

    /// A stand-in `agy` that answers as the real one does, to check what reaches it and what
    /// comes back.
    #[cfg(unix)]
    #[test]
    fn an_agy_run_answers_from_its_result_event() {
        use std::os::unix::fs::PermissionsExt;
        let dir = ScratchDir::new("fake-agy").unwrap();
        let agy = dir.path().join("agy");
        std::fs::write(
            &agy,
            r#"#!/bin/sh
for a in "$@"; do
  [ "$a" = "-p" ] && { echo 'Error: -p took a flag as its prompt' >&2; exit 2; }
  [ "$a" = "bad-model" ] && { echo '{"event":"result","result":{"status":"ERROR","response":"","error":"invalid model"}}'; exit 1; }
  [ "$a" = "bad-flag" ] && { printf 'flags provided but not defined: -x\nUsage of agy:\n  --add-dir\n' >&2; exit 2; }
done
read -r line
case "$line" in *DIFF*) answer=OK ;; *) answer=NO ;; esac
printf '{"event":"init"}\n{"event":"result","result":{"status":"SUCCESS","response":"%s"}}\n' "$answer"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
        let go = |flags: &str| {
            let template = format!("'{}' {flags} -p", agy.display());
            let options = Options::new(Duration::from_secs(10), None);
            ask(
                dir.path(),
                &template,
                "Write it.",
                "DIFF",
                &AtomicBool::new(false),
                &options,
            )
        };
        assert_eq!(go("").unwrap(), "OK");
        assert_eq!(go("--model bad-model").unwrap_err(), "agy: invalid model");
        let flag = go("--model bad-flag").unwrap_err();
        assert!(
            flag.ends_with("flags provided but not defined: -x"),
            "{flag}"
        );
    }

    #[test]
    fn a_failures_own_words_survive_a_usage_page() {
        let usage = format!(
            "error: nope\n\nUsage: codex exec\n{}",
            "  --flag\n".repeat(40)
        );
        assert_eq!(said(&usage, ""), "error: nope");
        assert_eq!(said("", "API Error: 401"), "API Error: 401");
        assert_eq!(said("Usage: tool <file>", ""), "Usage: tool <file>");
        assert_eq!(said(&"x".repeat(5000), "").len(), 600);
    }

    #[test]
    fn reads_permission_flags_cover_claude_codex_agy_and_opencode() {
        let dir = Path::new("/tmp/guide-patch dir");
        let mut claude = Options::new(Duration::from_secs(1), None);
        apply_reads(Some(Reads::Claude), dir, &mut claude);
        assert_eq!(claude.args, ["--add-dir=/tmp/guide-patch dir"]);

        let mut codex = Options::new(Duration::from_secs(1), None);
        apply_reads(Some(Reads::Codex), dir, &mut codex);
        assert_eq!(codex.args, ["--add-dir", "/tmp/guide-patch dir"]);

        let mut agy = Options::new(Duration::from_secs(1), None);
        apply_reads(Some(Reads::Agy), dir, &mut agy);
        assert_eq!(agy.args, ["--add-dir", "/tmp/guide-patch dir"]);

        let mut opencode = Options::new(Duration::from_secs(1), None);
        apply_reads(Some(Reads::Opencode), dir, &mut opencode);
        assert!(opencode.args.is_empty());
        assert_eq!(opencode.env.len(), 1);
        assert_eq!(opencode.env[0].0, "OPENCODE_PERMISSION");
        assert!(opencode.env[0].1.contains("/tmp/guide-patch dir/*"));
    }
}
