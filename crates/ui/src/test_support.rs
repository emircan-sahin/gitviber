//! For the tests of every GitViber crate (with `install_core`). nextest runs each test in a
//! process of its own, so a folder named by the pid is the test's alone while it runs.

use std::path::PathBuf;
use std::sync::Mutex;

use gpui_kit::App;
#[cfg(any(test, feature = "snapshot"))]
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
};

use crate::Settings;
#[cfg(any(test, feature = "snapshot"))]
use crate::Workspace;

/// The folders `temp_dir` made in this process, removed when it exits.
static MADE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// `$TMPDIR/gitviber-<name>-<pid>`, emptied the first time this process asks for it and removed
/// when the process exits, a failed test's too: pids come round again, and a later test given
/// this one's would read what it left.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gitviber-{name}-{}", std::process::id()));
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if !made.contains(&dir) {
        let _ = std::fs::remove_dir_all(&dir);
        if made.is_empty() {
            // SAFETY: registers a plain function; it runs once, on the process's exit.
            unsafe { atexit(remove_made) };
        }
        made.push(dir.clone());
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `temp_dir(name)`, made the config folder (`GITVIBER_CONFIG_DIR`) for the rest of the test.
pub fn config_dir(name: &str) -> PathBuf {
    let dir = temp_dir(name);
    // SAFETY: each test runs in its own process (nextest), and sets this before it starts threads.
    unsafe { std::env::set_var("GITVIBER_CONFIG_DIR", &dir) };
    dir
}

/// The default settings and the theme built from them: globals the app always has, which shared
/// widgets read as they render (a tooltip's chord, the theme's colors). Without touching the
/// settings file; call after gpui-kit's init.
pub fn install_theme(cx: &mut App) {
    cx.set_global(Settings::default());
    crate::theme::refresh(cx);
}

/// Draws the workspace's active tab, as the app's center does: real keys and clicks reach the
/// tab's own handlers.
#[cfg(any(test, feature = "snapshot"))]
pub struct Center(pub Entity<Workspace>);

#[cfg(any(test, feature = "snapshot"))]
impl Render for Center {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.0.read(cx);
        let view = ws.tabs().active().and_then(|t| t.item.view());
        div()
            .key_context(crate::keymap::ROOT_CONTEXT)
            .track_focus(ws.center_focus())
            .size_full()
            .children(view)
    }
}

/// A window with `ws` registered and its active tab drawn (`Center`), under the root dialogs need.
#[cfg(any(test, feature = "snapshot"))]
pub fn center_window<'a>(
    ws: &Entity<Workspace>,
    cx: &'a mut TestAppContext,
) -> &'a mut VisualTestContext {
    let center = ws.clone();
    let handle = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| {
            cx.observe(&center, |_, _, cx| cx.notify()).detach();
            Center(center)
        });
        gpui_kit::base::Root::new(view, window, cx)
    });
    let cx = VisualTestContext::from_window(*handle, cx).into_mut();
    cx.update(|window, cx| Workspace::register_window(ws, window, cx));
    cx
}

/// Lets loads land and draws, so clicks and keys find what's shown.
#[cfg(any(test, feature = "snapshot"))]
pub fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.run_until_parked();
}

/// Has the active tab open another one from inside its own update: `ask` is what the user does in
/// it (a key, a click) or its handler. Opening from a tab is what a test calling `Workspace::open`
/// from outside can't try: gpui can't read the asking view until its update is over, and reading
/// it then aborts the app. Ends with the tab under `expected` active and its view built.
#[cfg(any(test, feature = "snapshot"))]
#[track_caller]
pub fn opens_from_tab(
    ws: &Entity<Workspace>,
    expected: &str,
    cx: &mut VisualTestContext,
    ask: impl FnOnce(&mut VisualTestContext),
) {
    settle(cx);
    let active = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| ws.read(cx).tabs().active_key().map(ToString::to_string))
    };
    let before = active(cx);
    assert!(before.is_some(), "a tab asks");
    assert_ne!(before.as_deref(), Some(expected), "it opens another one");
    ask(cx);
    settle(cx);
    assert_eq!(active(cx).as_deref(), Some(expected));
    let built = cx.update(|_, cx| {
        let tab = ws.read(cx).tabs().active();
        tab.is_some_and(|t| t.item.handle().is_some())
    });
    assert!(built, "{expected} has its view");
}

extern "C" fn remove_made() {
    for dir in MADE.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> std::ffi::c_int;
}
