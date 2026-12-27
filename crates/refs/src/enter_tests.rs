//! Enter in a form's field is the form's own submit: the dialog it opens in binds Enter to
//! Confirm, which closed it before the field's news reached the form, and nothing happened.

use std::path::{Path, PathBuf};

use gitviber_ui::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext,
    Window, div,
};

struct Host;
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository with one commit on `main`, open in a window with a Root for dialogs.
fn window<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (PathBuf, Entity<Workspace>, &'a mut VisualTestContext) {
    let dir = gitviber_ui::test_support::temp_dir(&format!("refs-enter-{name}"));
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let repo = repo.canonicalize().unwrap();
    gitviber_ui::test_support::config_dir(&format!("refs-enter-config-{name}"));
    cx.update(|cx| {
        gitviber_ui::init(cx);
        gitviber_ui::install_core(cx);
        crate::init(cx);
    });
    let ws = cx.new(Workspace::new);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let host = cx.new(|_| Host);
        gpui_kit::base::Root::new(gpui_kit::AnyView::from(host), window, cx)
    });
    let open = repo.clone();
    cx.update(|window, cx| {
        Workspace::register_window(&ws, window, cx);
        ws.update(cx, |ws, cx| ws.open_project(open, window, cx));
    });
    cx.run_until_parked();
    (repo, ws, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

fn open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

/// Types `text` in the field the dialog focused and presses Enter.
fn enter(cx: &mut VisualTestContext, text: &str) {
    draw(cx);
    if !text.is_empty() {
        cx.simulate_input(text);
        draw(cx);
    }
    cx.simulate_keystrokes("enter");
    draw(cx);
}

#[gpui_kit::test]
fn enter_creates_the_new_branch(cx: &mut TestAppContext) {
    let (repo, _ws, cx) = window("branch", cx);
    cx.update(|window, cx| crate::branches::open_new_branch("refs/heads/main".into(), window, cx));
    assert!(open(cx), "opened");
    // Nothing typed: the form stays, with nothing made.
    enter(cx, "");
    assert!(open(cx), "an empty name keeps the form");
    // Taken: it stays too.
    enter(cx, "main");
    assert!(open(cx), "a taken name keeps the form");
    cx.simulate_keystrokes("secondary-a");
    enter(cx, "typed-and-entered");
    assert_eq!(
        git(&repo, &["branch", "--show-current"]),
        "typed-and-entered"
    );
    assert!(!open(cx), "done, it closes");
}

#[gpui_kit::test]
fn enter_creates_the_new_worktree(cx: &mut TestAppContext) {
    let (repo, _ws, cx) = window("worktree", cx);
    cx.update(|window, cx| crate::worktrees::open_new_worktree(None, window, cx));
    assert!(open(cx), "opened");
    enter(cx, "");
    assert!(open(cx), "an empty name keeps the form");
    enter(cx, "side");
    let listed = git(&repo, &["worktree", "list", "--porcelain"]);
    assert!(listed.contains("branch refs/heads/side"), "{listed}");
    assert!(!open(cx), "done, it closes");
}

#[gpui_kit::test]
fn enter_on_the_focused_remote_publishes_there(cx: &mut TestAppContext) {
    let (repo, _ws, cx) = window("publish", cx);
    let remote = repo.parent().unwrap().join("remote.git");
    git(
        repo.parent().unwrap(),
        &["init", "-q", "--bare", "remote.git"],
    );
    git(&repo, &["remote", "add", "first", remote.to_str().unwrap()]);
    git(
        &repo,
        &["remote", "add", "second", remote.to_str().unwrap()],
    );
    cx.executor().allow_parking();
    let state = cx.update(|window, cx| {
        let state = crate::RepoState::for_window(window, cx).expect("open");
        state.update(cx, |s, cx| s.refresh(cx));
        state
    });
    draw(cx);
    let status = state.read_with(cx, |s, _| s.status.clone()).expect("read");
    cx.update(|window, cx| crate::actions::choose_remote(&state, &status, window, cx));
    draw(cx);
    // In the window the next frame gives a remote's button the keys; a test draws no frames.
    cx.update(|window, cx| window.focus_next(cx));
    draw(cx);
    cx.simulate_keystrokes("enter");
    // A button is pressed as the key comes up, which `simulate_keystrokes` leaves out.
    cx.simulate_event(gpui_kit::KeyUpEvent {
        keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
    });
    draw(cx);
    assert!(!open(cx));
    assert!(
        git(&repo, &["ls-remote", "--heads", "first"]).contains("refs/heads/main"),
        "published"
    );
}
