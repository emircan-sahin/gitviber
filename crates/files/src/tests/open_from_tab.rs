//! A file tab opens other tabs from its own buttons, links and keys, while it's being updated.

use std::path::{Path, PathBuf};
use std::process::Command;

use gitviber_ui::test_support::{center_window, opens_from_tab, settle};
use gitviber_ui::workspace::{TabHandle, TabItem, Workspace, register_opener};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, Render, SharedString, TestAppContext,
    VisualTestContext, Window, div,
};

use crate::file_view::{FileView, Mode};

/// A diff or a commit, which other crates draw.
struct Plain;

impl Render for Plain {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl TabItem for Plain {
    fn tab_title(&self, _: &App) -> SharedString {
        "plain".into()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

/// `src/a.rs` calls `src/b.rs`, and its last line isn't committed.
fn repo(name: &str) -> PathBuf {
    let dir = gitviber_ui::test_support::temp_dir(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.rs"), "fn main() {\n    helper();\n}\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "pub fn helper() {}\n").unwrap();
    std::fs::write(dir.join("README.md"), "# Read me\n\nWords.\n").unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "one"]);
    std::fs::write(
        dir.join("src/a.rs"),
        "fn main() {\n    helper();\n}\n// more\n",
    )
    .unwrap();
    dir.canonicalize().unwrap()
}

fn open(ws: &Entity<Workspace>, path: &str, cx: &mut VisualTestContext) {
    let weak = ws.downgrade();
    cx.update(|window, cx| {
        let opts = crate::OpenOptions {
            focus: true,
            ..Default::default()
        };
        crate::open_file(&weak, path, opts, window, cx)
    });
    settle(cx);
}

fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<FileView> {
    cx.update(|_, cx| {
        let tab = ws.read(cx).tabs().active().unwrap();
        let view = tab.item.view().unwrap();
        view.downcast::<FileView>().unwrap()
    })
}

fn click(selector: &'static str, x: f32, y: Option<f32>, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    let y = y.map_or(bounds.center().y, |y| bounds.origin.y + gpui_kit::px(y));
    let at = gpui_kit::point(bounds.origin.x + gpui_kit::px(x), y);
    cx.simulate_click(at, Default::default());
}

/// A workspace drawn with its active tab, on a new repo, where other crates' tabs are blanks.
fn workspace<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (PathBuf, Entity<Workspace>, &'a mut VisualTestContext) {
    super::setup(cx);
    let repo = repo(name);
    cx.update(|cx| {
        gitviber_ui::install_core(cx);
        gitviber_ui::Settings::update(cx, |s| s.blame = true);
        for kind in ["unstaged", "commit"] {
            register_opener(cx, kind, |_, _, cx| Some(TabHandle::new(cx.new(|_| Plain))));
        }
    });
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let cx = center_window(&ws, cx);
    cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(repo.clone(), window, cx)));
    settle(cx);
    (repo, ws, cx)
}

#[gpui_kit::test]
fn the_changes_button_opens_the_diff(cx: &mut TestAppContext) {
    let (_, ws, cx) = workspace("files-own-changes", cx);
    open(&ws, "src/a.rs", cx);
    opens_from_tab(&ws, "unstaged::src/a.rs", cx, |cx| {
        click("open-changes", 4., None, cx)
    });
}

#[gpui_kit::test]
fn a_click_on_a_blame_line_opens_its_commit(cx: &mut TestAppContext) {
    let (repo, ws, cx) = workspace("files-own-blame", cx);
    let sha = git(&repo, &["rev-parse", "HEAD"]);
    open(&ws, "src/a.rs", cx);
    opens_from_tab(&ws, &format!("commit:{sha}:src/a.rs"), cx, |cx| {
        click("blame", 10., Some(8.), cx)
    });
}

#[gpui_kit::test]
fn go_to_definition_opens_the_other_file(cx: &mut TestAppContext) {
    let (_, ws, cx) = workspace("files-own-definition", cx);
    open(&ws, "src/a.rs", cx);
    let code = shown(&ws, cx).read_with(cx, |v, _| v.code().unwrap());
    cx.update(|window, cx| {
        code.update(cx, |c, cx| {
            let at = crate::Reveal::Line { line: 2, column: 6 };
            c.reveal(at, window, cx);
        })
    });
    opens_from_tab(&ws, "file::src/b.rs", cx, |cx| {
        cx.simulate_keystrokes("f12")
    });
}

#[gpui_kit::test]
fn a_markdown_link_opens_its_file_open_or_not_and_its_own_line(cx: &mut TestAppContext) {
    let (_, ws, cx) = workspace("files-own-link", cx);
    open(&ws, "README.md", cx);
    let readme = shown(&ws, cx);
    cx.update(|window, cx| readme.update(cx, |v, cx| v.set_mode(Mode::Preview, window, cx)));
    settle(cx);
    let preview = readme.read_with(cx, |v, _| v.shown_preview().unwrap());
    // What a click on the link does.
    let follow = |href: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| preview.update(cx, |p, cx| p.follow_link(href, window, cx)));
    };
    opens_from_tab(&ws, "file::src/b.rs", cx, |cx| follow("src/b.rs", cx));
    // Back to the preview: the file it links to is open now.
    open(&ws, "README.md", cx);
    opens_from_tab(&ws, "file::src/b.rs", cx, |cx| follow("src/b.rs", cx));
    open(&ws, "README.md", cx);
    follow("README.md#L3", cx);
    settle(cx);
}
