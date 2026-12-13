//! The tab as a window draws it, with no page view (a test has none to make): what the placer
//! makes of it, and the keys typed while its page area has the focus.

use super::*;
#[cfg(target_os = "macos")]
use gitviber_ui::actions::{changes, terminal, window};
#[cfg(target_os = "macos")]
use gitviber_ui::actions::{git, review, search, tab as tabs, view};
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

/// The window's content: the tab or something else in its place, and maybe a menu over it.
struct Host {
    tab: Option<AnyView>,
    menu: bool,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .children(self.tab.clone())
            .when(self.menu, |d| {
                d.child(
                    div()
                        .id("menu")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude(),
                )
            })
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

fn menu(host: &Entity<Host>, on: bool, cx: &mut VisualTestContext) {
    host.update(cx, |h, cx| {
        h.menu = on;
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

fn picture(cx: &mut VisualTestContext) -> Arc<RenderImage> {
    let svg = cx.update(|_, cx| cx.svg_renderer());
    let square = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>"#;
    Image::from_bytes(ImageFormat::Svg, square.to_vec())
        .to_image_data(svg)
        .unwrap()
}

fn shown(id: &str, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| placer::is_shown(id, cx))
}

/// A page whose tab stops being drawn hides though nothing of the browser paints (a maximized
/// terminal, a file's tab): it stayed on screen over them. A covered one's picture leaves the
/// atlas with it, and its element picker stops.
#[gpui::test]
fn a_page_out_of_sight_hides_with_nothing_of_the_browser_drawn(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    let id = tab.read_with(cx, |t, _| t.saved.id.clone());
    show(&host, Some(&tab), cx);
    frame(cx);
    assert!(shown(&id, cx));

    menu(&host, true, cx);
    frame(cx);
    // Linux's tab draws its page itself, so a menu just draws over it and it stays placed.
    assert_eq!(shown(&id, cx), cfg!(target_os = "linux"), "a menu over it");
    let image = picture(cx);
    tab.update(cx, |t, cx| {
        t.cover_came(Some(image.clone()), cx);
        t.picking = true;
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // Never covered there, Linux's page has no picture to stand in for it.
    let covered = !cfg!(target_os = "linux");
    assert_eq!(
        cx.update(|window, _| window.has_image_atlas_entry(&image)),
        covered
    );

    // Picked from the menu: the terminal maximized, no browser tab drawn.
    show(&host, None, cx);
    menu(&host, false, cx);
    ws.update(cx, |ws, cx| ws.set_terminal_maximized(true, cx));
    frame(cx);
    frame(cx);
    assert!(!shown(&id, cx));
    tab.read_with(cx, |t, _| {
        assert!(t.cover.is_none(), "no picture kept for a page out of sight");
        assert!(!t.picking, "the picker stopped");
    });
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&image)));

    // Its tab back: shown again.
    show(&host, Some(&tab), cx);
    frame(cx);
    assert!(shown(&id, cx));
}

/// A covered page's picture decoded once it showed again, or once its tab went out of sight,
/// isn't kept: it stood in under the page, or for a page no longer covered.
#[gpui::test]
fn a_cover_decoded_too_late_is_dropped(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    show(&host, Some(&tab), cx);
    frame(cx);
    menu(&host, true, cx);
    frame(cx);
    menu(&host, false, cx);
    frame(cx);
    let image = picture(cx);
    tab.update(cx, |t, cx| t.cover_came(Some(image.clone()), cx));
    assert!(tab.read_with(cx, |t, _| t.cover.is_none()), "shown again");

    menu(&host, true, cx);
    frame(cx);
    show(&host, None, cx);
    ws.update(cx, |ws, cx| ws.set_terminal_maximized(true, cx));
    frame(cx);
    frame(cx);
    tab.update(cx, |t, cx| t.cover_came(Some(image.clone()), cx));
    assert!(tab.read_with(cx, |t, _| t.cover.is_none()), "out of sight");
}

/// A tab opened on a page (a popup, one restored) gives the page the keys as it shows; a new
/// blank one its address bar. A popup's typed J ran Next Changed File.
#[gpui::test]
fn a_tab_opened_on_a_page_gives_it_the_keys(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (_, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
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

/// A pick's mark stays inside the device's screen in device mode, not the whole page area.
#[gpui::test]
fn a_picks_mark_stays_on_the_devices_screen(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (_, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    tab.update(cx, |t, _| {
        t.area.set((1200., 900.));
        assert_eq!(t.mark_room(), (1200., 900.));
        t.saved.device = Some(devices::DeviceChoice::default_device());
        let (_, _, f) = t.fitted().unwrap();
        assert_eq!(t.mark_room(), (f.page.w as f32, f.page.h as f32));
        assert!(t.mark_room().0 < 600.);
    });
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

/// A ⌃ chord one of the app's commands has leaves a page (⌃1, ⌃Tab, ⌃`, ⌃⌘C); ⌃ with a letter
/// edits the page's text field (⌃A, ⌃K), and no command has the rest.
#[cfg(target_os = "macos")]
#[gpui::test]
fn a_bound_ctrl_chord_reaches_the_app_from_a_page(cx: &mut TestAppContext) {
    setup(cx);
    let ran = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        record::<tabs::Goto1>("first tab", &ran, cx);
        record::<tabs::Next>("next tab", &ran, cx);
        record::<terminal::Focus>("terminal", &ran, cx);
        record::<changes::FocusMessage>("message", &ran, cx);
    });
    let cx = typing_in_a_page(cx);
    for k in [
        "ctrl-a",
        "ctrl-e",
        "ctrl-k",
        "ctrl-z",
        "ctrl-shift-a",
        "ctrl-shift-e",
        "ctrl-[",
        "ctrl-left",
        "ctrl-enter",
        "ctrl-space",
        "ctrl-cmd-a",
        "ctrl-cmd-v",
        "ctrl-cmd-z",
    ] {
        cx.simulate_keystrokes(k);
    }
    assert!(ran.borrow().is_empty(), "{:?}", ran.borrow());
    cx.simulate_keystrokes("ctrl-1 ctrl-tab ctrl-` ctrl-cmd-c");
    assert_eq!(
        *ran.borrow(),
        ["first tab", "next tab", "terminal", "message"]
    );
}

/// Every panel's show/hide and focus key leaves a page (a reader view is the same page area),
/// as does Find in Files; ⌘0 stays the page's Actual Size.
#[cfg(target_os = "macos")]
#[gpui::test]
fn the_panel_keys_leave_a_page(cx: &mut TestAppContext) {
    setup(cx);
    let ran = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        record::<view::ToggleExplorer>("explorer", &ran, cx);
        record::<view::ShowExplorer>("focus explorer", &ran, cx);
        record::<search::FindInFiles>("search", &ran, cx);
        record::<view::ToggleGitPanel>("git panel", &ran, cx);
        record::<view::Changes>("changes", &ran, cx);
        record::<terminal::Toggle>("terminal", &ran, cx);
        record::<terminal::Focus>("focus terminal", &ran, cx);
        record::<act::ZoomReset>("actual size", &ran, cx);
    });
    let cx = typing_in_a_page(cx);
    cx.simulate_keystrokes(
        "cmd-e alt-cmd-b shift-cmd-e shift-cmd-f cmd-b ctrl-shift-g cmd-j ctrl-` cmd-0",
    );
    assert_eq!(
        *ran.borrow(),
        [
            "explorer",
            "explorer",
            "focus explorer",
            "search",
            "git panel",
            "changes",
            "terminal",
            "focus terminal",
            "actual size",
        ]
    );
}

/// ⇧ with a symbol comes as the symbol it types (⇧⌘] is ⌘}): Next Tab, not ⌘]'s Go Forward;
/// ⇧⌘= zooms the page.
#[cfg(target_os = "macos")]
#[gpui::test]
fn shifted_punctuation_reaches_the_command_bound_to_it(cx: &mut TestAppContext) {
    setup(cx);
    let ran = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        record::<tabs::Next>("next tab", &ran, cx);
        record::<tabs::Prev>("prev tab", &ran, cx);
        record::<act::Forward>("forward", &ran, cx);
        record::<act::ZoomIn>("zoom in", &ran, cx);
    });
    let cx = typing_in_a_page(cx);
    cx.simulate_keystrokes("cmd-} cmd-{ cmd-] cmd-+");
    assert_eq!(
        *ran.borrow(),
        ["next tab", "prev tab", "forward", "zoom in"]
    );
}

/// ⇧⌘M is Toggle Device Mode from a page; ⌘M stays macOS's Minimize, and ⌥⇧⌘M, no one's, the
/// page's.
#[cfg(target_os = "macos")]
#[gpui::test]
fn device_mode_leaves_a_page_while_minimize_stays_the_systems(cx: &mut TestAppContext) {
    setup(cx);
    let ran = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        record::<act::ToggleDevice>("device", &ran, cx);
        record::<window::Minimize>("minimize", &ran, cx);
    });
    let cx = typing_in_a_page(cx);
    cx.simulate_keystrokes("alt-shift-cmd-m");
    assert!(ran.borrow().is_empty(), "{:?}", ran.borrow());
    cx.simulate_keystrokes("shift-cmd-m cmd-m");
    assert_eq!(*ran.borrow(), ["device", "minimize"]);
}

/// A page named by its title has its host beside it; by its address till it has one.
#[gpui::test]
fn a_titled_pages_tab_shows_its_host_beside_the_title(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (_, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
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

/// Reader mode's button: on where the loaded page has an article, back to the page while it
/// shows, else none. Asked for (⇧⌘R, the palette), it tries any loaded page.
#[test]
fn the_reader_toggles_only_on_a_page_with_an_article() {
    let page = |change: fn(&mut crate::PageState)| {
        let mut s = crate::PageState {
            readerable: true,
            ..Default::default()
        };
        change(&mut s);
        s
    };
    for asked in [false, true] {
        assert_eq!(reader_next(None, asked), None);
        assert_eq!(reader_next(Some(&page(|_| {})), asked), Some(true));
        let shown = page(|s| s.reader = true);
        assert_eq!(reader_next(Some(&shown), asked), Some(false));
        assert_eq!(reader_next(Some(&page(|s| s.loading = true)), asked), None);
    }
    // A page drawn by its scripts after the check: only the key or the palette tries it.
    let unchecked = page(|s| s.readerable = false);
    assert_eq!(reader_next(Some(&unchecked), false), None);
    assert_eq!(reader_next(Some(&unchecked), true), Some(true));
    let failed = |s: &mut crate::PageState| {
        s.failed = Some(crate::Failed {
            url: "http://localhost:5173/".into(),
            message: "Could not connect to the server.".into(),
        })
    };
    assert_eq!(reader_next(Some(&page(failed)), true), None);
    // Shown, it always goes back, whatever the page does meanwhile.
    let busy = |s: &mut crate::PageState| {
        s.reader = true;
        s.readerable = false;
        s.loading = true;
    };
    assert_eq!(reader_next(Some(&page(busy)), false), Some(false));
}

/// The reader takes the light and dark themes Settings name, and the text kept for every tab.
#[gpui::test]
fn the_reader_looks_like_the_apps_themes(cx: &mut TestAppContext) {
    use gitviber_ui::theme::ThemeId;
    setup(cx);
    let look = cx.update(|cx| {
        let mut s = gitviber_ui::Settings::get(cx).clone();
        s.light_theme = ThemeId::SolarizedLight;
        s.dark_theme = ThemeId::Nord;
        cx.set_global(s);
        super::super::store::set_reader_text(reader::Text::default().step(1), cx);
        reader_look(cx)
    });
    let (light, dark) = (ThemeId::SolarizedLight.palette(), ThemeId::Nord.palette());
    assert_eq!(look.light.bg, light.background);
    assert_eq!(look.light.link, light.primary);
    assert_eq!(look.dark.fg, dark.foreground);
    assert_eq!(look.dark.code, dark.elevated);
    assert_eq!(look.text.size, 21);
}

/// ⇧⌘R is reader mode from a page; ⌘R still reloads it.
#[cfg(target_os = "macos")]
#[gpui::test]
fn reader_mode_has_its_key_in_a_page(cx: &mut TestAppContext) {
    setup(cx);
    let ran = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        record::<act::ToggleReader>("reader", &ran, cx);
        record::<act::Reload>("reload", &ran, cx);
    });
    let cx = typing_in_a_page(cx);
    cx.simulate_keystrokes("shift-cmd-r cmd-r");
    assert_eq!(*ran.borrow(), ["reader", "reload"]);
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

/// An address being typed stays through a trip to another window (gpui blurs the field then);
/// focus moving on inside the window still puts the page's address back.
#[gpui::test]
fn a_typed_address_outlasts_switching_windows(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    let tab = cx.update(|window, cx| page_tab(&ws, window, cx));
    show(&host, Some(&tab), cx);
    frame(cx);
    let address = |cx: &mut VisualTestContext| {
        tab.read_with(cx, |t, cx| t.address.read(cx).value().to_string())
    };
    // A test's window starts inactive.
    cx.update(|window, _| window.activate_window());
    cx.update(|window, cx| {
        let address = tab.read(cx).address.clone();
        address.focus_handle(cx).focus(window, cx);
        address.update(cx, |a, cx| a.set_value("", window, cx));
    });
    cx.run_until_parked();
    cx.simulate_input("example.org");
    assert_eq!(address(cx), "example.org");

    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(address(cx), "example.org");
    cx.simulate_input("/a");
    assert_eq!(address(cx), "example.org/a");

    cx.update(|window, cx| {
        let page = tab.read(cx).page_focus.clone();
        page.focus(window, cx)
    });
    cx.run_until_parked();
    assert_eq!(address(cx), "http://127.0.0.1:9/");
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
    let (host, cx) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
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

/// Moving a live BrowserTab to another window (Pop-Out / Dock-Back) re-binds open Find, Ask, and
/// Responsive size-field subscriptions so they keep firing even after the original window closes.
#[gpui::test]
fn bind_window_rebinds_open_find_ask_and_size_fields_to_new_window(cx: &mut TestAppContext) {
    setup(cx);
    cx.update(|cx| {
        gitviber_ui::install_core(cx);
    });
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host1, win1) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    let win1_handle = win1.update(|window, _| window.window_handle());
    let tab = win1.update(|window, cx| {
        let saved = Saved::of(&Selection::Browser {
            id: super::super::new_id(),
            url: "http://127.0.0.1:9/".into(),
            title: None,
            device: Some(serde_json::json!({
                "name": devices::RESPONSIVE,
                "w": 400.0,
                "h": 800.0
            })),
            zoom: None,
            scheme: None,
        })
        .unwrap();
        let ws = ws.downgrade();
        cx.new(|cx| {
            let mut t = BrowserTab::new(saved, "/tmp".into(), ws, window, cx);
            t.made = Some(0);
            t.area.set((1200., 900.));
            t.show_find(window, cx);
            t.size_fields((400., 800.), window, cx);
            t.open_ask(
                format::errors_about("inspect button"),
                (10., 10.),
                window,
                cx,
            );
            t
        })
    });
    show(&host1, Some(&tab), win1);
    frame(win1);

    // Move live tab into a second window (with Root for Ask toast) and close the first window.
    let mut host2 = None;
    let win2_handle = cx.add_window(|window, cx| {
        let h = cx.new(|_| Host {
            tab: Some(tab.clone().into()),
            menu: false,
        });
        host2 = Some(h.clone());
        gpui_kit::base::Root::new(h, window, cx)
    });
    let _ = host2;
    let win2_handle: gpui::AnyWindowHandle = win2_handle.into();
    let _ = cx.update_window(win2_handle, |_, window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    cx.update(|cx| {
        let _ = win1_handle.update(cx, |_, window, _| window.remove_window());
    });
    cx.run_until_parked();

    // Find input still notifies BrowserTab in Window 2.
    let before_find = cx.update(|cx| tab.read(cx).find.as_ref().unwrap().latest);
    let _ = cx.update_window(win2_handle, |_, window, cx| {
        let input = tab.read(cx).find.as_ref().unwrap().input.clone();
        input.update(cx, |i, cx| {
            i.set_value("hello", window, cx);
            cx.emit(InputEvent::Change);
        });
    });
    cx.run_until_parked();
    let after_find = cx.update(|cx| tab.read(cx).find.as_ref().unwrap().latest);
    assert!(
        after_find > before_find,
        "Find InputEvent::Change must fire after moving windows"
    );

    // Responsive size field still updates saved device width in Window 2.
    let _ = cx.update_window(win2_handle, |_, window, cx| {
        let w_field = tab.read(cx).size_fields.as_ref().unwrap().w.clone();
        w_field.update(cx, |i, cx| {
            i.set_value("512", window, cx);
            cx.emit(InputEvent::PressEnter {
                secondary: false,
                shift: false,
            });
        });
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| tab.read(cx).saved.device.as_ref().and_then(|d| d.w)),
        Some(512.0),
        "Responsive size field must remain bound after moving windows"
    );

    // Ask input Enter still submits and closes the Ask box in Window 2.
    let _ = cx.update_window(win2_handle, |_, window, cx| {
        let input = tab.read(cx).ask.as_ref().unwrap().input.clone();
        input.update(cx, |i, cx| {
            i.set_value("why is this misaligned?", window, cx);
            cx.emit(InputEvent::PressEnter {
                secondary: false,
                shift: false,
            });
        });
    });
    cx.run_until_parked();
    assert!(
        cx.update(|cx| tab.read(cx).ask.is_none()),
        "Ask InputEvent::PressEnter must fire after moving windows"
    );
}

/// `close_page` forgets the page from Hub and placer (ignoring non-browser keys) and marks it so
/// dropping its `BrowserTab` afterwards skips `released()`'s hide/close fallback.
#[gpui::test]
fn close_page_forgets_hub_entry_and_released_skips_rehide(cx: &mut TestAppContext) {
    gitviber_ui::test_support::config_dir("browser-close-page");
    let sink = cx.update(|cx| {
        gitviber_ui::init(cx);
        super::super::hub::install(cx, super::super::agents::workspace_event)
    });
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host, win) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    let tab = win.update(|window, cx| page_tab(&ws, window, cx));
    let id = tab.read_with(win, |t, _| t.saved.id.clone());
    let key = format!("browser::{id}");
    sink(crate::Event {
        name: "browser-open",
        payload: serde_json::json!({
            "id": id,
            "url": "http://127.0.0.1:9/",
            "root": "/tmp",
            "pty": 1,
            "show": true,
        }),
    });
    show(&host, Some(&tab), win);
    frame(win);
    assert!(shown(&id, win));
    assert!(win.update(|_, cx| Hub::global(cx).unwrap().read(cx).page(&id).is_some()));

    // Non-browser key is a no-op.
    win.update(|_, cx| super::super::close_page("file::src/main.rs", cx));
    assert!(win.update(|_, cx| Hub::global(cx).unwrap().read(cx).page(&id).is_some()));

    // Explicit close_page forgets Hub & placer, and dropping the tab consumes the closed marker.
    win.update(|_, cx| super::super::close_page(&key, cx));
    assert!(!shown(&id, win));
    assert!(win.update(|_, cx| Hub::global(cx).unwrap().read(cx).page(&id).is_none()));

    show(&host, None, win);
    drop(tab);
    frame(win);
    assert!(
        !win.update(|_, cx| super::super::take_explicitly_closed(&id, cx)),
        "released() should have consumed the explicitly-closed marker"
    );
}

/// While docked in its Workspace window, `docked_workspace` returns the Workspace (showing the
/// Dock & Split toolbar menu and routing toasts there); while popped out in another window,
/// `docked_workspace` is `None` (hiding the Dock & Split menu and showing toasts locally).
#[gpui::test]
fn popped_out_browser_tab_hides_dock_workspace_and_routes_toasts_locally(cx: &mut TestAppContext) {
    setup(cx);
    let ws = cx.update(|cx| cx.new(Workspace::new));
    let (host1, win1) = cx.add_window_view(|_, _| Host {
        tab: None,
        menu: false,
    });
    win1.update(|window, cx| Workspace::register_window(&ws, window, cx));
    let tab = win1.update(|window, cx| page_tab(&ws, window, cx));
    let key: SharedString = tab.read_with(win1, |t, _| t.key().into());
    ws.update(win1, |ws, cx| {
        ws.add_tab(key.clone(), tab.clone(), None, cx)
    });
    show(&host1, Some(&tab), win1);
    frame(win1);

    // Docked in main window: docked_workspace is Some(ws), and toasts go to ws.
    win1.update(|window, cx| {
        assert!(tab.read(cx).docked_workspace(window, cx).is_some());
        tab.update(cx, |t, cx| t.toast(Toast::info("docked toast"), window, cx));
    });
    assert_eq!(ws.update(win1, |ws, _| ws.take_toasts().len()), 1);

    // Popped out: taken from ws and rendered in a second window (with Root for local toasts)
    // without Workspace::register_window.
    let _taken = ws.update(win1, |ws, cx| ws.take_tab(&key, cx)).unwrap();
    let mut host2 = None;
    let win2_handle = cx.add_window(|window, cx| {
        let h = cx.new(|_| Host {
            tab: Some(tab.clone().into()),
            menu: false,
        });
        host2 = Some(h.clone());
        gpui_kit::base::Root::new(h, window, cx)
    });
    let _ = host2;
    let win2_handle: gpui::AnyWindowHandle = win2_handle.into();
    let _ = cx.update_window(win2_handle, |_, window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    let _ = cx.update_window(win2_handle, |_, window, cx| {
        assert!(
            tab.read(cx).docked_workspace(window, cx).is_none(),
            "popped-out tab must hide the Dock & Split toolbar menu"
        );
        tab.update(cx, |t, cx| {
            t.toast(Toast::info("local popout toast"), window, cx)
        });
    });
    assert_eq!(
        cx.update(|cx| ws.update(cx, |ws, _| ws.take_toasts().len())),
        0,
        "popped-out browser toast must not route to the main workspace"
    );
}
