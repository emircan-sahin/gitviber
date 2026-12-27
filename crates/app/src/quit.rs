//! ⌘Q and closing the main window: asks first while leaving would stop something (an agent
//! working, a command running in a terminal, a push or pull on its way), then about unsaved text
//! nothing else keeps; then it saves the state, ends the terminals' shells and goes. A second ⌘Q
//! answers the question on screen about what runs, never one that hasn't been seen, and never the
//! one about text. Dock → Quit, a log out and a shutdown (macOS) go the same way.

use std::time::{Duration, Instant};

use gitviber_ui::actions::app;
use gitviber_ui::{Settings, state};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Global, Task};

/// A held ⌘Q repeats its key equivalent: a second quit sooner than this is the same press.
const REPEAT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// Looking at what runs, or asking the user about it.
    Asking,
    /// Asking about unsaved text.
    Settling,
    Leaving,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// Look at what runs, and ask if anything does.
    Ask,
    /// On to the unsaved text, and out when there's none to ask about.
    Settle,
    /// The question on screen comes forward.
    Show,
    Leave,
}

/// `since`: how long ago the quit being decided came.
pub fn on_quit(phase: Phase, since: Duration, ask: bool) -> (Phase, Then) {
    match phase {
        Phase::Idle if ask => (Phase::Asking, Then::Ask),
        Phase::Idle => (Phase::Settling, Then::Settle),
        Phase::Asking if since < REPEAT => (phase, Then::Nothing),
        Phase::Asking => (Phase::Settling, Then::Settle),
        Phase::Settling => (phase, Then::Show),
        Phase::Leaving => (Phase::Leaving, Then::Nothing),
    }
}

/// The user's answer, or what was found running (`go` when nothing was).
pub fn on_answer(phase: Phase, go: bool) -> (Phase, Then) {
    match phase {
        Phase::Asking if go => (Phase::Settling, Then::Settle),
        Phase::Settling if go => (Phase::Leaving, Then::Leave),
        Phase::Asking | Phase::Settling => (Phase::Idle, Then::Nothing),
        // Late: a second ⌘Q decided already.
        phase => (phase, Then::Nothing),
    }
}

type OnStay = Box<dyn FnOnce(&mut App)>;

struct Quit {
    phase: Phase,
    at: Option<Instant>,
    /// Told when the quit being decided is called off (Cancel), so what waited on it can undo.
    on_stay: Vec<OnStay>,
    /// The window with the question about what runs, while it's on screen.
    asked_in: Option<AnyWindowHandle>,
    _asking: Option<Task<()>>,
}

impl Global for Quit {}

fn get(cx: &mut App) -> &mut Quit {
    if !cx.has_global::<Quit>() {
        cx.set_global(Quit {
            phase: Phase::Idle,
            at: None,
            on_stay: Vec::new(),
            asked_in: None,
            _asking: None,
        });
    }
    cx.global_mut::<Quit>()
}

/// Registered after the shared window commands: the last listener runs first and stops there.
pub fn install(cx: &mut App) {
    cx.on_action(|_: &app::Quit, cx| request(cx));
    #[cfg(target_os = "macos")]
    {
        let cx = cx.to_async();
        gpui_macos::termination::on_should_terminate(move || {
            // Once AppKit's call is over: the app may be in the middle of something here.
            cx.spawn(async move |cx| cx.update(system_asks)).detach();
        });
    }
}

/// How long macOS waits to hear whether the app ends, while it looks at what runs.
#[cfg(any(test, target_os = "macos"))]
const SYSTEM_WAIT: Duration = Duration::from_secs(5);

/// macOS wants the app to end (Dock → Quit, a log out, a shutdown): it goes when there's nothing to
/// ask. Else macOS hears no at once and the question is asked as for ⌘Q: a log out is called off
/// rather than held up until somebody answers.
#[cfg(any(test, target_os = "macos"))]
fn system_asks(cx: &mut App) {
    match get(cx).phase {
        Phase::Idle => {
            request(cx);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(SYSTEM_WAIT).await;
                cx.update(|cx| {
                    if get(cx).phase != Phase::Leaving {
                        tell_system_no();
                    }
                });
            })
            .detach();
        }
        Phase::Asking | Phase::Settling => {
            tell_system_no();
            show_question(cx);
        }
        Phase::Leaving => {}
    }
}

fn tell_system_no() {
    #[cfg(target_os = "macos")]
    gpui_macos::termination::stay();
}

/// A question comes up: macOS isn't kept waiting for its answer, and the app comes forward.
fn asking(cx: &mut App) {
    tell_system_no();
    cx.activate(true);
}

/// Brings the window with the question forward.
fn show_question(cx: &mut App) {
    cx.activate(true);
    let handle = get(cx)
        .asked_in
        .or_else(|| crate::workspace_view::main_window(cx));
    let shown = handle.is_some_and(|h| {
        h.update(cx, |_, window, cx| {
            window.activate_window();
            window.has_active_dialog(cx)
        })
        .unwrap_or(false)
    });
    // Closed without an answer: asked anew, or the app could never be quit.
    if !shown && get(cx).phase == Phase::Settling {
        settle_then_leave(cx);
    }
}

/// `request`, telling `on_stay` if the user calls the quit off.
pub fn request_or(on_stay: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    get(cx).on_stay.push(Box::new(on_stay));
    request(cx);
}

/// ⌘Q, or the main window's close.
pub fn request(cx: &mut App) {
    let ask = Settings::get(cx).ask_before_quit;
    let q = get(cx);
    let since = q.at.map_or(Duration::MAX, |at| at.elapsed());
    let (phase, then) = on_quit(q.phase, since, ask);
    if phase == Phase::Asking && q.phase != Phase::Asking {
        q.at = Some(Instant::now());
    }
    q.phase = phase;
    match then {
        Then::Settle => {
            // A second ⌘Q is a yes to what runs: its question goes, its late answer unheard.
            let q = get(cx);
            q._asking = None;
            if let Some(handle) = q.asked_in.take() {
                let _ = handle.update(cx, |_, window, cx| window.close_dialog(cx));
            }
            settle_then_leave(cx)
        }
        Then::Leave => leave(cx),
        Then::Show => show_question(cx),
        Then::Ask => {
            let running = stopped_by_leaving(cx);
            let task = cx.spawn(async move |cx| {
                let running = running.await;
                cx.update(|cx| ask_about(running, cx));
            });
            get(cx)._asking = Some(task);
        }
        Then::Nothing => {}
    }
}

fn answered(go: bool, cx: &mut App) {
    let q = get(cx);
    let was = q.phase;
    let (phase, then) = on_answer(was, go);
    q.phase = phase;
    q.asked_in = None;
    match then {
        Then::Settle => settle_then_leave(cx),
        Then::Leave => leave(cx),
        _ if was != phase => stayed(cx),
        _ => {}
    }
}

fn stayed(cx: &mut App) {
    tell_system_no();
    let q = get(cx);
    q.phase = Phase::Idle;
    for on_stay in std::mem::take(&mut q.on_stay) {
        on_stay(cx);
    }
}

/// Unsaved edits that wouldn't come back (a comment's draft) are asked about, in tabs and popped-out
/// ones at once: Cancel keeps the app. Edits a tab keeps itself are saved by it as it quits.
fn settle_then_leave(cx: &mut App) {
    get(cx).phase = Phase::Settling;
    if crate::dialogs::unsaved::ask_to_quit(answered, cx) {
        asking(cx);
    } else {
        leave(cx);
    }
}

/// What leaving now stops that's worth asking about: a push or pull on its way, the terminals'
/// running commands and agents mid-turn. An agent done with its turn is resumed on the next run.
fn stopped_by_leaving(cx: &mut App) -> Task<Vec<String>> {
    let net = gitviber_refs::net::NetActivity::global(cx)
        .read(cx)
        .current()
        .map(|r| r.label.to_string());
    let terminals = gitviber_terminal::stopped_by_quit(cx);
    cx.background_spawn(async move {
        let mut out: Vec<String> = net.into_iter().collect();
        out.extend(terminals.await);
        out
    })
}

fn ask_about(running: Vec<String>, cx: &mut App) {
    if get(cx).phase != Phase::Asking {
        return;
    }
    if running.is_empty() {
        return answered(true, cx);
    }
    // On the main window, brought forward: with Settings in front the ask went unseen.
    let Some(handle) = crate::workspace_view::main_window(cx)
        .or_else(|| cx.active_window())
        .or_else(|| cx.windows().into_iter().next())
    else {
        return answered(true, cx);
    };
    let message = format!(
        "Quitting GitViber stops what's still running: {}.",
        running.join(", ")
    );
    let asked = handle.update(cx, |_, window, cx| {
        window.activate_window();
        gitviber_refs::ask::ask(
            gitviber_refs::ask::Ask::new("Quit GitViber", message, "Quit").danger(),
            window,
            cx,
        )
    });
    let Ok(asked) = asked else {
        return answered(true, cx);
    };
    get(cx).asked_in = Some(handle);
    asking(cx);
    let task = cx.spawn(async move |cx| {
        let go = asked.await == Ok(true);
        cx.update(|cx| answered(go, cx));
    });
    get(cx)._asking = Some(task);
}

/// Saves what waits to be saved, the terminals' sessions with it, ends the shells (a pty's
/// child would outlive the app), quits.
fn leave(cx: &mut App) {
    get(cx).phase = Phase::Leaving;
    gitviber_ui::windows::mark_quitting(cx);
    crate::popout_tab::dock_for_quit(cx);
    // The tabs, docked ones too, are saved at the end of this effect cycle.
    cx.defer(finish_leaving);
}

fn finish_leaving(cx: &mut App) {
    state::flush(cx);
    crate::crash::quitting();
    // Before the shells go: the terminals' save reads their sessions and agents' resume commands.
    gitviber_terminal::save_before_quit(cx);
    if gitviber_ui::has_core(cx) {
        gitviber_ui::core(cx).ptys.kill_all();
    }
    cx.quit();
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: Duration = Duration::from_secs(5);

    #[test]
    fn quit_asks_then_leaves_on_go() {
        assert_eq!(
            on_quit(Phase::Idle, LATER, true),
            (Phase::Asking, Then::Ask)
        );
        assert_eq!(
            on_answer(Phase::Asking, true),
            (Phase::Settling, Then::Settle)
        );
        assert_eq!(
            on_answer(Phase::Settling, true),
            (Phase::Leaving, Then::Leave)
        );
        // Asking is off: straight to the unsaved text.
        assert_eq!(
            on_quit(Phase::Idle, LATER, false),
            (Phase::Settling, Then::Settle)
        );
    }

    #[test]
    fn cancel_keeps_the_app_and_a_later_quit_asks_again() {
        assert_eq!(
            on_answer(Phase::Asking, false),
            (Phase::Idle, Then::Nothing)
        );
        assert_eq!(
            on_answer(Phase::Settling, false),
            (Phase::Idle, Then::Nothing)
        );
        assert_eq!(on_quit(Phase::Idle, LATER, true).0, Phase::Asking);
    }

    #[test]
    fn a_second_quit_answers_only_what_runs() {
        // On to the unsaved text, which it hasn't been asked about.
        assert_eq!(
            on_quit(Phase::Asking, LATER, true),
            (Phase::Settling, Then::Settle)
        );
        for ask in [true, false] {
            assert_eq!(
                on_quit(Phase::Settling, LATER, ask),
                (Phase::Settling, Then::Show)
            );
        }
        assert_eq!(
            on_quit(Phase::Leaving, LATER, true),
            (Phase::Leaving, Then::Nothing)
        );
    }

    #[test]
    fn a_held_quit_key_repeating_is_one_press() {
        let soon = Duration::from_millis(80);
        assert_eq!(
            on_quit(Phase::Asking, soon, true),
            (Phase::Asking, Then::Nothing)
        );
    }

    #[gpui_kit::test]
    fn cancel_tells_whoever_waited_on_the_quit(cx: &mut gpui_kit::TestAppContext) {
        let told = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            let t = told.clone();
            let q = get(cx);
            q.phase = Phase::Asking;
            q.on_stay.push(Box::new(move |_| t.set(t.get() + 1)));
            answered(false, cx);
            assert_eq!(get(cx).phase, Phase::Idle);
            // Told once: a later Cancel doesn't repeat it.
            get(cx).phase = Phase::Asking;
            answered(false, cx);
        });
        assert_eq!(told.get(), 1);
    }

    struct Draft;
    impl gpui_kit::Render for Draft {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }
    impl gitviber_ui::workspace::TabItem for Draft {
        fn tab_title(&self, _: &App) -> gpui_kit::SharedString {
            "#7 Fix it".into()
        }
        fn is_dirty(&self, _: &App) -> bool {
            true
        }
    }

    /// The main window with a tab whose text nothing else keeps.
    fn with_a_draft(cx: &mut gpui_kit::TestAppContext) -> AnyWindowHandle {
        gitviber_ui::test_support::config_dir("quit-draft");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            crate::dialogs::unsaved::install(cx);
        });
        cx.add_window(|window, cx| {
            let ws = cx.new(gitviber_ui::Workspace::new);
            gitviber_ui::Workspace::register_window(&ws, window, cx);
            crate::workspace_view::set_main_for_test(window.window_handle(), &ws, cx);
            let draft = cx.new(|_| Draft);
            ws.update(cx, |ws, cx| ws.add_tab("pull::7", draft, None, cx));
            // Kept alive with its window.
            window.on_window_should_close(cx, move |_, _| ws.entity_id().as_u64() != 0);
            let view = cx.new(|_| Draft);
            gpui_kit::base::Root::new(view, window, cx)
        })
        .into()
    }

    fn dialog_open(window: AnyWindowHandle, cx: &mut gpui_kit::TestAppContext) -> bool {
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    }

    #[gpui_kit::test]
    fn a_second_quit_never_answers_for_unsaved_text(cx: &mut gpui_kit::TestAppContext) {
        let window = with_a_draft(cx);
        cx.update(|cx| {
            get(cx).phase = Phase::Asking;
            ask_about(vec!["npm run dev".into()], cx);
        });
        assert!(dialog_open(window, cx));
        // Yes to what runs; the unsaved text is asked about next, and a third press answers nothing.
        for _ in 0..2 {
            cx.update(|cx| {
                get(cx).at = Instant::now().checked_sub(LATER);
                request(cx);
            });
            assert!(dialog_open(window, cx));
            assert_eq!(cx.update(|cx| get(cx).phase), Phase::Settling);
        }
        // One dialog, the first gone; closed without an answer it comes back on the next press.
        let close = |cx: &mut gpui_kit::TestAppContext| {
            let _ = window.update(cx, |_, window, cx| window.close_dialog(cx));
        };
        close(cx);
        assert!(!dialog_open(window, cx));
        cx.update(request);
        assert!(dialog_open(window, cx));
        // Cancel: the app stays.
        close(cx);
        cx.update(|cx| answered(false, cx));
        assert_eq!(cx.update(|cx| get(cx).phase), Phase::Idle);
    }

    #[gpui_kit::test]
    fn the_dock_and_a_log_out_ask_like_the_keys(cx: &mut gpui_kit::TestAppContext) {
        let window = with_a_draft(cx);
        cx.update(|cx| Settings::update(cx, |s| s.ask_before_quit = false));
        cx.update(system_asks);
        assert!(dialog_open(window, cx));
        assert_eq!(cx.update(|cx| get(cx).phase), Phase::Settling);
        // Asked again while the question is up: still that question.
        cx.update(system_asks);
        assert!(dialog_open(window, cx));
        assert_eq!(cx.update(|cx| get(cx).phase), Phase::Settling);
    }

    /// The app with its terminal panel open over two real shells, each alive long enough that its
    /// end closes its pane. Returns the config folder, the window, its panel and the shells.
    fn with_two_terminals(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (
        std::path::PathBuf,
        AnyWindowHandle,
        gpui_kit::Entity<gitviber_terminal::TerminalPanel>,
    ) {
        let dir = gitviber_ui::test_support::config_dir("quit-shells");
        // SAFETY: nextest gives each test its own process; no shell has started yet.
        unsafe {
            std::env::set_var("SHELL", "/bin/sh");
            std::env::set_var("HOME", &dir);
        }
        // The shells' threads are real ones: the scheduler is told to expect them.
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            gitviber_terminal::init(cx);
        });
        let mut built = None;
        let window: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let ws = cx.new(gitviber_ui::Workspace::new);
                gitviber_ui::Workspace::register_window(&ws, window, cx);
                crate::workspace_view::set_main_for_test(window.window_handle(), &ws, cx);
                ws.update(cx, |ws, cx| {
                    ws.set_open(gitviber_ui::workspace::Slot::Bottom, true, cx)
                });
                let panel = gitviber_ui::Workspace::ensure_panel(&ws, "terminal", window, cx)
                    .and_then(|p| p.view().downcast::<gitviber_terminal::TerminalPanel>().ok())
                    .expect("the terminal panel");
                built = Some((ws.clone(), panel.clone()));
                // Kept alive with its window.
                window.on_window_should_close(cx, move |_, _| ws.entity_id().as_u64() != 0);
                gpui_kit::base::Root::new(panel, window, cx)
            })
            .into();
        cx.run_until_parked();
        let (_, panel) = built.unwrap();
        // A shell starts as its pane is first drawn: the one the open panel makes, and a second.
        let draw = |cx: &mut gpui_kit::TestAppContext| {
            let _ = window.update(cx, |_, window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        };
        draw(cx);
        let _ = window.update(cx, |_, window, cx| {
            panel.update(cx, |p, cx| p.new_terminal(window, cx));
        });
        draw(cx);
        until(cx, |cx| {
            let panes: Vec<_> = panel.read(cx).panes().cloned().collect();
            panes.len() == 2 && panes.iter().all(|p| p.read(cx).pty_id().is_some())
        });
        // Past the age under which a shell's end leaves its pane up, saying how it ended.
        std::thread::sleep(Duration::from_millis(1100));
        (dir, window, panel)
    }

    /// Lets what reader threads send arrive, until `done` or a few seconds.
    #[track_caller]
    fn until(cx: &mut gpui_kit::TestAppContext, done: impl Fn(&mut App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            // A pane nobody looks at takes its output on a timer.
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            if cx.update(&done) {
                return;
            }
            assert!(Instant::now() < deadline, "waited ten seconds");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The panes terminals.json holds, and whether state.json has the terminal panel closed.
    fn on_disk(dir: &std::path::Path) -> (usize, bool) {
        let read = |name: &str| -> serde_json::Value {
            std::fs::read_to_string(dir.join(name))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default()
        };
        let panes = read("terminals.json")["tabs"]["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|g| g["panes"].as_array().map_or(0, Vec::len))
            .sum();
        let closed = read("state.json")["panels"]["bottom"]["collapsed"] == true;
        (panes, closed)
    }

    /// macOS ends the app (Dock → Quit, a log out) with its event loop still running: the exits
    /// of the shells we ended arrive after leaving, and nothing of theirs may be saved.
    #[gpui_kit::test]
    fn the_shells_ending_after_we_leave_change_nothing_saved(cx: &mut gpui_kit::TestAppContext) {
        let (dir, window, panel) = with_two_terminals(cx);
        let shells = cx.update(|cx| panel.read(cx).panes().cloned().collect::<Vec<_>>());
        // One in a window of its own, which its panel saves and would close.
        let _ = window.update(cx, |_, window, cx| {
            panel.update(cx, |p, cx| p.pop_out_focused_pane(window, cx));
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2, "popped out");
        cx.update(leave);
        cx.run_until_parked();
        assert_eq!(on_disk(&dir), (2, false), "saved as we leave");
        until(cx, |cx| shells.iter().all(|p| p.read(cx).has_exited()));
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        // As AppKit ends the app: the quit observers save once more.
        cx.update(|cx| cx.shutdown());
        assert_eq!(on_disk(&dir), (2, false), "after the shells' exits");
    }

    #[gpui_kit::test]
    fn after_a_cancelled_quit_a_shell_ending_is_saved_as_ever(cx: &mut gpui_kit::TestAppContext) {
        let (dir, window, panel) = with_two_terminals(cx);
        cx.update(crate::dialogs::unsaved::install);
        cx.update(|cx| {
            get(cx).phase = Phase::Asking;
            ask_about(vec!["npm run dev".into()], cx);
        });
        assert!(dialog_open(window, cx));
        cx.update(|cx| answered(false, cx));
        assert!(!cx.update(|cx| gitviber_ui::windows::is_quitting(cx)));
        let pty = cx.update(|cx| {
            panel
                .read(cx)
                .panes()
                .next()
                .and_then(|p| p.read(cx).pty_id())
                .expect("a shell")
        });
        cx.update(|cx| {
            let core = gitviber_ui::core(cx);
            gitviber_core::api::app::pty_write(&core, pty, "exit\r".into(), false).unwrap();
        });
        until(cx, |cx| panel.read(cx).panes().count() == 1);
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        cx.update(gitviber_ui::state::flush);
        assert_eq!(on_disk(&dir), (1, false));
    }

    #[test]
    fn a_late_answer_changes_nothing() {
        for go in [true, false] {
            assert_eq!(
                on_answer(Phase::Leaving, go),
                (Phase::Leaving, Then::Nothing)
            );
            assert_eq!(on_answer(Phase::Idle, go), (Phase::Idle, Then::Nothing));
        }
    }
}
