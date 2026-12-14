//! WPE WebKit on a thread of its own, running GLib's default main context (nothing else in the
//! app runs it). Every WebKit object lives and dies there; the app reaches a page by its id
//! through `run`, and hears back through the page's `Sink`. Pages draw headless: each frame comes
//! as BGRA pixels, the order gpui's RenderImage takes, so it's shown without a conversion.

use super::wpe::{self, Api, Ptr};
use crate::{is_loopback, policy, Policy};
use glib::ffi::{g_bytes_get_data, GError};
use glib::gobject_ffi::{g_object_new, g_object_unref, g_signal_connect_data, GObject};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A page's picture, `width` × `height` BGRA pixels with no row padding.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Where a page stands, sent whenever any of it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub progress: f64,
    pub back: bool,
    pub forward: bool,
    /// An https loopback page whose self-signed certificate was let through.
    pub insecure: bool,
    /// Something has loaded since the page was made.
    pub committed: bool,
    /// The address that failed to load, and why.
    pub failed: Option<(String, String)>,
    /// Whether the page is currently playing audio (muted or not).
    pub playing_audio: bool,
}

pub enum Out {
    Frame(Frame),
    State(State),
    /// The pointer moved over something else.
    Cursor(Cursor),
    /// The page called window.close().
    Closed,
    /// A new page committed at this address.
    Committed(String),
    /// A page script posted `text` to the handler `name` (scripts/*.js).
    Message(&'static str, String),
    /// The page asks the user something; `answer` with this number. One at a time.
    Ask(u64, Ask),
    /// The page took back what it asked (a `<select>` it closed itself).
    Unasked(u64),
    /// The page's web process ended (`WebKitWebProcessTerminationReason`).
    Terminated(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// alert(), or confirm() with `cancel`. `host` names who asks.
    Say {
        host: String,
        message: String,
        cancel: bool,
    },
    /// An `<input type=file>`.
    Files { multiple: bool },
    /// A `<select>`'s list, under `at` (x, y, width, height in the page's points).
    Options {
        items: Vec<Item>,
        at: (i32, i32, i32, i32),
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    /// An `<optgroup>`'s label: shown, never picked.
    pub group: bool,
    pub enabled: bool,
    pub selected: bool,
}

pub enum Answer {
    /// OK or Cancel.
    Said(bool),
    /// The files chosen; none cancels.
    Files(Vec<PathBuf>),
    /// The item picked; None closes the list.
    Picked(Option<u32>),
}

/// Pointer shape reported by WebCore through `WPEViewClass::set_cursor_from_name`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Pointer,
    Text,
    VerticalText,
    Crosshair,
    OpenHand,
    ClosedHand,
    NotAllowed,
    ResizeLeft,
    ResizeRight,
    ResizeLeftRight,
    ResizeUp,
    ResizeDown,
    ResizeUpDown,
    ResizeUpLeftDownRight,
    ResizeUpRightDownLeft,
    ResizeColumn,
    ResizeRow,
    DragLink,
    DragCopy,
    ContextMenu,
}

impl Cursor {
    /// Maps a WPE / CSS cursor name (from `ViewPlatform::setCursor` ->
    /// `wpe_view_set_cursor_from_name`) to our `Cursor` enum.
    pub fn from_wpe_name(name: &str) -> Self {
        match name {
            "pointer" | "hand" | "hand2" => Self::Pointer,
            "text" | "xterm" => Self::Text,
            "vertical-text" => Self::VerticalText,
            "crosshair" | "cross" | "cell" => Self::Crosshair,
            "grab" | "openhand" | "move" | "all-scroll" => Self::OpenHand,
            "grabbing" | "closedhand" => Self::ClosedHand,
            "not-allowed" | "no-drop" => Self::NotAllowed,
            "w-resize" => Self::ResizeLeft,
            "e-resize" => Self::ResizeRight,
            "ew-resize" => Self::ResizeLeftRight,
            "n-resize" => Self::ResizeUp,
            "s-resize" => Self::ResizeDown,
            "ns-resize" => Self::ResizeUpDown,
            "nw-resize" | "se-resize" | "nwse-resize" => Self::ResizeUpLeftDownRight,
            "ne-resize" | "sw-resize" | "nesw-resize" => Self::ResizeUpRightDownLeft,
            "col-resize" => Self::ResizeColumn,
            "row-resize" => Self::ResizeRow,
            "alias" => Self::DragLink,
            "copy" => Self::DragCopy,
            "context-menu" => Self::ContextMenu,
            // `default`, `none`, `wait`, `progress`, `help`, `zoom-in`, `zoom-out`, and any
            // unknown names have no distinct GPUI `CursorStyle` variant, so fall back to Arrow.
            _ => Self::Arrow,
        }
    }
}

/// Called on the WebKit thread; it hands what it gets to the app's side.
pub type Sink = Box<dyn Fn(Out) + Send + 'static>;

/// What a page's window.open (or target=_blank) becomes, as the app decides: a page of its own
/// (its number, sink and setup; WebKit loads it), nothing, or a load in the opener.
pub enum Popup {
    Page(u64, Sink, Setup),
    Blocked,
    InPlace,
}

/// Hooks registered once by `linux/mod.rs` so `engine.rs` can consult agent/tab policy without
/// circular coupling.
type Inspectors = Box<dyn Fn(u64) -> Option<(u64, Sink)> + Send + Sync>;
type Popups = Box<dyn Fn(u64, &str) -> Popup + Send + Sync>;
type DialogAnswer =
    Box<dyn Fn(u64, &str, &str, &str) -> Option<(bool, Option<String>)> + Send + Sync>;
type ChooserAnswer = Box<dyn Fn(u64, bool) -> Option<Vec<PathBuf>> + Send + Sync>;
type ClipboardAnswer = Box<dyn Fn(u64, &str) -> Result<String, &'static str> + Send + Sync>;
type StrictCheck = Box<dyn Fn(u64) -> bool + Send + Sync>;

static INSPECTORS: OnceLock<Inspectors> = OnceLock::new();
static POPUPS: OnceLock<Popups> = OnceLock::new();
static DIALOG_HOOK: OnceLock<DialogAnswer> = OnceLock::new();
static CHOOSER_HOOK: OnceLock<ChooserAnswer> = OnceLock::new();
static CLIPBOARD_HOOK: OnceLock<ClipboardAnswer> = OnceLock::new();
static STRICT_HOOK: OnceLock<StrictCheck> = OnceLock::new();

pub fn on_inspector(make: impl Fn(u64) -> Option<(u64, Sink)> + Send + Sync + 'static) {
    let _ = INSPECTORS.set(Box::new(make));
}

pub fn on_popup(decide: impl Fn(u64, &str) -> Popup + Send + Sync + 'static) {
    let _ = POPUPS.set(Box::new(decide));
}

pub fn on_dialog_hook(
    f: impl Fn(u64, &str, &str, &str) -> Option<(bool, Option<String>)> + Send + Sync + 'static,
) {
    let _ = DIALOG_HOOK.set(Box::new(f));
}

pub fn on_chooser_hook(f: impl Fn(u64, bool) -> Option<Vec<PathBuf>> + Send + Sync + 'static) {
    let _ = CHOOSER_HOOK.set(Box::new(f));
}

pub fn on_clipboard_hook(
    f: impl Fn(u64, &str) -> Result<String, &'static str> + Send + Sync + 'static,
) {
    let _ = CLIPBOARD_HOOK.set(Box::new(f));
}

pub fn on_strict_hook(f: impl Fn(u64) -> bool + Send + Sync + 'static) {
    let _ = STRICT_HOOK.set(Box::new(f));
}

/// Where a page keeps its cookies and storage.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Store {
    /// Kept on disk: `data` for cookies and storage, `cache` for the HTTP cache.
    Disk { data: PathBuf, cache: PathBuf },
    /// Gone when the app quits (tests, demos).
    Memory,
    /// An agent tab's own isolated ephemeral session, kept alive across park/unpark until the
    /// tab closes.
    Agent(u64),
}

/// What a page is made with.
pub struct Setup {
    pub url: String,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub store: Store,
    pub ua: Option<String>,
    pub zoom: Option<f64>,
    pub scripts: Vec<Script>,
    pub agent: bool,
    pub muted: bool,
    /// Require user gesture before starting media playback (agent-owned background tabs).
    pub restrict_media: bool,
}

/// Input in the page's own coordinates (logical pixels). `mods` are WPE's modifier bits.
#[derive(Clone, Copy, Debug)]
pub enum Input {
    Enter {
        x: f64,
        y: f64,
    },
    Leave {
        x: f64,
        y: f64,
    },
    Move {
        x: f64,
        y: f64,
        mods: u32,
    },
    Down {
        x: f64,
        y: f64,
        button: u32,
        count: u32,
        mods: u32,
    },
    Up {
        x: f64,
        y: f64,
        button: u32,
        mods: u32,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        precise: bool,
        mods: u32,
    },
    Key {
        down: bool,
        keycode: u32,
        keyval: u32,
        mods: u32,
    },
    Focus(bool),
}

pub enum Nav {
    Back,
    Forward,
    Reload,
    /// Past the cache.
    HardReload,
    Stop,
}

struct Page {
    web: Ptr,
    view: Ptr,
    /// Its user content manager: page scripts and their message handlers.
    content: Ptr,
    /// The network session it belongs to (borrowed from `SESSIONS`).
    session: Ptr,
    sink: Sink,
    /// What the load signals said, for the next state: kept apart from `sent`, which only
    /// changes as it's sent, or a change made here would look already sent.
    committed: bool,
    insecure: bool,
    failed: Option<(String, String)>,
    sent: State,
    /// Its Web Inspector's page, while one is open.
    inspector: Option<u64>,
    /// An inspector's page: whose it is. WebKit owns its view and has no web view or content
    /// manager of ours (both null).
    inspects: Option<u64>,
    /// Whether this view is currently visible to WPE (false while hidden/sleeping).
    visible: bool,
    /// Whether a GPUI tab is currently attached and consuming live frames from `Slot::frame`.
    ui_attached: bool,
    /// When an unattached/offscreen page last imported a fallback buffer (`on_buffer`).
    last_import: Option<Instant>,
}

/// A page's objects, copied out of `PAGES`: WebKit's signals come back in during a call, so no
/// borrow of it is held across one.
#[derive(Clone, Copy)]
struct Objects {
    web: Ptr,
    view: Ptr,
    content: Ptr,
}

thread_local! {
    /// Set on the WebKit thread.
    static ON_WEBKIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Pages whose inspector is opening, oldest first.
    static WANTED: RefCell<Vec<u64>> = RefCell::default();
    static HOOKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CURSOR_HOOKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PREV_CURSOR_NAME: std::cell::Cell<Option<unsafe extern "C" fn(Ptr, *const c_char)>> =
        const { std::cell::Cell::new(None) };
    static PREV_CURSOR_BYTES: std::cell::Cell<
        Option<
            unsafe extern "C" fn(
                Ptr,
                *mut glib::ffi::GBytes,
                c_uint,
                c_uint,
                c_uint,
                c_uint,
                c_uint,
            ),
        >,
    > = const { std::cell::Cell::new(None) };
    /// The pages, on the WebKit thread only.
    static PAGES: RefCell<HashMap<u64, Page>> = RefCell::new(HashMap::new());
    static DISPLAY: RefCell<Ptr> = const { RefCell::new(std::ptr::null_mut()) };
    /// Shared WebKitWebContext for user tabs (moderate cache, explicit memory pressure cap).
    static WEB_CONTEXT: RefCell<Ptr> = const { RefCell::new(std::ptr::null_mut()) };
    /// Dedicated WebKitWebContext for agent tabs (DocumentViewer cache model disables
    /// WebProcessCache zombie retention and minimizes in-memory caches; tighter memory cap).
    static AGENT_WEB_CONTEXT: RefCell<Ptr> = const { RefCell::new(std::ptr::null_mut()) };
    /// What pages asked and wait on, by number: the page and WebKit's object (ref'd).
    static ASKED: RefCell<HashMap<u64, (u64, Asked)>> = RefCell::new(HashMap::new());
    /// Each page's latest find (its text and case) and who waits on its answer.
    static FINDS: RefCell<HashMap<u64, Find>> = RefCell::new(HashMap::new());
    /// One network session per store, shared by the pages that use it.
    static SESSIONS: RefCell<HashMap<Store, Ptr>> = RefCell::new(HashMap::new());
}

#[derive(Default)]
struct Find {
    text: String,
    case: bool,
    done: Option<Box<dyn FnOnce(bool)>>,
}

#[derive(Clone, Copy)]
enum Asked {
    /// A script dialog; true for confirm(), the one with an answer to set.
    Dialog(Ptr, bool),
    Chooser(Ptr),
    Menu(Ptr),
}

static NEXT_ASK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

pub fn started() -> bool {
    STARTED.get().is_some_and(Result::is_ok)
}

/// Starts the WebKit thread once; Err says why there is none (WPE missing, no display).
pub fn start() -> Result<(), String> {
    STARTED
        .get_or_init(|| {
            wpe::api().map_err(|_| wpe::missing())?;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("webkit".into())
                .spawn(move || {
                    ON_WEBKIT.set(true);
                    let ctx = glib::MainContext::default();
                    let Ok(_owner) = ctx.acquire() else {
                        let _ = tx.send(Err("GLib's main context is taken".to_string()));
                        return;
                    };
                    let _ = tx.send(connect());
                    glib::MainLoop::new(Some(&ctx), false).run();
                })
                .map_err(|e| e.to_string())?;
            rx.recv().map_err(|e| e.to_string())?
        })
        .clone()
}

/// Explicit per-process memory pressure ceilings (in MB) for WPE WebKit. Without setting a
/// memory limit, WPE defaults to 3072 MB and delays eviction until 1.8-2.4 GB per process.
const USER_MEMORY_LIMIT_MB: c_uint = 768;
const AGENT_MEMORY_LIMIT_MB: c_uint = 512;
const NETWORK_MEMORY_LIMIT_MB: c_uint = 512;

/// Minimum interval between fallback buffer imports for offscreen tabs with no GPUI viewer
/// attached (live screenshots use `webkit_web_view_get_snapshot` directly).
const OFFSCREEN_IMPORT_INTERVAL: Duration = Duration::from_millis(250);

unsafe fn make_pressure_settings(api: &Api, limit_mb: c_uint) -> Ptr {
    let pressure = (api.webkit_memory_pressure_settings_new)();
    if !pressure.is_null() {
        (api.webkit_memory_pressure_settings_set_memory_limit)(pressure, limit_mb);
        // Set strict threshold before conservative so conservative < strict always holds.
        (api.webkit_memory_pressure_settings_set_strict_threshold)(pressure, 0.8);
        (api.webkit_memory_pressure_settings_set_conservative_threshold)(pressure, 0.6);
        (api.webkit_memory_pressure_settings_set_poll_interval)(pressure, 10.0);
    }
    pressure
}

unsafe fn make_web_context(api: &Api, limit_mb: c_uint, cache_model: c_uint) -> Ptr {
    let pressure = make_pressure_settings(api, limit_mb);
    let ctx = if !pressure.is_null() {
        let web_ctx = g_object_new(
            (api.webkit_web_context_get_type)(),
            c"memory-pressure-settings".as_ptr(),
            pressure,
            std::ptr::null::<c_char>(),
        ) as Ptr;
        (api.webkit_memory_pressure_settings_free)(pressure);
        web_ctx
    } else {
        g_object_new(
            (api.webkit_web_context_get_type)(),
            std::ptr::null::<c_char>(),
        ) as Ptr
    };
    if !ctx.is_null() {
        (api.webkit_web_context_set_cache_model)(ctx, cache_model);
    }
    ctx
}

fn connect() -> Result<(), String> {
    let api = wpe::api().map_err(str::to_string)?;
    // SAFETY: on the WebKit thread, which owns the display and web contexts from here on.
    unsafe {
        let display = (api.wpe_display_headless_new)();
        let mut err: *mut GError = std::ptr::null_mut();
        if (api.wpe_display_connect)(display, &mut err) == 0 {
            return Err(take_error(err));
        }
        DISPLAY.with_borrow_mut(|d| *d = display);
        // Configure WebKit's built-in memory pressure handler for network & web processes.
        let net_pressure = make_pressure_settings(api, NETWORK_MEMORY_LIMIT_MB);
        if !net_pressure.is_null() {
            (api.webkit_network_session_set_memory_pressure_settings)(net_pressure);
            (api.webkit_memory_pressure_settings_free)(net_pressure);
        }
        let user_ctx =
            make_web_context(api, USER_MEMORY_LIMIT_MB, wpe::CACHE_MODEL_DOCUMENT_BROWSER);
        if !user_ctx.is_null() {
            WEB_CONTEXT.with_borrow_mut(|c| *c = user_ctx);
        }
        let agent_ctx =
            make_web_context(api, AGENT_MEMORY_LIMIT_MB, wpe::CACHE_MODEL_DOCUMENT_VIEWER);
        if !agent_ctx.is_null() {
            AGENT_WEB_CONTEXT.with_borrow_mut(|c| *c = agent_ctx);
        }
    }
    Ok(())
}

/// Runs `f` on the WebKit thread, after what was sent before it. Never at once, even from that
/// thread: GLib's invoke runs there in place, inside whatever callback holds `PAGES` (a sink's
/// reader check panicked on it).
pub fn run(f: impl FnOnce(&Api) + Send + 'static) {
    if start().is_err() {
        return;
    }
    let mut job = Some(move || {
        if let Ok(api) = wpe::api() {
            f(api)
        }
    });
    if ON_WEBKIT.get() {
        // The priority invoke queues at, so the order holds.
        glib::idle_add_local_full(glib::Priority::DEFAULT, move || {
            if let Some(job) = job.take() {
                job();
            }
            glib::ControlFlow::Break
        });
    } else if let Some(job) = job.take() {
        glib::MainContext::default().invoke(job);
    }
}

pub(super) unsafe fn session_of(api: &Api, store: &Store) -> Ptr {
    if let Some(s) = SESSIONS.with_borrow(|s| s.get(store).copied()) {
        return s;
    }
    let made = match store {
        Store::Disk { data, cache } => {
            let path = |p: &PathBuf| CString::new(p.to_string_lossy().as_bytes()).ok();
            match (path(data), path(cache)) {
                (Some(d), Some(c)) => {
                    let made = (api.webkit_network_session_new)(d.as_ptr(), c.as_ptr());
                    // WebKit keeps cookies in memory unless told where: a sign-in would end
                    // with the app.
                    if let Some(file) = path(&data.join("cookies.sqlite")) {
                        let cookies = (api.webkit_network_session_get_cookie_manager)(made);
                        (api.webkit_cookie_manager_set_persistent_storage)(
                            cookies,
                            file.as_ptr(),
                            wpe::COOKIES_SQLITE,
                        );
                    }
                    made
                }
                _ => (api.webkit_network_session_new_ephemeral)(),
            }
        }
        Store::Memory | Store::Agent(_) => (api.webkit_network_session_new_ephemeral)(),
    };
    SESSIONS.with_borrow_mut(|s| s.insert(store.clone(), made));
    connect_signal(
        made,
        c"download-started",
        super::downloads::began as *const (),
        std::ptr::null_mut(),
    );
    made
}

/// Drops an ephemeral agent session when its tab closes permanently so its cookies and network
/// process state don't leak.
pub fn drop_session(store: Store) {
    if !started() {
        return;
    }
    run(move |_| {
        if let Some(session) = SESSIONS.with_borrow_mut(|s| s.remove(&store)) {
            // SAFETY: our reference, created in `session_of`.
            unsafe { g_object_unref(session as *mut GObject) };
        }
    });
}

/// A page whose first navigation became a download shows a blank page, not the file's address
/// (which the tab would keep, and download again at the next launch).
pub(super) fn blank_if_new(num: u64) {
    run(move |api| {
        let web = PAGES.with_borrow(|p| p.get(&num).filter(|p| !p.committed).map(|p| p.web));
        if let Some(web) = web {
            unsafe { load_uri(api, web, crate::ui::url::BLANK) };
        }
    });
}

/// Opens page `id`'s Web Inspector, or closes it. WebKit draws it in a view of its own on our
/// display; that view's first frame shows it (`first_frame`), and it becomes a page of its own.
pub fn inspect(id: u64) {
    run(move |api| unsafe {
        let Some((web, open)) = PAGES.with_borrow(|p| {
            p.get(&id)
                .filter(|pg| pg.inspects.is_none())
                .map(|pg| (pg.web, pg.inspector.is_some()))
        }) else {
            return;
        };
        watch_new_views();
        if !open {
            WANTED.with_borrow_mut(|w| {
                if !w.contains(&id) {
                    w.push(id)
                }
            });
        }
        (api.webkit_web_view_toggle_inspector)(web);
    });
}

/// A frame from any view: one of no page's, while an inspector is wanted, is that inspector's.
unsafe fn watch_new_views() {
    if HOOKED.replace(true) {
        return;
    }
    unsafe extern "C" fn first_frame(
        _: *mut glib::gobject_ffi::GSignalInvocationHint,
        _: c_uint,
        params: *const glib::gobject_ffi::GValue,
        _: *mut c_void,
    ) -> glib::ffi::gboolean {
        let view = glib::gobject_ffi::g_value_get_object(params) as Ptr;
        let known = PAGES.with_borrow(|p| p.values().any(|pg| pg.view == view));
        let owner = (!known)
            .then(|| WANTED.with_borrow_mut(|w| (!w.is_empty()).then(|| w.remove(0))))
            .flatten();
        if let Some(owner) = owner {
            adopt_inspector(owner, view);
        }
        // Kept: it hears every view's frames.
        1
    }
    let ty = glib::gobject_ffi::g_type_from_name(c"WPEView".as_ptr());
    let signal = glib::gobject_ffi::g_signal_lookup(c"buffer-rendered".as_ptr(), ty);
    if signal != 0 {
        glib::gobject_ffi::g_signal_add_emission_hook(
            signal,
            0,
            Some(first_frame),
            std::ptr::null_mut(),
            None,
        );
    }
}

unsafe fn adopt_inspector(owner: u64, view: Ptr) {
    let Some((num, sink)) = INSPECTORS.get().and_then(|make| make(owner)) else {
        return;
    };
    PAGES.with_borrow_mut(|p| {
        if let Some(o) = p.get_mut(&owner) {
            o.inspector = Some(num);
        }
        p.insert(
            num,
            Page {
                web: std::ptr::null_mut(),
                view,
                content: std::ptr::null_mut(),
                session: std::ptr::null_mut(),
                sink,
                committed: true,
                insecure: false,
                failed: None,
                sent: State::default(),
                inspector: None,
                inspects: Some(owner),
                visible: true,
                ui_attached: true,
                last_import: None,
            },
        )
    });
    let data = num as usize as *mut c_void;
    hook_cursor(view);
    connect_signal(view, c"buffer-rendered", on_buffer as *const (), data);
    glib::gobject_ffi::g_object_weak_ref(view as *mut GObject, Some(inspector_gone), data);
}

/// WebKit closed the inspector (its own close button, a toggle, its page closing).
unsafe extern "C" fn inspector_gone(data: *mut c_void, _view: *mut GObject) {
    let num = data as usize as u64;
    let gone = PAGES.with_borrow_mut(|p| {
        let page = p.remove(&num)?;
        if let Some(o) = page.inspects.and_then(|owner| p.get_mut(&owner)) {
            o.inspector = None;
        }
        Some(page.sink)
    });
    if let Some(sink) = gone {
        sink(Out::Closed);
    }
}

/// The number of the page whose view is `web`.
pub(super) fn page_of(web: Ptr) -> Option<u64> {
    if web.is_null() {
        return None;
    }
    PAGES.with_borrow(|p| p.iter().find(|(_, page)| page.web == web).map(|(n, _)| *n))
}

/// Every site's data in the session (cookies, storage, caches); `done` hears whether it went.
pub fn clear_data(store: Store, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    type Cleared = Box<dyn FnOnce(Result<(), String>)>;
    unsafe extern "C" fn on_cleared(manager: Ptr, result: Ptr, data: *mut c_void) {
        let done = Box::from_raw(data as *mut Cleared);
        let Ok(api) = wpe::api() else { return };
        let mut err: *mut GError = std::ptr::null_mut();
        if (api.webkit_website_data_manager_clear_finish)(manager, result, &mut err) == 0 {
            return done(Err(take_error(err)));
        }
        done(Ok(()))
    }
    run(move |api| unsafe {
        let manager =
            (api.webkit_network_session_get_website_data_manager)(session_of(api, &store));
        let done: Box<Cleared> = Box::new(Box::new(done));
        (api.webkit_website_data_manager_clear)(
            manager,
            wpe::WEBSITE_DATA_ALL,
            0,
            std::ptr::null_mut(),
            Some(on_cleared),
            Box::into_raw(done) as *mut c_void,
        );
    });
}

/// Makes page `id` and loads its address. The address is the caller's to check (`loadable`).
pub fn open(id: u64, setup: Setup, sink: Sink) {
    run(move |api| unsafe {
        let display = DISPLAY.with_borrow(|d| *d);
        let web_ctx = if setup.agent {
            AGENT_WEB_CONTEXT.with_borrow(|c| *c)
        } else {
            WEB_CONTEXT.with_borrow(|c| *c)
        };
        let web_ctx = if web_ctx.is_null() {
            WEB_CONTEXT.with_borrow(|c| *c)
        } else {
            web_ctx
        };
        let session = session_of(api, &setup.store);
        let content = (api.webkit_user_content_manager_new)();
        let web = if !web_ctx.is_null() {
            g_object_new(
                (api.webkit_web_view_get_type)(),
                c"display".as_ptr(),
                display,
                c"web-context".as_ptr(),
                web_ctx,
                c"network-session".as_ptr(),
                session,
                c"user-content-manager".as_ptr(),
                content,
                std::ptr::null::<c_char>(),
            ) as Ptr
        } else {
            g_object_new(
                (api.webkit_web_view_get_type)(),
                c"display".as_ptr(),
                display,
                c"network-session".as_ptr(),
                session,
                c"user-content-manager".as_ptr(),
                content,
                std::ptr::null::<c_char>(),
            ) as Ptr
        };
        adopt(api, id, web, content, session, sink, &setup);
        load_uri(api, web, &setup.url);
    });
}

/// Makes `web` page `id`: kept (its one reference, and its content manager's), set up, heard
/// and shown at its size.
unsafe fn adopt(
    api: &Api,
    id: u64,
    web: Ptr,
    content: Ptr,
    session: Ptr,
    sink: Sink,
    setup: &Setup,
) {
    let view = (api.webkit_web_view_get_wpe_view)(web);
    PAGES.with_borrow_mut(|p| {
        p.insert(
            id,
            Page {
                web,
                view,
                content,
                session,
                sink,
                committed: false,
                insecure: false,
                failed: None,
                sent: State::default(),
                inspector: None,
                inspects: None,
                visible: true,
                ui_attached: false,
                last_import: None,
            },
        )
    });
    let settings = (api.webkit_web_view_get_settings)(web);
    // Inspect Element, as the macOS tab has it; block unsolicited window.open().
    (api.webkit_settings_set_enable_developer_extras)(settings, 1);
    (api.webkit_settings_set_javascript_can_open_windows_automatically)(settings, 0);
    if setup.agent {
        (api.webkit_settings_set_javascript_can_access_clipboard)(settings, 0);
        // Agent tabs navigate programmatically and rarely rely on instant bfcache restores;
        // disabling the page cache releases prior DOM/JS heaps immediately on navigation.
        (api.webkit_settings_set_enable_page_cache)(settings, 0);
    }
    if setup.restrict_media {
        (api.webkit_settings_set_media_playback_requires_user_gesture)(settings, 1);
    }
    if setup.muted {
        (api.webkit_web_view_set_is_muted)(web, 1);
    }
    let default_ua = CString::new(DESKTOP_SAFARI_UA).ok();
    if let Some(ua) = setup
        .ua
        .as_ref()
        .and_then(|u| CString::new(u.as_str()).ok())
        .or(default_ua)
    {
        (api.webkit_settings_set_user_agent)(settings, ua.as_ptr());
    }
    if let Some(zoom) = setup.zoom {
        (api.webkit_web_view_set_zoom_level)(web, zoom);
    }
    set_scripts(api, content, &setup.scripts);
    let data = id as usize as *mut c_void;
    hook_cursor(view);
    connect_signal(view, c"buffer-rendered", on_buffer as *const (), data);
    connect_signal(web, c"decide-policy", on_policy as *const (), data);
    connect_signal(web, c"load-changed", on_load as *const (), data);
    connect_signal(web, c"load-failed", on_failed as *const (), data);
    connect_signal(
        web,
        c"load-failed-with-tls-errors",
        on_tls_error as *const (),
        data,
    );
    connect_signal(
        web,
        c"web-process-terminated",
        on_terminated as *const (),
        data,
    );
    connect_signal(web, c"script-dialog", on_dialog as *const (), data);
    connect_signal(web, c"run-file-chooser", on_chooser as *const (), data);
    connect_signal(web, c"show-option-menu", on_menu as *const (), data);
    connect_signal(web, c"create", on_create as *const (), data);
    connect_signal(web, c"close", on_close as *const (), data);
    for (name, world, handler) in HANDLERS {
        let world = world.map_or(std::ptr::null(), CStr::as_ptr);
        (api.webkit_user_content_manager_register_script_message_handler)(
            content,
            name.as_ptr(),
            world,
        );
        let signal = format!("script-message-received::{}", name.to_string_lossy());
        if let Ok(signal) = CString::new(signal) {
            connect_signal(content, &signal, handler, data);
        }
    }
    if setup.agent {
        (api.webkit_user_content_manager_register_script_message_handler)(
            content,
            c"gvNetwork".as_ptr(),
            std::ptr::null(),
        );
        connect_signal(
            content,
            c"script-message-received::gvNetwork",
            on_network as *const (),
            data,
        );
        (api.webkit_user_content_manager_register_script_message_handler_with_reply)(
            content,
            c"gvClipboard".as_ptr(),
            std::ptr::null(),
        );
        connect_signal(
            content,
            c"script-message-with-reply-received::gvClipboard",
            on_clipboard as *const (),
            data,
        );
    }
    let finder = (api.webkit_web_view_get_find_controller)(web);
    connect_signal(finder, c"found-text", on_found as *const (), data);
    connect_signal(
        finder,
        c"failed-to-find-text",
        on_not_found as *const (),
        data,
    );
    for detail in [
        c"notify::uri",
        c"notify::title",
        c"notify::is-loading",
        c"notify::estimated-load-progress",
        c"notify::is-playing-audio",
    ] {
        connect_signal(web, detail, on_notify as *const (), data);
    }
    let toplevel = (api.wpe_view_get_toplevel)(view);
    (api.wpe_toplevel_scale_changed)(toplevel, setup.scale);
    (api.wpe_toplevel_resize)(toplevel, setup.width.max(1), setup.height.max(1));
    (api.wpe_view_map)(view);
}

pub fn load(id: u64, url: String) {
    with_page(id, move |api, page| unsafe {
        load_uri(api, page.web, &url)
    });
}

pub fn go(id: u64, nav: Nav) {
    with_page(id, move |api, page| unsafe {
        match nav {
            Nav::Back => (api.webkit_web_view_go_back)(page.web),
            Nav::Forward => (api.webkit_web_view_go_forward)(page.web),
            Nav::Reload => (api.webkit_web_view_reload)(page.web),
            Nav::HardReload => (api.webkit_web_view_reload_bypass_cache)(page.web),
            Nav::Stop => (api.webkit_web_view_stop_loading)(page.web),
        }
    });
}

pub fn zoom(id: u64, zoom: f64) {
    with_page(id, move |api, page| unsafe {
        (api.webkit_web_view_set_zoom_level)(page.web, zoom)
    });
}

/// Desktop WebKit/Safari User-Agent used when Device Mode isn't active, so sites that reject
/// bare embedded WebView UAs (SSO, Google, Cloudflare) recognize a standard desktop browser.
const DESKTOP_SAFARI_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Safari/605.1.15";

pub fn set_user_agent(id: u64, ua: Option<String>) {
    with_page(id, move |api, page| unsafe {
        let settings = (api.webkit_web_view_get_settings)(page.web);
        match ua
            .and_then(|u| CString::new(u).ok())
            .or_else(|| CString::new(DESKTOP_SAFARI_UA).ok())
        {
            Some(ua) => (api.webkit_settings_set_user_agent)(settings, ua.as_ptr()),
            None => (api.webkit_settings_set_user_agent)(settings, std::ptr::null()),
        }
    });
}

pub fn set_muted(id: u64, muted: bool) {
    with_page(id, move |api, page| unsafe {
        (api.webkit_web_view_set_is_muted)(page.web, muted as c_int);
    });
}

pub fn set_media_requires_gesture(id: u64, required: bool) {
    with_page(id, move |api, page| unsafe {
        let settings = (api.webkit_web_view_get_settings)(page.web);
        (api.webkit_settings_set_media_playback_requires_user_gesture)(settings, required as c_int);
    });
}

pub fn set_ui_attached(id: u64, attached: bool) {
    run(move |_| {
        PAGES.with_borrow_mut(|p| {
            if let Some(page) = p.get_mut(&id) {
                page.ui_attached = attached;
                if attached {
                    page.last_import = None;
                }
            }
        });
    });
}

pub fn editing_command(id: u64, command: &'static str) {
    let Ok(cmd) = CString::new(command) else {
        return;
    };
    with_page(id, move |api, page| unsafe {
        (api.webkit_web_view_execute_editing_command)(page.web, cmd.as_ptr());
    });
}

pub fn editing_command_with_arg(id: u64, command: &'static str, arg: String) {
    let (Ok(cmd), Ok(arg)) = (CString::new(command), CString::new(arg)) else {
        return;
    };
    with_page(id, move |api, page| unsafe {
        (api.webkit_web_view_execute_editing_command_with_argument)(
            page.web,
            cmd.as_ptr(),
            arg.as_ptr(),
        );
    });
}

pub fn unregister_agent_handlers(id: u64) {
    with_page(id, move |api, page| unsafe {
        let settings = (api.webkit_web_view_get_settings)(page.web);
        (api.webkit_settings_set_javascript_can_access_clipboard)(settings, 1);
        (api.webkit_settings_set_enable_page_cache)(settings, 1);
        (api.webkit_settings_set_media_playback_requires_user_gesture)(settings, 0);
        (api.webkit_user_content_manager_unregister_script_message_handler)(
            page.content,
            c"gvNetwork".as_ptr(),
            std::ptr::null(),
        );
        (api.webkit_user_content_manager_unregister_script_message_handler)(
            page.content,
            c"gvClipboard".as_ptr(),
            std::ptr::null(),
        );
    });
}

pub fn resize(id: u64, width: i32, height: i32, scale: f64) {
    with_page(id, move |api, page| unsafe {
        let toplevel = (api.wpe_view_get_toplevel)(page.view);
        (api.wpe_toplevel_scale_changed)(toplevel, scale);
        (api.wpe_toplevel_resize)(toplevel, width.max(1), height.max(1));
    });
}

/// Shown or hidden: a hidden page stops drawing and its timers slow down.
pub fn visible(id: u64, shown: bool) {
    run(move |api| {
        let view = PAGES.with_borrow_mut(|p| {
            let page = p.get_mut(&id)?;
            page.visible = shown;
            if shown {
                page.last_import = None;
            }
            Some(page.view)
        });
        if let Some(view) = view {
            unsafe { (api.wpe_view_set_visible)(view, shown as i32) };
        }
    });
}

pub fn input(id: u64, input: Input) {
    with_page(id, move |api, page| unsafe {
        send_input(api, page.view, input)
    });
}

pub fn close(id: u64) {
    run(move |api| {
        let left: Vec<u64> = ASKED.with_borrow(|a| {
            a.iter()
                .filter(|(_, (page, _))| *page == id)
                .map(|(n, _)| *n)
                .collect()
        });
        for n in left {
            unsafe { settle(api, n, None) };
        }
        FINDS.with_borrow_mut(|f| f.remove(&id));
        // An inspector closes as WebKit closes it; its view going ends its page (`inspector_gone`).
        let owner = PAGES.with_borrow(|p| p.get(&id).and_then(|pg| pg.inspects));
        if let Some(owner) = owner {
            let web = PAGES.with_borrow(|p| {
                p.get(&owner)
                    .filter(|o| o.inspector == Some(id))
                    .map(|o| o.web)
            });
            if let Some(web) = web {
                unsafe { (api.webkit_web_view_toggle_inspector)(web) };
            }
            return;
        }
        if let Some(page) = PAGES.with_borrow_mut(|p| p.remove(&id)) {
            // SAFETY: the page's own reference, on the WebKit thread; its signals go with it.
            unsafe {
                (api.webkit_web_view_stop_loading)(page.web);
                g_object_unref(page.web as *mut GObject);
                g_object_unref(page.content as *mut GObject);
            }
        }
    });
}

/// The next match of `text` (the one before when `backwards`), wrapping round; `done` hears
/// whether there was one. The same text again moves on from the match shown.
pub fn find(
    id: u64,
    text: String,
    backwards: bool,
    case: bool,
    done: impl FnOnce(bool) + Send + 'static,
) {
    with_page(id, move |api, page| unsafe {
        let finder = (api.webkit_web_view_get_find_controller)(page.web);
        let again = FINDS.with_borrow_mut(|f| {
            let find = f.entry(id).or_default();
            let again = find.text == text && find.case == case;
            find.text = text.clone();
            find.case = case;
            find.done = Some(Box::new(done));
            again
        });
        if again && backwards {
            (api.webkit_find_controller_search_previous)(finder);
        } else if again {
            (api.webkit_find_controller_search_next)(finder);
        } else if let Ok(text) = CString::new(text) {
            let mut options = wpe::FIND_WRAP_AROUND;
            if !case {
                options |= wpe::FIND_CASE_INSENSITIVE;
            }
            if backwards {
                options |= wpe::FIND_BACKWARDS;
            }
            (api.webkit_find_controller_search)(finder, text.as_ptr(), options, FIND_MAX);
        } else {
            found(id as usize as *mut c_void, false);
        }
    });
}

/// The find closed: its marks off the page, and the next one starts afresh.
pub fn find_done(id: u64) {
    with_page(id, move |api, page| unsafe {
        FINDS.with_borrow_mut(|f| f.remove(&id));
        (api.webkit_find_controller_search_finish)((api.webkit_web_view_get_find_controller)(
            page.web,
        ));
    });
}

/// Matches WebKit counts and marks for a find.
const FIND_MAX: c_uint = 1000;

fn found(data: *mut c_void, found: bool) {
    let id = data as usize as u64;
    let done = FINDS.with_borrow_mut(|f| f.get_mut(&id).and_then(|f| f.done.take()));
    if let Some(done) = done {
        done(found);
    }
}

unsafe extern "C" fn on_found(_finder: Ptr, _matches: c_uint, data: *mut c_void) {
    found(data, true);
}

unsafe extern "C" fn on_not_found(_finder: Ptr, data: *mut c_void) {
    found(data, false);
}

/// Pages light or dark, `prefers-color-scheme` and all. WPE keeps it for the whole display, so
/// every page follows it.
pub fn dark(on: bool) {
    thread_local! {
        static SHOWN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }
    run(move |api| unsafe {
        if SHOWN.replace(Some(on)) == Some(on) {
            return;
        }
        let settings = (api.wpe_display_get_settings)(DISPLAY.with_borrow(|d| *d));
        let mut err: *mut GError = std::ptr::null_mut();
        let key = c"/wpe-platform/dark-mode";
        if (api.wpe_settings_set_boolean)(
            settings,
            key.as_ptr(),
            on as c_int,
            wpe::SETTINGS_FROM_APP,
            &mut err,
        ) == 0
        {
            take_error(err);
        }
    });
}

// MARK: Page scripts (scripts/*.js) and what they post.

/// GitViber's own script world: its scripts share the page's DOM, not its JavaScript, and the
/// page can't post to its handlers.
pub const OURS: &CStr = c"gitviber";

/// The handlers every page listens on: each one's name, the world it listens in (None: the
/// page's) and its callback.
const HANDLERS: [(&CStr, Option<&CStr>, *const ()); 2] = [
    (c"gvConsole", None, on_console as *const ()),
    (c"gvPick", Some(OURS), on_pick as *const ()),
];

unsafe extern "C" fn on_console(_content: Ptr, value: Ptr, data: *mut c_void) {
    posted(data, "gvConsole", value);
}

unsafe extern "C" fn on_pick(_content: Ptr, value: Ptr, data: *mut c_void) {
    posted(data, "gvPick", value);
}

unsafe extern "C" fn on_network(_content: Ptr, value: Ptr, data: *mut c_void) {
    posted(data, "gvNetwork", value);
}

unsafe extern "C" fn on_clipboard(
    _content: Ptr,
    value: Ptr,
    reply: Ptr,
    data: *mut c_void,
) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let answer = if (api.jsc_value_is_string)(value) == 0 {
        Err("gv:form")
    } else {
        let raw = (api.jsc_value_to_string)(value);
        let body = text(raw);
        glib::ffi::g_free(raw as *mut c_void);
        if body.len() > (4 << 20) + 1024 {
            Err("gv:size")
        } else if let Some(hook) = CLIPBOARD_HOOK.get() {
            hook(data as usize as u64, &body)
        } else {
            Err("gv:gone")
        }
    };
    match answer {
        Ok(text) => {
            let ctx = (api.jsc_value_get_context)(value);
            if let Ok(c_str) = CString::new(text) {
                let js_val = (api.jsc_value_new_string)(ctx, c_str.as_ptr());
                (api.webkit_script_message_reply_return_value)(reply, js_val);
                g_object_unref(js_val as *mut GObject);
            } else {
                (api.webkit_script_message_reply_return_error_message)(reply, c"gv:form".as_ptr());
            }
        }
        Err(why) => {
            if let Ok(c_err) = CString::new(why) {
                (api.webkit_script_message_reply_return_error_message)(reply, c_err.as_ptr());
            }
        }
    }
    1
}

/// What a script posted, as text (each posts a JSON string).
unsafe fn posted(data: *mut c_void, name: &'static str, value: Ptr) {
    let Ok(api) = wpe::api() else { return };
    if (api.jsc_value_is_string)(value) == 0 {
        return;
    }
    let raw = (api.jsc_value_to_string)(value);
    let message = text(raw);
    glib::ffi::g_free(raw as *mut c_void);
    emit(data, Out::Message(name, message));
}

/// A script that runs in each page `id` loads from now on: its source, whether in every frame
/// (else the top one) and its world (None: the page's).
#[derive(Clone)]
pub struct Script {
    pub source: String,
    pub all_frames: bool,
    pub world: Option<&'static CStr>,
}

/// Page `id`'s scripts from its next load on, in place of those it had.
pub fn scripts(id: u64, scripts: Vec<Script>) {
    with_page(id, move |api, page| unsafe {
        set_scripts(api, page.content, &scripts)
    });
}

unsafe fn set_scripts(api: &Api, content: Ptr, scripts: &[Script]) {
    (api.webkit_user_content_manager_remove_all_scripts)(content);
    for s in scripts {
        let Ok(source) = CString::new(s.source.as_str()) else {
            continue;
        };
        let frames = if s.all_frames {
            wpe::ALL_FRAMES
        } else {
            wpe::TOP_FRAME
        };
        let none = std::ptr::null();
        let script = match s.world {
            Some(world) => (api.webkit_user_script_new_for_world)(
                source.as_ptr(),
                frames,
                wpe::AT_DOCUMENT_START,
                world.as_ptr(),
                none,
                none,
            ),
            None => (api.webkit_user_script_new)(
                source.as_ptr(),
                frames,
                wpe::AT_DOCUMENT_START,
                none,
                none,
            ),
        };
        (api.webkit_user_content_manager_add_script)(content, script);
        (api.webkit_user_script_unref)(script);
    }
}

/// Runs `f` on the WebKit thread once `wait` is up.
pub fn after(wait: Duration, f: impl FnOnce() + Send + 'static) {
    run(move |_| {
        glib::timeout_add_local_once(wait, f);
    });
}

type Evaluated = Box<dyn FnOnce(Result<String, String>)>;

/// Runs `js` in page `id` (in `world`, None: the page's); `done` gets its value as JSON
/// ("null" for none) or why it failed.
pub fn eval(
    id: u64,
    js: String,
    world: Option<&'static CStr>,
    done: impl FnOnce(Result<String, String>) + Send + 'static,
) {
    with_page(id, move |api, page| unsafe {
        let Ok(js) = CString::new(js) else {
            return done(Err("The script has a NUL byte.".into()));
        };
        let done: Box<Evaluated> = Box::new(Box::new(done));
        (api.webkit_web_view_evaluate_javascript)(
            page.web,
            js.as_ptr(),
            -1,
            world.map_or(std::ptr::null(), CStr::as_ptr),
            std::ptr::null(),
            std::ptr::null_mut(),
            Some(on_evaluated),
            Box::into_raw(done) as *mut c_void,
        );
    });
}

unsafe extern "C" fn on_evaluated(web: Ptr, result: Ptr, data: *mut c_void) {
    let done = Box::from_raw(data as *mut Evaluated);
    let Ok(api) = wpe::api() else { return };
    let mut err: *mut GError = std::ptr::null_mut();
    let value = (api.webkit_web_view_evaluate_javascript_finish)(web, result, &mut err);
    done(json_of(api, value, err))
}

/// Calls `body` as an async function in page `id` (world None: the page's) with `args` as its
/// named arguments; `done` gets what its promise settles to, as JSON.
pub fn call(
    id: u64,
    body: String,
    args: Vec<(&'static str, String)>,
    world: Option<&'static CStr>,
    done: impl FnOnce(Result<String, String>) + Send + 'static,
) {
    call_inner(id, body, args, world, on_called, done);
}

/// Same as `call`, but expects a JavaScript string return value and hands back the raw string
/// without extra JSON quoting (matching macOS `agent_js`).
pub fn call_string(
    id: u64,
    body: String,
    args: Vec<(&'static str, String)>,
    world: Option<&'static CStr>,
    done: impl FnOnce(Result<String, String>) + Send + 'static,
) {
    call_inner(id, body, args, world, on_called_string, done);
}

fn call_inner(
    id: u64,
    body: String,
    args: Vec<(&'static str, String)>,
    world: Option<&'static CStr>,
    callback: unsafe extern "C" fn(Ptr, Ptr, *mut c_void),
    done: impl FnOnce(Result<String, String>) + Send + 'static,
) {
    with_page(id, move |api, page| unsafe {
        let Ok(body) = CString::new(body) else {
            return done(Err("The script has a NUL byte.".into()));
        };
        let dict = glib::VariantDict::new(None);
        for (key, value) in &args {
            dict.insert(key, value.as_str());
        }
        // Held past the call, which takes its own reference.
        let variant = dict.end();
        let args = glib::translate::ToGlibPtr::to_glib_none(&variant).0;
        let done: Box<Evaluated> = Box::new(Box::new(done));
        (api.webkit_web_view_call_async_javascript_function)(
            page.web,
            body.as_ptr(),
            -1,
            args,
            world.map_or(std::ptr::null(), CStr::as_ptr),
            std::ptr::null(),
            std::ptr::null_mut(),
            Some(callback),
            Box::into_raw(done) as *mut c_void,
        );
    });
}

unsafe extern "C" fn on_called(web: Ptr, result: Ptr, data: *mut c_void) {
    let done = Box::from_raw(data as *mut Evaluated);
    let Ok(api) = wpe::api() else { return };
    let mut err: *mut GError = std::ptr::null_mut();
    let value = (api.webkit_web_view_call_async_javascript_function_finish)(web, result, &mut err);
    done(json_of(api, value, err))
}

unsafe extern "C" fn on_called_string(web: Ptr, result: Ptr, data: *mut c_void) {
    let done = Box::from_raw(data as *mut Evaluated);
    let Ok(api) = wpe::api() else { return };
    let mut err: *mut GError = std::ptr::null_mut();
    let value = (api.webkit_web_view_call_async_javascript_function_finish)(web, result, &mut err);
    done(string_of(api, value, err))
}

/// A JSCValue as JSON ("null" for none), ours to unref; or the error.
unsafe fn json_of(api: &Api, value: Ptr, err: *mut GError) -> Result<String, String> {
    if value.is_null() {
        return Err(take_error(err));
    }
    let raw = (api.jsc_value_to_json)(value, 0);
    let json = if raw.is_null() {
        "null".to_string()
    } else {
        text(raw)
    };
    glib::ffi::g_free(raw as *mut c_void);
    g_object_unref(value as *mut GObject);
    Ok(json)
}

/// A JSCValue that must be a JS string, returned raw (matching macOS `agent_js`).
unsafe fn string_of(api: &Api, value: Ptr, err: *mut GError) -> Result<String, String> {
    if value.is_null() {
        return Err(take_error(err));
    }
    let out = if (api.jsc_value_is_string)(value) != 0 {
        let raw = (api.jsc_value_to_string)(value);
        let s = text(raw);
        glib::ffi::g_free(raw as *mut c_void);
        Ok(s)
    } else {
        Err("The page gave no answer.".into())
    };
    g_object_unref(value as *mut GObject);
    out
}

/// The part of the page on show, as WebKit draws it: `width` × `height` BGRA pixels with their
/// alpha premultiplied, at the page's scale.
#[derive(Clone)]
pub struct Snapshot {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

type Snapped = Box<dyn FnOnce(Option<Snapshot>)>;

pub fn snapshot(id: u64, done: impl FnOnce(Option<Snapshot>) + Send + 'static) {
    with_page(id, move |api, page| unsafe {
        let done: Box<Snapped> = Box::new(Box::new(done));
        // WEBKIT_SNAPSHOT_REGION_VISIBLE, no options.
        (api.webkit_web_view_get_snapshot)(
            page.web,
            0,
            0,
            std::ptr::null_mut(),
            Some(on_snapshot),
            Box::into_raw(done) as *mut c_void,
        );
    });
}

unsafe extern "C" fn on_snapshot(web: Ptr, result: Ptr, data: *mut c_void) {
    let done = Box::from_raw(data as *mut Snapped);
    let Ok(api) = wpe::api() else {
        return done(None);
    };
    let mut err: *mut GError = std::ptr::null_mut();
    let image = (api.webkit_web_view_get_snapshot_finish)(web, result, &mut err);
    if image.is_null() {
        take_error(err);
        return done(None);
    }
    let width = (api.webkit_image_get_width)(image).max(0) as u32;
    let height = (api.webkit_image_get_height)(image).max(0) as u32;
    let stride = (api.webkit_image_get_stride)(image) as usize;
    // The image's own bytes (transfer none).
    let bytes = (api.webkit_image_as_bytes)(image);
    let mut size = 0;
    let data = g_bytes_get_data(bytes, &mut size) as *const u8;
    let row = width as usize * 4;
    let shot = (width > 0
        && height > 0
        && !data.is_null()
        && stride >= row
        && size >= stride * height as usize)
        .then(|| {
            let all = std::slice::from_raw_parts(data, size);
            let mut bgra = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                bgra.extend_from_slice(&all[y * stride..y * stride + row]);
            }
            Snapshot {
                width,
                height,
                bgra,
            }
        });
    g_object_unref(image as *mut GObject);
    done(shot)
}

// MARK: The clipboard. The pages share the display's, which lives in this process only; the
// system's is the app's. Text is carried in before a paste and out after a copy.

unsafe fn clipboard(api: &Api) -> Ptr {
    (api.wpe_display_get_clipboard)(DISPLAY.with_borrow(|d| *d))
}

/// The text the pages paste from now on.
pub fn set_clipboard(text: String) {
    let Ok(text) = CString::new(text) else { return };
    run(move |api| unsafe {
        let content = (api.wpe_clipboard_content_new)();
        (api.wpe_clipboard_content_set_text)(content, text.as_ptr());
        (api.wpe_clipboard_set_content)(clipboard(api), content);
        (api.wpe_clipboard_content_unref)(content);
    });
}

/// A copy lands a moment after its key or click (the web process sends it): this long, then
/// it's taken as no copy.
const COPY_WAIT: Duration = Duration::from_millis(600);

/// Hands `copied` the text a page copies within `COPY_WAIT`; drops it if none does.
pub fn watch_copy(copied: impl FnOnce(String) + Send + 'static) {
    run(move |api| {
        // SAFETY: on the WebKit thread, as each later tick is.
        let before = unsafe { (api.wpe_clipboard_get_change_count)(clipboard(api)) };
        let until = Instant::now() + COPY_WAIT;
        let mut copied = Some(copied);
        glib::timeout_add_local(Duration::from_millis(20), move || {
            let Ok(api) = wpe::api() else {
                return glib::ControlFlow::Break;
            };
            let board = unsafe { clipboard(api) };
            if unsafe { (api.wpe_clipboard_get_change_count)(board) } == before {
                return if Instant::now() < until {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                };
            }
            if let (Some(text), Some(copied)) =
                (unsafe { clipboard_text(api, board) }, copied.take())
            {
                copied(text);
            }
            glib::ControlFlow::Break
        });
    });
}

/// The clipboard's plain text, under whichever text/plain format the page put it.
unsafe fn clipboard_text(api: &Api, board: Ptr) -> Option<String> {
    let mut formats = (api.wpe_clipboard_get_formats)(board);
    while !formats.is_null() && !(*formats).is_null() {
        let format = *formats;
        if CStr::from_ptr(format).to_bytes().starts_with(b"text/plain") {
            let mut size = 0;
            let text = (api.wpe_clipboard_read_text)(board, format, &mut size);
            if text.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(text as *const u8, size);
            let out = String::from_utf8_lossy(bytes).into_owned();
            glib::ffi::g_free(text as *mut c_void);
            return Some(out);
        }
        formats = formats.add(1);
    }
    None
}

fn with_page(id: u64, f: impl FnOnce(&Api, Objects) + Send + 'static) {
    run(move |api| {
        let objects = PAGES.with_borrow(|p| {
            p.get(&id).map(|page| Objects {
                web: page.web,
                view: page.view,
                content: page.content,
            })
        });
        if let Some(objects) = objects {
            f(api, objects)
        }
    });
}

unsafe fn load_uri(api: &Api, web: Ptr, url: &str) {
    if let Ok(url) = CString::new(url) {
        (api.webkit_web_view_load_uri)(web, url.as_ptr());
    }
}

fn now_ms() -> u32 {
    (glib::monotonic_time() / 1000) as u32
}

unsafe fn send_input(api: &Api, view: Ptr, input: Input) {
    use wpe::{
        KEY_DOWN, KEY_UP, POINTER_DOWN, POINTER_ENTER, POINTER_LEAVE, POINTER_MOVE, POINTER_UP,
        SOURCE_KEYBOARD, SOURCE_MOUSE,
    };
    let t = now_ms();
    let mouse_move = |kind, x, y, mods| {
        (api.wpe_event_pointer_move_new)(kind, view, SOURCE_MOUSE, t, mods, x, y, 0., 0.)
    };
    let button = |kind, x, y, button, count, mods| {
        (api.wpe_event_pointer_button_new)(kind, view, SOURCE_MOUSE, t, mods, button, x, y, count)
    };
    let event = match input {
        Input::Focus(true) => return (api.wpe_view_focus_in)(view),
        Input::Focus(false) => return (api.wpe_view_focus_out)(view),
        Input::Enter { x, y } => mouse_move(POINTER_ENTER, x, y, 0),
        Input::Leave { x, y } => mouse_move(POINTER_LEAVE, x, y, 0),
        Input::Move { x, y, mods } => mouse_move(POINTER_MOVE, x, y, mods),
        Input::Down {
            x,
            y,
            button: b,
            count,
            mods,
        } => button(POINTER_DOWN, x, y, b, count, mods),
        Input::Up {
            x,
            y,
            button: b,
            mods,
        } => button(POINTER_UP, x, y, b, 0, mods),
        Input::Scroll {
            x,
            y,
            dx,
            dy,
            precise,
            mods,
        } => {
            (api.wpe_event_scroll_new)(view, SOURCE_MOUSE, t, mods, dx, dy, precise as i32, 0, x, y)
        }
        Input::Key {
            down,
            keycode,
            keyval,
            mods,
        } => (api.wpe_event_keyboard_new)(
            if down { KEY_DOWN } else { KEY_UP },
            view,
            SOURCE_KEYBOARD,
            t,
            mods,
            keycode,
            keyval,
        ),
    };
    if !event.is_null() {
        (api.wpe_view_event)(view, event);
        (api.wpe_event_unref)(event);
    }
}

pub(super) unsafe fn connect_signal(
    instance: Ptr,
    name: &CStr,
    handler: *const (),
    data: *mut c_void,
) {
    // SAFETY: `handler` is an extern "C" fn whose arguments match the signal's.
    let handler: unsafe extern "C" fn() = std::mem::transmute(handler);
    g_signal_connect_data(
        instance as *mut GObject,
        name.as_ptr(),
        Some(handler),
        data,
        None,
        0,
    );
}

unsafe extern "C" fn on_buffer(_view: Ptr, buffer: Ptr, data: *mut c_void) {
    let Ok(api) = wpe::api() else { return };
    let id = data as usize as u64;
    let should_import = PAGES.with_borrow_mut(|p| {
        let Some(page) = p.get_mut(&id) else {
            return false;
        };
        if !page.visible {
            return false;
        }
        if page.ui_attached {
            return true;
        }
        let now = Instant::now();
        let due = page
            .last_import
            .is_none_or(|at| now.saturating_duration_since(at) >= OFFSCREEN_IMPORT_INTERVAL);
        if due {
            page.last_import = Some(now);
        }
        due
    });
    if !should_import {
        return;
    }
    let mut err: *mut GError = std::ptr::null_mut();
    // The buffer keeps the bytes (transfer none): read them, never unref them.
    let bytes = (api.wpe_buffer_import_to_pixels)(buffer, &mut err);
    if bytes.is_null() {
        take_error(err);
        return;
    }
    let (w, h) = (
        (api.wpe_buffer_get_width)(buffer).max(0) as usize,
        (api.wpe_buffer_get_height)(buffer).max(0) as usize,
    );
    let mut len = 0usize;
    let src = g_bytes_get_data(bytes, &mut len) as *const u8;
    let row = w * 4;
    if w > 0 && h > 0 && !src.is_null() && len >= row * h {
        let src = std::slice::from_raw_parts(src, len);
        let stride = len / h;
        let bgra = if stride == row {
            src[..row * h].to_vec()
        } else {
            src.chunks(stride)
                .take(h)
                .flat_map(|r| &r[..row])
                .copied()
                .collect()
        };
        emit(
            data,
            Out::Frame(Frame {
                width: w as u32,
                height: h as u32,
                bgra,
            }),
        );
    }
}

/// The address a request asks for, or "" without one.
unsafe fn request_uri(api: &Api, request: Ptr) -> String {
    if request.is_null() {
        return String::new();
    }
    text((api.webkit_uri_request_get_uri)(request))
}

/// Pages are web pages (lib.rs `policy`). WebKit doesn't say which frame a navigation is for, so
/// each is checked as a frame's; the main frame's own document is checked again as it arrives,
/// where WebKit does say. Mail and phone links leave for their app when clicked.
unsafe extern "C" fn on_policy(_web: Ptr, decision: Ptr, kind: c_uint, data: *mut c_void) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let (url, main, clicked) = match kind {
        wpe::DECISION_NAVIGATION | wpe::DECISION_NEW_WINDOW => {
            let action = (api.webkit_navigation_policy_decision_get_navigation_action)(decision);
            if action.is_null() {
                return 0;
            }
            let url = request_uri(api, (api.webkit_navigation_action_get_request)(action));
            let clicked = (api.webkit_navigation_action_is_user_gesture)(action) != 0;
            // Mail and phone links are judged as the main frame's, the only place they leave.
            let main = ["mailto:", "tel:", "sms:"]
                .iter()
                .any(|s| url.starts_with(s));
            (url, main, clicked)
        }
        wpe::DECISION_RESPONSE => {
            if (api.webkit_response_policy_decision_is_main_frame_main_resource)(decision) == 0 {
                return 0;
            }
            let request = (api.webkit_response_policy_decision_get_request)(decision);
            (request_uri(api, request), true, false)
        }
        _ => return 0,
    };
    match policy(&url, main, clicked) {
        // A file the page can't show, or one the server says to save, is downloaded (WebKit's
        // own default ignores it); strict (`tab new --show`) tabs cancel instead.
        Policy::Allow if kind == wpe::DECISION_RESPONSE && is_download(api, decision) => {
            let id = data as usize as u64;
            if STRICT_HOOK.get().is_some_and(|strict| strict(id)) {
                (api.webkit_policy_decision_ignore)(decision);
            } else {
                (api.webkit_policy_decision_download)(decision);
            }
            return 1;
        }
        // WebKit's default.
        Policy::Allow => return 0,
        Policy::External => {
            let _ = gitviber_core::launch::open_url(&url);
        }
        Policy::Cancel => {}
    }
    (api.webkit_policy_decision_ignore)(decision);
    1
}

unsafe fn is_download(api: &Api, decision: Ptr) -> bool {
    if (api.webkit_response_policy_decision_is_mime_type_supported)(decision) == 0 {
        return true;
    }
    let response = (api.webkit_response_policy_decision_get_response)(decision);
    let headers = if response.is_null() {
        std::ptr::null_mut()
    } else {
        (api.webkit_uri_response_get_http_headers)(response)
    };
    if headers.is_null() {
        return false;
    }
    let disposition = (api.soup_message_headers_get_one)(headers, c"Content-Disposition".as_ptr());
    !disposition.is_null() && crate::downloads::attachment(&text(disposition))
}

/// Self-signed certificates on loopback dev servers are allowed, marking the tab `insecure`.
unsafe extern "C" fn on_tls_error(
    web: Ptr,
    failing_uri: *const c_char,
    certificate: Ptr,
    _errors: c_uint,
    data: *mut c_void,
) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let uri = text(failing_uri);
    let Ok(parsed) = url::Url::parse(&uri) else {
        return 0;
    };
    let Some(host) = parsed.host_str() else {
        return 0;
    };
    if !is_loopback(host) {
        return 0;
    }
    let id = data as usize as u64;
    let session = PAGES.with_borrow(|p| p.get(&id).map(|pg| pg.session));
    let Some(session) = session.filter(|s| !s.is_null()) else {
        return 0;
    };
    let Ok(c_host) = CString::new(crate::host_key(host)) else {
        return 0;
    };
    (api.webkit_network_session_allow_tls_certificate_for_host)(
        session,
        certificate,
        c_host.as_ptr(),
    );
    PAGES.with_borrow_mut(|p| {
        if let Some(pg) = p.get_mut(&id) {
            pg.insecure = true;
        }
    });
    load_uri(api, web, &uri);
    1
}

unsafe extern "C" fn on_terminated(_web: Ptr, reason: c_uint, data: *mut c_void) {
    emit(data, Out::Terminated(reason));
}

/// A new window: a page next to its opener, made with it as its related view so it shares its
/// web process and keeps `window.opener` (a login window posts back and closes itself).
unsafe extern "C" fn on_create(web: Ptr, action: Ptr, data: *mut c_void) -> Ptr {
    let Ok(api) = wpe::api() else {
        return std::ptr::null_mut();
    };
    let url = request_uri(api, (api.webkit_navigation_action_get_request)(action));
    // window.open() with no address: blank, for its opener to write or send somewhere.
    let url = if url.is_empty() {
        "about:blank".into()
    } else {
        url
    };
    let Some(decide) = POPUPS.get() else {
        return std::ptr::null_mut();
    };
    let opener = data as usize as u64;
    let opener_session =
        PAGES.with_borrow(|p| p.get(&opener).map_or(std::ptr::null_mut(), |pg| pg.session));
    match decide(opener, &url) {
        Popup::Page(id, sink, setup) => {
            // Its display, session and web process come from its opener.
            let content = (api.webkit_user_content_manager_new)();
            let popup = g_object_new(
                (api.webkit_web_view_get_type)(),
                c"related-view".as_ptr(),
                web,
                c"user-content-manager".as_ptr(),
                content,
                std::ptr::null::<c_char>(),
            ) as Ptr;
            adopt(api, id, popup, content, opener_session, sink, &setup);
            // Ours, not WebKit's, for all the signal says transfer full: it takes no reference
            // over (WebKit's MiniBrowser frees its own on close).
            popup
        }
        Popup::InPlace => {
            load_uri(api, web, &url);
            std::ptr::null_mut()
        }
        Popup::Blocked => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn on_close(_web: Ptr, data: *mut c_void) {
    emit(data, Out::Closed);
}

/// Hooks `WPEViewClass::set_cursor_from_name` and `set_cursor_from_bytes` once on the headless
/// view class so WebCore's real CSS cursors (`pointer`, `text`, `grab`, resize cursors, etc.)
/// reach every page and Web Inspector instead of being dropped by `WPEViewHeadless`.
unsafe fn hook_cursor(view: Ptr) {
    if view.is_null() || CURSOR_HOOKED.replace(true) {
        return;
    }
    // SAFETY: every GObject instance begins with `GTypeInstance { g_class }`.
    let klass = *(view as *const *mut wpe::WPEViewClass);
    if klass.is_null() {
        return;
    }
    PREV_CURSOR_NAME.set((*klass).set_cursor_from_name);
    PREV_CURSOR_BYTES.set((*klass).set_cursor_from_bytes);
    (*klass).set_cursor_from_name = Some(on_cursor_name);
    (*klass).set_cursor_from_bytes = Some(on_cursor_bytes);
}

fn page_of_view(view: Ptr) -> Option<u64> {
    if view.is_null() {
        return None;
    }
    PAGES.with(|p| {
        p.try_borrow()
            .ok()?
            .iter()
            .find(|(_, page)| page.view == view)
            .map(|(n, _)| *n)
    })
}

unsafe extern "C" fn on_cursor_name(view: Ptr, name: *const c_char) {
    if let Some(prev) = PREV_CURSOR_NAME.get() {
        prev(view, name);
    }
    if name.is_null() {
        return;
    }
    let Ok(name) = CStr::from_ptr(name).to_str() else {
        return;
    };
    let cursor = Cursor::from_wpe_name(name);
    if let Some(id) = page_of_view(view) {
        emit(id as usize as *mut c_void, Out::Cursor(cursor));
    }
}

unsafe extern "C" fn on_cursor_bytes(
    view: Ptr,
    bytes: *mut glib::ffi::GBytes,
    width: c_uint,
    height: c_uint,
    stride: c_uint,
    hotspot_x: c_uint,
    hotspot_y: c_uint,
) {
    if let Some(prev) = PREV_CURSOR_BYTES.get() {
        prev(view, bytes, width, height, stride, hotspot_x, hotspot_y);
    }
    // Custom `cursor: url(...)` bitmaps have no GPUI CursorStyle equivalent; reset to Arrow so
    // the previous cursor shape doesn't stay stuck.
    if let Some(id) = page_of_view(view) {
        emit(id as usize as *mut c_void, Out::Cursor(Cursor::Arrow));
    }
}

// MARK: What pages ask: held (ref'd) under a number until `answer`, and asked of the user
// through the page's sink.

fn ask(page: u64, asked: Asked, ask: Ask) {
    let n = NEXT_ASK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ASKED.with_borrow_mut(|a| a.insert(n, (page, asked)));
    emit(page as usize as *mut c_void, Out::Ask(n, ask));
}

/// The user's answer to ask `n`; the page goes on.
pub fn answer(n: u64, answer: Answer) {
    run(move |api| unsafe { settle(api, n, Some(answer)) });
}

/// Answers ask `n` (None: as cancelled) and lets WebKit's object go.
unsafe fn settle(api: &Api, n: u64, answer: Option<Answer>) {
    // Out first: closing a menu calls `on_menu_closed` back.
    let Some((_, asked)) = ASKED.with_borrow_mut(|a| a.remove(&n)) else {
        return;
    };
    match asked {
        Asked::Dialog(d, confirm) => {
            if let (true, Some(Answer::Said(ok))) = (confirm, answer) {
                (api.webkit_script_dialog_confirm_set_confirmed)(d, ok as c_int);
            }
            (api.webkit_script_dialog_close)(d);
            (api.webkit_script_dialog_unref)(d);
        }
        Asked::Chooser(r) => {
            let files: Vec<CString> = match answer {
                Some(Answer::Files(f)) => f
                    .iter()
                    .filter_map(|p| CString::new(p.to_string_lossy().as_bytes()).ok())
                    .collect(),
                _ => Vec::new(),
            };
            if files.is_empty() {
                (api.webkit_file_chooser_request_cancel)(r);
            } else {
                let mut list: Vec<*const c_char> = files.iter().map(|f| f.as_ptr()).collect();
                list.push(std::ptr::null());
                (api.webkit_file_chooser_request_select_files)(r, list.as_ptr());
            }
            g_object_unref(r as *mut GObject);
        }
        Asked::Menu(m) => {
            if let Some(Answer::Picked(Some(i))) = answer {
                (api.webkit_option_menu_activate_item)(m, i);
            }
            (api.webkit_option_menu_close)(m);
            g_object_unref(m as *mut GObject);
        }
    }
}

/// alert() and confirm() ask the user (or answer automatically while an agent command runs);
/// prompt() answers as cancelled for the user or with configured/default text for an accepting
/// agent; onbeforeunload just leaves.
unsafe extern "C" fn on_dialog(web: Ptr, dialog: Ptr, data: *mut c_void) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let kind = (api.webkit_script_dialog_get_dialog_type)(dialog);
    if kind == wpe::DIALOG_BEFORE_UNLOAD {
        (api.webkit_script_dialog_confirm_set_confirmed)(dialog, 1);
        return 1;
    }
    let id = data as usize as u64;
    let url = text((api.webkit_web_view_get_uri)(web));
    let message = text((api.webkit_script_dialog_get_message)(dialog));
    let what = match kind {
        wpe::DIALOG_ALERT => "alert",
        wpe::DIALOG_CONFIRM => "confirm",
        wpe::DIALOG_PROMPT => "prompt",
        _ => return 1,
    };
    // An agent command running on this tab answers dialogs synchronously.
    if let Some((accept, prompt_text)) = DIALOG_HOOK.get().and_then(|f| f(id, what, &message, &url))
    {
        match kind {
            wpe::DIALOG_CONFIRM => {
                (api.webkit_script_dialog_confirm_set_confirmed)(dialog, accept as c_int);
            }
            wpe::DIALOG_PROMPT if accept => {
                if let Some(custom) = prompt_text {
                    if let Ok(c) = CString::new(custom.replace('\0', "")) {
                        (api.webkit_script_dialog_prompt_set_text)(dialog, c.as_ptr());
                    }
                } else {
                    let default = (api.webkit_script_dialog_prompt_get_default_text)(dialog);
                    if !default.is_null() {
                        (api.webkit_script_dialog_prompt_set_text)(dialog, default);
                    }
                }
            }
            _ => {}
        }
        return 1;
    }
    if kind != wpe::DIALOG_ALERT && kind != wpe::DIALOG_CONFIRM {
        return 1;
    }
    let host = url::Url::parse(&url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_else(|| "This page".into());
    let say = Ask::Say {
        host,
        message,
        cancel: kind == wpe::DIALOG_CONFIRM,
    };
    let dialog = (api.webkit_script_dialog_ref)(dialog);
    let confirm = kind == wpe::DIALOG_CONFIRM;
    ask(id, Asked::Dialog(dialog, confirm), say);
    1
}

unsafe extern "C" fn on_chooser(_web: Ptr, request: Ptr, data: *mut c_void) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let multiple = (api.webkit_file_chooser_request_get_select_multiple)(request) != 0;
    let id = data as usize as u64;
    // An agent's `upload` answers the chooser immediately without prompting the user.
    if let Some(files) = CHOOSER_HOOK.get().and_then(|f| f(id, multiple)) {
        let c_files: Vec<CString> = files
            .iter()
            .filter_map(|p| CString::new(p.to_string_lossy().as_bytes()).ok())
            .collect();
        if c_files.is_empty() {
            (api.webkit_file_chooser_request_cancel)(request);
        } else {
            let mut list: Vec<*const c_char> = c_files.iter().map(|f| f.as_ptr()).collect();
            list.push(std::ptr::null());
            (api.webkit_file_chooser_request_select_files)(request, list.as_ptr());
        }
        return 1;
    }
    let request = glib::gobject_ffi::g_object_ref(request as *mut GObject) as Ptr;
    ask(id, Asked::Chooser(request), Ask::Files { multiple });
    1
}

#[repr(C)]
struct Rectangle {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
}

unsafe extern "C" fn on_menu(
    _web: Ptr,
    menu: Ptr,
    at: *const Rectangle,
    data: *mut c_void,
) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let items = (0..(api.webkit_option_menu_get_n_items)(menu))
        .map(|i| {
            let item = (api.webkit_option_menu_get_item)(menu, i);
            Item {
                label: text((api.webkit_option_menu_item_get_label)(item)),
                group: (api.webkit_option_menu_item_is_group_label)(item) != 0,
                enabled: (api.webkit_option_menu_item_is_enabled)(item) != 0,
                selected: (api.webkit_option_menu_item_is_selected)(item) != 0,
            }
        })
        .collect();
    let at = at
        .as_ref()
        .map_or((0, 0, 0, 0), |r| (r.x, r.y, r.width, r.height));
    let menu = glib::gobject_ffi::g_object_ref(menu as *mut GObject) as Ptr;
    let page = data as usize as u64;
    ask(page, Asked::Menu(menu), Ask::Options { items, at });
    // The page may close it itself (it lost focus, a script changed it).
    connect_signal(menu, c"close", on_menu_closed as *const (), data);
    1
}

unsafe extern "C" fn on_menu_closed(menu: Ptr, data: *mut c_void) {
    let n = ASKED.with_borrow(|a| {
        a.iter()
            .find(|(_, (_, asked))| matches!(asked, Asked::Menu(m) if *m == menu))
            .map(|(n, _)| *n)
    });
    if let Some(n) = n {
        ASKED.with_borrow_mut(|a| a.remove(&n));
        g_object_unref(menu as *mut GObject);
        emit(data, Out::Unasked(n));
    }
}

unsafe extern "C" fn on_load(web: Ptr, event: c_uint, data: *mut c_void) {
    let id = data as usize as u64;
    PAGES.with_borrow_mut(|p| {
        if let Some(page) = p.get_mut(&id) {
            match event {
                wpe::LOAD_STARTED => {
                    page.failed = None;
                    page.insecure = false;
                }
                wpe::LOAD_COMMITTED => page.committed = true,
                _ => {}
            }
        }
    });
    if event == wpe::LOAD_COMMITTED {
        let api = wpe::api();
        if let Ok(api) = api {
            emit(
                data,
                Out::Committed(text((api.webkit_web_view_get_uri)(web))),
            );
        }
    }
    report(web, id);
}

unsafe extern "C" fn on_failed(
    web: Ptr,
    _event: c_uint,
    uri: *const c_char,
    error: *mut GError,
    data: *mut c_void,
) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    if error.is_null() {
        return 0;
    }
    let (domain, code) = ((*error).domain, (*error).code);
    let stopped = (domain == (api.webkit_network_error_quark)()
        && code == wpe::NETWORK_ERROR_CANCELLED)
        || (domain == (api.webkit_policy_error_quark)() && code == wpe::POLICY_ERROR_INTERRUPTED);
    if stopped {
        return 0;
    }
    let id = data as usize as u64;
    let failed = (text(uri), text((*error).message));
    PAGES.with_borrow_mut(|p| {
        if let Some(page) = p.get_mut(&id) {
            page.failed = Some(failed);
        }
    });
    report(web, id);
    // Handled: the tab shows its own page for a failed load, not WebKit's.
    1
}

unsafe extern "C" fn on_notify(web: Ptr, _pspec: Ptr, data: *mut c_void) {
    report(web, data as usize as u64);
}

pub(super) unsafe fn text(s: *const c_char) -> String {
    if s.is_null() {
        String::new()
    } else {
        CStr::from_ptr(s).to_string_lossy().into_owned()
    }
}

/// Reads the page's state and sends it on if anything changed.
unsafe fn report(web: Ptr, id: u64) {
    let Ok(api) = wpe::api() else { return };
    let url = text((api.webkit_web_view_get_uri)(web));
    let title = text((api.webkit_web_view_get_title)(web));
    let loading = (api.webkit_web_view_is_loading)(web) != 0;
    let progress = (api.webkit_web_view_get_estimated_load_progress)(web);
    let back = (api.webkit_web_view_can_go_back)(web) != 0;
    let forward = (api.webkit_web_view_can_go_forward)(web) != 0;
    let playing_audio = (api.webkit_web_view_is_playing_audio)(web) != 0;
    PAGES.with_borrow_mut(|p| {
        let Some(page) = p.get_mut(&id) else { return };
        let next = State {
            url,
            title,
            loading,
            progress,
            back,
            forward,
            insecure: page.insecure,
            committed: page.committed,
            failed: page.failed.clone(),
            playing_audio,
        };
        if page.sent != next {
            page.sent = next.clone();
            (page.sink)(Out::State(next));
        }
    });
}

fn emit(data: *mut c_void, out: Out) {
    let id = data as usize as u64;
    PAGES.with_borrow(|p| {
        if let Some(page) = p.get(&id) {
            (page.sink)(out)
        }
    });
}

pub(super) unsafe fn take_error(err: *mut GError) -> String {
    if err.is_null() {
        return "unknown error".into();
    }
    let message = text((*err).message);
    glib::ffi::g_error_free(err);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_from_wpe_name_maps_all_standard_css_and_wpe_names() {
        assert_eq!(Cursor::from_wpe_name("default"), Cursor::Arrow);
        assert_eq!(Cursor::from_wpe_name("pointer"), Cursor::Pointer);
        assert_eq!(Cursor::from_wpe_name("text"), Cursor::Text);
        assert_eq!(Cursor::from_wpe_name("vertical-text"), Cursor::VerticalText);
        assert_eq!(Cursor::from_wpe_name("crosshair"), Cursor::Crosshair);
        assert_eq!(Cursor::from_wpe_name("cell"), Cursor::Crosshair);
        assert_eq!(Cursor::from_wpe_name("grab"), Cursor::OpenHand);
        assert_eq!(Cursor::from_wpe_name("move"), Cursor::OpenHand);
        assert_eq!(Cursor::from_wpe_name("all-scroll"), Cursor::OpenHand);
        assert_eq!(Cursor::from_wpe_name("grabbing"), Cursor::ClosedHand);
        assert_eq!(Cursor::from_wpe_name("not-allowed"), Cursor::NotAllowed);
        assert_eq!(Cursor::from_wpe_name("no-drop"), Cursor::NotAllowed);
        assert_eq!(Cursor::from_wpe_name("w-resize"), Cursor::ResizeLeft);
        assert_eq!(Cursor::from_wpe_name("e-resize"), Cursor::ResizeRight);
        assert_eq!(Cursor::from_wpe_name("ew-resize"), Cursor::ResizeLeftRight);
        assert_eq!(Cursor::from_wpe_name("n-resize"), Cursor::ResizeUp);
        assert_eq!(Cursor::from_wpe_name("s-resize"), Cursor::ResizeDown);
        assert_eq!(Cursor::from_wpe_name("ns-resize"), Cursor::ResizeUpDown);
        assert_eq!(
            Cursor::from_wpe_name("nw-resize"),
            Cursor::ResizeUpLeftDownRight
        );
        assert_eq!(
            Cursor::from_wpe_name("se-resize"),
            Cursor::ResizeUpLeftDownRight
        );
        assert_eq!(
            Cursor::from_wpe_name("nwse-resize"),
            Cursor::ResizeUpLeftDownRight
        );
        assert_eq!(
            Cursor::from_wpe_name("ne-resize"),
            Cursor::ResizeUpRightDownLeft
        );
        assert_eq!(
            Cursor::from_wpe_name("sw-resize"),
            Cursor::ResizeUpRightDownLeft
        );
        assert_eq!(
            Cursor::from_wpe_name("nesw-resize"),
            Cursor::ResizeUpRightDownLeft
        );
        assert_eq!(Cursor::from_wpe_name("col-resize"), Cursor::ResizeColumn);
        assert_eq!(Cursor::from_wpe_name("row-resize"), Cursor::ResizeRow);
        assert_eq!(Cursor::from_wpe_name("alias"), Cursor::DragLink);
        assert_eq!(Cursor::from_wpe_name("copy"), Cursor::DragCopy);
        assert_eq!(Cursor::from_wpe_name("context-menu"), Cursor::ContextMenu);
        // Unsupported/fallback names cleanly map to Arrow.
        for fallback in [
            "none", "wait", "progress", "help", "zoom-in", "zoom-out", "",
        ] {
            assert_eq!(Cursor::from_wpe_name(fallback), Cursor::Arrow, "{fallback}");
        }
    }
}
