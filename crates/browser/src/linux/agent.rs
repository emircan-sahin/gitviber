//! The views `gitviber browser` drives on Linux (browser/agent.rs): each terminal pane's agent
//! tab, created offscreen without its tab ever showing, kept drawing while its agents use it,
//! answering its page's dialogs by itself, and isolating its clipboard per origin.

use super::engine::{self, Setup, Store};
use super::{
    add_page, appearance, ask, asked, begin_park, crashes, create, main_reply, native,
    page_scripts, pages, registry, set_agent, sink, GONE,
};
use crate::control::{
    self, origin, AgentScreen, Found, Listed, NewTab, Owner, Route, Routes, TabState, IDLE,
    MOST_TABS,
};
use crate::registry::Step;
use crate::{epoch_ms, Handle, Look, PageState};
use gitviber_core::Res;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// An agent tab out of sight that never showed takes a page this size.
pub(super) const SIZE: (i32, i32) = (1280, 800);

fn routes() -> &'static Mutex<Routes> {
    static ROUTES: OnceLock<Mutex<Routes>> = OnceLock::new();
    ROUTES.get_or_init(Default::default)
}

fn app_handle() -> &'static OnceLock<Handle> {
    static APP: OnceLock<Handle> = OnceLock::new();
    &APP
}

/// Whether agents' tabs are muted (Settings → Browser), as they're made and live.
static MUTED: AtomicBool = AtomicBool::new(true);

/// Generation counter for the single sweep timer, so replacing it invalidates older callbacks.
static SWEEP_GEN: AtomicU64 = AtomicU64::new(0);
static SWEEP_DUE: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

fn sweep_due() -> &'static Mutex<Option<Instant>> {
    SWEEP_DUE.get_or_init(|| Mutex::new(None))
}

/// Active commands per agent tab (`agent_running`) and idle timer generation per tab.
#[derive(Default)]
struct Activity {
    running: HashMap<String, HashSet<u64>>,
    idle_gen: HashMap<String, u64>,
}

fn activity() -> &'static Mutex<Activity> {
    static ACTIVITY: OnceLock<Mutex<Activity>> = OnceLock::new();
    ACTIVITY.get_or_init(Default::default)
}

#[derive(Serialize, Clone)]
struct Opened<'a> {
    id: &'a str,
    url: &'a str,
    root: &'a str,
    pty: u32,
    show: bool,
}

#[derive(Serialize, Clone)]
struct Owned<'a> {
    id: &'a str,
    user: bool,
    handoff: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
}

#[derive(Serialize, Clone)]
struct Handoff<'a> {
    id: &'a str,
    url: &'a str,
    root: &'a str,
    pty: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
}

#[derive(Serialize, Clone)]
struct Released<'a> {
    ids: Vec<&'a str>,
}

#[derive(Serialize, Clone)]
struct Shown<'a> {
    id: &'a str,
    dark: Option<bool>,
}

#[derive(Serialize, Clone)]
struct DeviceChoice {
    name: String,
    rotated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    w: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    h: Option<u32>,
}

#[derive(Serialize, Clone)]
struct Device {
    id: String,
    device: Option<DeviceChoice>,
}

/// The tab named so, else the pane's default one, live and awake: the default made in the
/// background on the pane's first command (at `url`, if one) and again once the user closed it,
/// and either back from parking where it was. Its id, and how it was found.
pub fn agent_tab(
    app: &Handle,
    pty: u32,
    root: &str,
    name: Option<&str>,
    url: Option<&str>,
) -> Res<(String, Found)> {
    // Drop the routes lock before calling `strict`, `live`, or `new_tab` (each locks `routes`).
    let existing = routes().lock().unwrap().tab(pty, name, is_open)?;
    let tab = match existing {
        Some(route) if strict(&route.id) => {
            let name = routes().lock().unwrap().strict(&route.id).map(String::from);
            return Err(control::shown_tab(&name.unwrap_or_default()));
        }
        Some(route) => live(app, &route, "about:blank").map(|made| {
            let found = if made { Found::Restored } else { Found::Open };
            (route.id, found)
        }),
        None => {
            let new = NewTab {
                name: None,
                default: true,
                shared: false,
                idle: IDLE,
                show: false,
            };
            new_tab(app, pty, root, new, url).map(|(id, _)| (id, Found::Made))
        }
    };
    arm_sweep();
    tab
}

/// Another tab of the pane's, as `new` asks, at `url`: its id and name.
pub fn agent_new_tab(
    app: &Handle,
    pty: u32,
    root: &str,
    new: NewTab,
    url: Option<&str>,
) -> Res<(String, String)> {
    let tab = new_tab(app, pty, root, new, url);
    arm_sweep();
    tab
}

/// The pane's tabs, open or parked.
pub fn agent_tabs(pty: u32) -> Res<Vec<Listed>> {
    let tabs = routes().lock().unwrap().list(pty, is_open);
    let pages = pages().lock().unwrap();
    let reg = registry().lock().unwrap();
    Ok(tabs
        .into_iter()
        .map(|t| {
            let id = &t.route.id;
            let (state, url, title, audio) = match pages.get(id) {
                Some(p) => {
                    let awake = reg.awake(id);
                    let st = if awake {
                        TabState::Awake
                    } else {
                        TabState::Sleeping
                    };
                    (
                        st,
                        p.state.url.clone(),
                        p.state.title.clone(),
                        p.playing_audio,
                    )
                }
                None => {
                    let parked = reg.parked(id).map(|p| p.url.clone()).unwrap_or_default();
                    (TabState::Parked, parked, String::new(), false)
                }
            };
            Listed {
                name: t.name,
                default: t.default,
                state,
                used_s: t.used.elapsed().as_secs(),
                idle_min: t.idle.as_secs() / 60,
                shared: t.shared,
                audio,
                origin: origin(&url),
                title,
                owner: t.owner,
            }
        })
        .collect())
}

/// The tab named so (the default one if None), not made when there's none.
pub fn agent_find_tab(pty: u32, name: Option<&str>) -> Res<String> {
    routes()
        .lock()
        .unwrap()
        .tab(pty, name, is_open)?
        .map(|route| route.id)
        .ok_or_else(|| "No default tab open: name the one to close".into())
}

/// Closes the agent's tab `id`, its tab in the workspace too (`browser-closed`): its name.
pub fn agent_close_tab(app: &Handle, id: &str) -> Res<String> {
    let name = routes()
        .lock()
        .unwrap()
        .named(id)
        .map(|t| t.name.clone())
        .ok_or(GONE)?;
    super::close(id);
    app.emit("browser-closed", serde_json::json!({ "id": id }));
    Ok(name)
}

/// Hands an existing tab of pane `pty` (`name`, or default if None) to the user in strict private
/// mode: lifts clipboard guard, unmutes audio, releases held keys, wakes it if parked, and asks
/// the workspace to bring it forward. When `wait` is true, registers a waiter before returning so
/// no give-back or close can race with the caller.
pub(crate) fn agent_handoff(
    app: &Handle,
    pty: u32,
    name: Option<&str>,
    reason: Option<String>,
    wait: bool,
) -> Res<(String, String, Option<crate::agent::HandoffWaiter>)> {
    let _ = app_handle().set(app.clone());
    // Drop `routes` lock before calling `live` or touching `pages`.
    let (route, tab_name, active_reason) = routes()
        .lock()
        .unwrap()
        .handoff(pty, name, reason, is_open)?;
    if super::num(&route.id).is_none() {
        live(app, &route, "about:blank")?;
    }
    stop_idle(&route.id);
    native::release_keys(&route.id);
    if let Some(num) = super::num(&route.id) {
        engine::set_muted(num, false);
        engine::set_media_requires_gesture(num, false);
        engine::visible(num, true);
        guard_clipboard(&route.id, num, false);
    }
    let url = pages()
        .lock()
        .unwrap()
        .get(&route.id)
        .map(|p| p.state.url.clone())
        .unwrap_or_default();
    let waiter = wait.then(|| crate::agent::register_handoff_waiter(&route.id));
    app.emit(
        "browser-owner",
        Owned {
            id: &route.id,
            user: true,
            handoff: true,
            reason: active_reason.as_deref(),
        },
    );
    app.emit(
        "browser-handoff",
        Handoff {
            id: &route.id,
            url: &url,
            root: &route.root,
            pty,
            reason: active_reason.as_deref(),
        },
    );
    Ok((route.id, tab_name, waiter))
}

/// The user's own press or key in an agent's tab: theirs until they give it back.
pub(super) fn user_took(id: &str) {
    if routes().lock().unwrap().take(id).is_some() {
        native::release_keys(id);
        if let Some(num) = super::num(id) {
            engine::set_muted(num, false);
            engine::set_media_requires_gesture(num, false);
            engine::visible(num, true);
            guard_clipboard(id, num, false);
        }
        if let Some(app) = app_handle().get() {
            app.emit(
                "browser-owner",
                Owned {
                    id,
                    user: true,
                    handoff: false,
                    reason: None,
                },
            );
        }
    }
}

/// Tab `id` back to its agents from the user (`tab release`, or the tab's button).
pub fn agent_give_back(app: &Handle, id: &str) -> Res<Option<String>> {
    let auto_save = routes().lock().unwrap().named(id).and_then(|t| {
        ((t.handoff || t.shown) && !t.shared).then(|| (t.route.root.clone(), t.name.clone()))
    });
    let name = routes().lock().unwrap().give_back(id);
    if name.is_some() {
        if let Some(num) = super::num(id) {
            if muted(id) {
                engine::set_muted(num, true);
            }
            engine::set_media_requires_gesture(num, true);
            guard_clipboard(id, num, true);
        }
        if !running(id) {
            restart_idle(id);
        }
        arm_sweep();
        app.emit(
            "browser-owner",
            Owned {
                id,
                user: false,
                handoff: false,
                reason: None,
            },
        );
        let notified = crate::agent::notify_handoff(id, crate::agent::HandoffDone::Returned);
        if !notified {
            if let Some((root, tab_name)) = auto_save {
                crate::agent::auto_save_soon(app.clone(), id.to_string(), root, tab_name);
            }
        }
    }
    Ok(name)
}

/// Tab `id`'s name while it is the user's alone: opened for them, and not given back.
pub fn agent_shown(id: &str) -> Res<Option<String>> {
    Ok(routes().lock().unwrap().strict(id).map(String::from))
}

pub(super) fn strict(id: &str) -> bool {
    routes().lock().unwrap().strict(id).is_some()
}

/// Tab `id`'s name while the user has it.
pub fn agent_users(id: &str) -> Res<Option<String>> {
    Ok(users(id))
}

pub(super) fn users(id: &str) -> Option<String> {
    routes().lock().unwrap().users(id).map(String::from)
}

/// A step of an agent's command on tab `id`, refused once the user has taken it.
pub(super) fn yours(id: &str) -> Res<()> {
    match users(id) {
        Some(name) => Err(control::interrupted(&name)),
        None => Ok(()),
    }
}

/// Whether tab `id`'s downloads are the user's.
pub(super) fn saves_for_user(id: &str) -> bool {
    !routed(id) || (users(id).is_some() && !strict(id))
}

/// Whether tab `id` is a pane's agent's.
pub(super) fn routed(id: &str) -> bool {
    routes().lock().unwrap().named(id).is_some()
}

/// Agent tab `id`'s pane and name, for what's told of it (notes.rs).
pub(super) fn pane_of(id: &str) -> Option<(u32, String)> {
    routes()
        .lock()
        .unwrap()
        .pane_of(id)
        .map(|(pty, t)| (pty, t.name.clone()))
}

/// Whether tab `id` is still there for its agents: live, or parked to load again.
fn is_open(id: &str) -> bool {
    let reg = registry().lock().unwrap();
    reg.get(id).is_some() || reg.parked(id).is_some()
}

fn new_tab(
    app: &Handle,
    pty: u32,
    root: &str,
    new: NewTab,
    url: Option<&str>,
) -> Res<(String, String)> {
    let _ = app_handle().set(app.clone());
    if app.ptys().pane(pty).is_none() {
        return Err("This terminal isn't one of GitViber's open panes.".into());
    }
    let route = Route {
        id: crate::ui::new_id(),
        root: root.into(),
    };
    let (shared, show) = (new.shared, new.show);
    if show {
        routes()
            .lock()
            .unwrap()
            .may_show(pty, is_open, Instant::now())?;
    }
    let name = routes()
        .lock()
        .unwrap()
        .add(pty, new, route.clone(), is_open)?;
    if !shared {
        let store_id = super::next_id();
        ask(&route.id, |a| a.store = Some(store_id));
    }
    let url = url.unwrap_or("about:blank");
    if let Err(e) = live(app, &route, url) {
        forget_tab(&route.id);
        super::forget_asked(&route.id);
        return Err(e);
    }
    app.emit(
        "browser-open",
        Opened {
            id: &route.id,
            url,
            root: &route.root,
            pty,
            show,
        },
    );
    if show {
        app.emit(
            "browser-owner",
            Owned {
                id: &route.id,
                user: true,
                handoff: true,
                reason: None,
            },
        );
    }
    Ok((route.id, name))
}

/// Opens a user-visible browser tab with its own isolated ephemeral cookie store (never touching
/// the user's shared cookies), for loading a saved session from the toolbar menu.
pub(crate) fn agent_open_session_tab(app: &Handle, root: &str, url: &str) -> Res<String> {
    let _ = app_handle().set(app.clone());
    let route = Route {
        id: crate::ui::new_id(),
        root: root.into(),
    };
    let store_id = super::next_id();
    ask(&route.id, |a| a.store = Some(store_id));
    if let Err(e) = live(app, &route, url) {
        forget_tab(&route.id);
        super::forget_asked(&route.id);
        return Err(e);
    }
    app.emit(
        "browser-open",
        Opened {
            id: &route.id,
            url,
            root: &route.root,
            pty: 0,
            show: true,
        },
    );
    Ok(route.id)
}

fn live(app: &Handle, route: &Route, url: &str) -> Res<bool> {
    let made = super::num(&route.id).is_none();
    if made {
        let was = asked(&route.id);
        let look = Look {
            device: was.screen.as_ref().map(AgentScreen::emulated),
            ua: was.screen.and_then(|s| s.ua),
            zoom: None,
            dark: was.dark,
        };
        create(app, &route.id, &route.root, url, &look, true)?;
    }
    let num = super::num(&route.id).ok_or(GONE)?;
    let woke = if made {
        Some(Step::Offscreen)
    } else {
        registry().lock().unwrap().wake(&route.id)
    };
    if let Some(step) = woke {
        apply_step(&route.id, num, step);
    } else if registry().lock().unwrap().offscreen(&route.id) {
        // Tab was already awake, possibly quiesced while another tab of the pane was active.
        engine::visible(num, true);
    }
    if !running(&route.id) {
        restart_idle(&route.id);
    }
    registry().lock().unwrap().touch(&route.id);
    sleep_past_cap(&route.id);
    quiesce_background_offscreen(&route.id);
    Ok(made)
}

/// Turns WPE visibility off on other idle offscreen agent tabs of the same pane while `keep` is
/// active so background animated pages don't burn software/compositor CPU while remaining awake
/// and unparked.
fn quiesce_background_offscreen(keep: &str) {
    let Some((pty, _)) = pane_of(keep) else {
        return;
    };
    let siblings: Vec<String> = routes()
        .lock()
        .unwrap()
        .list(pty, is_open)
        .into_iter()
        .filter(|t| t.route.id != keep && t.owner == Owner::Agent)
        .map(|t| t.route.id)
        .collect();
    for id in siblings {
        if !registry().lock().unwrap().offscreen(&id) {
            continue;
        }
        if !busy(&id) && !holding(&id) {
            if let Some(num) = super::num(&id) {
                engine::visible(num, false);
            }
        }
    }
}

/// Past the cap (Settings → Browser), the tabs drawn out of sight longest unused sleep.
pub(super) fn sleep_past_cap(keep: &str) {
    let past = {
        let reg = registry().lock().unwrap();
        reg.past_cap(keep, |id| busy(id) || holding(id))
    };
    for id in past {
        stop_idle(&id);
        sleep(&id);
    }
}

pub(super) fn apply_step(id: &str, num: u64, step: Step) {
    match step {
        Step::Stay => {}
        Step::Offscreen => {
            super::stop_park_timer(id);
            offscreen(id, num);
        }
        Step::Cover => {
            // On Linux, GPUI draws overlays over the live frame; page stays placed.
        }
        Step::Hide(since, over) => {
            if let Some(p) = pages().lock().unwrap().get_mut(id) {
                p.hidden = true;
                p.hidden_at = Some(Instant::now());
                p.slot.clear_frames();
            }
            engine::set_ui_attached(num, false);
            engine::visible(num, false);
            engine::input(num, engine::Input::Focus(false));
            super::memory::watch();
            super::start_park_timer(id, since, Duration::ZERO);
            for (other_id, other_since) in over {
                begin_park(&other_id, other_since);
            }
        }
    }
}

/// Ensures an offscreen agent tab is visible to WPE (so it renders frames and runs timers at full
/// rate) and sized to its device screen or default 1280×800.
pub(super) fn offscreen(id: &str, num: u64) {
    let screen = asked(id).screen;
    let (w, h, scale) = match &screen {
        Some(s) => (
            s.w.round().max(1.0) as i32,
            s.h.round().max(1.0) as i32,
            s.dpr.unwrap_or(1.0),
        ),
        None => {
            let rect = pages().lock().unwrap().get(id).and_then(|p| p.rect);
            match rect {
                Some((r, s)) if r.w >= 1.0 && r.h >= 1.0 => {
                    (r.w.round() as i32, r.h.round() as i32, s)
                }
                _ => (SIZE.0, SIZE.1, 1.0),
            }
        }
    };
    if let Some(p) = pages().lock().unwrap().get_mut(id) {
        p.offscreen_size = (f64::from(w), f64::from(h));
        p.screen = None;
        p.hidden = false;
    }
    engine::zoom(num, 1.0);
    engine::resize(num, w, h, scale);
    engine::visible(num, true);
}

fn sleep(id: &str) {
    let step = registry().lock().unwrap().sleep(id);
    if let (Some(step), Some(num)) = (step, super::num(id)) {
        apply_step(id, num, step);
    }
}

pub fn agent_ptys() -> Vec<u32> {
    routes().lock().unwrap().ptys()
}

pub fn agent_pane_closed(pty: u32) {
    crate::notes::forget(pty);
    let released = routes().lock().unwrap().release(pty);
    for route in &released {
        crate::agent::notify_handoff(&route.id, crate::agent::HandoffDone::Closed);
        native::release_keys(&route.id);
        if let Some(num) = super::num(&route.id) {
            guard_clipboard(&route.id, num, false);
            release_network(&route.id, num);
            engine::set_muted(num, false);
            stop_idle(&route.id);
            sleep(&route.id);
        }
    }
    if let (false, Some(app)) = (released.is_empty(), app_handle().get()) {
        let ids: Vec<&str> = released.iter().map(|r| r.id.as_str()).collect();
        app.emit("browser-released", Released { ids });
    }
}

/// `command` running on the tab (`on`) or done.
pub fn agent_running(id: &str, command: u64, on: bool) {
    let Some(num) = super::num(id) else {
        return;
    };
    let (was_idle, idle) = {
        let mut act = activity().lock().unwrap();
        let set = act.running.entry(id.to_string()).or_default();
        let was_idle = set.is_empty();
        if on {
            set.insert(command);
        } else {
            set.remove(&command);
        }
        let idle = set.is_empty();
        if idle {
            act.running.remove(id);
        }
        (was_idle, idle)
    };
    if on && registry().lock().unwrap().offscreen(id) {
        engine::visible(num, true);
    }
    if was_idle && !idle && routed(id) && users(id).is_none() {
        guard_clipboard(id, num, true);
    }
    if idle {
        restart_idle(id);
    } else {
        stop_idle(id);
    }
}

fn running(id: &str) -> bool {
    activity()
        .lock()
        .unwrap()
        .running
        .get(id)
        .is_some_and(|s| !s.is_empty())
}

fn holding(id: &str) -> bool {
    pages()
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|p| p.held.any())
}

fn busy(id: &str) -> bool {
    running(id) || crashes::recovering(id)
}

fn restart_idle(id: &str) {
    let idle = routes()
        .lock()
        .unwrap()
        .named(id)
        .map(|t| t.idle)
        .filter(|d| !d.is_zero());
    let gen = {
        let mut act = activity().lock().unwrap();
        let entry = act.idle_gen.entry(id.to_string()).or_default();
        *entry = entry.wrapping_add(1);
        *entry
    };
    let Some(wait) = idle else {
        return;
    };
    let tab = id.to_string();
    engine::after(wait, move || {
        let current = activity().lock().unwrap().idle_gen.get(&tab).copied();
        if current != Some(gen) {
            return;
        }
        if !busy(&tab) && !holding(&tab) {
            sleep(&tab);
        }
    });
}

fn stop_idle(id: &str) {
    let mut act = activity().lock().unwrap();
    if let Some(entry) = act.idle_gen.get_mut(id) {
        *entry = entry.wrapping_add(1);
    }
}

fn arm_sweep() {
    let Some(due) = routes().lock().unwrap().due() else {
        return;
    };
    let mut slot = sweep_due().lock().unwrap();
    if slot.is_some_and(|cur| cur <= due) {
        return;
    }
    *slot = Some(due);
    let gen = SWEEP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let after = due.saturating_duration_since(Instant::now());
    drop(slot);
    engine::after(after, move || {
        if SWEEP_GEN.load(Ordering::Relaxed) != gen {
            return;
        }
        if let Some(app) = crate::installed() {
            let _ = app.run_on_main_thread(sweep);
        }
    });
}

fn sweep() {
    *sweep_due().lock().unwrap() = None;
    let now = Instant::now();
    let app = app_handle()
        .get()
        .cloned()
        .or_else(|| crate::installed().cloned());
    let expired = routes().lock().unwrap().expired(now);
    for id in expired {
        let shown = registry().lock().unwrap().shown(&id);
        if busy(&id) || shown {
            routes().lock().unwrap().postpone(&id, now);
        } else if let Some(app) = &app {
            let _ = agent_close_tab(app, &id);
        }
    }
    arm_sweep();
}

pub fn agent_dialogs(id: &str, accept: bool) -> Res<()> {
    ask(id, |a| a.accept_dialogs = accept);
    Ok(())
}

/// The alert() or confirm() open on the tab's page, waiting for the user, if one is.
pub fn agent_dialog(id: &str) -> Res<Option<&'static str>> {
    let list = pages().lock().unwrap();
    let p = list.get(id).ok_or(GONE)?;
    let asking = p.slot.ask.lock().unwrap();
    Ok(match asking.as_ref().map(|(_, a)| a) {
        Some(engine::Ask::Say { cancel: false, .. }) => Some("alert"),
        Some(engine::Ask::Say { cancel: true, .. }) => Some("confirm"),
        _ => None,
    })
}

/// While an agent's command runs on tab `id`, its page's dialogs answer themselves (`dialogs`:
/// dismissed unless accepted), each logged to the console. None when no agent command is running.
pub(super) fn answer_dialog(
    id: &str,
    what: &str,
    message: &str,
    url: &str,
) -> Option<(bool, Option<String>)> {
    if !running(id) {
        return None;
    }
    let accept = asked(id).accept_dialogs || what == "alert";
    let prompt_text = if what == "prompt" && accept {
        crate::agent::dialog_prompt_text(id)
    } else {
        None
    };
    let answer = match (what, accept) {
        ("alert", _) => "OK",
        ("prompt", true) if prompt_text.is_some() => "with configured text",
        ("prompt", true) => "with its default text",
        (_, true) => "OK",
        (_, false) => "Cancel",
    };
    let ts = epoch_ms();
    let line = format!("{what}({message:?}) answered {answer} by itself");
    if let Some(p) = pages().lock().unwrap().get_mut(id) {
        p.console.note(&line, url, ts);
    }
    if let Some(app) = crate::installed() {
        super::send_counts(id, app);
    }
    Some((accept, prompt_text))
}

/// The page light, dark or as the app (None), and the tab's own toggle (`browser-appearance`).
pub fn agent_appearance(app: &Handle, id: &str, dark: Option<bool>) -> Res<()> {
    appearance(id, dark)?;
    app.emit("browser-appearance", Shown { id, dark });
    Ok(())
}

/// Runs `body` as an async function in GitViber's world (or the page's) with `input` as its
/// argument; `done` gets the raw string it returns (matching macOS `agent_js`).
pub fn agent_js(
    id: &str,
    page: bool,
    body: &str,
    input: &str,
    done: Box<dyn FnOnce(Res<String>)>,
) -> Res<()> {
    let num = super::num(id).ok_or(GONE)?;
    crashes::check(id)?;
    let reply = main_reply(done, || Err(GONE.to_string()))?;
    let world = (!page).then_some(engine::OURS);
    engine::call_string(
        num,
        body.to_string(),
        vec![("input", input.to_string())],
        world,
        move |res| reply.send(res),
    );
    Ok(())
}

/// Whether tab `id`'s page is playing sound, muted or not.
pub fn agent_playing(id: &str) -> Res<bool> {
    let list = pages().lock().unwrap();
    Ok(list.get(id).ok_or(GONE)?.playing_audio)
}

pub(super) fn muted(id: &str) -> bool {
    MUTED.load(Ordering::Relaxed) && routed(id) && users(id).is_none()
}

pub(super) fn set_muted(on: bool) {
    MUTED.store(on, Ordering::Relaxed);
    let pairs: Vec<(String, u64)> = pages()
        .lock()
        .unwrap()
        .iter()
        .filter(|(id, _)| routed(id))
        .map(|(id, p)| (id.clone(), p.num))
        .collect();
    for (id, num) in pairs {
        engine::set_muted(num, muted(&id));
    }
}

/// The page as the address bar has it, and whether its console is kept (Settings → Browser).
pub fn agent_page(id: &str) -> Res<(PageState, bool)> {
    crashes::check(id)?;
    let list = pages().lock().unwrap();
    let p = list.get(id).ok_or(GONE)?;
    Ok((p.state.clone(), super::capturing()))
}

/// The page as a device (None: as itself): its user agent now, its size while out of sight, and
/// the tab's device mode once it shows (`browser-device`).
pub fn agent_device(app: &Handle, id: &str, screen: Option<AgentScreen>) -> Res<()> {
    let num = super::num(id).ok_or(GONE)?;
    let choice = screen.as_ref().map(|s| DeviceChoice {
        name: s.name.clone(),
        rotated: s.turned,
        w: s.size.map(|s| s.0),
        h: s.size.map(|s| s.1),
    });
    let device = screen.as_ref().map(AgentScreen::emulated);
    set_agent(id, screen.as_ref().and_then(|s| s.ua.as_deref()), device)?;
    let off = screen.is_none();
    ask(id, |a| a.screen = screen);
    if registry().lock().unwrap().offscreen(id) {
        if off {
            if let Some(p) = pages().lock().unwrap().get_mut(id) {
                p.rect = None;
            }
        }
        offscreen(id, num);
    }
    app.emit(
        "browser-device",
        Device {
            id: id.into(),
            device: choice,
        },
    );
    Ok(())
}

/// A popup of agent tab `opener`'s page: becomes a tab of the same pane, named for it, inheriting
/// its cookies, device, look, and user-ownership state.
pub(super) fn adopt_popup(
    app: &Handle,
    opener: &str,
    url: &str,
) -> Res<(u64, String, engine::Sink, Setup)> {
    let (pty, parent) = routes()
        .lock()
        .unwrap()
        .pane_of(opener)
        .map(|(pty, t)| (pty, t.clone()))
        .ok_or(GONE)?;
    let open = routes().lock().unwrap().list(pty, is_open);
    if open.len() >= MOST_TABS {
        return Err(format!("This pane has {MOST_TABS} tabs"));
    }
    let name = crate::popups::name(&parent.name, |n| open.iter().any(|t| t.name == n));
    let route = Route {
        id: crate::ui::new_id(),
        root: parent.route.root.clone(),
    };
    let new = NewTab {
        name: Some(&name),
        default: false,
        shared: parent.shared,
        idle: parent.idle,
        show: (parent.shown || parent.handoff) && parent.owner == Owner::User,
    };
    let show_popup = new.show;
    {
        let mut r = routes().lock().unwrap();
        r.add(pty, new, route.clone(), is_open)?;
        if parent.owner == Owner::User {
            r.take(&route.id);
        }
    }
    let was = asked(opener);
    let device = was.screen.as_ref().map(AgentScreen::emulated);
    let ua = was.screen.as_ref().and_then(|s| s.ua.clone());
    ask(&route.id, |a| *a = was);
    let guarded = parent.owner != Owner::User;
    let clipboard_key = crate::ui::new_id();
    let (num, slot, _) = add_page(
        &route.id,
        &route.root,
        url,
        true,
        guarded,
        Some(clipboard_key.clone()),
        device,
        ua.clone(),
    );
    registry().lock().unwrap().insert(
        &route.id,
        &crate::root_key(&route.root),
        route.id.clone(),
        true,
    );
    let (w, h, scale) = asked(&route.id).screen.map_or((SIZE.0, SIZE.1, 1.0), |s| {
        (
            s.w.round().max(1.0) as i32,
            s.h.round().max(1.0) as i32,
            s.dpr.unwrap_or(1.0),
        )
    });
    let setup = Setup {
        url: url.to_string(),
        width: w,
        height: h,
        scale,
        store: Store::Memory,
        ua,
        zoom: None,
        scripts: page_scripts(Some(&clipboard_key), device),
        agent: true,
        muted: muted(&route.id),
        restrict_media: guarded,
    };
    app.emit(
        "browser-open",
        Opened {
            id: &route.id,
            url,
            root: &route.root,
            pty,
            show: show_popup,
        },
    );
    if parent.owner == Owner::User {
        app.emit(
            "browser-owner",
            Owned {
                id: &route.id,
                user: true,
                handoff: show_popup,
                reason: None,
            },
        );
    }
    arm_sweep();
    Ok((num, name, sink(&route.id, num, app, slot), setup))
}

/// The tab closed: remove from routes, clean up agent downloads and activity.
pub(super) fn forget_tab(id: &str) {
    routes().lock().unwrap().close(id);
    crate::agent::notify_handoff(id, crate::agent::HandoffDone::Closed);
    let mut act = activity().lock().unwrap();
    act.running.remove(id);
    act.idle_gen.remove(id);
}

/// Every tab went: clear all routes, activity, and asked state.
pub(super) fn forget_all() {
    routes().lock().unwrap().clear();
    crate::agent::notify_handoff_all(crate::agent::HandoffDone::Closed);
    let mut act = activity().lock().unwrap();
    act.running.clear();
    act.idle_gen.clear();
    super::forget_all_asked();
}

// MARK: Agent tab's isolated clipboard (scripts/clipboard.js) and network log release.

const STORE_MAX: usize = 4 << 20;
const ORIGINS_MAX: usize = 8;
const ASKS_PER_SECOND: u32 = 100;
const TOKEN_MAX: usize = 64;
const NETWORK_OFF: &str = "window.__gvNetwork = false;";

/// Per-tab origin-scoped clipboard store for agent tabs, mirroring `macos/page_tools.rs`.
#[derive(Default)]
pub(super) struct Clipboard {
    copies: HashMap<String, String>,
    asked: Option<(Instant, u32)>,
    tokens: Vec<String>,
    guarded: bool,
}

impl Clipboard {
    pub(super) fn new_guarded(guarded: bool) -> Self {
        Self {
            guarded,
            ..Self::default()
        }
    }

    pub(super) fn only(&mut self, origin: &str) {
        self.copies.retain(|o, _| o == origin);
    }

    fn over(&mut self, now: Instant) -> bool {
        let (since, n) = match self.asked {
            Some((since, n)) if now.saturating_duration_since(since) < Duration::from_secs(1) => {
                (since, n.saturating_add(1))
            }
            _ => (now, 1),
        };
        self.asked = Some((since, n));
        n > ASKS_PER_SECOND
    }

    /// Handles a `gvClipboard` message `"key\nop\norigin\ntext"`.
    pub(super) fn answer(
        &mut self,
        now: Instant,
        key: &str,
        body: &str,
    ) -> Result<(String, Option<String>), &'static str> {
        let mut parts = body.splitn(4, '\n');
        let (Some(asked), Some(op), Some(origin)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err("gv:form");
        };
        if asked != key {
            return Err("gv:key");
        }
        let text = parts.next().unwrap_or("");
        if self.over(now) {
            return Err("gv:busy");
        }
        match op {
            "hello" if (1..=TOKEN_MAX).contains(&text.len()) => {
                let token = text.to_string();
                self.tokens.retain(|t| t != &token);
                if self.tokens.len() >= 128 {
                    self.tokens.remove(0);
                }
                self.tokens.push(token.clone());
                let push_off = (!self.guarded).then_some(token);
                Ok((String::new(), push_off))
            }
            "get" => Ok((self.copies.get(origin).cloned().unwrap_or_default(), None)),
            "set" if origin == "null" => Err("gv:origin"),
            "set" if text.len() > STORE_MAX => Err("gv:size"),
            "set" => {
                if !self.copies.contains_key(origin) && self.copies.len() >= ORIGINS_MAX {
                    self.copies.clear();
                }
                self.copies.insert(origin.into(), text.into());
                Ok((String::new(), None))
            }
            _ => Err("gv:op"),
        }
    }
}

/// Handles a `gvClipboard` reply message from page `id`.
pub(super) fn clipboard_reply(id: &str, num: u64, body: &str) -> Result<String, &'static str> {
    let (reply, push_off) = {
        let mut list = pages().lock().unwrap();
        let p = list.get_mut(id).ok_or("gv:gone")?;
        let key = p.clipboard_key.as_deref().ok_or("gv:key")?.to_string();
        p.clipboard.answer(Instant::now(), &key, body)?
    };
    if let Some(token) = push_off {
        push_clipboard(num, &token, "off", |_| {});
    }
    Ok(reply)
}

pub(super) fn guard_clipboard(id: &str, num: u64, on: bool) {
    let tokens: Vec<String> = {
        let mut list = pages().lock().unwrap();
        let Some(p) = list.get_mut(id) else {
            return;
        };
        p.clipboard.guarded = on;
        p.clipboard.tokens.clone()
    };
    let what = if on { "on" } else { "off" };
    for token in tokens {
        push_clipboard(num, &token, what, |_| {});
    }
}

/// Runs `copy`, `cut`, or `paste` through the page's clipboard script.
pub(super) fn clipboard_action(
    id: &str,
    num: u64,
    what: &'static str,
    done: impl FnOnce(Option<String>) + Send + 'static,
) {
    let token = pages()
        .lock()
        .unwrap()
        .get(id)
        .and_then(|p| p.clipboard.tokens.last().cloned());
    match token {
        Some(token) => push_clipboard(num, &token, what, done),
        None => done(None),
    }
}

fn push_clipboard(
    num: u64,
    token: &str,
    what: &str,
    done: impl FnOnce(Option<String>) + Send + 'static,
) {
    let body = "return typeof window.__gvClipboard === 'function' ? window.__gvClipboard(token, what) ?? null : null;".to_string();
    engine::call_string(
        num,
        body,
        vec![("token", token.to_string()), ("what", what.to_string())],
        None,
        move |res| done(res.ok()),
    );
}

fn release_network(id: &str, num: u64) {
    let device = {
        let mut list = pages().lock().unwrap();
        let Some(p) = list.get_mut(id) else {
            return;
        };
        p.network.clear();
        p.clipboard_key = None;
        p.device
    };
    engine::unregister_agent_handlers(num);
    engine::eval(num, NETWORK_OFF.to_string(), None, |_| {});
    engine::scripts(num, page_scripts(None, device));
}

#[cfg(test)]
pub(super) fn test_handoff_route(id: &str, name: &str, show: bool) {
    let mut r = routes().lock().unwrap();
    r.add(
        77,
        NewTab {
            name: Some(name),
            default: false,
            shared: false,
            idle: IDLE,
            show,
        },
        Route {
            id: id.into(),
            root: "/tmp/repo".into(),
        },
        |_| true,
    )
    .unwrap();
    if !show {
        r.handoff(77, Some(name), Some("Sign in".into()), |_| true)
            .unwrap();
    }
}

#[cfg(test)]
pub(super) fn test_give_back_route(id: &str) {
    routes().lock().unwrap().give_back(id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_store_isolates_by_origin_and_checks_key() {
        let mut cb = Clipboard::new_guarded(true);
        let now = Instant::now();
        assert_eq!(
            cb.answer(now, "secret", "wrong\nget\nhttp://a\n"),
            Err("gv:key")
        );
        assert_eq!(
            cb.answer(now, "secret", "secret\nset\nhttp://a\nhello"),
            Ok((String::new(), None))
        );
        assert_eq!(
            cb.answer(now, "secret", "secret\nget\nhttp://a\n"),
            Ok(("hello".into(), None))
        );
        assert_eq!(
            cb.answer(now, "secret", "secret\nget\nhttp://b\n"),
            Ok((String::new(), None))
        );
        cb.only("http://b");
        assert_eq!(
            cb.answer(now, "secret", "secret\nget\nhttp://a\n"),
            Ok((String::new(), None))
        );
    }
}
