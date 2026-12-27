//! The tab as a window draws it, with no page view (a test has none to make): what the placer
//! makes of it, and the keys typed while its page area has the focus.

use super::*;
#[cfg(target_os = "macos")]
use gitviber_ui::actions::{git, review, tab as tabs};
use gitviber_ui::keymap::ROOT_CONTEXT;
#[cfg(target_os = "macos")]
use gitviber_ui::Settings;
use gpui::{AnyView, KeyContext, TestAppContext, VisualTestContext};
use std::cell::RefCell;

fn setup(cx: &mut TestAppContext) {
    gitviber_ui::test_support::config_dir("browser-tab");
    cx.update(|cx| {
        gitviber_ui::init(cx);
        super::super::hub::install(cx, |_, _| {});
    });
}

/// The window's content: the tab, or nothing in its place.
struct Host {
    tab: Option<AnyView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().relative().children(self.tab.clone())
    }
}

/// A tab drawn as one whose page is made: its area reports where the page goes.
fn page_tab(ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) -> Entity<BrowserTab> {
    let saved = Saved::of(&Selection::Browser {
        id: super::super::new_id(),
        url: "http://127.0.0.1:9/".into(),
        title: None,
        device: None,
        zoom: None,
        scheme: None,
    })
    .unwrap();
    let ws = ws.downgrade();
    cx.new(|cx| {
        let mut tab = BrowserTab::new(saved, "/tmp".into(), ws, window, cx);
        tab.made = Some(0);
        tab
    })
}

fn show(host: &Entity<Host>, tab: Option<&Entity<BrowserTab>>, cx: &mut VisualTestContext) {
    host.update(cx, |h, cx| {
        h.tab = tab.map(|t| t.clone().into());
        cx.notify();
    });
}

/// A frame drawn, then the next one's callbacks, where the placer looks at what was drawn.
fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    cx.run_until_parked();
}

/// A tab opened on a page (a popup, one restored) gives the page the keys as it shows; a new
/// blank one its address bar. A popup's typed J ran Next Changed File.
#[gpui::test]
fn a_tab_opened_on_a_page_gives_it_the_keys(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (_, cx) = cx.add_window_view(|_, _| Host { tab: None });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    tab.read_with(cx, |t, cx| {
        assert_eq!(t.tab_focus(cx).as_ref(), Some(&t.page_focus));
    });
    let blank = cx.update(|window, cx| {
        let saved = Saved::of(&Selection::Browser {
            id: super::super::new_id(),
            url: BLANK.into(),
            title: None,
            device: None,
            zoom: None,
            scheme: None,
        })
        .unwrap();
        let ws = ws.downgrade();
        cx.new(|cx| BrowserTab::new(saved, "/tmp".into(), ws, window, cx))
    });
    blank.read_with(cx, |t, cx| {
        assert_eq!(t.tab_focus(cx).as_ref(), Some(&t.focus));
    });
}

/// The buttons past the address box's 200 px go into the "…" menu; one that's on stays.
#[gpui::test]
fn a_narrow_tab_folds_its_buttons_and_keeps_the_address(cx: &mut TestAppContext) {
    setup(cx);
    cx.update(gpui_kit::init);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host, cx) = cx.add_window_view(|_, _| Host { tab: None });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    show(&host, Some(&tab), cx);
    let at = |width: f32, cx: &mut VisualTestContext| {
        cx.simulate_resize(gpui::size(px(width), px(500.)));
        frame(cx);
        frame(cx);
        let address = cx.debug_bounds("address").expect("the address box");
        (address.size.width, cx.debug_bounds("tool-more").is_some())
    };
    let (address, more) = at(900., cx);
    assert!(address > px(200.) && !more, "all fit: {address:?}");
    let (address, more) = at(360., cx);
    assert!(address >= px(200.) && more, "{address:?}");
    assert!(cx.debug_bounds("tool-device").is_none(), "folded away");
    cx.update(|window, cx| tab.update(cx, |t, cx| t.toggle_device(window, cx)));
    let (address, _) = at(360., cx);
    assert!(address >= px(200.), "{address:?}");
    assert!(cx.debug_bounds("tool-device").is_some(), "on, so in sight");
}

/// A page area with GPUI's focus, in its tab under the app's root, as a browser tab draws it.
struct Keys {
    page: FocusHandle,
}

impl Render for Keys {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut page = KeyContext::default();
        page.add(PAGE_CONTEXT);
        page.set("page", "p1");
        div().key_context(ROOT_CONTEXT).size_full().child(
            div()
                .key_context(CONTEXT)
                .size_full()
                .child(div().key_context(page).track_focus(&self.page).size_full()),
        )
    }
}

fn record<A: gpui::Action>(name: &'static str, ran: &Rc<RefCell<Vec<&'static str>>>, cx: &mut App) {
    let ran = ran.clone();
    cx.on_action(move |_: &A, _| ran.borrow_mut().push(name));
}

/// A window whose page area has the focus, the keys typed in it going through `page_key`.
fn typing_in_a_page(cx: &mut TestAppContext) -> &mut VisualTestContext {
    cx.update(|cx| cx.intercept_keystrokes(page_key).detach());
    let (view, cx) = cx.add_window_view(|_, cx| Keys {
        page: cx.focus_handle(),
    });
    cx.update(|window, cx| {
        let page = view.read(cx).page.clone();
        page.focus(window, cx);
        window.activate_window();
    });
    cx.run_until_parked();
    cx
}

/// Keys typed for a page run only the chords of the app's commands, as the keymap has them now:
/// not a single key (J, S), not an editing chord bound elsewhere (⌘Z is Undo Git Action, ⌘⌫
/// Discard), not a key GPUI reads as no command's (a German ⌘Ü).
// Pages are WebKit views on macOS only; the chords here are ⌘ ones.
#[cfg(target_os = "macos")]
#[gpui::test]
fn keys_in_a_page_are_the_apps_only_for_its_commands(cx: &mut TestAppContext) {
    setup(cx);
    let ran = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        record::<review::NextFile>("next file", &ran, cx);
        record::<git::ToggleStage>("stage", &ran, cx);
        record::<review::AddNote>("note", &ran, cx);
        record::<git::Undo>("undo", &ran, cx);
        record::<git::Redo>("redo", &ran, cx);
        record::<git::Discard>("discard", &ran, cx);
        record::<tabs::Close>("close", &ran, cx);
    });
    let cx = typing_in_a_page(cx);
    for k in [
        "j",
        "s",
        "c",
        "cmd-z",
        "shift-cmd-z",
        "cmd-backspace",
        "cmd-c",
        "cmd-a",
        "cmd-ü",
    ] {
        cx.simulate_keystrokes(k);
    }
    assert!(ran.borrow().is_empty(), "{:?}", ran.borrow());
    cx.simulate_keystrokes("cmd-w");
    assert_eq!(*ran.borrow(), ["close"]);

    // Rebound, a command's new chord reaches it from a page, its old one doesn't.
    cx.update(|_, cx| {
        Settings::update(cx, |s| {
            s.keybindings
                .insert("tab.close".into(), vec!["alt+cmd+u".into()]);
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-w alt-cmd-u");
    assert_eq!(*ran.borrow(), ["close", "close"]);
}

// These three read chords as macOS has them: elsewhere ⌃ is the Super key, Minimize unbound.

/// A page named by its title has its host beside it; by its address till it has one.
#[gpui::test]
fn a_titled_pages_tab_shows_its_host_beside_the_title(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (_, cx) = cx.add_window_view(|_, _| Host { tab: None });
    let tab = |title: Option<&str>, cx: &mut VisualTestContext| {
        let saved = Saved::of(&Selection::Browser {
            id: super::super::new_id(),
            url: "http://localhost:5173/docs".into(),
            title: title.map(Into::into),
            device: None,
            zoom: None,
            scheme: None,
        })
        .unwrap();
        let ws = ws.downgrade();
        let tab = cx.update(|window, cx| {
            cx.new(|cx| BrowserTab::new(saved, "/tmp".into(), ws, window, cx))
        });
        tab.read_with(cx, |t, cx| (t.tab_title(cx), t.tab_detail(cx)))
    };
    assert_eq!(
        tab(Some("Docs"), cx),
        ("Docs".into(), Some("localhost:5173".into()))
    );
    assert_eq!(tab(None, cx), ("localhost:5173/docs".into(), None));
}

/// An agent's tab from a terminal of another project closes its page when the user closes it
/// there, and only hides when that window switches away.
#[test]
fn a_tab_closes_its_page_in_the_project_it_was_added_under() {
    let (mirkit, viber) = ("/Users/me/mirkit", "/Users/me/git_viber");
    let home = crate::root_key(viber);
    assert!(
        closes_with_tab(&home, Some(viber), false),
        "closed by the user"
    );
    assert!(
        !closes_with_tab(&home, Some(viber), true),
        "still listed: let go for memory"
    );
    assert!(
        !closes_with_tab(&home, Some(mirkit), false),
        "its window switched away"
    );
    assert!(
        !closes_with_tab(&home, None, false),
        "its window's project closed"
    );
}

/// Even when Settings → Browser → Show agents' tabs is OFF, handing off an agent tab makes it
/// visible (`hidden() == false`), records its reason, activates it in the workspace (unmaximizing
/// the terminal if needed), renders its handoff banner cleanly, and hides it again once returned.
#[gpui::test]
fn handoff_reveals_and_activates_hidden_agent_tab_until_given_back(cx: &mut TestAppContext) {
    gitviber_ui::test_support::config_dir("browser-handoff-ui");
    let sink = cx.update(|cx| {
        gitviber_ui::init(cx);
        gitviber_ui::Settings::update(cx, |s| s.browser_show_agent_tabs = false);
        super::super::hub::install(cx, super::super::agents::workspace_event)
    });
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host, cx) = cx.add_window_view(|_, _| Host { tab: None });
    cx.update(|window, cx| {
        Workspace::register_window(&ws, window, cx);
    });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    let id = tab.read_with(cx, |t, _| t.saved.id.clone());
    let key = format!("browser::{id}");
    ws.update(cx, |ws, cx| {
        ws.add_tab(key.clone(), tab.clone(), None, cx);
        ws.set_terminal_maximized(true, cx);
    });
    // Agent opened the tab in the background: hidden while browser_show_agent_tabs is false.
    sink(crate::Event {
        name: "browser-open",
        payload: serde_json::json!({
            "id": id,
            "url": "http://127.0.0.1:9/login",
            "root": "/tmp",
            "pty": 7,
            "show": false,
        }),
    });
    cx.run_until_parked();
    tab.read_with(cx, |t, cx| {
        assert!(t.hidden(cx), "background agent tab stays hidden");
    });

    // Handoff (`tab show --reason ...`) makes it visible, unmaximizes terminal, and activates it.
    sink(crate::Event {
        name: "browser-owner",
        payload: serde_json::json!({
            "id": id,
            "user": true,
            "handoff": true,
            "reason": "Sign in to staging",
        }),
    });
    sink(crate::Event {
        name: "browser-handoff",
        payload: serde_json::json!({
            "id": id,
            "url": "http://127.0.0.1:9/login",
            "root": "/tmp",
            "pty": 7,
            "reason": "Sign in to staging",
        }),
    });
    cx.run_until_parked();
    tab.read_with(cx, |t, cx| {
        assert!(
            !t.hidden(cx),
            "handed-off tab must be visible even with Show agents' tabs OFF"
        );
        let info = t.page_info(cx).unwrap();
        assert!(info.taken && info.handoff);
        assert_eq!(info.handoff_reason.as_deref(), Some("Sign in to staging"));
        assert!(t.tab_tooltip(cx).unwrap().contains("Sign in to staging"));
    });
    ws.read_with(cx, |ws, _| {
        assert!(!ws.terminal_maximized(), "terminal unmaximized on handoff");
        assert_eq!(
            ws.tabs().active_key().map(|k| k.as_ref()),
            Some(key.as_str()),
            "handed-off tab activated"
        );
    });
    // Renders cleanly with the handoff banner active.
    show(&host, Some(&tab), cx);
    frame(cx);

    // User clicks "Done — give back to agent": browser-owner(user: false) restores hidden state.
    sink(crate::Event {
        name: "browser-owner",
        payload: serde_json::json!({
            "id": id,
            "user": false,
            "handoff": false,
        }),
    });
    cx.run_until_parked();
    tab.read_with(cx, |t, cx| {
        assert!(t.hidden(cx), "returned tab hides again when setting is OFF");
        let info = t.page_info(cx).unwrap();
        assert!(!info.taken && !info.handoff && info.handoff_reason.is_none());
    });
}
