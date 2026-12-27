//! Undo and redo.

use super::*;
use crate::journal::EntryView;

#[test]
fn undo_and_redo_a_commit() {
    let sb = Sandbox::new("j-commit");
    let r = sb.path("r");
    init(&r);
    let j = Journal::default();
    // The very first commit goes back to an unborn branch.
    fs::write(r.join("a.txt"), "one\n").unwrap();
    stage(&r, &["a.txt".into()]).unwrap();
    j.record(&r, Action::new("Commit", Mode::Soft), |r| {
        commit(r, "base", &CommitOptions::default(), &Net::default())
    })
    .unwrap();
    step(&j, &r, false).unwrap();
    assert!(!exists(&r, "main"));
    assert_eq!(status(&r).unwrap().staged.len(), 1);
    step(&j, &r, true).unwrap();
    let base = rev(&r, "HEAD");

    fs::write(r.join("a.txt"), "one\ntwo\n").unwrap();
    stage(&r, &["a.txt".into()]).unwrap();
    j.record(&r, Action::new("Commit", Mode::Soft), |r| {
        commit(r, "second", &CommitOptions::default(), &Net::default())
    })
    .unwrap();
    let second = rev(&r, "HEAD");
    let id = j.last(&r).unwrap();
    // A toast's Undo names its entry, and nothing else is taken back.
    assert!(j.step(&r, false, Some(id - 1), &Mutex::new(())).is_err());
    j.step(&r, false, Some(id), &Mutex::new(())).unwrap();
    assert_eq!(rev(&r, "HEAD"), base);
    assert_eq!(status(&r).unwrap().staged.len(), 1);
    assert_eq!(fs::read_to_string(r.join("a.txt")).unwrap(), "one\ntwo\n");
    step(&j, &r, true).unwrap();
    assert_eq!(rev(&r, "HEAD"), second);
    assert!(status(&r).unwrap().staged.is_empty());

    // A new action after an undo drops what could be redone.
    step(&j, &r, false).unwrap();
    j.record(&r, Action::new("Commit", Mode::Soft), |r| {
        commit(
            r,
            "second, reworded",
            &CommitOptions::default(),
            &Net::default(),
        )
    })
    .unwrap();
    let v = j.view(&r);
    assert!(v.redo.is_empty());
    assert_eq!(v.undo.len(), 2);
    assert!(v.undo.iter().all(|e| e.switch_to.is_none()));
}

#[test]
fn undo_merge_keeps_local_edits_and_stops_after_outside_changes() {
    let sb = Sandbox::new("j-merge");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    run(&r, &["switch", "-q", "-c", "feat"]).unwrap();
    write_commit(&r, "b.txt", "b\n", "feat adds b");
    run(&r, &["switch", "-q", "main"]).unwrap();
    write_commit(&r, "c.txt", "c\n", "main adds c");
    let before = rev(&r, "HEAD");
    let j = Journal::default();
    assert!(!j
        .record(&r, Action::new("Merge feat", Mode::Keep), |r| merge(
            r,
            "feat",
            MergeKind::Ff,
            false
        ))
        .unwrap());
    let merged = rev(&r, "HEAD");

    // A file the merge didn't touch keeps its edit both ways.
    fs::write(r.join("c.txt"), "edited\n").unwrap();
    step(&j, &r, false).unwrap();
    assert_eq!(rev(&r, "HEAD"), before);
    assert!(!r.join("b.txt").exists());
    assert_eq!(fs::read_to_string(r.join("c.txt")).unwrap(), "edited\n");
    step(&j, &r, true).unwrap();
    assert_eq!(rev(&r, "HEAD"), merged);
    assert!(r.join("b.txt").exists());

    // A commit made in a terminal: the journal no longer describes this state.
    run(&r, &["commit", "-q", "--allow-empty", "-m", "outside"]).unwrap();
    let outside = rev(&r, "HEAD");
    assert!(j.view(&r).undo_blocked.is_some());
    assert!(step(&j, &r, false).is_err());
    assert_eq!(rev(&r, "HEAD"), outside);
}

#[test]
fn undo_branch_delete_restores_its_upstream() {
    let sb = Sandbox::new("j-delete");
    let c = sb.remote_with_clones(1);
    let a = &c[0];
    run(a, &["switch", "-q", "-c", "feat"]).unwrap();
    write_commit(a, "f.txt", "f\n", "feat");
    push(a, false, None, &Net::default()).unwrap();
    run(a, &["switch", "-q", "main"]).unwrap();
    let tip = rev(a, "feat");
    let j = Journal::default();
    j.record(a, Action::new("Delete branch feat", Mode::Keep), |r| {
        delete_branches(r, &["feat".into()], true)
    })
    .unwrap();
    assert!(!exists(a, "feat"));
    // Twice: redo deletes it again, and the next undo still knows its upstream.
    for _ in 0..2 {
        step(&j, a, false).unwrap();
        assert_eq!(rev(a, "feat"), tip);
        assert_eq!(rev(a, "feat@{upstream}"), rev(a, "origin/feat"));
        step(&j, a, true).unwrap();
        assert!(!exists(a, "feat"));
    }
}

#[test]
fn undo_create_and_switch_branch() {
    let sb = Sandbox::new("j-switch");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let j = Journal::default();
    j.record(&r, Action::new("Create branch feat", Mode::Keep), |r| {
        switch_branch(r, "feat", true, &Net::default())
    })
    .unwrap();
    // Undo and redo name the branch they check out, so ⌘Z never switches silently.
    let switch_to = |v: Vec<EntryView>| v[0].switch_to.clone();
    assert_eq!(switch_to(j.view(&r).undo).as_deref(), Some("main"));
    let undone = j.step(&r, false, None, &Mutex::new(())).unwrap();
    assert_eq!(undone.switch_to.as_deref(), Some("main"));
    assert_eq!(on_branch(&r), "main");
    assert!(!exists(&r, "feat"));
    assert_eq!(switch_to(j.view(&r).redo).as_deref(), Some("feat"));
    let redone = j.step(&r, true, None, &Mutex::new(())).unwrap();
    assert_eq!(redone.switch_to.as_deref(), Some("feat"));
    assert_eq!(on_branch(&r), "feat");
}

/// On a detached HEAD, undoing a commit resets HEAD where it is: nothing to say it switches.
#[test]
fn undo_a_commit_on_a_detached_head_does_not_switch() {
    let sb = Sandbox::new("j-detached");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let base = rev(&r, "HEAD");
    run(&r, &["switch", "-q", "--detach"]).unwrap();
    let j = Journal::default();
    fs::write(r.join("a.txt"), "b\n").unwrap();
    stage(&r, &["a.txt".into()]).unwrap();
    j.record(&r, Action::new("Commit", Mode::Soft), |r| {
        commit(r, "detached", &CommitOptions::default(), &Net::default())
    })
    .unwrap();
    assert_eq!(j.view(&r).undo[0].switch_to, None);
    let undone = j.step(&r, false, None, &Mutex::new(())).unwrap();
    assert_eq!(undone.switch_to, None);
    assert_eq!(rev(&r, "HEAD"), base);
    assert_eq!(j.view(&r).redo[0].switch_to, None);
}

/// Undoing a pull just leaves the branch behind again; undoing a pushed commit would need
/// a force push, so it's refused.
#[test]
fn undo_takes_back_a_pull_but_not_a_pushed_commit() {
    let sb = Sandbox::new("j-pushed");
    let c = sb.remote_with_clones(2);
    let (a, b) = (&c[0], &c[1]);
    write_commit(a, "x.txt", "x\n", "from a");
    push(a, false, None, &Net::default()).unwrap();
    let before = rev(b, "HEAD");
    let j = Journal::default();
    j.record(b, Action::new("Pull", Mode::Keep), |r| {
        pull(r, PullMode::Ff, false, &Net::default())
    })
    .unwrap();
    step(&j, b, false).unwrap();
    assert_eq!(rev(b, "HEAD"), before);
    step(&j, b, true).unwrap();

    fs::write(b.join("y.txt"), "y\n").unwrap();
    stage(b, &["y.txt".into()]).unwrap();
    j.record(b, Action::new("Commit", Mode::Soft), |r| {
        commit(r, "from b", &CommitOptions::default(), &Net::default())
    })
    .unwrap();
    assert!(j.view(b).undo_blocked.is_none());
    push(b, false, None, &Net::default()).unwrap();
    let why = j.view(b).undo_blocked.unwrap();
    assert!(why.contains("force push"), "{why}");
    assert!(step(&j, b, false).is_err());
}

/// A rebase that stops on conflicts is one entry once continued, undone to where it started.
#[test]
fn undo_a_rebase_continued_after_conflicts() {
    let sb = Sandbox::new("j-rebase");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "base\n", "base");
    run(&r, &["switch", "-q", "-c", "feat"]).unwrap();
    write_commit(&r, "a.txt", "feat\n", "feat");
    run(&r, &["switch", "-q", "main"]).unwrap();
    write_commit(&r, "a.txt", "main\n", "main");
    run(&r, &["switch", "-q", "feat"]).unwrap();
    let before = rev(&r, "HEAD");
    let j = Journal::default();
    let action = || Action::new("Rebase onto main", Mode::Keep);
    assert!(j
        .record(&r, action(), |r| rebase(r, "main", false, None))
        .unwrap());
    assert!(j.view(&r).undo.is_empty());
    fs::write(r.join("a.txt"), "both\n").unwrap();
    stage(&r, &["a.txt".into()]).unwrap();
    assert!(!j.record(&r, action(), op_continue).unwrap());
    let v = j.view(&r);
    assert_eq!(v.undo.len(), 1);
    assert_eq!(v.undo[0].label, "Rebase onto main");
    step(&j, &r, false).unwrap();
    assert_eq!(rev(&r, "HEAD"), before);
    assert_eq!(on_branch(&r), "feat");
    assert_eq!(fs::read_to_string(r.join("a.txt")).unwrap(), "feat\n");
}

/// An annotated tag carries its message and goes along with `--follow-tags`; a lightweight
/// one needs its own push. Creating and deleting tags are undo entries.
/// Tags a fetch brings in while some other action runs (the background fetch during a slow
/// hook, a pull's) are not that action's: undoing it keeps them, and they record nothing.
#[test]
fn tags_fetched_during_an_action_are_not_part_of_it() {
    let sb = Sandbox::new("j-fetched-tag");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    let j = Journal::default();
    fs::write(r.join("a.txt"), "b\n").unwrap();
    stage(&r, &["a.txt".into()]).unwrap();
    j.record(&r, Action::new("Commit", Mode::Soft), |r| {
        run(r, &["tag", "fetched", "HEAD"]).unwrap();
        commit(r, "second", &CommitOptions::default(), &Net::default())
    })
    .unwrap();
    step(&j, &r, false).unwrap();
    assert!(tags(&r).unwrap().contains(&"fetched".to_string()));
    // A tag alone moving (a pull that only brought tags) is no entry and keeps Redo.
    j.record(&r, Action::new("Pull", Mode::Keep), |r| {
        run(r, &["tag", "v9", "HEAD"]).map(|_| ())
    })
    .unwrap();
    let v = j.view(&r);
    assert!(v.undo.is_empty() && v.redo.len() == 1);
}

fn discard_files(j: &Journal, r: &Path, paths: &[String]) {
    let list = paths.to_vec();
    let write = move |r: &Path| discard(r, &list).map(|_| vec![]);
    let label = crate::journal::files_label("Discard", paths);
    let (_, entry) = j
        .replace_entry(r, label, "discarded", paths, &Mutex::new(()), write)
        .unwrap();
    // The id a toast's Undo is given is the entry this recorded.
    assert_eq!(entry, j.last(r));
}

/// Discard puts the old versions in the Trash (a temporary folder under test), and undo
/// writes them back unless the file changed since.
#[test]
fn undo_and_redo_a_discard() {
    let sb = Sandbox::new("j-discard");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "base");
    write_commit(&r, "dir/b.txt", "b\n", "b");
    fs::write(r.join("a.txt"), "agent's work\n").unwrap();
    fs::remove_file(r.join("dir/b.txt")).unwrap();
    let j = Journal::default();
    let paths: Vec<String> = vec!["a.txt".into(), "dir/b.txt".into()];
    discard_files(&j, &r, &paths);
    assert_eq!(fs::read_to_string(r.join("a.txt")).unwrap(), "a\n");
    assert!(r.join("dir/b.txt").exists());
    let v = j.view(&r);
    assert_eq!(v.undo[0].label, "Discard 2 files");
    assert!(v.undo_blocked.is_none());

    step(&j, &r, false).unwrap();
    assert_eq!(
        fs::read_to_string(r.join("a.txt")).unwrap(),
        "agent's work\n"
    );
    assert!(!r.join("dir/b.txt").exists(), "deleted again");
    step(&j, &r, true).unwrap();
    assert_eq!(fs::read_to_string(r.join("a.txt")).unwrap(), "a\n");

    // Written after the discard: undoing it now would lose that.
    fs::write(r.join("a.txt"), "newer\n").unwrap();
    assert!(j.view(&r).undo_blocked.is_some());
    assert!(step(&j, &r, false).is_err());
    assert_eq!(fs::read_to_string(r.join("a.txt")).unwrap(), "newer\n");
}

/// A deleted submodule comes back as a folder; undo leaves it and puts back the rest.
#[test]
fn undoing_a_discard_that_brought_back_a_submodule() {
    let sb = Sandbox::new("j-discard-sub");
    let r = repo_with_submodule(&sb);
    fs::write(r.join("a.txt"), "agent's work\n").unwrap();
    fs::remove_dir_all(r.join("sub")).unwrap();
    let j = Journal::default();
    let paths: Vec<String> = vec!["sub".into(), "a.txt".into()];
    discard_files(&j, &r, &paths);
    assert!(r.join("sub").is_dir());
    assert_eq!(j.view(&r).undo[0].label, "Discard 2 files");

    step(&j, &r, false).unwrap();
    assert_eq!(
        fs::read_to_string(r.join("a.txt")).unwrap(),
        "agent's work\n"
    );
    assert!(r.join("sub").is_dir());
}

/// A folder's Discard in the tree view sends every changed file under it: all of them go to the
/// Trash in one entry, files elsewhere stay, and undo brings the whole folder's work back.
#[test]
fn discarding_a_folder_and_undoing_it() {
    let sb = Sandbox::new("j-discard-folder");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "src/a.txt", "a\n", "a");
    write_commit(&r, "src/lib/b.txt", "b\n", "b");
    write_commit(&r, "other.txt", "o\n", "o");
    fs::write(r.join("src/a.txt"), "agent a\n").unwrap();
    fs::remove_file(r.join("src/lib/b.txt")).unwrap();
    fs::write(r.join("other.txt"), "agent o\n").unwrap();
    let under: Vec<String> = status(&r)
        .unwrap()
        .unstaged
        .iter()
        .map(|f| f.path.clone())
        .filter(|p| p.starts_with("src/"))
        .collect();
    assert_eq!(under, ["src/a.txt", "src/lib/b.txt"]);
    let j = Journal::default();
    discard_files(&j, &r, &under);
    assert_eq!(fs::read_to_string(r.join("src/a.txt")).unwrap(), "a\n");
    assert_eq!(fs::read_to_string(r.join("src/lib/b.txt")).unwrap(), "b\n");
    assert_eq!(
        fs::read_to_string(r.join("other.txt")).unwrap(),
        "agent o\n"
    );
    assert_eq!(j.view(&r).undo[0].label, "Discard 2 files");

    step(&j, &r, false).unwrap();
    assert_eq!(
        fs::read_to_string(r.join("src/a.txt")).unwrap(),
        "agent a\n"
    );
    assert!(!r.join("src/lib/b.txt").exists(), "deleted again");
    let back: Vec<String> = status(&r)
        .unwrap()
        .unstaged
        .iter()
        .map(|f| f.path.clone())
        .collect();
    assert_eq!(back, ["other.txt", "src/a.txt", "src/lib/b.txt"]);
}

#[test]
fn an_entry_id_names_one_worktrees_action_only() {
    let sb = Sandbox::new("j-two-repos");
    let (a, b) = (sb.path("a"), sb.path("b"));
    let j = Journal::default();
    for r in [&a, &b] {
        init(r);
        write_commit(r, "base.txt", "base\n", "base");
        fs::write(r.join("x.txt"), "x\n").unwrap();
        stage(r, &["x.txt".into()]).unwrap();
        j.record(r, Action::new("Commit", Mode::Soft), |r| {
            commit(r, "x", &CommitOptions::default(), &Net::default())
        })
        .unwrap();
    }
    let (ia, ib) = (j.last(&a).unwrap(), j.last(&b).unwrap());
    assert_ne!(ia, ib);
    // A toast's Undo from a, clicked once b is open, takes nothing back in b.
    let tip = rev(&b, "HEAD");
    assert!(j.step(&b, false, Some(ia), &Mutex::new(())).is_err());
    assert_eq!(rev(&b, "HEAD"), tip);
    j.step(&a, false, Some(ia), &Mutex::new(())).unwrap();
}

/// "Take Current Version" on a file being resolved by hand (or by an agent): undo brings back
/// what was written and the conflict itself, until the merge goes on.
#[test]
fn taking_a_side_of_a_conflict_can_be_undone() {
    let sb = Sandbox::new("j-resolve");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "dir/a b.txt", "base\n", "base");
    write_commit(&r, "gone.txt", "base\n", "gone");
    switch_branch(&r, "feature", true, &Net::default()).unwrap();
    write_commit(&r, "dir/a b.txt", "feature\n", "f");
    write_commit(&r, "gone.txt", "feature\n", "g");
    switch_branch(&r, "main", false, &Net::default()).unwrap();
    write_commit(&r, "dir/a b.txt", "main\n", "m");
    run(&r, &["rm", "-q", "gone.txt"]).unwrap();
    commit(&r, "rm", &CommitOptions::default(), &Net::default()).unwrap();
    assert!(merge(&r, "feature", MergeKind::Ff, false).unwrap());
    fs::write(r.join("dir/a b.txt"), "half resolved\n").unwrap();
    fs::write(r.join("gone.txt"), "kept by hand\n").unwrap();

    let state = || run_text(&r, &["status", "--porcelain"]).unwrap();
    let read = |p: &str| fs::read_to_string(r.join(p)).ok();
    let conflicted = "UU \"dir/a b.txt\"\nDU gone.txt\n";
    assert_eq!(state(), conflicted);
    let stages = run_text(&r, &["ls-files", "-u"]).unwrap();
    let j = Journal::default();
    let paths = ["dir/a b.txt".to_string(), "gone.txt".to_string()];
    let take = |paths: &[String], side: Side| {
        let list = paths.to_vec();
        let write = move |r: &Path| resolve_sides(r, &list, side);
        j.resolve(&r, "Resolve".into(), paths, &Mutex::new(()), write)
    };
    let id = take(&paths, Side::Ours).unwrap();
    assert_eq!(id, j.last(&r));
    assert_eq!(
        (read("dir/a b.txt"), read("gone.txt")),
        (Some("main\n".into()), None)
    );

    for _ in 0..2 {
        step(&j, &r, false).unwrap();
        assert_eq!(state(), conflicted);
        assert_eq!(run_text(&r, &["ls-files", "-u"]).unwrap(), stages);
        assert_eq!(read("dir/a b.txt").as_deref(), Some("half resolved\n"));
        assert_eq!(read("gone.txt").as_deref(), Some("kept by hand\n"));
        step(&j, &r, true).unwrap();
        assert_eq!(read("dir/a b.txt").as_deref(), Some("main\n"));
        assert!(run_text(&r, &["ls-files", "-u"]).unwrap().is_empty());
    }

    // One that isn't in conflict any more: none of them is touched.
    step(&j, &r, false).unwrap();
    stage(&r, &["gone.txt".into()]).unwrap();
    assert!(take(&paths, Side::Theirs).is_err());
    assert_eq!(read("dir/a b.txt").as_deref(), Some("half resolved\n"));

    // Merged since: the conflict's stages must not come back into a finished merge.
    take(&paths[..1], Side::Ours).unwrap();
    assert!(j.view(&r).undo_blocked.is_none());
    assert!(!op_continue(&r).unwrap());
    assert!(j.view(&r).undo_blocked.is_some());
    assert!(step(&j, &r, false).is_err());
    assert_eq!(state(), "");
}
