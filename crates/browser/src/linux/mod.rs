//! The browser on Linux: WPE WebKit drawn headless into the tab (docs/LINUX_BROWSER.md). The tab
//! draws each page's newest frame itself and sends it the pointer and keys, so nothing native lies
//! over the window and a menu or dialog simply draws over the page. All user tabs, agent tabs,
//! isolated stores, downloads, crash recovery, and memory-pressure parking are implemented here.

#![warn(dead_code)]

mod agent;
mod cookies;
mod crashes;
mod downloads;
pub mod engine;
mod memory;
mod native;
mod picture;
pub mod wpe;

pub use agent::{
    agent_appearance, agent_close_tab, agent_device, agent_dialog, agent_dialogs, agent_find_tab,
    agent_give_back, agent_js, agent_new_tab, agent_page, agent_pane_closed, agent_playing,
    agent_ptys, agent_running, agent_shown, agent_tab, agent_tabs, agent_users,
};
pub(crate) use agent::{agent_handoff, agent_open_session_tab};
pub use cookies::{agent_clear_store, agent_cookies, agent_own_store, agent_set_cookies};
pub use engine::{Answer, Ask, Cursor, Item};
pub use native::{
    agent_chosen, agent_keys, agent_pointer, agent_text, agent_upload, agent_upload_done,
};
pub use picture::{agent_picture, agent_stitch, snapshot, snapshot_then};

use super::{loadable, root_key, Created, Emulated, Failed, Go, Look, PageState, Rect, Screen};
use crate::control::AgentScreen;
use crate::crashes::Crashes;
use crate::input::Held;
use crate::registry::{Parked, Registry, Step};
use crate::Handle;
use engine::{Frame, Input, Nav, Out, Setup, Snapshot, State, Store};
use futures::channel::{mpsc, oneshot};
use gitviber_core::Res;
use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(super) const GONE: &str = "The page is gone.";

/// alert() and confirm() a page may show in `DIALOG_WINDOW`, so `while (true) alert()` can't
/// hold the window; past it they answer as cancelled. The macOS tab's numbers.
const DIALOGS: usize = 3;
const DIALOG_WINDOW: Duration = Duration::from_secs(10);

/// Default park timeout in minutes (Settings → Browser overrides via `configure`).
const DEFAULT_PARK_AFTER_MIN: u32 = 15;

/// HMR probe (identical to macOS) so `agent_done` skips reloading pages with active HMR.
const HMR_PROBE: &str = r#"!!(document.querySelector('script[src*="/@vite/client"],script[src*="react-refresh"],script[src*="webpack-dev-server"],script[src*="hot-update"],script[src*="hmr-client"]') || window.__vite_plugin_react_preamble_installed__ || Object.keys(window).some((k) => /^(webpackHotUpdate|__turbopack|TURBOPACK|parcelHotUpdate)/.test(k)))"#;

const CONSOLE_JS: &str = include_str!("../scripts/console.js");
const NETWORK_JS: &str = include_str!("../scripts/network.js");
const CLIPBOARD_JS: &str = include_str!("../scripts/clipboard.js");
const TOUCH_JS: &str = include_str!("../scripts/touch.js");
const SCREEN_JS: &str = include_str!("../scripts/screen.js");

/// What screen.js's updater answers to: a page that can't name it can't call it.
static SCREEN_KEY: LazyLock<String> = LazyLock::new(crate::ui::new_id);

/// A tab's newest frame, kept until the tab takes it, its pointer's shape, and how to wake the
/// tab when either changes.
#[derive(Default)]
pub(in crate::linux) struct Slot {
    frame: Mutex<Option<Frame>>,
    /// Kept as a fallback snapshot if WebKit's `get_snapshot` returns none.
    last: Mutex<Option<Snapshot>>,
    cursor: Mutex<Cursor>,
    /// What the page asks the user now, until answered.
    ask: Mutex<Option<(u64, Ask)>>,
    wake: Mutex<Option<mpsc::UnboundedSender<()>>>,
}

impl Slot {
    /// Stores the latest frame. Returns `false` if a previously attached GPUI receiver closed
    /// so the caller can turn off `ui_attached` frame imports on the WebKit thread.
    fn put(&self, frame: Frame) -> bool {
        let mut wake = self.wake.lock().unwrap();
        let attached = match wake.as_ref() {
            Some(tx) if !tx.is_closed() => true,
            Some(_) => {
                *wake = None;
                false
            }
            None => false,
        };
        if attached {
            *self.last.lock().unwrap() = Some(Snapshot {
                width: frame.width,
                height: frame.height,
                bgra: frame.bgra.clone(),
            });
            let first = self.frame.lock().unwrap().replace(frame).is_none();
            // One wake per frame taken: frames that come between are dropped for the newest.
            if first {
                if let Some(tx) = wake.as_ref() {
                    let _ = tx.unbounded_send(());
                }
            }
            true
        } else {
            // Unmounted/offscreen tab: nobody calls `take_frame`, so move pixels directly into
            // `last` as fallback snapshot without duplicating the multi-megabyte BGRA buffer.
            *self.frame.lock().unwrap() = None;
            *self.last.lock().unwrap() = Some(Snapshot {
                width: frame.width,
                height: frame.height,
                bgra: frame.bgra,
            });
            false
        }
    }

    /// Drops retained uncompressed BGRA buffers when a tab hides or sleeps.
    pub(super) fn clear_frames(&self) {
        *self.frame.lock().unwrap() = None;
        *self.last.lock().unwrap() = None;
    }

    fn last_snapshot(&self) -> Option<Snapshot> {
        self.last.lock().unwrap().clone()
    }

    fn point(&self, cursor: Cursor) {
        if std::mem::replace(&mut *self.cursor.lock().unwrap(), cursor) != cursor {
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(wake) = &*self.wake.lock().unwrap() {
            let _ = wake.unbounded_send(());
        }
    }
}

/// Per-tab settings that survive parking (mirrors macos/mod.rs `Asked`).
#[derive(Clone, Default)]
pub(super) struct AskedState {
    pub(super) store: Option<u64>,
    pub(super) screen: Option<AgentScreen>,
    pub(super) dark: Option<bool>,
    pub(super) accept_dialogs: bool,
}

fn asked_map() -> &'static Mutex<HashMap<String, AskedState>> {
    static ASKED: OnceLock<Mutex<HashMap<String, AskedState>>> = OnceLock::new();
    ASKED.get_or_init(Default::default)
}

pub(super) fn asked(id: &str) -> AskedState {
    asked_map()
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .unwrap_or_default()
}

pub(super) fn ask(id: &str, f: impl FnOnce(&mut AskedState)) {
    f(asked_map()
        .lock()
        .unwrap()
        .entry(id.to_string())
        .or_default());
}

fn take_orphan_store(map: &mut HashMap<String, AskedState>, id: &str) -> Option<u64> {
    let store_id = map.remove(id)?.store?;
    let still_used = map.values().any(|state| state.store == Some(store_id));
    (!still_used).then_some(store_id)
}

pub(super) fn forget_asked(id: &str) {
    let orphan = take_orphan_store(&mut asked_map().lock().unwrap(), id);
    if let Some(store_id) = orphan {
        engine::drop_session(Store::Agent(store_id));
    }
}

pub(super) fn forget_all_asked() {
    let stores: std::collections::HashSet<u64> = asked_map()
        .lock()
        .unwrap()
        .drain()
        .filter_map(|(_, v)| v.store)
        .collect();
    for store_id in stores {
        engine::drop_session(Store::Agent(store_id));
    }
}

pub(in crate::linux) struct Page {
    pub(in crate::linux) num: u64,
    pub(in crate::linux) root: String,
    pub(in crate::linux) rect: Option<(Rect, f64)>,
    pub(in crate::linux) offscreen_size: (f64, f64),
    pub(in crate::linux) screen: Option<Screen>,
    pub(in crate::linux) hidden: bool,
    pub(in crate::linux) hidden_at: Option<Instant>,
    pub(in crate::linux) park_gen: u64,
    /// When its latest alert() and confirm() asked.
    said: Vec<Instant>,
    /// Opened by another page's window.open: window.close() closes its tab.
    popup: bool,
    /// When it opened its latest popups.
    popups: Vec<Instant>,
    /// Its Web Inspector's page while one is open; an inspector's page names the page it
    /// inspects. The tab draws the inspector under its page.
    inspector: Option<String>,
    inspects: Option<String>,
    /// What it logged (scripts/console.js), and whether a `browser-console` is on its way.
    pub(in crate::linux) console: crate::console::Log,
    console_pending: bool,
    pub(in crate::linux) network: crate::network::Log,
    /// Reader mode shows over this address; whether the page has an article, as asked of the
    /// address `reader_checked`.
    reader: Option<String>,
    readerable: bool,
    reader_checked: String,
    /// The picker's tag while it's on.
    picking: Option<String>,
    /// The page's own zoom (outside device mode).
    pub(in crate::linux) zoom: f64,
    pub(in crate::linux) ua: Option<String>,
    pub(in crate::linux) device: Option<Emulated>,
    pub(in crate::linux) playing_audio: bool,
    pub(in crate::linux) state: PageState,
    pub(in crate::linux) slot: Arc<Slot>,
    /// Agent tab state: held keys, last pointer position, armed upload, crash history, clipboard.
    pub(in crate::linux) held: Held,
    pub(in crate::linux) pointer: Option<(f64, f64)>,
    pub(in crate::linux) upload: Option<Vec<PathBuf>>,
    pub(in crate::linux) chosen: Option<Res<usize>>,
    pub(in crate::linux) crashes: Crashes,
    pub(in crate::linux) clipboard_key: Option<String>,
    pub(in crate::linux) clipboard: agent::Clipboard,
}

impl Page {
    pub(super) fn view_size(&self) -> (f64, f64) {
        match self.rect {
            Some((r, _)) if r.w >= 1.0 && r.h >= 1.0 => (r.w, r.h),
            _ => self.offscreen_size,
        }
    }

    pub(super) fn effective_zoom(&self) -> f64 {
        if let Some(screen) = self.screen {
            let w = self.view_size().0;
            if let Some(z) = screen.zoom(w) {
                return z;
            }
        }
        self.zoom
    }
}

pub(in crate::linux) fn pages() -> &'static Mutex<HashMap<String, Page>> {
    static PAGES: OnceLock<Mutex<HashMap<String, Page>>> = OnceLock::new();
    PAGES.get_or_init(Default::default)
}

pub(super) fn registry() -> &'static Mutex<Registry<String>> {
    static REGISTRY: OnceLock<Mutex<Registry<String>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::new()))
}

pub(in crate::linux) fn with_page_id<T>(id: &str, f: impl FnOnce(&Page) -> T) -> Option<T> {
    pages().lock().unwrap().get(id).map(f)
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static IN_MEMORY: AtomicBool = AtomicBool::new(false);
static PARK_AFTER_MIN: AtomicU32 = AtomicU32::new(DEFAULT_PARK_AFTER_MIN);

pub(super) fn next_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn num(id: &str) -> Option<u64> {
    pages().lock().unwrap().get(id).map(|p| p.num)
}

fn id_of(num: u64) -> Option<String> {
    pages()
        .lock()
        .unwrap()
        .iter()
        .find(|(_, p)| p.num == num)
        .map(|(id, _)| id.clone())
}

// MARK: Leak-free reply delivery for `Box<dyn FnOnce(T)>` callbacks.
//
// On macOS, `handle.rs::run_on_main_thread` dispatches onto AppKit's main queue, so the platform
// API signatures omit `+ Send` on completion closures. On Linux, `handle.rs::run_on_main_thread`
// executes in place on the caller's thread (e.g. a browser-server connection thread blocked on an
// `mpsc::Receiver`), while WPE WebKit completes on the WebKit thread. Every caller in this crate
// passes a closure that only sends on an `mpsc::Sender` or `oneshot::Sender` (both `Send`), so
// storing pending callbacks in a shared `Mutex` table allows any completion thread to deliver
// immediately without thread-local mismatches or leaks.

type ReplyFn = Box<dyn FnOnce(Option<Box<dyn Any>>)>;

struct SendCallback(ReplyFn);

// SAFETY: Every caller of `agent_*`, `reader_mode`, and `snapshot_then` in this crate passes a
// completion closure that only captures a channel `Sender` (`mpsc::Sender` or `oneshot::Sender`),
// never touching `!Send` UI state.
unsafe impl Send for SendCallback {}

fn replies() -> &'static Mutex<HashMap<u64, SendCallback>> {
    static REPLIES: OnceLock<Mutex<HashMap<u64, SendCallback>>> = OnceLock::new();
    REPLIES.get_or_init(Default::default)
}

/// A `Send` handle that delivers a value back to a completion callback once. If dropped without
/// calling `send`, it cleans up the table entry and invokes the callback with its fallback value
/// so no caller hangs or leaks.
pub(super) struct MainReply<T: Send + 'static> {
    ticket: u64,
    sent: bool,
    _marker: std::marker::PhantomData<fn(T)>,
}

impl<T: Send + 'static> MainReply<T> {
    pub(super) fn send(mut self, value: T) {
        self.sent = true;
        let cb = replies().lock().unwrap().remove(&self.ticket);
        if let Some(SendCallback(cb)) = cb {
            cb(Some(Box::new(value)));
        }
    }
}

impl<T: Send + 'static> Drop for MainReply<T> {
    fn drop(&mut self) {
        if !self.sent {
            let cb = replies().lock().unwrap().remove(&self.ticket);
            if let Some(SendCallback(cb)) = cb {
                cb(None);
            }
        }
    }
}

pub(super) fn main_reply<T: Send + 'static>(
    done: Box<dyn FnOnce(T)>,
    fallback: impl FnOnce() -> T + 'static,
) -> Res<MainReply<T>> {
    let ticket = next_id();
    replies().lock().unwrap().insert(
        ticket,
        SendCallback(Box::new(move |val| {
            let v = val
                .and_then(|b| b.downcast::<T>().ok())
                .map_or_else(fallback, |b| *b);
            done(v);
        })),
    );
    Ok(MainReply {
        ticket,
        sent: false,
        _marker: std::marker::PhantomData,
    })
}

pub(super) fn page_state(id: &str, s: State) -> PageState {
    PageState {
        id: id.to_string(),
        url: s.url,
        title: s.title,
        loading: s.loading,
        progress: s.progress,
        can_back: s.back,
        can_forward: s.forward,
        insecure: s.insecure,
        failed: s.failed.map(|(url, message)| Failed { url, message }),
        committed: s.committed,
        ..PageState::default()
    }
}

fn user_store(app: &Handle) -> Store {
    let paths = app.path();
    match (paths.app_data_dir(), paths.app_cache_dir()) {
        (Ok(data), Ok(cache)) if !IN_MEMORY.load(Ordering::Relaxed) => Store::Disk {
            data: data.join("webkit"),
            cache: cache.join("webkit"),
        },
        _ => Store::Memory,
    }
}

fn store_for(app: &Handle, id: &str) -> Store {
    match asked(id).store {
        Some(store_id) => Store::Agent(store_id),
        None => user_store(app),
    }
}

/// Only a page on show asks: one in a hidden tab would wait on a question no one sees.
fn may_ask(id: &str, ask: &Ask) -> bool {
    let mut pages = pages().lock().unwrap();
    let Some(page) = pages.get_mut(id).filter(|p| !p.hidden) else {
        return false;
    };
    if !matches!(ask, Ask::Say { .. }) {
        return true;
    }
    let now = Instant::now();
    page.said
        .retain(|&at| now.duration_since(at) < DIALOG_WINDOW);
    let ok = page.said.len() < DIALOGS;
    if ok {
        page.said.push(now);
    }
    ok
}

/// The answer of a question no one saw.
fn unanswered(ask: &Ask) -> Answer {
    match ask {
        Ask::Say { .. } => Answer::Said(false),
        Ask::Files { .. } => Answer::Files(Vec::new()),
        Ask::Options { .. } => Answer::Picked(None),
    }
}

pub fn keep_data_in_memory() {
    IN_MEMORY.store(true, Ordering::Relaxed);
}

fn install_hooks(app: &Handle) {
    let popups = app.clone();
    engine::on_popup(move |opener, url| popup(&popups, opener, url));
    let inspectors = app.clone();
    engine::on_inspector(move |owner| inspector(&inspectors, owner));
    engine::on_dialog_hook(|num, what, message, url| {
        let id = id_of(num)?;
        agent::answer_dialog(&id, what, message, url)
    });
    engine::on_chooser_hook(|num, multiple| {
        let id = id_of(num)?;
        native::choose_for_agent(&id, multiple)
    });
    engine::on_clipboard_hook(|num, body| {
        let id = id_of(num).ok_or("gv:gone")?;
        agent::clipboard_reply(&id, num, body)
    });
    engine::on_strict_hook(|num| id_of(num).is_some_and(|id| agent::strict(&id)));
}

/// Makes the tab's page and starts loading it. Its size comes with the first `place` (or
/// `agent::SIZE` when `awake` is true for an offscreen agent tab).
pub fn create(
    app: &Handle,
    id: &str,
    root: &str,
    url: &str,
    look: &Look,
    awake: bool,
) -> Res<Created> {
    if let Some(page) = pages().lock().unwrap().get(id) {
        return Ok(Created {
            page: page.state.clone(),
            snapshot: None,
            dpr: false,
        });
    }
    engine::start()?;
    let parked_url = registry()
        .lock()
        .unwrap()
        .parked(id)
        .map(|p| p.url.clone())
        .filter(|u| loadable(u));
    let target_url = parked_url.as_deref().unwrap_or(url);
    if !loadable(target_url) {
        return Err(format!("Not a web page: {target_url}"));
    }
    let parked = registry().lock().unwrap().unpark(id);
    memory::watch();
    match look.dark {
        Some(on) => engine::dark(on),
        None => match DARK.load(Ordering::Relaxed) {
            0 => {}
            n => engine::dark(n == 2),
        },
    }
    install_hooks(app);
    let is_agent = agent::routed(id);
    let guarded = is_agent && agent::users(id).is_none();
    let clipboard_key = is_agent.then(crate::ui::new_id);
    let (num, slot, state) = add_page(
        id,
        root,
        target_url,
        false,
        guarded,
        clipboard_key.clone(),
        look.device,
        look.ua.clone(),
    );
    if let (Some(zoom), Some(p)) = (look.zoom, pages().lock().unwrap().get_mut(id)) {
        p.zoom = zoom;
    }
    let (w, h, scale) = if awake {
        asked(id)
            .screen
            .map_or((agent::SIZE.0, agent::SIZE.1, 1.0), |s| {
                (
                    s.w.round().max(1.0) as i32,
                    s.h.round().max(1.0) as i32,
                    s.dpr.unwrap_or(1.0),
                )
            })
    } else {
        (800, 600, 1.0)
    };
    if let Some(p) = pages().lock().unwrap().get_mut(id) {
        p.offscreen_size = (f64::from(w), f64::from(h));
        if awake {
            p.hidden = false;
        }
    }
    let setup = Setup {
        url: target_url.to_string(),
        width: w,
        height: h,
        scale,
        store: store_for(app, id),
        ua: look.ua.clone(),
        zoom: look.zoom,
        scripts: page_scripts(clipboard_key.as_deref(), look.device),
        agent: is_agent,
        muted: agent::muted(id),
        restrict_media: guarded,
    };
    registry()
        .lock()
        .unwrap()
        .insert(id, &root_key(root), id.to_string(), awake);
    engine::open(num, setup, sink(id, num, app, slot));
    Ok(Created {
        page: state,
        snapshot: parked.and_then(|p| p.snapshot),
        dpr: false,
    })
}

/// A page in the list, not made yet: its number, slot and first state.
#[allow(clippy::too_many_arguments)]
pub(in crate::linux) fn add_page(
    id: &str,
    root: &str,
    url: &str,
    popup: bool,
    agent_tab: bool,
    clipboard_key: Option<String>,
    device: Option<Emulated>,
    ua: Option<String>,
) -> (u64, Arc<Slot>, PageState) {
    let num = next_id();
    let slot = Arc::new(Slot::default());
    let state = PageState {
        id: id.to_string(),
        url: url.to_string(),
        loading: true,
        ..PageState::default()
    };
    pages().lock().unwrap().insert(
        id.to_string(),
        Page {
            num,
            root: root_key(root),
            rect: None,
            offscreen_size: (f64::from(agent::SIZE.0), f64::from(agent::SIZE.1)),
            screen: None,
            hidden: true,
            hidden_at: None,
            park_gen: 0,
            said: Vec::new(),
            popup,
            popups: Vec::new(),
            inspector: None,
            inspects: None,
            console: Default::default(),
            console_pending: false,
            network: Default::default(),
            reader: None,
            readerable: false,
            reader_checked: String::new(),
            picking: None,
            zoom: 1.,
            ua,
            device,
            playing_audio: false,
            state: state.clone(),
            slot: slot.clone(),
            held: Held::default(),
            pointer: None,
            upload: None,
            chosen: None,
            crashes: Crashes::default(),
            clipboard_key,
            clipboard: agent::Clipboard::new_guarded(agent_tab),
        },
    );
    (num, slot, state)
}

/// Where page `id`'s news goes: frames and questions to its tab, the rest to the app.
pub(in crate::linux) fn sink(id: &str, num: u64, app: &Handle, slot: Arc<Slot>) -> engine::Sink {
    let (tab, events) = (id.to_string(), app.clone());
    Box::new(move |out| match out {
        Out::Frame(frame) => {
            if !slot.put(frame) {
                engine::set_ui_attached(num, false);
            }
        }
        Out::Cursor(cursor) => slot.point(cursor),
        Out::Ask(n, ask) => {
            if may_ask(&tab, &ask) {
                *slot.ask.lock().unwrap() = Some((n, ask));
                slot.wake();
            } else {
                engine::answer(n, unanswered(&ask));
            }
        }
        Out::Unasked(n) => {
            let mut asked = slot.ask.lock().unwrap();
            if asked.as_ref().is_some_and(|(m, _)| *m == n) {
                *asked = None;
                drop(asked);
                slot.wake();
            }
        }
        Out::State(s) => {
            let playing = s.playing_audio;
            if let Some(p) = pages().lock().unwrap().get_mut(&tab) {
                p.playing_audio = playing;
            }
            let state = with_reader(&tab, num, &events, page_state(&tab, s));
            events.emit("browser-state", state);
        }
        Out::Message("gvConsole", text) if CAPTURE.load(Ordering::Relaxed) => {
            logged(&tab, &events, &text)
        }
        Out::Message("gvNetwork", text) => record_network(&tab, &text),
        Out::Message("gvPick", json) => picked(&tab, num, &events, &json),
        Out::Message(..) => {}
        // A new page: the console marks where it began, clipboard drops other origins, and any
        // pick on the last page ends.
        Out::Committed(url) => {
            let origin = url::Url::parse(&url)
                .ok()
                .map(|u| u.origin().ascii_serialization());
            let picking = pages().lock().unwrap().get_mut(&tab).and_then(|p| {
                p.console.loaded(&url, crate::epoch_ms());
                if let Some(o) = &origin {
                    p.clipboard.only(o);
                }
                p.picking.take()
            });
            if picking.is_some() {
                send_pick(&events, &tab, None);
            }
        }
        Out::Terminated(reason) => {
            crashes::ended(&tab, reason);
        }
        // A popup closes its tab as the user would (or `close_soon` for an agent popup); an
        // inspector closes cleanly.
        Out::Closed => {
            let mut list = pages().lock().unwrap();
            let Some(page) = list.get(&tab) else { return };
            if page.popup {
                drop(list);
                if let Some((pty, name)) = agent::pane_of(&tab) {
                    if !agent::strict(&tab) {
                        crate::notes::note(pty, None, crate::popups::closed(&name));
                    }
                    crate::agent::close_soon(&events, tab.clone());
                } else {
                    events.emit("browser-closed", serde_json::json!({ "id": tab }));
                }
            } else if let Some(owner) = page.inspects.clone() {
                list.remove(&tab);
                if let Some(o) = list.get_mut(&owner) {
                    o.inspector = None;
                }
                drop(list);
                send_inspector(&events, &owner, None);
            }
        }
    })
}

/// Whether `gvNetwork` messages for tab `id` should be recorded: paused during strict privacy
/// (`tab show` handoff and `tab new --show`).
fn should_record_network(id: &str) -> bool {
    !agent::strict(id)
}

fn record_network(id: &str, text: &str) {
    if !should_record_network(id) {
        return;
    }
    if let Some(p) = pages().lock().unwrap().get_mut(id) {
        p.network.add(text);
    }
}

/// Opens page `id`'s Web Inspector under it, or closes it.
pub fn inspect(id: &str) -> Res<bool> {
    engine::inspect(num(id).ok_or(GONE)?);
    Ok(true)
}

/// The page `owner`'s inspector became: a page of its own the tab draws (`browser-inspector`).
fn inspector(app: &Handle, owner: u64) -> Option<(u64, engine::Sink)> {
    let (opener, root) = {
        let list = pages().lock().unwrap();
        let (id, page) = list.iter().find(|(_, p)| p.num == owner)?;
        (id.clone(), page.root.clone())
    };
    let id = crate::ui::new_id();
    let (num, slot, _) = add_page(
        &id,
        &root,
        crate::ui::url::BLANK,
        false,
        false,
        None,
        None,
        None,
    );
    {
        let mut list = pages().lock().unwrap();
        if let Some(p) = list.get_mut(&id) {
            p.inspects = Some(opener.clone());
        }
        if let Some(o) = list.get_mut(&opener) {
            o.inspector = Some(id.clone());
        }
    }
    send_inspector(app, &opener, Some(&id));
    Some((num, sink(&id, num, app, slot)))
}

fn send_inspector(app: &Handle, id: &str, inspector: Option<&str>) {
    app.emit(
        "browser-inspector",
        serde_json::json!({ "id": id, "inspector": inspector }),
    );
}

/// A page's window.open: for an agent tab, adopted into the same pane; for a user tab, opened
/// next to its opener (`browser-popup`), past a burst refused (`browser-popup-blocked`).
fn popup(app: &Handle, opener: u64, url: &str) -> engine::Popup {
    if !loadable(url) {
        return engine::Popup::InPlace;
    }
    let Some(opener_id) = id_of(opener) else {
        return engine::Popup::Blocked;
    };
    // Agent tab popup: adopted into its pane with its cookies, device, and look.
    if let Some((pty, opener_name)) = agent::pane_of(&opener_id) {
        let told = !agent::strict(&opener_id);
        let opener_tab = Some((opener_id.as_str(), opener_name.as_str()));
        let allowed = {
            let mut list = pages().lock().unwrap();
            list.get_mut(&opener_id)
                .is_some_and(|p| crate::popups::allow(&mut p.popups, Instant::now()))
        };
        if !allowed {
            if told {
                crate::notes::note(pty, opener_tab, crate::popups::blocked("too many popups"));
            }
            return engine::Popup::Blocked;
        }
        return match agent::adopt_popup(app, &opener_id, url) {
            Ok((num, name, sink, setup)) => {
                if told {
                    crate::notes::note(pty, opener_tab, crate::popups::opened(&name, url));
                }
                engine::Popup::Page(num, sink, setup)
            }
            Err(why) => {
                if told {
                    crate::notes::note(pty, opener_tab, crate::popups::blocked(&why));
                }
                engine::Popup::Blocked
            }
        };
    }
    let mut pages = pages().lock().unwrap();
    let Some(page) = pages.get_mut(&opener_id) else {
        return engine::Popup::Blocked;
    };
    let (root, scale) = (page.root.clone(), page.rect.map_or(1., |(_, s)| s));
    if !crate::popups::allow(&mut page.popups, Instant::now()) {
        drop(pages);
        let blocked = serde_json::json!({ "id": null, "opener": opener_id, "url": url });
        app.emit("browser-popup-blocked", blocked);
        return engine::Popup::Blocked;
    }
    drop(pages);
    let id = crate::ui::new_id();
    let (num, slot, _) = add_page(&id, &root, url, true, false, None, None, None);
    registry()
        .lock()
        .unwrap()
        .insert(&id, &root_key(&root), id.clone(), false);
    let setup = Setup {
        url: url.to_string(),
        width: 800,
        height: 600,
        scale,
        store: Store::Memory,
        ua: None,
        zoom: None,
        scripts: page_scripts(None, None),
        agent: false,
        muted: false,
        restrict_media: false,
    };
    let opened = serde_json::json!({ "id": id, "opener": opener_id, "url": url });
    app.emit("browser-popup", opened);
    engine::Popup::Page(num, sink(&id, num, app, slot), setup)
}

/// The page at `rect` (window points) drawn at `scale`; the tab draws it there itself.
pub fn place_scaled(id: &str, rect: Rect, screen: Option<Screen>, scale: f64) -> Res<()> {
    let screen = screen.map(Screen::check).transpose()?;
    let rect = screen.map_or(rect, |s| s.fit(rect));
    let (num, resized, zoom_to_set, was_hidden) = {
        let mut pages = pages().lock().unwrap();
        let page = pages.get_mut(id).ok_or(GONE)?;
        let was = page.rect.replace((rect, scale));
        let resized = was.is_none_or(|(r, s)| r.w != rect.w || r.h != rect.h || s != scale);
        let screen_changed = page.screen != screen;
        page.screen = screen;
        let zoom_to_set = (screen_changed || resized).then(|| page.effective_zoom());
        let was_hidden = std::mem::take(&mut page.hidden);
        (page.num, resized, zoom_to_set, was_hidden)
    };
    if resized {
        engine::resize(num, rect.w.round() as i32, rect.h.round() as i32, scale);
    }
    if let Some(zoom) = zoom_to_set {
        engine::zoom(num, zoom);
    }
    if was_hidden || agent::routed(id) {
        engine::visible(num, true);
    }
    registry().lock().unwrap().show(id);
    stop_park_timer(id);
    Ok(())
}

/// For `lib.rs`'s list: Linux places through `place_scaled`, which knows the window's scale.
pub fn place(
    id: &str,
    rect: Rect,
    screen: Option<Screen>,
    _: std::ptr::NonNull<std::ffi::c_void>,
) -> Res<()> {
    let scale = pages()
        .lock()
        .unwrap()
        .get(id)
        .and_then(|p| p.rect)
        .map_or(1., |(_, s)| s);
    place_scaled(id, rect, screen, scale)
}

pub fn attach_window(_: std::ptr::NonNull<std::ffi::c_void>) {}

/// The device's user agent, or WebKit's own (None), and the device; a change of agent or touch
/// loads the page again, as a server may answer another one and touch.js goes in at document start.
pub fn set_agent(id: &str, ua: Option<&str>, device: Option<Emulated>) -> Res<()> {
    let (num, ua_changed, touch_changed, scripts, reload_url) = {
        let mut list = pages().lock().unwrap();
        let page = list.get_mut(id).ok_or(GONE)?;
        let ua_norm = ua.filter(|s| !s.is_empty()).map(String::from);
        let ua_changed = page.ua != ua_norm;
        if ua_changed {
            page.ua = ua_norm.clone();
        }
        let prev_device = page.device;
        let device_changed = prev_device != device;
        page.device = device;
        let touch_changed = prev_device.is_some_and(|d| d.touch) != device.is_some_and(|d| d.touch);
        let scripts = device_changed.then(|| page_scripts(page.clipboard_key.as_deref(), device));
        let reload_url = ((ua_changed || touch_changed) && loadable(&page.state.url))
            .then(|| page.state.url.clone());
        (page.num, ua_changed, touch_changed, scripts, reload_url)
    };
    if ua_changed {
        let ua_opt = ua.filter(|s| !s.is_empty()).map(String::from);
        engine::set_user_agent(num, ua_opt);
    }
    if let Some(scripts) = scripts {
        engine::scripts(num, scripts);
        engine::eval(num, screen_script(device), None, |_| {});
    }
    let _ = touch_changed;
    if reload_url.is_some() {
        engine::go(num, Nav::Reload);
    }
    Ok(())
}

/// The device the tab shows its page as, whoever chose it (an agent, or device mode).
pub fn page_device(id: &str) -> Option<Emulated> {
    pages().lock().unwrap().get(id).and_then(|p| p.device)
}

/// Detaches a view before moving its tab between windows: clears WPE focus and dismisses any
/// open `<select>` menu (like macOS's `release_focus`), without parking or suspending WebKit.
pub fn detach(id: &str) {
    let (num, pending_options) = {
        let pages = pages().lock().unwrap();
        let Some(page) = pages.get(id) else {
            return;
        };
        let mut asked = page.slot.ask.lock().unwrap();
        let pending_options = if let Some((n, Ask::Options { .. })) = *asked {
            *asked = None;
            Some(n)
        } else {
            None
        };
        (page.num, pending_options)
    };
    if let Some(n) = pending_options {
        engine::answer(n, Answer::Picked(None));
    }
    engine::input(num, Input::Focus(false));
}

/// Out of sight: stops drawing unless it's an awake agent tab, schedules its park timer, and
/// parks any hidden tabs past the live-hidden cap.
pub fn hide(id: &str, aside: bool) {
    if aside {
        // On Linux, GPUI draws overlays over the live frame; no need to hide the page.
        return;
    }
    // Its inspector hides with it, and shows again as the tab places it.
    let (num, inspector) = {
        let mut pages = pages().lock().unwrap();
        let inspector = pages.get(id).and_then(|p| p.inspector.clone());
        if let Some(insp) = inspector.as_ref().and_then(|i| pages.get_mut(i)) {
            if !std::mem::replace(&mut insp.hidden, true) {
                engine::visible(insp.num, false);
            }
        }
        let Some(page) = pages.get_mut(id) else {
            return;
        };
        // A <select>'s list goes with its page; a dialog stays, on its own over the window.
        let mut asked = page.slot.ask.lock().unwrap();
        if let Some((n, Ask::Options { .. })) = *asked {
            *asked = None;
            engine::answer(n, Answer::Picked(None));
        }
        (page.num, inspector)
    };
    let _ = inspector;
    // Take its snapshot before hiding so it parks with an accurate picture.
    let pic_id = id.to_string();
    picture::take_jpeg_data_url(id, move |shot| {
        registry().lock().unwrap().set_picture(&pic_id, shot);
    });
    let step = registry().lock().unwrap().hide(id);
    let offscreen = step.is_none();
    agent::apply_step(
        id,
        num,
        step.map_or(Step::Offscreen, |(since, over)| Step::Hide(since, over)),
    );
    if offscreen {
        agent::sleep_past_cap("");
    }
}

pub(super) fn start_park_timer(id: &str, since: u64, elapsed: Duration) {
    let gen = {
        let mut list = pages().lock().unwrap();
        let Some(p) = list.get_mut(id) else { return };
        p.park_gen = p.park_gen.wrapping_add(1);
        p.park_gen
    };
    let minutes = PARK_AFTER_MIN.load(Ordering::Relaxed);
    if minutes == 0 {
        return;
    }
    let after = Duration::from_secs(u64::from(minutes) * 60).saturating_sub(elapsed);
    let tab = id.to_string();
    engine::after(after, move || {
        let still = pages()
            .lock()
            .unwrap()
            .get(&tab)
            .is_some_and(|p| p.park_gen == gen);
        if still {
            if let Some(app) = crate::installed() {
                let _ = app.run_on_main_thread(move || begin_park(&tab, since));
            }
        }
    });
}

pub(super) fn stop_park_timer(id: &str) {
    if let Some(p) = pages().lock().unwrap().get_mut(id) {
        p.park_gen = p.park_gen.wrapping_add(1);
    }
}

/// Parks a hidden page: closes its WPE WebView (freeing its WebContent process) while keeping its
/// URL and snapshot in `Registry` so it reloads transparently when shown again.
pub(super) fn begin_park(id: &str, since: u64) {
    if !registry().lock().unwrap().still_hidden(id, since) {
        return;
    }
    if crashes::hold_park(id, since) {
        return;
    }
    if downloads::hold_park(id, since) {
        return;
    }
    let url = pages()
        .lock()
        .unwrap()
        .get(id)
        .map(|p| p.state.url.clone())
        .unwrap_or_default();
    let parked = Parked {
        url,
        snapshot: None,
    };
    if registry().lock().unwrap().park(id, since, parked).is_some() {
        let page = pages().lock().unwrap().remove(id);
        if let Some(page) = page {
            close_view_only(id, page.num);
        }
        if let Some(app) = crate::installed() {
            app.emit("browser-parked", serde_json::json!({ "id": id }));
        }
    }
}

pub fn focus(id: &str, page: bool) {
    if let Some(n) = num(id) {
        engine::input(n, Input::Focus(page));
    }
}

/// Keys on Linux go directly through `ui/tab/live.rs::key_to_page`.
pub fn key_to_page(_id: &str) {}

pub fn navigate(id: &str, url: &str) -> Res<()> {
    if !loadable(url) {
        return Err(format!("Not a web page: {url}"));
    }
    crashes::sent(id);
    engine::load(num(id).ok_or(GONE)?, url.to_string());
    Ok(())
}

pub fn go(id: &str, go: Go) -> Res<()> {
    crashes::sent(id);
    let (n, failed_url) = {
        let list = pages().lock().unwrap();
        let page = list.get(id).ok_or(GONE)?;
        let failed_url = matches!(go, Go::Reload | Go::HardReload)
            .then(|| page.state.failed.as_ref().map(|f| f.url.clone()))
            .flatten()
            .filter(|u| loadable(u));
        (page.num, failed_url)
    };
    if let Some(url) = failed_url {
        engine::load(n, url);
        return Ok(());
    }
    let nav = match go {
        Go::Back => Nav::Back,
        Go::Forward => Nav::Forward,
        Go::Reload => Nav::Reload,
        Go::HardReload => Nav::HardReload,
        Go::Stop => Nav::Stop,
    };
    engine::go(n, nav);
    Ok(())
}

/// An agent finished in `dir`: the pages of its worktree reload unless a dev server with HMR is
/// already reloading them or the page failed to load.
pub fn agent_done(dir: &str) {
    let root = root_key(dir);
    let ids: Vec<String> = registry()
        .lock()
        .unwrap()
        .within(&root)
        .into_iter()
        .cloned()
        .collect();
    let targets: Vec<u64> = {
        let list = pages().lock().unwrap();
        ids.iter()
            .filter_map(|id| list.get(id))
            .filter(|p| p.state.failed.is_none())
            .map(|p| p.num)
            .collect()
    };
    for n in targets {
        engine::eval(n, HMR_PROBE.to_string(), None, move |found| {
            let hot = found.as_deref() == Ok("true");
            if !hot {
                engine::go(n, Nav::Reload);
            }
        });
    }
}

/// As far as look.ts's ZOOMS go, as on macOS.
const ZOOMS: std::ops::RangeInclusive<f64> = 0.5..=3.0;

pub fn zoom(id: &str, zoom: f64) -> Res<()> {
    let zoom = zoom.clamp(*ZOOMS.start(), *ZOOMS.end());
    let (n, effective) = {
        let mut list = pages().lock().unwrap();
        let page = list.get_mut(id).ok_or(GONE)?;
        page.zoom = zoom;
        (page.num, page.effective_zoom())
    };
    engine::zoom(n, effective);
    Ok(())
}

/// Sets display appearance (`prefers-color-scheme`) when `dark` is `Some`, or restores the app
/// theme when `None`. WPE's dark-mode setting is display-wide.
pub fn appearance(id: &str, dark: Option<bool>) -> Res<()> {
    let _ = num(id).ok_or(GONE)?;
    ask(id, |a| a.dark = dark);
    match dark {
        Some(on) => engine::dark(on),
        None => match DARK.load(Ordering::Relaxed) {
            0 => {}
            n => engine::dark(n == 2),
        },
    }
    Ok(())
}

/// The next match of `text` (or the one before), wrapping round: whether there was one.
pub fn find(
    _: &Handle,
    id: String,
    text: String,
    backwards: bool,
    case_sensitive: bool,
) -> Res<Option<bool>> {
    let n = num(&id).ok_or(GONE)?;
    let (tx, rx) = std::sync::mpsc::channel();
    engine::find(n, text, backwards, case_sensitive, move |found| {
        let _ = tx.send(found);
    });
    rx.recv_timeout(Duration::from_secs(2))
        .map(Some)
        .map_err(|_| "The page didn't answer.".to_string())
}

/// The tab's find bar closed: WebKit's marks of every match go too.
pub fn find_done(id: &str) {
    if let Some(n) = num(id) {
        engine::find_done(n);
    }
}

// MARK: Reader mode (reader.rs and its scripts, in our world).

/// A page that said it had no article asks again after this, as its scripts may draw one late.
const RECHECK: Duration = Duration::from_millis(1500);

/// The page's state with its reader's, kept. A reader over an address the page left (pushState,
/// an app's own route) goes; a loaded web page is asked once per address if it has an article.
fn with_reader(id: &str, num: u64, app: &Handle, mut state: PageState) -> PageState {
    let (mut hide, mut check) = (false, false);
    if let Some(p) = pages().lock().unwrap().get_mut(id) {
        // Keep crash-stopped error intact until user/agent navigates or reloads.
        if let Some(why) = p.crashes.stopped() {
            state.failed = Some(Failed {
                url: state.url.clone(),
                message: crate::crashes::keeps_crashing(why),
            });
            state.loading = false;
        }
        let left = p
            .reader
            .as_deref()
            .is_some_and(|on| !crate::reader::same_document(on, &state.url));
        if left {
            p.reader = None;
            hide = true;
        }
        let web_page = state.url.starts_with("http:") || state.url.starts_with("https:");
        if !state.loading && p.reader.is_none() && web_page && p.reader_checked != state.url {
            p.reader_checked = state.url.clone();
            p.readerable = false;
            check = true;
        }
        state.reader = p.reader.is_some();
        state.readerable = p.readerable;
        p.state = state.clone();
    }
    if hide {
        engine::eval(num, crate::reader::HIDE.into(), Some(engine::OURS), |_| {});
    }
    if check {
        ask_readerable(id.to_string(), num, app.clone(), state.url.clone(), true);
    }
    state
}

fn ask_readerable(id: String, num: u64, app: Handle, url: String, again: bool) {
    let script = crate::reader::check_script();
    engine::eval(num, script, Some(engine::OURS), move |answer| {
        let yes = answer.as_deref() == Ok("true");
        {
            let mut list = pages().lock().unwrap();
            // Moved on meanwhile: the answer was the last page's.
            let Some(p) = list.get_mut(&id).filter(|p| p.reader_checked == url) else {
                return;
            };
            if p.readerable == yes {
                if yes || !again {
                    return;
                }
            } else {
                p.readerable = yes;
            }
        }
        resend(&id, &app);
        if !yes && again {
            engine::after(RECHECK, move || {
                let still = pages().lock().unwrap().get(&id).is_some_and(|p| {
                    p.reader_checked == url && p.reader.is_none() && !p.readerable
                });
                if still {
                    ask_readerable(id, num, app, url, false);
                }
            });
        }
    });
}

/// The page's state sent again, its reader's part changed.
fn resend(id: &str, app: &Handle) {
    let state = pages().lock().unwrap().get_mut(id).map(|p| {
        p.state.reader = p.reader.is_some();
        p.state.readerable = p.readerable;
        p.state.clone()
    });
    if let Some(state) = state {
        app.emit("browser-state", state);
    }
}

/// Reader mode on with `look`, or off (None); `done` hears on the main thread whether it shows.
pub fn reader_mode(
    id: &str,
    look: Option<&crate::reader::Look>,
    done: impl FnOnce(bool) + 'static,
) -> Res<()> {
    let (n, on) = {
        let list = pages().lock().unwrap();
        let p = list.get(id).ok_or(GONE)?;
        (p.num, p.state.url.clone())
    };
    let app = crate::installed().ok_or("The browser isn't set up.")?;
    let reply = main_reply(Box::new(done), || false)?;
    let script = look.map_or_else(
        || crate::reader::HIDE.to_string(),
        crate::reader::show_script,
    );
    let id = id.to_string();
    let app = app.clone();
    engine::eval(n, script, Some(engine::OURS), move |answer| {
        let answer = answer
            .ok()
            .and_then(|a| serde_json::from_str::<String>(&a).ok());
        let shown = answer.as_deref() == Some("shown");
        if let Some(p) = pages().lock().unwrap().get_mut(&id) {
            p.reader = shown.then(|| on.clone());
            // Readability found less than its check promised: the button goes too.
            if answer.as_deref() == Some("none") {
                p.readerable = false;
            }
        }
        resend(&id, &app);
        reply.send(shown);
    });
    Ok(())
}

/// The reader's look changed (its text, the app's theme) while it shows.
pub fn reader_style(id: &str, look: &crate::reader::Look) -> Res<()> {
    let n = num(id).ok_or(GONE)?;
    engine::eval(
        n,
        crate::reader::style_script(look),
        Some(engine::OURS),
        |_| {},
    );
    Ok(())
}

// MARK: The element picker (scripts/picker.js in our world, components.js in the page's).

#[derive(serde::Serialize)]
struct Picked<'a> {
    id: &'a str,
    /// None: cancelled, or the page moved on.
    pick: Option<crate::picks::Pick>,
}

fn send_pick(app: &Handle, id: &str, pick: Option<crate::picks::Pick>) {
    app.emit("browser-picked", Picked { id, pick });
}

/// The picker on (with a new tag for the element it picks) or off.
pub fn pick(id: &str, on: bool) -> Res<()> {
    let (n, tag) = {
        let mut list = pages().lock().unwrap();
        let page = list.get_mut(id).ok_or(GONE)?;
        page.picking = on.then(crate::ui::new_id);
        (page.num, page.picking.clone())
    };
    let script = match tag {
        Some(tag) => format!(
            "{}\nwindow.__gvPicker.start({tag:?});",
            include_str!("../scripts/picker.js")
        ),
        None => "window.__gvPicker?.stop();".to_string(),
    };
    engine::eval(n, script, Some(engine::OURS), |_| {});
    Ok(())
}

/// How long a pick waits on its components and picture: a page that never answers still gets
/// the pick as it is.
const PICK_WAIT: Duration = Duration::from_secs(3);

/// A pick on its way, sent once: by its last step, or by the wait running out first.
#[derive(Clone)]
struct Delivery {
    id: String,
    app: Handle,
    sent: Arc<AtomicBool>,
}

impl Delivery {
    fn send(&self, pick: crate::picks::Pick) {
        if !self.sent.swap(true, Ordering::SeqCst) {
            send_pick(&self.app, &self.id, Some(pick));
        }
    }
}

/// The picker's message: the element, then its React components from the page's own world, then
/// its picture; `browser-picked` once all are in, or PICK_WAIT after the click.
fn picked(id: &str, num: u64, app: &Handle, json: &str) {
    let (tag, url, zoom, size) = {
        let list = pages().lock().unwrap();
        let Some(p) = list.get(id) else { return };
        let Some(tag) = p.picking.clone() else { return };
        let size = p.rect.map(|(r, _)| (r.w, r.h));
        (tag, p.state.url.clone(), p.effective_zoom(), size)
    };
    // The picker's nonce, then the pick's own number (picker.js).
    let ours = |pick: &crate::picks::Pick| {
        pick.nonce
            .rsplit_once(':')
            .is_some_and(|(nonce, _)| nonce == tag)
    };
    let mut pick = match crate::picks::read(json) {
        Ok(Some(pick)) if ours(&pick) => pick,
        _ => {
            if let Some(p) = pages().lock().unwrap().get_mut(id) {
                p.picking = None;
            }
            return send_pick(app, id, None);
        }
    };
    // A ⇧-click's pick leaves the picker on for the next.
    if !pick.more {
        if let Some(p) = pages().lock().unwrap().get_mut(id) {
            p.picking = None;
        }
    }
    pick.url = url;
    let mark = pick.nonce.clone();
    pick.number = mark
        .rsplit_once(':')
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(0);
    let delivery = Delivery {
        id: id.to_string(),
        app: app.clone(),
        sent: Arc::default(),
    };
    let late = (delivery.clone(), pick.clone());
    std::thread::spawn(move || {
        std::thread::sleep(PICK_WAIT);
        late.0.send(late.1);
    });
    let components = include_str!("../scripts/components.js").to_string();
    engine::call(num, components, vec![("nonce", mark)], None, move |names| {
        let names: Vec<String> = names
            .ok()
            .and_then(|n| serde_json::from_str(&n).ok())
            .unwrap_or_default();
        pick.components = names
            .into_iter()
            .take(5)
            .map(|n| crate::cut(&n, 80))
            .collect();
        engine::snapshot(num, move |shot| {
            // Encoded and written off the WebKit thread: a slow disk shouldn't hold the pages.
            std::thread::spawn(move || {
                let png = shot.and_then(|s| picture::pick_png(s, pick.bounds, zoom, size));
                pick.screenshot = png.and_then(|png| crate::picks::save_png(&delivery.app, &png));
                delivery.send(pick);
            });
        });
    });
}

// MARK: The console (scripts/console.js), network log, and user scripts.

/// Settings → Browser's console switch: off, pages load without console.js.
static CAPTURE: AtomicBool = AtomicBool::new(true);

pub(super) fn capturing() -> bool {
    CAPTURE.load(Ordering::Relaxed)
}

/// A burst of console lines (a render loop throwing) goes to the tab as one count.
const CONSOLE_WAIT: Duration = Duration::from_millis(250);

fn screen_script(device: Option<Emulated>) -> String {
    let device = serde_json::to_string(&device).unwrap_or_else(|_| "null".into());
    let key = serde_json::to_string(&*SCREEN_KEY).unwrap_or_default();
    SCREEN_JS
        .replacen("__GV_SCREEN__", &device, 1)
        .replacen("__GV_SCREEN_KEY__", &key, 1)
}

/// The scripts each page loads with: agent tabs get `network.js` and `clipboard.js`; all tabs
/// get `console.js` while capture is on, `screen.js` in device mode, and `touch.js` on touch.
pub(super) fn page_scripts(
    clipboard_key: Option<&str>,
    device: Option<Emulated>,
) -> Vec<engine::Script> {
    let mut out = vec![];
    if let Some(key) = clipboard_key {
        out.push(engine::Script {
            source: NETWORK_JS.into(),
            all_frames: true,
            world: None,
        });
        let quoted = serde_json::to_string(key).unwrap_or_default();
        out.push(engine::Script {
            source: CLIPBOARD_JS.replacen("__GV_KEY__", &quoted, 1),
            all_frames: true,
            world: None,
        });
    }
    if CAPTURE.load(Ordering::Relaxed) {
        out.push(engine::Script {
            source: CONSOLE_JS.into(),
            all_frames: true,
            world: None,
        });
    }
    if device.is_some() {
        out.push(engine::Script {
            source: screen_script(device),
            all_frames: true,
            world: None,
        });
    }
    if device.is_some_and(|d| d.touch) {
        out.push(engine::Script {
            source: TOUCH_JS.into(),
            all_frames: true,
            world: None,
        });
    }
    out
}

#[derive(serde::Serialize)]
struct Logged<'a> {
    id: &'a str,
    #[serde(flatten)]
    counts: crate::console::Counts,
}

fn logged(id: &str, app: &Handle, json: &str) {
    let mut list = pages().lock().unwrap();
    let Some(page) = list.get_mut(id) else {
        return;
    };
    if page.console.add(json) && !std::mem::replace(&mut page.console_pending, true) {
        let (id, app) = (id.to_string(), app.clone());
        engine::after(CONSOLE_WAIT, move || {
            if let Some(p) = pages().lock().unwrap().get_mut(&id) {
                p.console_pending = false;
            }
            send_counts(&id, &app);
        });
    }
}

/// `browser-console`: the counts the tab's console button shows.
pub(super) fn send_counts(id: &str, app: &Handle) {
    let counts = pages().lock().unwrap().get(id).map(|p| p.console.counts());
    if let Some(counts) = counts {
        app.emit("browser-console", Logged { id, counts });
    }
}

pub fn console_entries(id: &str) -> Res<Vec<crate::console::Entry>> {
    let pages = pages().lock().unwrap();
    Ok(pages.get(id).ok_or(GONE)?.console.entries())
}

pub fn console_clear(id: &str) -> Res<()> {
    pages()
        .lock()
        .unwrap()
        .get_mut(id)
        .ok_or(GONE)?
        .console
        .clear();
    if let Some(app) = crate::installed() {
        send_counts(id, app);
    }
    Ok(())
}

/// `f` on the page's network log (network.js), as `gitviber browser network` reads it.
pub fn network_log<T>(id: &str, f: impl FnOnce(&mut crate::network::Log) -> T) -> Res<T> {
    let mut pages = pages().lock().unwrap();
    Ok(f(&mut pages.get_mut(id).ok_or(GONE)?.network))
}

/// Settings → Browser: live hidden cap, park timeout, awake agent cap, console capture, and
/// agent tab muting.
pub fn configure(
    live_hidden: u32,
    park_after_min: u32,
    agent_drawn: u32,
    console: bool,
    agent_muted: bool,
) {
    if CAPTURE.swap(console, Ordering::Relaxed) != console {
        let specs: Vec<(u64, Option<String>, Option<Emulated>)> = pages()
            .lock()
            .unwrap()
            .values()
            .map(|p| (p.num, p.clipboard_key.clone(), p.device))
            .collect();
        for (n, key, device) in specs {
            engine::scripts(n, page_scripts(key.as_deref(), device));
        }
    }
    PARK_AFTER_MIN.store(park_after_min, Ordering::Relaxed);
    let hidden = registry().lock().unwrap().hidden();
    for (id, since) in hidden {
        let elapsed = pages()
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|p| p.hidden_at)
            .map(|at| at.elapsed())
            .unwrap_or_default();
        start_park_timer(&id, since, elapsed);
    }
    let live_hidden = usize::try_from(live_hidden.min(4)).unwrap_or(4);
    let over = registry().lock().unwrap().set_live_hidden(live_hidden);
    for (id, since) in over {
        begin_park(&id, since);
    }
    let agent_drawn = usize::try_from(agent_drawn.clamp(1, 24)).unwrap_or(24);
    registry().lock().unwrap().set_awake_drawn(agent_drawn);
    agent::sleep_past_cap("");
    agent::set_muted(agent_muted);
}

/// The app's theme dark (2) or light (1); 0 before it's known.
static DARK: AtomicU8 = AtomicU8::new(0);

/// Pages follow the app's theme: WPE has one look for all of them (engine.rs `dark`). Kept until
/// the first page starts WebKit, which an app with no browser tab never does.
pub fn follow_theme(dark: bool) {
    DARK.store(1 + dark as u8, Ordering::Relaxed);
    if engine::started() {
        engine::dark(dark);
    }
}

pub fn close(id: &str) {
    agent::forget_tab(id);
    registry().lock().unwrap().remove(id);
    let page = pages().lock().unwrap().remove(id);
    if let Some(page) = page {
        closed(id, page.num);
    } else if engine::started() {
        let id = id.to_string();
        engine::run(move |_| downloads::forget(&id));
    }
    // Queue session teardown after `engine::close` so the view unrefs before its network session.
    forget_asked(id);
}

pub fn close_root(root: &str) {
    let root = root_key(root);
    let reg_ids = registry().lock().unwrap().remove_root(&root);
    let mut gone: Vec<(String, u64)> = Vec::new();
    {
        let mut list = pages().lock().unwrap();
        let ids: Vec<String> = list
            .iter()
            .filter(|(_, p)| p.root == root)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(p) = list.remove(&id) {
                gone.push((id, p.num));
            }
        }
    }
    // Close every live view first so all `engine::close` jobs precede any `engine::drop_session`.
    for (id, num) in &gone {
        agent::forget_tab(id);
        closed(id, *num);
    }
    for id in &reg_ids {
        agent::forget_tab(id);
        forget_asked(id);
    }
    for (id, _) in gone {
        forget_asked(&id);
    }
}

pub fn close_all() {
    registry().lock().unwrap().take_all();
    let gone: Vec<_> = pages()
        .lock()
        .unwrap()
        .drain()
        .map(|(id, p)| (id, p.num))
        .collect();
    if engine::started() {
        engine::run(|_| downloads::forget_all());
    }
    for (id, num) in gone {
        closed(&id, num);
    }
    // Queue `forget_all_asked` / `engine::drop_session` after every view's `engine::close`.
    agent::forget_all();
}

/// Closes a view without forgetting agent routing or store (used when parking).
fn close_view_only(id: &str, num: u64) {
    let inspector = pages()
        .lock()
        .unwrap()
        .values()
        .find(|p| p.inspects.as_deref() == Some(id))
        .map(|p| p.num);
    if let Some(n) = inspector {
        pages().lock().unwrap().retain(|_, p| p.num != n);
    }
    engine::close(num);
}

/// Its downloads stop with it, unreported, before its view goes; its inspector goes with it.
fn closed(id: &str, num: u64) {
    close_view_only(id, num);
    let id = id.to_string();
    engine::run(move |_| downloads::forget(&id));
}

/// The tab page `num` is in, and whether it's on show (downloads.rs, on the WebKit thread).
fn tab_of(num: u64) -> Option<(String, bool)> {
    let list = pages().lock().unwrap();
    list.iter()
        .find(|(_, p)| p.num == num)
        .map(|(id, p)| (id.clone(), !p.hidden))
}

pub fn cancel_download(key: u64) -> Res<()> {
    engine::run(move |_| downloads::cancel(key));
    Ok(())
}

/// Every site's cookies, storage and caches, gone from the session the user's tabs share.
pub fn clear_data(app: &Handle) -> Res<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    engine::clear_data(user_store(app), move |done| {
        let _ = tx.send(done);
    });
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "Clearing the browser's data took too long.".to_string())?
}

// MARK: For the tab, which draws the page and hands it input.

/// The user clicked or typed directly in tab `id`: if an agent owned it, transfer ownership to
/// the user so agent actions pause until Give back.
pub fn user_input(id: &str) {
    agent::user_took(id);
}

/// Woken each time the page has a new frame for `take_frame`; None for a page there isn't.
pub fn frames(id: &str) -> Option<mpsc::UnboundedReceiver<()>> {
    let (num, slot) = {
        let pages = pages().lock().unwrap();
        let page = pages.get(id)?;
        (page.num, page.slot.clone())
    };
    let (tx, rx) = mpsc::unbounded();
    // A frame already waiting wakes it at once.
    if slot.frame.lock().unwrap().is_some() {
        let _ = tx.unbounded_send(());
    }
    *slot.wake.lock().unwrap() = Some(tx);
    engine::set_ui_attached(num, true);
    Some(rx)
}

/// The page's newest frame, if one came since the last taken.
pub fn take_frame(id: &str) -> Option<Frame> {
    let slot = pages().lock().unwrap().get(id)?.slot.clone();
    let frame = slot.frame.lock().unwrap().take();
    frame
}

/// Input at a point of the window (points): sent in the page's own coordinates.
pub fn input_at(id: &str, x: f64, y: f64, make: impl FnOnce(f64, f64) -> Input) {
    let found = pages()
        .lock()
        .unwrap()
        .get(id)
        .map(|p| (p.num, p.rect.map_or((0., 0.), |(r, _)| (r.x, r.y))));
    if let Some((n, (ox, oy))) = found {
        engine::input(n, make(x - ox, y - oy));
    }
}

/// Input with no point (keys, focus).
pub fn input(id: &str, input: Input) {
    if let Some(n) = num(id) {
        engine::input(n, input);
    }
}

/// The pointer's shape over the page.
pub fn cursor(id: &str) -> Cursor {
    pages()
        .lock()
        .unwrap()
        .get(id)
        .map_or_else(Cursor::default, |p| *p.slot.cursor.lock().unwrap())
}

/// The text the pages paste from now on: the system clipboard's, given before a paste.
pub fn paste_from(text: String) {
    engine::set_clipboard(text);
}

/// The text a page copies in the next moment, for the system clipboard; Err when none does.
pub fn copied() -> oneshot::Receiver<String> {
    let (tx, rx) = oneshot::channel();
    engine::watch_copy(move |text| {
        let _ = tx.send(text);
    });
    rx
}

/// What the page asks the user now, numbered for `answer`.
pub fn asking(id: &str) -> Option<(u64, Ask)> {
    let slot = pages().lock().unwrap().get(id)?.slot.clone();
    let ask = slot.ask.lock().unwrap().clone();
    ask
}

/// The user's answer to the page's question `n`.
pub fn answer(id: &str, n: u64, answer: Answer) {
    if let Some(page) = pages().lock().unwrap().get(id) {
        let mut asked = page.slot.ask.lock().unwrap();
        if asked.as_ref().is_some_and(|(m, _)| *m == n) {
            *asked = None;
            drop(asked);
            page.slot.wake();
        }
    }
    engine::answer(n, answer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_avoids_duplicate_frame_buffers_when_unattached_and_clears_on_hide() {
        let slot = Slot::default();
        let make = |v: u8| Frame {
            width: 2,
            height: 2,
            bgra: vec![v; 16],
        };

        // Unattached (offscreen agent tab): moves directly to `last`, leaves `frame` empty.
        assert!(!slot.put(make(1)));
        assert!(slot.frame.lock().unwrap().is_none());
        assert_eq!(slot.last_snapshot().unwrap().bgra[0], 1);

        // Attached (mounted in GPUI): populates both `frame` and `last` and wakes receiver.
        let (tx, mut rx) = mpsc::unbounded();
        *slot.wake.lock().unwrap() = Some(tx);
        assert!(slot.put(make(2)));
        assert!(slot.frame.lock().unwrap().is_some());
        assert_eq!(slot.last_snapshot().unwrap().bgra[0], 2);
        assert!(rx.try_recv().is_ok());

        // Receiver dropped (tab unmounted): next `put` auto-detaches and clears `frame`.
        drop(rx);
        assert!(!slot.put(make(3)));
        assert!(slot.frame.lock().unwrap().is_none());
        assert!(slot.wake.lock().unwrap().is_none());
        assert_eq!(slot.last_snapshot().unwrap().bgra[0], 3);

        // Hiding/sleeping releases retained pixel buffers.
        slot.clear_frames();
        assert!(slot.frame.lock().unwrap().is_none());
        assert!(slot.last_snapshot().is_none());
    }

    #[test]
    fn shared_popup_store_survives_popup_close_and_drops_on_last_tab() {
        let mut map = HashMap::new();
        map.insert(
            "opener".to_string(),
            AskedState {
                store: Some(42),
                ..Default::default()
            },
        );
        map.insert(
            "popup".to_string(),
            AskedState {
                store: Some(42),
                ..Default::default()
            },
        );
        map.insert(
            "other".to_string(),
            AskedState {
                store: Some(99),
                ..Default::default()
            },
        );
        map.insert("shared-user".to_string(), AskedState::default());

        // Closing the popup must keep the opener's store alive.
        assert_eq!(take_orphan_store(&mut map, "popup"), None);
        assert!(map.contains_key("opener"));

        // Closing an unrelated tab drops only its own store.
        assert_eq!(take_orphan_store(&mut map, "other"), Some(99));

        // Closing a tab with no isolated store or an unknown tab drops nothing.
        assert_eq!(take_orphan_store(&mut map, "shared-user"), None);
        assert_eq!(take_orphan_store(&mut map, "missing"), None);

        // Closing the last tab sharing store 42 drops it.
        assert_eq!(take_orphan_store(&mut map, "opener"), Some(42));
        assert!(map.is_empty());
    }

    #[test]
    fn gv_network_is_dropped_during_handoff_and_show_strict_mode() {
        let id = "linux-net-gate";
        let _ = add_page(
            id,
            "/tmp/repo",
            "http://localhost:3000/login",
            false,
            true,
            Some("k".into()),
            None,
            None,
        );
        let msg = r#"[{"key":"d:1","kind":"fetch","method":"POST","url":"http://localhost:3000/api/login","start":1000}]"#;
        // Normal agent tab records network traffic.
        assert!(should_record_network(id));
        record_network(id, msg);
        assert_eq!(network_log(id, |l| l.entries().len()).unwrap(), 1);

        // Put the tab into Routes and hand it off: gvNetwork messages must be dropped.
        agent::test_handoff_route(id, "auth", false);
        assert!(!should_record_network(id));
        record_network(
            id,
            r#"[{"key":"d:2","kind":"fetch","method":"POST","url":"http://localhost:3000/api/secret","start":2000}]"#,
        );
        assert_eq!(network_log(id, |l| l.entries().len()).unwrap(), 1);

        // Give back resumes recording.
        agent::test_give_back_route(id);
        assert!(should_record_network(id));
        record_network(
            id,
            r#"[{"key":"d:3","kind":"fetch","method":"GET","url":"http://localhost:3000/api/me","start":3000}]"#,
        );
        assert_eq!(network_log(id, |l| l.entries().len()).unwrap(), 2);

        // `--show` strict tab also drops gvNetwork from the start.
        let show_id = "linux-show-net-gate";
        let _ = add_page(
            show_id,
            "/tmp/repo",
            "http://localhost:3000/oauth",
            false,
            true,
            Some("k2".into()),
            None,
            None,
        );
        agent::test_handoff_route(show_id, "s1", true);
        assert!(!should_record_network(show_id));
        record_network(show_id, msg);
        assert_eq!(network_log(show_id, |l| l.entries().len()).unwrap(), 0);

        agent::forget_all();
        pages().lock().unwrap().remove(id);
        pages().lock().unwrap().remove(show_id);
    }
}
