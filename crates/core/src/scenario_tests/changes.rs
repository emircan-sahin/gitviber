//! Staging and discarding, and status in edge cases.

use super::*;

/// Clicking Stage on many rows at once used to fail on index.lock for most of them.
#[test]
fn index_writes_are_serialized_and_retry_a_brief_lock() {
    let sb = Sandbox::new("indexlock");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "seed", "s\n", "seed");
    for i in 0..30 {
        fs::write(r.join(format!("f{i}.txt")), "x\n").unwrap();
    }
    let lock = std::sync::Arc::new(std::sync::Mutex::new(()));
    let stages: Vec<_> = (0..30)
        .map(|i| {
            let (r, lock) = (r.clone(), lock.clone());
            std::thread::spawn(move || {
                crate::state::with_index_lock(&lock, &r, |r| stage(r, &[format!("f{i}.txt")]))
            })
        })
        .collect();
    for s in stages {
        s.join().unwrap().unwrap();
    }
    assert_eq!(status(&r).unwrap().staged.len(), 30);

    // Another git (an agent, the terminal) holding the lock for a moment.
    let held = r.join(".git/index.lock");
    fs::write(&held, "").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        fs::remove_file(held).unwrap();
    });
    fs::write(r.join("late.txt"), "x\n").unwrap();
    crate::state::with_index_lock(&lock, &r, |r| stage(r, &["late.txt".into()])).unwrap();
    release.join().unwrap();
}

#[test]
fn detached_head_and_empty_repo() {
    let sb = Sandbox::new("detached");
    let r = sb.path("r");
    init(&r);
    let st = status(&r).unwrap();
    assert!(st.head.is_none() && st.branch.as_deref() == Some("main"));
    assert!(log(&r, None, 0, 10).unwrap().is_empty());
    assert!(branches(&r).unwrap().is_empty());
    write_commit(&r, "a.txt", "a\n", "one");
    write_commit(&r, "a.txt", "b\n", "two");
    let first = log(&r, None, 0, 10).unwrap()[1].sha.clone();
    run(&r, &["checkout", "-q", &first]).unwrap();
    let st = status(&r).unwrap();
    assert!(st.branch.is_none());
    assert_eq!(st.head.as_deref(), Some(&first[..7]));
}

#[test]
fn discard_treats_paths_literally() {
    let sb = Sandbox::new("literal");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "app/[id].tsx", "a\n", "route");
    write_commit(&r, "app/i.tsx", "b\n", "other");
    fs::write(r.join("app/[id].tsx"), "changed\n").unwrap();
    fs::write(r.join("app/i.tsx"), "keep my edit\n").unwrap();
    discard(&r, &["app/[id].tsx".into()]).unwrap();
    assert_eq!(fs::read_to_string(r.join("app/[id].tsx")).unwrap(), "a\n");
    assert_eq!(
        fs::read_to_string(r.join("app/i.tsx")).unwrap(),
        "keep my edit\n",
        "glob must not match app/i.tsx"
    );
}

#[test]
fn stage_refuses_a_tracked_path_that_became_a_repo() {
    let sb = Sandbox::new("wtgitlink");
    let r = repo_with_submodule(&sb);
    write_commit(&r, "dep", "a file\n", "dep");
    fs::remove_file(r.join("dep")).unwrap();
    init(&r.join("dep"));
    write_commit(&r.join("dep"), "y.txt", "y\n", "inner");

    // git shows a type change to a gitlink, not an untracked folder.
    let st = status(&r).unwrap();
    let dep = st.unstaged.iter().find(|f| f.path == "dep").unwrap();
    assert_eq!(dep.status, "T");
    assert!(dep.nested.is_some());
    assert!(stage(&r, &["dep".into()]).is_err());
    assert!(stage(&r, &[".".into()]).is_err());
    assert!(status(&r).unwrap().staged.is_empty());

    // A real submodule already is a gitlink: recording its new commit is fine.
    write_commit(&r.join("sub"), "l.txt", "l2\n", "lib moves on");
    stage(&r, &["sub".into()]).unwrap();
    assert!(status(&r).unwrap().staged.iter().any(|f| f.path == "sub"));
}

#[test]
fn staging_no_paths_stages_nothing() {
    let sb = Sandbox::new("wtempty");
    let r = repo_with_worktrees(&sb);
    fs::write(r.join("new.txt"), "n\n").unwrap();
    stage(&r, &[]).unwrap();
    assert!(
        status(&r).unwrap().staged.is_empty(),
        "`git add -A --` would take everything, nested repos too"
    );
}

#[test]
fn unstaging_a_rename_with_its_old_path_undoes_it() {
    let sb = Sandbox::new("unrename");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    run(&r, &["mv", "a.txt", "b.txt"]).unwrap();
    let st = status(&r).unwrap();
    assert_eq!(st.staged[0].old_path.as_deref(), Some("a.txt"));
    unstage(&r, &["b.txt".into(), "a.txt".into()]).unwrap();
    let st = status(&r).unwrap();
    assert!(st.staged.is_empty(), "a.txt's deletion stayed staged");
    let unstaged: Vec<_> = st
        .unstaged
        .iter()
        .map(|f| (f.path.as_str(), f.status.as_str()))
        .collect();
    assert_eq!(unstaged, [("a.txt", "D"), ("b.txt", "?")]);
}

/// Past the OS's argv limit (an agent's unignored node_modules) git couldn't be started at all.
#[test]
fn staging_unstaging_and_discarding_more_paths_than_argv_holds() {
    let sb = Sandbox::new("manypaths");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "seed", "s\n", "seed");
    // 3000 paths of ~890 bytes: 2.6 MB, past macOS's 1 MB and Linux's usual 2 MB. Each file
    // is named 6 times over, as git matches every path against every pathspec.
    let dir = ["d", "e", "f", "g"].map(|c| c.repeat(220)).join("/");
    fs::create_dir_all(r.join(&dir)).unwrap();
    let files: Vec<String> = (0..500).map(|i| format!("{dir}/f{i}")).collect();
    for f in &files {
        fs::write(r.join(f), "a\n").unwrap();
    }
    let many: Vec<String> = (0..6).flat_map(|_| files.clone()).collect();
    // A folder among them takes stage's check for nested repositories.
    let mut with_dir = many.clone();
    with_dir.push(dir.clone());
    stage(&r, &with_dir).unwrap();
    assert_eq!(status(&r).unwrap().staged.len(), 500);
    unstage(&r, &many).unwrap();
    assert!(status(&r).unwrap().staged.is_empty());

    stage(&r, &files).unwrap();
    commit(&r, "many", &CommitOptions::default(), &Net::default()).unwrap();
    for f in &files {
        fs::write(r.join(f), "b\n").unwrap();
    }
    discard(&r, &many).unwrap();
    assert!(status(&r).unwrap().unstaged.is_empty());
    assert_eq!(fs::read_to_string(r.join(&files[499])).unwrap(), "a\n");
}

/// chmod +x alone has no text diff; status says what changed.
#[cfg(unix)]
#[test]
fn a_mode_change_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("mode");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "run.sh", "echo\n", "base");
    fs::set_permissions(r.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let st = status(&r).unwrap();
    assert_eq!(st.unstaged[0].mode.as_deref(), Some("100644 → 100755"));
    stage(&r, &["run.sh".into()]).unwrap();
    let st = status(&r).unwrap();
    assert_eq!(st.staged[0].mode.as_deref(), Some("100644 → 100755"));
    assert!(st.unstaged.is_empty());
    // A new file has no old mode to compare.
    fs::write(r.join("new.sh"), "x\n").unwrap();
    stage(&r, &["new.sh".into()]).unwrap();
    let st = status(&r).unwrap();
    assert!(st
        .staged
        .iter()
        .find(|f| f.path == "new.sh")
        .unwrap()
        .mode
        .is_none());
}

/// Changes inside a submodule show as the submodule's row, with nothing of its own to diff.
#[test]
fn a_submodule_with_changes_inside_says_so() {
    let sb = Sandbox::new("subinside");
    let r = repo_with_submodule(&sb);
    fs::write(r.join("sub/l.txt"), "edited\n").unwrap();
    fs::write(r.join("sub/new.txt"), "n\n").unwrap();
    fs::write(r.join("a.txt"), "b\n").unwrap();
    let st = status(&r).unwrap();
    let sub = st.unstaged.iter().find(|f| f.path == "sub").unwrap();
    assert_eq!(sub.submodule.as_deref(), Some("S.MU"));
    let a = st.unstaged.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(a.submodule.is_none());
}

/// A killed git leaves index.lock behind and every staging fails on it. The lock git names is
/// removed once it's stale, and only when it is this repository's.
#[test]
fn a_stale_index_lock_can_be_removed() {
    let sb = Sandbox::new("stale-lock");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let other = sb.path("other");
    init(&other);
    let lock = r.join(".git/index.lock");
    let other_lock = other.join(".git/index.lock");
    for l in [&lock, &other_lock] {
        fs::write(l, "").unwrap();
    }
    fs::write(r.join("a.txt"), "b\n").unwrap();
    let err = stage(&r, &["a.txt".into()]).unwrap_err();
    let named = err
        .split_once("Unable to create '")
        .and_then(|(_, rest)| rest.split_once("': File exists"))
        .map(|(path, _)| path.to_string())
        .unwrap();

    let err = remove_index_lock(&r, &named).unwrap_err();
    assert!(err.contains("a moment ago"), "{err}");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    for l in [&lock, &other_lock] {
        fs::File::options()
            .write(true)
            .open(l)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    assert!(remove_index_lock(&r, other_lock.to_str().unwrap()).is_err());
    assert!(remove_index_lock(&r, r.join("a.txt").to_str().unwrap()).is_err());
    assert!(other_lock.exists() && r.join("a.txt").exists());

    remove_index_lock(&r, &named).unwrap();
    assert!(!lock.exists());
    // Gone already (git finished after all): nothing to do.
    remove_index_lock(&r, &named).unwrap();
    stage(&r, &["a.txt".into()]).unwrap();
}

/// `git commit -a` holds index.lock while its hooks run, without keeping the file open: however
/// old, the lock is left alone while that git still works in the repository.
#[cfg(target_os = "macos")]
#[test]
fn a_running_commits_index_lock_is_left_alone() {
    use std::time::{Duration, SystemTime};
    let sb = Sandbox::new("live-lock");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let (ready, go) = (sb.path("ready"), sb.path("go"));
    let hook = r.join(".git/hooks/pre-commit");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n",
            ready.display(),
            go.display()
        ),
    )
    .unwrap();
    std::process::Command::new("chmod")
        .args(["+x", hook.to_str().unwrap()])
        .status()
        .unwrap();
    fs::write(r.join("a.txt"), "b\n").unwrap();
    let mut agent = std::process::Command::new("git")
        .args(["commit", "-qam", "agent's commit"])
        .current_dir(&r)
        .spawn()
        .unwrap();
    for _ in 0..500 {
        if ready.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let lock = r.join(".git/index.lock");
    fs::File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    let err = remove_index_lock(&r, lock.to_str().unwrap()).unwrap_err();
    assert!(err.contains("still running"), "{err}");
    assert!(lock.exists());

    fs::write(&go, "").unwrap();
    assert!(agent.wait().unwrap().success());
    assert_eq!(log(&r, None, 0, 1).unwrap()[0].subject, "agent's commit");
}

/// A mixed reset moves the index under an unstaged change while its letter and its file stay
/// the same: the stacked diff reads the file again by the index blob it's against.
#[test]
fn an_unstaged_change_names_the_index_blob_it_is_against() {
    let sb = Sandbox::new("indexoid");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "1\n", "one");
    write_commit(&r, "a.txt", "2\n", "two");
    fs::write(r.join("a.txt"), "3\n").unwrap();
    let before = status(&r).unwrap().unstaged[0].clone();
    assert_eq!(before.index_oid, Some(rev(&r, ":a.txt")));
    let head = rev(&r, "HEAD");
    reset(&r, &rev(&r, "HEAD~1"), ResetMode::Mixed, &head).unwrap();
    let st = status(&r).unwrap();
    assert!(st.staged.is_empty());
    let after = &st.unstaged[0];
    assert_eq!((&after.status, &after.oid), (&before.status, &before.oid));
    assert_eq!(after.index_oid, Some(rev(&r, ":a.txt")));
    assert_ne!(after.index_oid, before.index_oid);
}

/// A submodule's folder doesn't change as its checkout moves from one new commit to another.
#[test]
fn a_moved_submodule_names_its_commit() {
    let sb = Sandbox::new("submoved");
    let r = repo_with_submodule(&sb);
    let sub = r.join("sub");
    write_commit(&sub, "l.txt", "2\n", "two");
    let oid = |r: &Path| status(r).unwrap().unstaged[0].oid.clone();
    assert_eq!(oid(&r), Some(rev(&sub, "HEAD")));
    write_commit(&sub, "l.txt", "3\n", "three");
    assert_eq!(oid(&r), Some(rev(&sub, "HEAD")));
}

/// status.showUntrackedFiles is the user's: `normal` lists a new folder as one entry, which
/// stages whole; `no` lists none and says so. An agent's worktree stays out either way.
#[test]
fn untracked_files_follow_the_users_setting() {
    let sb = Sandbox::new("untracked-mode");
    let r = repo_with_worktrees(&sb);
    fs::create_dir_all(r.join("data/sub")).unwrap();
    fs::write(r.join("data/sub/one.csv"), "1\n").unwrap();
    fs::write(r.join(".claude/notes.md"), "n\n").unwrap();
    let untracked = |r: &Path| -> Vec<String> {
        let st = status(r).unwrap();
        let mut out: Vec<String> = st
            .unstaged
            .iter()
            .filter(|f| f.status == "?")
            .map(|f| f.path.clone())
            .collect();
        out.sort();
        out
    };

    // Unset: every file, the worktree left out.
    assert_eq!(untracked(&r), [".claude/notes.md", "data/sub/one.csv"]);
    assert!(!status(&r).unwrap().untracked_hidden);

    // `.claude/` holds the worktree, so it is listed file by file; `data/` is one entry.
    run(&r, &["config", "status.showUntrackedFiles", "normal"]).unwrap();
    assert_eq!(untracked(&r), [".claude/notes.md", "data/"]);
    assert!(is_untracked_folder(&r, "data/"));
    stage(&r, &["data/".into()]).unwrap();
    let staged: Vec<String> = status(&r)
        .unwrap()
        .staged
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(staged, ["data/sub/one.csv"]);
    unstage(&r, &staged).unwrap();
    // Holding nothing but the worktree, it isn't listed at all.
    fs::remove_file(r.join(".claude/notes.md")).unwrap();
    assert_eq!(untracked(&r), ["data/"]);
    // A folder git lists whole with a worktree inside stages without it.
    fs::write(r.join(".claude/notes.md"), "n\n").unwrap();
    stage(&r, &[".claude/".into()]).unwrap();
    let staged: Vec<String> = status(&r)
        .unwrap()
        .staged
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(staged, [".claude/notes.md"]);
    unstage(&r, &staged).unwrap();

    run(&r, &["config", "status.showUntrackedFiles", "no"]).unwrap();
    assert!(untracked(&r).is_empty());
    assert!(status(&r).unwrap().untracked_hidden);

    // Unset again, the file-by-file list is back on the first status.
    run(&r, &["config", "--unset", "status.showUntrackedFiles"]).unwrap();
    assert_eq!(untracked(&r), [".claude/notes.md", "data/sub/one.csv"]);
}

/// A file rewritten with the same content stays "stat-dirty" in the index until something
/// writes the index; our lock-free reads never do, so the refresh has to.
#[test]
fn the_stat_cache_refresh_saves_what_status_learns() {
    let sb = Sandbox::new("stat-cache");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let file = fs::File::options()
        .write(true)
        .open(r.join("a.txt"))
        .unwrap();
    file.set_modified(later).unwrap();
    // diff-files trusts the index's stat data and reads no content.
    let stat_dirty = |r: &Path| run_text(r, &["diff-files", "--name-only"]).unwrap();
    assert_eq!(stat_dirty(&r).trim(), "a.txt");
    assert!(status(&r).unwrap().unstaged.is_empty());
    assert_eq!(
        stat_dirty(&r).trim(),
        "a.txt",
        "status took no lock to save it"
    );
    refresh_stat_cache(&r);
    assert_eq!(stat_dirty(&r), "");
}

/// On a filesystem that ignores case, git ignores it too: a case-only rename of a tracked file
/// or folder reaches the index as a rename, ready to commit; untracked ones just move.
#[test]
fn case_only_rename_reaches_the_index() {
    let sb = Sandbox::new("case-rename");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "Button.tsx", "b\n", "button");
    write_commit(&r, "Lib/util.ts", "u\n", "lib");
    if !r.join("BUTTON.TSX").exists() {
        eprintln!("case-sensitive filesystem; skipping");
        return;
    }
    fs::write(r.join("Notes.md"), "n\n").unwrap();
    vfs::rename_entry(&r, "Button.tsx", "button.tsx").unwrap();
    vfs::rename_entry(&r, "Lib", "lib").unwrap();
    vfs::rename_entry(&r, "Notes.md", "notes.md").unwrap();
    let listed = run(&r, &["ls-files"]).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&listed),
        "button.tsx\nlib/util.ts\n"
    );
    let names: Vec<_> = fs::read_dir(&r)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for name in ["button.tsx", "lib", "notes.md"] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }
    let st = status(&r).unwrap();
    let staged: Vec<_> = st.staged.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(staged.len(), 2, "{staged:?}");

    // Another git held index.lock: renamed on disk, not in the index. The retry finishes it.
    write_commit(&r, "Card.tsx", "c\n", "card");
    let lock = r.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    assert!(vfs::rename_entry(&r, "Card.tsx", "card.tsx").is_err());
    fs::remove_file(&lock).unwrap();
    vfs::rename_entry(&r, "Card.tsx", "card.tsx").unwrap();
    let listed = run(&r, &["ls-files", "--", "card.tsx"]).unwrap();
    assert_eq!(String::from_utf8_lossy(&listed), "card.tsx\n");
}

/// "Commit everything" stages only into an empty index, and what it staged is unstaged in its
/// own worktree after another was opened.
#[test]
fn commit_everything_stages_into_an_empty_index_and_unstages_where_it_staged() {
    use crate::api::changes::{stage_all, unstage_in, STAGED_MEANWHILE};
    let sb = Sandbox::new("stage-all");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let wt = sb.path("wt");
    run(&r, &["worktree", "add", "-q", wt.to_str().unwrap()]).unwrap();
    let core = crate::Core::new(std::sync::Arc::new(|_| {}));
    *core.repo.lock().unwrap() = Some(r.clone());
    // An agent staged version one, then wrote version two.
    fs::write(r.join("a.txt"), "one\n").unwrap();
    run(&r, &["add", "a.txt"]).unwrap();
    fs::write(r.join("a.txt"), "two\n").unwrap();
    assert_eq!(
        stage_all(&core, vec!["a.txt".into()]).unwrap_err(),
        STAGED_MEANWHILE
    );
    assert_eq!(run_text(&r, &["show", ":a.txt"]).unwrap(), "one\n");

    run(&r, &["restore", "--staged", "a.txt"]).unwrap();
    stage_all(&core, vec!["a.txt".into()]).unwrap();
    fs::write(wt.join("a.txt"), "w\n").unwrap();
    run(&wt, &["add", "a.txt"]).unwrap();
    *core.repo.lock().unwrap() = Some(wt.clone());
    unstage_in(&core, &r, vec!["a.txt".into()]).unwrap();
    assert_eq!(
        run_text(&r, &["diff", "--cached", "--name-only"]).unwrap(),
        ""
    );
    assert_eq!(
        run_text(&wt, &["diff", "--cached", "--name-only"]).unwrap(),
        "a.txt\n"
    );
}

/// The list was read, then an agent deleted its temp file: the rest is staged, discarded and
/// unstaged all the same.
#[test]
fn a_file_gone_since_the_list_was_read_doesnt_stop_the_rest() {
    let sb = Sandbox::new("vanished");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    write_commit(&r, "d.txt", "d\n", "d");
    let state = || run_text(&r, &["status", "--porcelain"]).unwrap();
    let list = ["gone.tmp", "a.txt", "d.txt"].map(String::from);
    fs::write(r.join("a.txt"), "changed\n").unwrap();
    fs::remove_file(r.join("d.txt")).unwrap();
    stage(&r, &list).unwrap();
    assert_eq!(state(), "M  a.txt\nD  d.txt\n");
    unstage(&r, &list).unwrap();
    assert_eq!(state(), " M a.txt\n D d.txt\n");
    discard(&r, &list).unwrap();
    assert_eq!(state(), "");
    stage(&r, &list[..1]).unwrap();
    // An untracked file can't be discarded: that's still said.
    fs::write(r.join("new.txt"), "n\n").unwrap();
    assert!(discard(&r, &["new.txt".into()]).is_err());
}
