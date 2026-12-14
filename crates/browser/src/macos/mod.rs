//! The browser tab's native view (see mod.rs): a host view laid over the app page, holding a
//! WKWebView, and the delegate that keeps the page to web URLs and tells the app page its state.
//! Everything here runs on the main thread, where AppKit's views belong: the registry is that
//! thread's own, and no callback takes a borrow of it, as WebKit calls back from within calls.

mod agent;
mod cookies;
mod crashes;
mod display;
mod downloads;
mod memory;
mod native;
mod page_tools;
mod page_view;
mod panel;
mod popups;
mod user_downloads;

pub use agent::{
    agent_appearance, agent_close_tab, agent_device, agent_dialogs, agent_find_tab,
    agent_give_back, agent_js, agent_new_tab, agent_page, agent_pane_closed, agent_playing,
    agent_ptys, agent_running, agent_shown, agent_tab, agent_tabs, agent_users,
};
pub(crate) use agent::{agent_handoff, agent_open_session_tab};
pub use cookies::{agent_clear_store, agent_cookies, agent_own_store, agent_set_cookies};
pub use native::{
    agent_chosen, agent_keys, agent_pointer, agent_text, agent_upload, agent_upload_done,
};
pub use page_tools::{
    agent_dialog, agent_picture, agent_stitch, console_clear, console_entries, network_log, pick,
};
pub use page_view::{appearance, find, reader_mode, reader_style, zoom};

use super::console::Log;
use super::keys::{self, Edit, Key};
use super::network;
use super::Corners;
use super::{
    host_key, is_loopback, loadable, policy, root_key, Created, Failed, Go, Look, PageState,
    Parked, Policy, Rect, Registry, Screen, Step,
};
use crate::Handle;
use block2::{DynBlock, RcBlock};
use gitviber_core::Res;
use objc2::encode::{Encoding, RefEncode};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool, NSObject, ProtocolObject, Sel};
use objc2::{
    available, define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker,
    MainThreadOnly, Message,
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSAutoresizingMaskOptions,
    NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSEvent, NSEventModifierFlags, NSEventType,
    NSImage, NSImageCompressionFactor, NSModalResponse, NSModalResponseOK, NSOpenPanel, NSView,
    NSWindowOrderingMode, NSWorkspace,
};
use objc2_foundation::{
    ns_string, NSArray, NSCopying, NSDataBase64EncodingOptions, NSDate, NSDictionary, NSError,
    NSKeyValueChangeKey, NSKeyValueObservingOptions, NSNumber, NSObjectNSDelayedPerforming,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    NSURLAuthenticationChallenge, NSURLAuthenticationMethodServerTrust, NSURLCredential,
    NSURLRequest, NSURLRequestCachePolicy, NSURLSessionAuthChallengeDisposition as Disposition,
    NSUndoManager, NSURL, NSUUID,
};
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKContentMode, WKContentWorld, WKDownload, WKFrameInfo,
    WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType,
    WKOpenPanelParameters, WKPermissionDecision, WKScriptMessage, WKScriptMessageHandler,
    WKSecurityOrigin, WKUIDelegate, WKUserContentController, WKWebView, WKWebViewConfiguration,
    WKWebsiteDataStore, WKWindowFeatures,
};
use serde::Serialize;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use url::Url;

/// Safari's version tag appended to WKWebView's default User-Agent so sites (Google/SSO/Cloudflare)
/// recognize the browser as desktop Safari rather than an embedded WebView.
fn safari_user_agent_suffix() -> &'static str {
    static SUFFIX: OnceLock<String> = OnceLock::new();
    SUFFIX.get_or_init(|| {
        let ver = [
            "/System/Cryptexes/App/System/Applications/Safari.app/Contents/Info.plist",
            "/Applications/Safari.app/Contents/Info.plist",
        ]
        .iter()
        .find_map(|p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|s| parse_safari_version(&s))
        })
        .unwrap_or_else(|| "18.5".to_string());
        format!("Version/{ver} Safari/605.1.15")
    })
}

/// Extracts `CFBundleShortVersionString` from Safari's XML Info.plist (e.g. `"18.5"`, `"27.2"`).
fn parse_safari_version(plist: &str) -> Option<String> {
    let (_, after) = plist.split_once("<key>CFBundleShortVersionString</key>")?;
    let (_, value) = after.split_once("<string>")?;
    let (value, _) = value.split_once("</string>")?;
    let trimmed = value.trim();
    (!trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .then(|| trimmed.to_string())
}

/// True when a `blob:` URL originates from an `http:` or `https:` page (e.g. a generated PDF
/// opened in a popup via `window.open(URL.createObjectURL(blob))`).
pub(super) fn is_http_blob(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "blob" {
        return false;
    }
    Url::parse(parsed.path()).is_ok_and(|inner| matches!(inner.scheme(), "http" | "https"))
}

/// True when a `<a download>` link points to a client-generated `blob:` or `data:` payload.
fn is_blob_or_data_download(url: &str, should_download: bool) -> bool {
    should_download && Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "blob" | "data"))
}

/// The browser's website data, apart from the app page's own (WebKit's default store), so
/// clearing it can't touch the app's settings. A made-up id; macOS 14 keeps the store by it, so
/// it never changes: the user's logins are in it. From its text, as objc2's checks in a debug
/// build refuse `initWithUUIDBytes:`'s argument (a user tab aborted the app there).
const STORE: &str = "6F1D2A93-5C4E-4B7A-9E31-0B8D52C6A417";

fn store_id() -> Retained<NSUUID> {
    NSUUID::from_string(&NSString::from_str(STORE)).unwrap_or_else(|| unreachable!())
}

/// What the address bar and buttons show, observed on the web view.
const OBSERVED: [&str; 6] = [
    "URL",
    "title",
    "loading",
    "estimatedProgress",
    "canGoBack",
    "canGoForward",
];

/// A burst of changes (progress ticks during a load) goes to the page as one event.
const COALESCE_SECS: f64 = 0.1;
/// And a burst of console lines (a render loop throwing).
const CONSOLE_SECS: f64 = 0.25;

/// alert() and confirm() a page may show in DIALOG_WINDOW; past them they answer by themselves,
/// so `while (true) alert()` can't hold the window. A window, not a load: an app that routes
/// with pushState never loads again.
const DIALOGS: usize = 3;
const DIALOG_WINDOW: Duration = Duration::from_secs(10);

/// Asked as an agent finishes: whether a dev server reloads the page on a change by itself
/// (Vite, webpack, Next, Turbopack, Parcel). One that does isn't reloaded, which would lose its
/// state for nothing.
const HMR_PROBE: &str = r#"!!(document.querySelector('script[src*="/@vite/client"],script[src*="react-refresh"],script[src*="webpack-dev-server"],script[src*="hot-update"],script[src*="hmr-client"]') || window.__vite_plugin_react_preamble_installed__ || Object.keys(window).some((k) => /^(webpackHotUpdate|__turbopack|TURBOPACK|parcelHotUpdate)/.test(k)))"#;

const GONE: &str = "This browser tab is closed.";

#[derive(Clone)]
struct View {
    host: Retained<Host>,
    web: Retained<WebView>,
    delegate: Retained<Delegate>,
}

thread_local! {
    static VIEWS: RefCell<Registry<View>> = const { RefCell::new(Registry::new()) };
    /// macOS 13 has no store by id: one in memory for every tab, gone when the app quits.
    static EPHEMERAL: OnceCell<Retained<WKWebsiteDataStore>> = const { OnceCell::new() };
    /// A hidden view parks after this many minutes (browserParkAfterMin); 0 never.
    static PARK_AFTER: Cell<u32> = const { Cell::new(10) };
}

/// What was asked of a tab, by id, apart from its view: a parked tab made again keeps it. Light or
/// dark is the user's or an agent's (page_view.rs); an agent asks for the rest: the device, how
/// dialogs are answered, and a website data store of the tab's own.
#[derive(Default, Clone)]
struct Asked {
    screen: Option<super::control::AgentScreen>,
    accept_dialogs: bool,
    dark: Option<bool>,
    /// Its cookies and storage, apart from the user's (None: theirs, `data_store`).
    store: Option<Retained<WKWebsiteDataStore>>,
}

thread_local! {
    static ASKED: RefCell<HashMap<String, Asked>> = RefCell::default();
}

fn asked(id: &str) -> Asked {
    ASKED.with_borrow(|a| a.get(id).cloned().unwrap_or_default())
}

fn ask(id: &str, change: impl FnOnce(&mut Asked)) {
    ASKED.with_borrow_mut(|a| change(a.entry(id.into()).or_default()));
}

fn forget(id: &str) {
    ASKED.with_borrow_mut(|a| a.remove(id));
}

fn view(id: &str) -> Option<View> {
    VIEWS.with_borrow(|r| r.get(id).cloned())
}

fn main_thread() -> Res<MainThreadMarker> {
    MainThreadMarker::new().ok_or_else(|| "The browser runs on the main thread.".into())
}

fn emit<T: Serialize + Clone>(app: &Handle, event: &'static str, payload: T) {
    app.emit(event, payload);
}

#[derive(Serialize, Clone)]
struct Id<'a> {
    id: &'a str,
}

/// SecTrustRef, which only the Security framework's crate types; passed through as is.
#[repr(C)]
struct SecTrust {
    _private: [u8; 0],
}

// SAFETY: SecTrustRef is a pointer to the opaque struct __SecTrust, as Security's headers declare.
unsafe impl RefEncode for SecTrust {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTrustEvaluateWithError(trust: *mut SecTrust, error: *mut *mut c_void) -> bool;
}

/// CGColorRef, for the host's layer.
#[repr(C)]
struct CGColor {
    _private: [u8; 0],
}

// SAFETY: CGColorRef is a pointer to the opaque struct CGColor, as CoreGraphics declares it.
unsafe impl RefEncode for CGColor {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
}

struct NetworkGateIvars {
    id: String,
}

define_class!(
    /// Receives `gvNetwork` from agent tabs and drops messages while the tab is in strict private
    /// mode (`tab show` handoff or `tab new --show`) so credentials never enter the network log.
    // SAFETY: NSObject has no subclassing requirements, and NetworkGate has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "GitViberBrowserNetworkGate"]
    #[thread_kind = MainThreadOnly]
    #[ivars = NetworkGateIvars]
    struct NetworkGate;

    unsafe impl NSObjectProtocol for NetworkGate {}

    unsafe impl WKScriptMessageHandler for NetworkGate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            let body = unsafe { message.body() };
            let Some(text) = body.downcast_ref::<NSString>().map(|s| s.to_string()) else {
                return;
            };
            record_network(&self.ivars().id, &text);
        }
    }
);

impl NetworkGate {
    fn new(mtm: MainThreadMarker, id: &str) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(NetworkGateIvars { id: id.into() });
        unsafe { msg_send![super(this), init] }
    }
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
    if let Some(v) = view(id) {
        v.delegate.ivars().network.borrow_mut().add(text);
    }
}

/// The app page (`GPUIView`) whose cursor rects exclude this host while visible.
#[derive(Default)]
struct HostState {
    page: RefCell<Weak<NSView>>,
}

impl Drop for HostState {
    fn drop(&mut self) {
        // A host dropped while visible: let its app page reclaim its cursor rect area.
        if MainThreadMarker::new().is_some() {
            if let Some(page) = self.page.borrow().load() {
                invalidate_cursor_rects(&page);
            }
        }
    }
}

define_class!(
    /// Holds the web view over the app page. Opaque: a see-through window would otherwise show
    /// the desktop behind a page that hasn't painted yet.
    // SAFETY: NSView has no subclassing requirements, and Host has no Drop.
    #[unsafe(super(NSView))]
    #[name = "GitViberBrowserHost"]
    #[ivars = HostState]
    struct Host;

    impl Host {
        /// Keys the page didn't use would go on up to the window's content view, which hands
        /// them to the menu bar: a plain J on a page would run Next Changed File.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _event: &NSEvent) {}

        #[unsafe(method(setFrame:))]
        fn set_frame(&self, frame: NSRect) {
            let old = self.frame();
            let _: () = unsafe { msg_send![super(self), setFrame: frame] };
            if old != frame && !self.isHidden() {
                self.sync_cursor_rects();
            }
        }

        #[unsafe(method(viewDidHide))]
        fn view_did_hide(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidHide] };
            self.sync_cursor_rects();
        }

        #[unsafe(method(viewDidUnhide))]
        fn view_did_unhide(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidUnhide] };
            self.sync_cursor_rects();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.sync_cursor_rects();
        }

        #[unsafe(method(viewDidMoveToSuperview))]
        fn view_did_move_to_superview(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToSuperview] };
            self.sync_cursor_rects();
        }
    }
);

impl Host {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HostState::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        paint(&this, &NSColor::windowBackgroundColor());
        this
    }

    /// Tells the app page (`GPUIView`) to rebuild its cursor rects whenever this host's frame,
    /// visibility, or window changes. `GPUIView::resetCursorRects` subtracts visible sibling
    /// hosts from its bounds so AppKit clears `[NSApp _cursorRectCursor]` over `WKWebView`
    /// (allowing WebKit's native CSS cursors) and restores GPUI's cursor as soon as the pointer
    /// leaves the host.
    fn sync_cursor_rects(&self) {
        let state = self.ivars();
        let prev = state.page.borrow().load();
        let current = app_page(self);
        *state.page.borrow_mut() = current
            .as_ref()
            .map(|p| Weak::from(&**p))
            .unwrap_or_default();
        let same = match (&prev, &current) {
            (Some(a), Some(b)) => std::ptr::eq(&**a, &**b),
            _ => false,
        };
        if let Some(prev) = prev.filter(|_| !same) {
            invalidate_cursor_rects(&prev);
        }
        if let Some(current) = current {
            invalidate_cursor_rects(&current);
        }
    }
}

fn invalidate_cursor_rects(page: &NSView) {
    if let Some(window) = page.window() {
        window.invalidateCursorRectsForView(page);
    }
}

fn paint(view: &NSView, color: &NSColor) {
    view.setWantsLayer(true);
    unsafe {
        let color: *mut CGColor = msg_send![color, CGColor];
        let layer: *mut AnyObject = msg_send![view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setBackgroundColor: color];
        }
    }
}

/// Rounds `corners` of a layer-backed view, what it holds clipped to them.
fn round(view: &NSView, radius: f64, corners: Corners) {
    // CACornerMask, in the layer's coordinates, which run up from the bottom like the view's.
    const BOTTOM_LEFT: usize = 1;
    const BOTTOM_RIGHT: usize = 2;
    const TOP_LEFT: usize = 4;
    const TOP_RIGHT: usize = 8;
    let mask = [
        (corners.top_left, TOP_LEFT),
        (corners.top_right, TOP_RIGHT),
        (corners.bottom_right, BOTTOM_RIGHT),
        (corners.bottom_left, BOTTOM_LEFT),
    ]
    .into_iter()
    .filter_map(|(on, bit)| on.then_some(bit))
    .sum::<usize>();
    let radius = if mask == 0 { 0.0 } else { radius };
    unsafe {
        let layer: *mut AnyObject = msg_send![view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setCornerRadius: radius];
            let _: () = msg_send![layer, setMaskedCorners: mask];
            let _: () = msg_send![layer, setMasksToBounds: Bool::new(radius > 0.0)];
        }
    }
}

/// Whether WebKit here lets a page see another pixel ratio (a private call).
fn can_set_dpr(web: &WKWebView) -> bool {
    web.respondsToSelector(sel!(_setOverrideDeviceScaleFactor:))
}

struct WebIvars {
    id: String,
    app: Handle,
    /// Native menus to drop as they open: an agent's right clicks' (native.rs). Its command's
    /// end clears them, so a page that opened none doesn't eat the user's next one.
    menus: Cell<u32>,
    /// The keys its agents hold down, from one command to the next.
    held: RefCell<super::input::Held>,
    /// Its own undo, apart from the window's: the app page's edits are out of an agent's ⌘Z.
    undo: Retained<NSUndoManager>,
    /// What an agent's tab's clipboard script answers to (scripts/clipboard.js), and only
    /// that: the page can't switch it.
    clipboard: String,
    /// The script keeps the page's clipboard calls to the page (on until the user acts here).
    guarded: Cell<bool>,
    /// What those calls copied, for each origin: the tab's clipboard, never the user's.
    copied: RefCell<page_tools::Clipboard>,
    /// The frames its clipboard script said hello from, to push the guard to.
    frames: RefCell<page_tools::Frames<Retained<WKFrameInfo>>>,
}

define_class!(
    /// The page's view: the app's chords go to the app (see keys.rs), and taking focus says so.
    // SAFETY: WKWebView allows subclassing; WebView overrides NSResponder and NSView methods,
    // calling super where WebKit has its own, and its ivars need no Drop of their own.
    #[unsafe(super(WKWebView))]
    #[name = "GitViberBrowserWebView"]
    #[ivars = WebIvars]
    struct WebView;

    impl WebView {
        /// AppKit offers every ⌘ key to each view in the window, the app's own view first (the
        /// tab's `page_key` sorts out what's the app's there): only the focused page answers,
        /// and never for macOS's own keys, which go on to the menu bar.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> Bool {
            if !self.focused() || keys::is_system(&key_of(event)) {
                return Bool::NO;
            }
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        /// An agent's right click fires the page's contextmenu, but no menu: one with no items
        /// doesn't show, and a menu would hold the main thread until dismissed. None at all in
        /// a panel, where no one would see it to dismiss it.
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &AnyObject, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), willOpenMenu: menu, withEvent: event] };
            let menus = &self.ivars().menus;
            if menus.get() > 0 || panel::in_panel(self) {
                menus.set(menus.get().saturating_sub(1));
                let _: () = unsafe { msg_send![menu, removeAllItems] };
            }
        }

        /// An AppKit drag from an agent's press would follow the real mouse: it ends at once.
        #[unsafe(method_id(beginDraggingSessionWithItems:event:source:))]
        fn begin_dragging(
            &self,
            items: &AnyObject,
            event: &NSEvent,
            source: &AnyObject,
        ) -> Retained<AnyObject> {
            let refused = native::ours(event)
                .then(|| native::refuse_drag(self, event))
                .flatten();
            refused.unwrap_or_else(|| unsafe {
                msg_send![super(self), beginDraggingSessionWithItems: items, event: event, source: source]
            })
        }

        #[unsafe(method(undoManager))]
        fn undo_manager(&self) -> *mut NSUndoManager {
            Retained::as_ptr(&self.ivars().undo).cast_mut()
        }

        /// The user's own press or key here, not an agent's: the page's clipboard calls are
        /// theirs again (scripts/clipboard.js), as a Copy button they click must work.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.user_acts(event);
            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.user_acts(event);
            let _: () = unsafe { msg_send![super(self), rightMouseDown: event] };
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.user_acts(event);
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        /// The Edit menu's Undo and Redo, for the page with the window's focus: its history is
        /// its own (`undoManager`), not the window's.
        #[unsafe(method(undo:))]
        fn undo(&self, _sender: Option<&AnyObject>) {
            self.ivars().undo.undo();
        }

        #[unsafe(method(redo:))]
        fn redo(&self, _sender: Option<&AnyObject>) {
            self.ivars().undo.redo();
        }

        #[unsafe(method(validateUserInterfaceItem:))]
        fn validate(&self, item: &AnyObject) -> Bool {
            let action: Option<Sel> = unsafe { msg_send![item, action] };
            let undo = &self.ivars().undo;
            match action {
                Some(a) if a == sel!(undo:) => Bool::new(undo.canUndo()),
                Some(a) if a == sel!(redo:) => Bool::new(undo.canRedo()),
                _ => unsafe { msg_send![super(self), validateUserInterfaceItem: item] },
            }
        }

        /// Said to the app page, but not in its panel, where the page takes focus for its agents,
        /// not from the app page.
        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> Bool {
            let took: Bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if took.as_bool() && !panel::in_panel(self) {
                emit(&self.ivars().app, "browser-focus", Id { id: &self.ivars().id });
            }
            took
        }
    }
);

impl WebView {
    /// A press or a key of the user's, not an agent's: an agent's tab is theirs from now.
    fn user_acts(&self, event: &NSEvent) {
        if native::ours(event) {
            return;
        }
        if self.ivars().guarded.get() {
            page_tools::guard_clipboard(self, false);
        }
        agent::user_took(&self.ivars().id);
    }

    fn focused(&self) -> bool {
        let responder = self.window().and_then(|w| w.firstResponder());
        responder.is_some_and(|r| std::ptr::eq(Retained::as_ptr(&r).cast(), self))
    }
}

fn key_of(event: &NSEvent) -> Key {
    let flags = event.modifierFlags();
    let typed = event
        .charactersIgnoringModifiers()
        .map(|s| s.to_string())
        .unwrap_or_default();
    Key {
        key: keys::name(&typed),
        code: keys::code(event.keyCode()),
        meta_key: flags.contains(NSEventModifierFlags::Command),
        ctrl_key: flags.contains(NSEventModifierFlags::Control),
        alt_key: flags.contains(NSEventModifierFlags::Option),
        shift_key: flags.contains(NSEventModifierFlags::Shift),
    }
}

struct DelegateIvars {
    id: String,
    app: Handle,
    web: Weak<WebView>,
    /// A `browser-state` is on its way (COALESCE_SECS).
    pending: Cell<bool>,
    /// Loopback hosts (host_key) whose self-signed certificate was let through.
    trusted: RefCell<HashSet<String>>,
    /// Where the page is going, kept while it loads: a failed load doesn't leave it in `URL`.
    going: RefCell<String>,
    failed: RefCell<Option<Failed>>,
    /// When the last few alert() and confirm() showed.
    dialogs: RefCell<Vec<Instant>>,
    /// The alert() or confirm() on show now, waiting for the user: the page's scripts wait too.
    asking: Cell<Option<&'static str>>,
    /// The page has loaded something since the view was made: a parked page's picture can go.
    committed: Cell<bool>,
    /// The hide's park timer pending (gvParkDue:), its argument, to cancel it by.
    timer: RefCell<Option<Retained<NSNumber>>>,
    /// When the view last went out of its tab's sight, for a timer set again (`configure`).
    hidden_at: Cell<Option<Instant>>,
    /// The device it shows (device mode), as last placed.
    screen: Cell<Option<Screen>>,
    /// The device the page is shown as (scripts/screen.js, and touch.js with touch).
    device: Cell<Option<crate::Emulated>>,
    /// What the page logged (scripts/console.js), and whether a `browser-console` is on its way.
    console: RefCell<Log>,
    console_pending: Cell<bool>,
    /// What an agent's page requested (scripts/network.js); other pages post nothing to it.
    network: RefCell<network::Log>,
    /// The picker's tag while it's on (page_tools.rs pick).
    picking: RefCell<Option<String>>,
    /// When its process ended and was reloaded (crashes.rs): ending again soon after leaves it
    /// stopped, or a page that kills it on load would reload forever.
    crashes: RefCell<super::crashes::Crashes>,
    /// The agent commands running on it now (agent.rs): while any are, it doesn't idle, and its
    /// page's dialogs answer themselves.
    running: RefCell<HashSet<u64>>,
    /// The page's own zoom (page_view.rs), outside device mode.
    zoom: Cell<f64>,
    /// Where it draws while an agent's and out of its tab's sight (panel.rs).
    panel: RefCell<Option<Retained<panel::Panel>>>,
    /// A password field of its page has focus (page_tools.rs SECRET), for its panel's key.
    secret: Cell<bool>,
    /// Where an agent's pointer last was, in CSS px (native.rs).
    pointer: Cell<Option<(f64, f64)>>,
    /// The files an agent's `upload` gives the next file chooser, and how many it took, or why
    /// none (native.rs).
    upload: RefCell<Option<Vec<std::path::PathBuf>>>,
    chosen: RefCell<Option<Res<usize>>>,
    /// Reader mode shows over the page (the address it opened on), which likely has an article:
    /// checked for each address the page shows (`reader_checked`), as an app's own navigation
    /// keeps its document.
    reader: RefCell<Option<String>>,
    readerable: Cell<bool>,
    reader_checked: RefCell<String>,
    /// Tracks paired `setAllMediaPlaybackSuspended:` calls (WebKit counts suspend/resume pairs).
    media_suspended: Cell<bool>,
    /// Tracks paired `_pauseAllAnimationsWithCompletionHandler:` / `_playAllAnimations...` calls.
    animations_paused: Cell<bool>,
}

define_class!(
    /// Navigation, UI and state for one page: keeps it to web URLs, answers its dialogs, and
    /// reports what the address bar shows.
    // SAFETY: NSObject has no subclassing requirements, and Delegate has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "GitViberBrowserDelegate"]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct Delegate;

    impl Delegate {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            _key: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            self.changed();
        }

        /// A park timer (`hide`): `since` is the hide that set it.
        #[unsafe(method(gvParkDue:))]
        fn park_due(&self, since: &NSNumber) {
            self.ivars().timer.take();
            let (id, since) = (&self.ivars().id, since.unsignedLongLongValue());
            if PARK_AFTER.get() > 0 && VIEWS.with_borrow(|r| r.still_hidden(id, since)) {
                begin_park(id, since);
            }
        }

        /// A while after a page said it had no article (`check_reader`): its scripts may have
        /// drawn one since.
        #[unsafe(method(gvRecheckReader))]
        fn recheck_reader(&self) {
            page_view::recheck_reader(self);
        }

        /// No agent's command touched the tab for a while (agent.rs `restart_idle`).
        #[unsafe(method(gvIdleDue))]
        fn idle_due(&self) {
            agent::idle(&self.ivars().id);
        }

        /// Tab past the page's last control: focus goes on to the window's next view, as WebKit
        /// would send it, but not while an agent's keys go in, from a page without the window's
        /// focus, or out of a panel: the user's focus stays where it is. Private: WebKit asks,
        /// where it still does.
        #[unsafe(method(_webView:takeFocus:))]
        fn take_focus(&self, _web: &WKWebView, direction: isize) {
            let Some(web) = self.ivars().web.load() else {
                return;
            };
            let agents = !self.ivars().running.borrow().is_empty();
            let mine = web.focused() && !agents && !panel::in_panel(&web);
            let Some(window) = web.window().filter(|_| mine) else {
                return;
            };
            // _WKFocusDirectionForward.
            if direction == 1 {
                match last_key_view(&web) {
                    Some(last) => window.selectKeyViewFollowingView(&last),
                    None => window.selectKeyViewFollowingView(&web),
                }
            } else {
                window.selectKeyViewPrecedingView(&web);
            }
        }

        /// webViewWebContentProcessDidTerminate: with why (WebKit's private delegate method,
        /// asked for by respondsToSelector: and called in its place).
        #[unsafe(method(_webView:webContentProcessDidTerminateWithReason:))]
        fn process_ended_why(&self, web: &WKWebView, reason: isize) {
            crashes::ended(self, web, Some(reason));
        }

        #[unsafe(method(gvSendConsole))]
        fn send_console(&self) {
            self.ivars().console_pending.set(false);
            page_tools::send_counts(self);
        }

        #[unsafe(method(gvSendState))]
        fn send_state(&self) {
            self.ivars().pending.set(false);
            if let Some(web) = self.ivars().web.load() {
                let mut state = self.state(&web);
                page_view::follow_reader(self, &web, &mut state);
                page_view::check_reader(self, &web, &state);
                emit(&self.ivars().app, "browser-state", state);
            }
        }
    }

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            _web: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let url = url_text(unsafe { action.request().URL() });
            let main = unsafe { action.targetFrame() }.is_none_or(|f| unsafe { f.isMainFrame() });
            let clicked = unsafe { action.navigationType() } == WKNavigationType::LinkActivated;
            let should_download = unsafe { action.shouldPerformDownload() };
            let decision = match policy(&url, main, clicked) {
                // A link with `download` is saved (downloads.rs, user_downloads.rs).
                Policy::Allow if should_download => WKNavigationActionPolicy::Download,
                Policy::Allow => {
                    if clicked && main {
                        self.ivars().crashes.borrow_mut().sent();
                    }
                    WKNavigationActionPolicy::Allow
                }
                Policy::External => {
                    open_external(&url);
                    WKNavigationActionPolicy::Cancel
                }
                // Client-generated PDFs / exports (`<a download href="blob:...">`) save cleanly
                // without allowing top-level navigation to `blob:` / `data:` URLs.
                Policy::Cancel if is_blob_or_data_download(&url, should_download) => {
                    WKNavigationActionPolicy::Download
                }
                // A `window.open(URL.createObjectURL(pdfBlob))` popup from an http(s) page opens
                // its generated PDF/document inside that popup tab without exposing top-level
                // `blob:` navigation elsewhere.
                Policy::Cancel if popups::is_popup(&self.ivars().id) && is_http_blob(&url) => {
                    WKNavigationActionPolicy::Allow
                }
                Policy::Cancel => WKNavigationActionPolicy::Cancel,
            };
            decide.call((decision,));
        }

        /// A file the page can't show (a zip, a dmg) downloads (downloads.rs).
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _web: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            if let Some(policy) = downloads::on_response(self, response) {
                return decide.call((policy,));
            }
            let policy = if unsafe { response.canShowMIMEType() } {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Cancel
            };
            decide.call((policy,));
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_download(&self, _web: &WKWebView, _action: &WKNavigationAction, download: &WKDownload) {
            downloads::began(self, download);
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_download(
            &self,
            _web: &WKWebView,
            _response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            downloads::began(self, download);
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            *self.ivars().going.borrow_mut() = url_text(unsafe { web.URL() });
            self.ivars().failed.take();
            self.changed();
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().failed.take();
            self.ivars().committed.set(true);
            // The reader went with the document it lay over.
            self.ivars().reader.take();
            self.ivars().readerable.set(false);
            self.ivars().reader_checked.take();
            let url = url_text(unsafe { web.URL() });
            page_tools::loaded(self, &url);
            if let Some(web) = self.ivars().web.load() {
                // A copy was for the origin it was made on, not the next site's.
                let origin = crate::control::origin(&url);
                web.ivars().copied.borrow_mut().only(&origin);
                // An agent's page loads guarded (scripts/clipboard.js); one the user owns or took
                // (or one released to the user) is let go at once.
                page_tools::guard_clipboard(&web, agent::clipboard_guarded(&self.ivars().id));
            }
            self.changed();
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            // Cancelled: a new load replaced it, or the policy above stopped it.
            const CANCELLED: isize = -999;
            const STOPPED_BY_POLICY: isize = 102;
            if matches!(error.code(), CANCELLED | STOPPED_BY_POLICY) {
                return;
            }
            let url = self.ivars().going.borrow().clone();
            self.fail(url, error.localizedDescription().to_string());
        }

        /// A dev server's self-signed certificate passes on this machine only, marked insecure.
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenge(
            &self,
            _web: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            answer: &DynBlock<dyn Fn(Disposition, *mut NSURLCredential)>,
        ) {
            match self.trust(challenge) {
                Some(credential) => answer.call((Disposition::UseCredential, credential)),
                None => answer.call((Disposition::PerformDefaultHandling, std::ptr::null_mut())),
            }
        }

        /// The page's process crashed or was reclaimed: loaded again, rather than blank
        /// (crashes.rs). Only where WebKit lacks the private one below, which it calls instead.
        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn process_ended(&self, web: &WKWebView) {
            crashes::ended(self, web, None);
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        /// A link to a new window (target=_blank, window.open) becomes a tab of its own, its
        /// opener kept: an agent's in its pane, a user's next to theirs (popups.rs).
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(
            &self,
            web: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            match popups::open(self, configuration, action) {
                popups::Popup::Tab(popup) => Some(popup),
                popups::Popup::Blocked => None,
                popups::Popup::InPlace => {
                    unsafe { web.loadRequest(&action.request()) };
                    None
                }
            }
        }

        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, _web: &WKWebView) {
            popups::closed(self);
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            web: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn()>,
        ) {
            if agent::answered(self, web, "alert", message).is_some() || !self.may_ask(web) {
                return done.call(());
            }
            let done = done.copy();
            self.ivars().asking.set(Some("alert"));
            let this = self.retain();
            sheet(web, message, frame, false, move |_| {
                this.ivars().asking.set(None);
                done.call(());
            });
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            web: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            if let Some(ok) = agent::answered(self, web, "confirm", message) {
                return done.call((Bool::new(ok),));
            }
            if !self.may_ask(web) {
                return done.call((Bool::NO,));
            }
            let done = done.copy();
            self.ivars().asking.set(Some("confirm"));
            let this = self.retain();
            sheet(web, message, frame, true, move |ok| {
                this.ivars().asking.set(None);
                done.call((Bool::new(ok),));
            });
        }

        /// prompt() answers as if cancelled (an agent's accepted, with its configured or default
        /// text): a text field in a sheet isn't worth it here.
        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            web: &WKWebView,
            prompt: &NSString,
            default: Option<&NSString>,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            if agent::answered(self, web, "prompt", prompt) == Some(true) {
                let text = crate::agent::dialog_prompt_text(&self.ivars().id)
                    .map(|t| NSString::from_str(&t))
                    .unwrap_or_else(|| default.map_or_else(NSString::new, |d| d.copy()));
                return done.call((Retained::as_ptr(&text).cast_mut(),));
            }
            done.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media_capture_permission(
            &self,
            web: &WKWebView,
            _origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _kind: WKMediaCaptureType,
            done: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            // Never let background or autonomous agent tabs silently open camera/microphone.
            let is_autonomous_agent =
                agent::routed(&self.ivars().id) && !agent::strict(&self.ivars().id);
            if is_autonomous_agent || !self.may_ask(web) {
                return done.call((WKPermissionDecision::Deny,));
            }
            done.call((WKPermissionDecision::Prompt,));
        }

        /// An <input type=file>: the files an agent's `upload` gives, else the open panel, as a
        /// sheet on the app's window, for a page on show only: one in a panel or a hidden tab
        /// would wait on a sheet no one sees.
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn open_panel(
            &self,
            web: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            // Only while the agent's `upload` runs: a chooser after it is the page's own doing.
            let running = !self.ivars().running.borrow().is_empty();
            if let Some(files) = self.ivars().upload.take().filter(|_| running) {
                let many = unsafe { parameters.allowsMultipleSelection() };
                return native::choose(self, files, many, done);
            }
            let shown = VIEWS.with_borrow(|r| r.shown(&self.ivars().id));
            let Some(window) = web.window().filter(|_| shown && !panel::in_panel(web)) else {
                return done.call((std::ptr::null_mut(),));
            };
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setCanChooseFiles(true);
            panel.setAllowsMultipleSelection(unsafe { parameters.allowsMultipleSelection() });
            panel.setCanChooseDirectories(unsafe { parameters.allowsDirectories() });
            let done = done.copy();
            let chosen = panel.clone();
            let block = RcBlock::new(move |response: NSModalResponse| {
                // Held until WebKit has them.
                let urls = (response == NSModalResponseOK).then(|| chosen.URLs());
                let urls_ptr = urls.as_ref().map_or(std::ptr::null_mut(), |u| Retained::as_ptr(u).cast_mut());
                done.call((urls_ptr,));
            });
            panel.beginSheetModalForWindow_completionHandler(&window, &block);
        }
    }
);

/// The last view of the web view's own key view loop, after which the window's next key view
/// comes, as WebKit finds it (private, where it still has it).
fn last_key_view(web: &WebView) -> Option<Retained<NSView>> {
    if !web.respondsToSelector(sel!(_findLastViewInKeyViewLoop)) {
        return None;
    }
    unsafe { msg_send![web, _findLastViewInKeyViewLoop] }
}

impl Delegate {
    fn new(mtm: MainThreadMarker, id: &str, app: Handle, web: &WebView) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            id: id.into(),
            app,
            web: Weak::new(web),
            pending: Cell::new(false),
            trusted: RefCell::default(),
            going: RefCell::default(),
            failed: RefCell::default(),
            dialogs: RefCell::default(),
            asking: Cell::new(None),
            committed: Cell::new(false),
            timer: RefCell::default(),
            hidden_at: Cell::new(None),
            screen: Cell::new(None),
            device: Cell::new(None),
            console: RefCell::default(),
            console_pending: Cell::new(false),
            network: RefCell::default(),
            picking: RefCell::default(),
            crashes: RefCell::default(),
            running: RefCell::default(),
            zoom: Cell::new(1.0),
            panel: RefCell::default(),
            secret: Cell::new(false),
            pointer: Cell::new(None),
            upload: RefCell::default(),
            chosen: RefCell::default(),
            reader: RefCell::default(),
            readerable: Cell::new(false),
            reader_checked: RefCell::default(),
            media_suspended: Cell::new(false),
            animations_paused: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn changed(&self) {
        if !self.ivars().pending.replace(true) {
            unsafe {
                self.performSelector_withObject_afterDelay(sel!(gvSendState), None, COALESCE_SECS)
            };
        }
    }

    /// The console's counts went up: sent once a burst of lines has settled.
    fn console_changed(&self) {
        if !self.ivars().console_pending.replace(true) {
            unsafe {
                self.performSelector_withObject_afterDelay(sel!(gvSendConsole), None, CONSOLE_SECS)
            };
        }
    }

    fn fail(&self, url: String, message: String) {
        *self.ivars().failed.borrow_mut() = Some(Failed { url, message });
        self.changed();
    }

    /// A dialog only from the page on show in its tab (a toast over it doesn't count), and only
    /// a few at a time; the rest answer at once.
    fn may_ask(&self, web: &WKWebView) -> bool {
        // Covered and awake, the page is in its panel: a sheet there would wait forever.
        let shown = VIEWS.with_borrow(|r| r.shown(&self.ivars().id));
        if web.window().is_none() || !shown || panel::in_panel(web) {
            return false;
        }
        let now = Instant::now();
        let mut shown = self.ivars().dialogs.borrow_mut();
        shown.retain(|&at| now.duration_since(at) < DIALOG_WINDOW);
        let ok = shown.len() < DIALOGS;
        if ok {
            shown.push(now);
        }
        ok
    }

    /// The credential that lets a loopback server's own certificate through, remembering it.
    /// One the system already trusts (mkcert's) goes the usual way, and isn't insecure.
    fn trust(&self, challenge: &NSURLAuthenticationChallenge) -> Option<*mut NSURLCredential> {
        let space = challenge.protectionSpace();
        let host = space.host().to_string();
        let server_trust = unsafe { NSURLAuthenticationMethodServerTrust };
        if !space.authenticationMethod().isEqualToString(server_trust) || !is_loopback(&host) {
            return None;
        }
        let trust: *mut SecTrust = unsafe { msg_send![&*space, serverTrust] };
        if trust.is_null() || unsafe { SecTrustEvaluateWithError(trust, std::ptr::null_mut()) } {
            return None;
        }
        self.ivars().trusted.borrow_mut().insert(host_key(&host));
        self.changed();
        Some(unsafe { msg_send![NSURLCredential::class(), credentialForTrust: trust] })
    }

    fn state(&self, web: &WKWebView) -> PageState {
        let url = url_text(unsafe { web.URL() });
        let insecure = Url::parse(&url).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host_str()
                    .is_some_and(|h| self.ivars().trusted.borrow().contains(&host_key(h)))
        });
        PageState {
            id: self.ivars().id.clone(),
            title: unsafe { web.title() }.map_or_else(String::new, |t| t.to_string()),
            url,
            loading: unsafe { web.isLoading() },
            progress: unsafe { web.estimatedProgress() },
            can_back: unsafe { web.canGoBack() },
            can_forward: unsafe { web.canGoForward() },
            insecure,
            failed: self.ivars().failed.borrow().clone(),
            committed: self.ivars().committed.get(),
            reader: self.ivars().reader.borrow().is_some(),
            readerable: self.ivars().readerable.get(),
        }
    }
}

fn url_text(url: Option<Retained<NSURL>>) -> String {
    url.and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// A web page's address, ready to load; anything else is refused before a view is made.
fn web_page(url: &str) -> Res<Retained<NSURL>> {
    let page = loadable(url)
        .then(|| NSURL::URLWithString(&NSString::from_str(url)))
        .flatten();
    page.ok_or_else(|| format!("Not a web page: {url}"))
}

fn open_external(url: &str) {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

/// alert() and confirm() as a sheet on the app's window, named for the page's host.
fn sheet(
    web: &WKWebView,
    message: &NSString,
    frame: &WKFrameInfo,
    cancel: bool,
    done: impl Fn(bool) + 'static,
) {
    let (Some(window), Some(mtm)) = (web.window(), MainThreadMarker::new()) else {
        return done(false);
    };
    let host = unsafe { frame.request().URL() }
        .and_then(|u| u.host())
        .map_or_else(|| "This page".into(), |h| h.to_string());
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!("{host} says")));
    alert.setInformativeText(message);
    alert.addButtonWithTitle(ns_string!("OK"));
    if cancel {
        alert.addButtonWithTitle(ns_string!("Cancel"));
    }
    let block =
        RcBlock::new(move |response: NSModalResponse| done(response == NSAlertFirstButtonReturn));
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&block));
}

/// Set by a demo or a test: its pages keep nothing on disk, and never see the user's own data.
static IN_MEMORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn keep_data_in_memory() {
    IN_MEMORY.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn data_store(mtm: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
    if available!(macos = 14.0) && !IN_MEMORY.load(std::sync::atomic::Ordering::Relaxed) {
        unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&store_id(), mtm) }
    } else {
        EPHEMERAL.with(|s| {
            s.get_or_init(|| unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) })
                .clone()
        })
    }
}

thread_local! {
    /// The app's windows' own views (GPUI draws each window in one), the latest placed in first:
    /// hosts lie beside them in their window's content view.
    static PAGES: RefCell<Vec<Weak<NSView>>> = const { RefCell::new(Vec::new()) };
}

/// The window's own view (raw-window-handle's NSView), before a page is made in it: where new
/// views go.
pub fn attach_window(page: std::ptr::NonNull<c_void>) {
    if main_thread().is_ok() {
        // SAFETY: the window's handle names its live NSView, on this thread.
        attach(unsafe { page.cast::<NSView>().as_ref() });
    }
}

/// A window's own view, as the tab placing a page there found it: the window the page goes to.
fn attach(page: &NSView) {
    PAGES.with_borrow_mut(|p| {
        p.retain(|w| w.load().is_some_and(|v| !std::ptr::eq(&*v, page)));
        p.insert(0, Weak::from(page));
    });
}

/// The content view of the window last placed in, where the hosts lie over the app's view; else
/// the first window's, for an agent's tab made before any of the user's was shown.
fn content_view(_: &Handle) -> Option<Retained<NSView>> {
    let page = PAGES
        .with_borrow(|p| p.iter().find_map(Weak::load))
        .or_else(|| {
            let mtm = MainThreadMarker::new()?;
            let windows = objc2_app_kit::NSApplication::sharedApplication(mtm).windows();
            let page = windows
                .iter()
                .filter_map(|w| w.contentView())
                .find_map(|content| content.subviews().firstObject())?;
            attach(&page);
            Some(page)
        })?;
    unsafe { page.superview() }
}

fn window_content(app: &Handle) -> Res<Retained<NSView>> {
    content_view(app).ok_or_else(|| "The window isn't ready.".into())
}

/// The app's own view beside the host in its window's content view.
fn app_page(host: &NSView) -> Option<Retained<NSView>> {
    let parent = unsafe { host.superview() }?;
    PAGES.with_borrow(|p| {
        p.iter()
            .filter_map(Weak::load)
            .find(|page| unsafe { page.superview() }.is_some_and(|s| std::ptr::eq(&*s, &*parent)))
    })
}

/// Focus back to the app page, when it was in this view's page. Also from a view inside the page
/// (a PDF's) or from the window itself, where AppKit leaves it when a focused view goes: either
/// way the app page got its bound keys but no typing.
fn release_focus(view: &View) {
    let (Some(window), Some(page)) = (view.web.window(), app_page(&view.host)) else {
        return;
    };
    let Some(responder) = window.firstResponder() else {
        return;
    };
    let in_page = responder
        .downcast_ref::<NSView>()
        .is_some_and(|r| r.isDescendantOf(&view.web));
    let on_window = std::ptr::eq(
        Retained::as_ptr(&responder).cast::<u8>(),
        Retained::as_ptr(&window).cast(),
    );
    if in_page || on_window {
        window.makeFirstResponder(Some(&page));
    }
}

fn load(web: &WKWebView, url: &NSURL) {
    unsafe { web.loadRequest(&NSURLRequest::requestWithURL(url)) };
}

/// The view for tab `id` of worktree `root`, loading `url`; hidden until placed, or an agent's
/// awake one (`awake`, agent.rs) drawn off-screen. One that is already open stays as it is; a
/// parked one opens again where it was, its picture returned.
pub fn create(
    app: &Handle,
    id: &str,
    root: &str,
    url: &str,
    look: &Look,
    awake: bool,
) -> Res<Created> {
    let mtm = main_thread()?;
    if let Some(v) = view(id) {
        let page = v.delegate.state(&v.web);
        return Ok(Created {
            page,
            snapshot: None,
            dpr: can_set_dpr(&v.web),
        });
    }
    // A popup's comes from WebKit with its opener (popups.rs), and WebKit loads its page.
    let given = popups::given();
    // Where it parked, else where the tab says; the parked entry goes only once a view is made.
    // Popups carry their own request (including `blob:https://...` PDFs) that WebKit loads directly.
    let page = if given.is_some() {
        None
    } else {
        let parked_at = VIEWS.with_borrow(|r| r.parked(id).and_then(|p| web_page(&p.url).ok()));
        Some(match parked_at {
            Some(page) => page,
            None => web_page(url)?,
        })
    };
    let content = window_content(app)?;
    memory::watch();
    let parked = VIEWS.with_borrow_mut(|r| r.unpark(id));

    let clipboard = NSUUID::new().UUIDString().to_string();
    let agent = agent::routed(id);
    // Background agent tabs (not opened strictly for the user via `--show`) stay lean on RAM/CPU.
    let background_agent = agent && !agent::strict(id);
    let config = given
        .clone()
        .unwrap_or_else(|| unsafe { WKWebViewConfiguration::new(mtm) });
    let store = asked(id).store.unwrap_or_else(|| data_store(mtm));
    unsafe {
        // A popup keeps WebKit's: it must be the opener's very object, or WebKit raises.
        if given.is_none() {
            config.setWebsiteDataStore(&store);
            // Present as desktop Safari by default (`customUserAgent` still overrides for Device Mode).
            config.setApplicationNameForUserAgent(Some(&NSString::from_str(
                safari_user_agent_suffix(),
            )));
            if look.device.is_none() {
                config
                    .defaultWebpagePreferences()
                    .setPreferredContentMode(WKContentMode::Desktop);
            }
            if background_agent {
                // Prevent background agent tabs from autoplaying heavy video/audio unprompted;
                // explicit clicks still start playback and report `audio: playing`.
                config.setMediaTypesRequiringUserActionForPlayback(WKAudiovisualMediaTypes::All);
            }
        }
        // Its own, so no other tab's scripts reach this page.
        let content = WKUserContentController::new(mtm);
        page_tools::install(&content, id, agent.then_some(&*clipboard), look.device, mtm);
        if agent {
            // Gate `gvNetwork` so messages are dropped while the tab is strict/handed off.
            let page = WKContentWorld::pageWorld(mtm);
            content.removeScriptMessageHandlerForName_contentWorld(ns_string!("gvNetwork"), &page);
            let gate = NetworkGate::new(mtm, id);
            content.addScriptMessageHandler_contentWorld_name(
                ProtocolObject::from_ref(&*gate),
                &page,
                ns_string!("gvNetwork"),
            );
        }
        config.setUserContentController(&content);
        let preferences = config.preferences();
        preferences.setJavaScriptCanOpenWindowsAutomatically(false);
        // Allow HTML5 Fullscreen API on visible tabs (video players, canvas demos).
        if !background_agent {
            preferences.setElementFullscreenEnabled(true);
        }
        // As the app page's own (display.rs): WebKit's default halves a game's frames at 120Hz.
        // Offscreen agent tabs stay at WebKit's 60fps cap to save background CPU/GPU work.
        if !background_agent {
            display::unlock_preferences(&preferences);
        }
        if agent && !page_tools::no_async_clipboard(&preferences) {
            eprintln!(
                "browser: an agent's tab keeps WebKit's async clipboard; its script guards it"
            );
        }
        // Inspect Element in the page's menu; private, so only where WebKit still has it.
        if preferences.respondsToSelector(sel!(_setDeveloperExtrasEnabled:)) {
            let _: () = msg_send![&*preferences, _setDeveloperExtrasEnabled: Bool::YES];
        }
    }
    let web = WebView::alloc(mtm).set_ivars(WebIvars {
        id: id.into(),
        app: app.clone(),
        menus: Cell::new(0),
        held: RefCell::default(),
        undo: NSUndoManager::new(mtm),
        clipboard,
        guarded: Cell::new(agent::clipboard_guarded(id)),
        copied: RefCell::default(),
        frames: RefCell::default(),
    });
    let web: Retained<WebView> =
        unsafe { msg_send![super(web), initWithFrame: NSRect::ZERO, configuration: &*config] };
    if available!(macos = 13.3) {
        unsafe { web.setInspectable(true) };
    }
    if !agent {
        unsafe { web.setAllowsBackForwardNavigationGestures(true) };
    }
    web.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let delegate = Delegate::new(mtm, id, app.clone(), &web);
    delegate.ivars().device.set(look.device);
    agent::mute_new(&web, id);
    unsafe {
        web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        web.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        for key in OBSERVED {
            web.addObserver_forKeyPath_options_context(
                &delegate,
                &NSString::from_str(key),
                NSKeyValueObservingOptions::empty(),
                std::ptr::null_mut(),
            );
        }
    }

    let host = Host::new(mtm);
    host.setHidden(true);
    // Kept to the top as the window resizes, until the page places it again.
    host.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
    host.addSubview(&web);
    content.addSubview_positioned_relativeTo(&host, NSWindowOrderingMode::Above, None);
    // Before the first load, so the page's first paint is already as the tab shows it.
    if let Some(ua) = &look.ua {
        unsafe { web.setCustomUserAgent(Some(&NSString::from_str(ua))) };
    }
    if let Some(zoom) = look.zoom {
        page_view::zoom_view(&web, &delegate, zoom);
    }
    page_view::show_as(id, &web, look.dark);
    if let Some(page) = page {
        load(&web, &page);
    }
    #[cfg(debug_assertions)]
    log_process(&web, "made");

    let state = delegate.state(&web);
    let view = View {
        host,
        web,
        delegate,
    };
    let dpr = can_set_dpr(&view.web);
    VIEWS.with_borrow_mut(|r| r.insert(id, &root_key(root), view, awake));
    Ok(Created {
        page: state,
        snapshot: parked.and_then(|p| p.snapshot),
        dpr,
    })
}

/// The WebContent process behind a view, so a debug build shows each one going with its view.
#[cfg(debug_assertions)]
fn log_process(web: &WKWebView, what: &str) {
    if web.respondsToSelector(sel!(_webProcessIdentifier)) {
        let pid: i32 = unsafe { msg_send![web, _webProcessIdentifier] };
        eprintln!("browser: view {what}, web content process {pid}");
    }
}

/// Shows the view at `rect`, in the window's points from its top left, as `screen` when it shows
/// a device. `page`: the window's own view (raw-window-handle's NSView), which the host goes beside.
pub fn place(
    id: &str,
    rect: Rect,
    screen: Option<Screen>,
    page: std::ptr::NonNull<c_void>,
) -> Res<()> {
    main_thread()?;
    // SAFETY: the window's handle names its live NSView, on this thread.
    let page: &NSView = unsafe { page.cast::<NSView>().as_ref() };
    let screen = screen.map(Screen::check).transpose()?;
    let rect = screen.map_or(rect, |s| s.fit(rect));
    let v = view(id).ok_or(GONE)?;
    attach(page);
    panel::release(&v);
    let parent = unsafe { page.superview() }.ok_or(GONE)?;
    // Made for another window (an agent's, a tab moved), or in none: beside this one's view.
    if !unsafe { v.host.superview() }.is_some_and(|s| std::ptr::eq(&*s, &*parent)) {
        v.host.removeFromSuperview();
        parent.addSubview_positioned_relativeTo(&v.host, NSWindowOrderingMode::Above, None);
    }
    // From the page's top left, in its own coordinates whichever way up they run.
    let y = if page.isFlipped() {
        rect.y
    } else {
        page.bounds().size.height - rect.y - rect.h
    };
    let rect = NSRect::new(NSPoint::new(rect.x, y), NSSize::new(rect.w, rect.h));
    let frame = page.convertRect_toView(rect, Some(&parent));
    let moved = v.host.frame() != frame;
    if moved {
        v.host.setFrame(frame);
    }
    if v.delegate.ivars().screen.replace(screen) != screen || moved {
        shape(&v, screen);
    }
    v.host.setHidden(false);
    agent::resume_view(&v);
    VIEWS.with_borrow_mut(|r| r.show(id));
    stop_timer(&v);
    Ok(())
}

/// The view as a device's screen, or as itself (None). The page lays out at the device's width
/// through its zoom, which keeps text sharp where scaling the view's bounds would blur it; the
/// zoom comes from the width as placed, rounded, so the layout is exactly the device's.
fn shape(v: &View, screen: Option<Screen>) {
    let width = v.host.frame().size.width;
    let zoom = screen
        .and_then(|s| s.zoom(width))
        .unwrap_or(v.delegate.ivars().zoom.get());
    unsafe {
        if v.web.pageZoom() != zoom {
            v.web.setPageZoom(zoom);
        }
    }
    // WebKit multiplies it by the zoom, so it's set divided by it.
    if can_set_dpr(&v.web) {
        let scale = screen.and_then(|s| s.dpr).map_or(0.0, |dpr| dpr / zoom);
        let _: () = unsafe { msg_send![&*v.web, _setOverrideDeviceScaleFactor: scale] };
    }
    let every = Corners {
        top_left: true,
        top_right: true,
        bottom_right: true,
        bottom_left: true,
    };
    let radius = screen.map_or(0.0, |s| s.radius);
    round(&v.host, radius, screen.map_or(every, |s| s.corners));
}

/// The device's user agent, or WebKit's own (None), and the device; a change of agent or touch
/// loads the page again, as a server may answer another one and touch.js goes in at a
/// document's start.
pub fn set_agent(id: &str, ua: Option<&str>, device: Option<crate::Emulated>) -> Res<()> {
    main_thread()?;
    let v = view(id).ok_or(GONE)?;
    let now = unsafe { v.web.customUserAgent() }.map(|s| s.to_string());
    let changed = now.as_deref().filter(|s| !s.is_empty()) != ua;
    if changed {
        unsafe {
            v.web
                .setCustomUserAgent(ua.map(NSString::from_str).as_deref());
            let mode = if device.is_some() {
                WKContentMode::Recommended
            } else {
                WKContentMode::Desktop
            };
            v.web
                .configuration()
                .defaultWebpagePreferences()
                .setPreferredContentMode(mode);
        };
    }
    if (page_tools::device(&v, device) || changed) && loadable(&url_text(unsafe { v.web.URL() })) {
        unsafe { drop(v.web.reload()) };
    }
    Ok(())
}

/// The device the tab shows its page as, whoever chose it (an agent, or device mode).
pub fn page_device(id: &str) -> Option<crate::Emulated> {
    main_thread().ok()?;
    view(id)?.delegate.ivars().device.get()
}

/// Detaches the native view from its current window without parking or suspending WebKit,
/// clearing firstResponder and removing the subview so moving a live tab between windows leaves
/// no ghost layer or stale focus.
pub fn detach(id: &str) {
    let (Ok(_), Some(v)) = (main_thread(), view(id)) else {
        return;
    };
    release_focus(&v);
    panel::release(&v);
    v.host.setHidden(true);
    v.host.removeFromSuperview();
}

/// Hidden, WebKit slows its timers and animation frames. Out of its tab's sight (not just
/// `aside` for something drawn over it), it parks past the cap or once its timer is up; an
/// agent's awake tab is drawn in its panel instead (panel.rs).
pub fn hide(id: &str, aside: bool) {
    let (Ok(_), Some(v)) = (main_thread(), view(id)) else {
        return;
    };
    release_focus(&v);
    if aside {
        let step = VIEWS.with_borrow_mut(|r| r.cover(id));
        let offscreen = step == Step::Offscreen;
        apply(&v, step);
        if offscreen {
            agent::sleep_past_cap("");
        }
        return;
    }
    // Its picture while it still shows: hidden, WebKit may never give one. It parks with it.
    let picture_of = id.to_string();
    take_snapshot(&v.web, move |shot| {
        VIEWS.with_borrow_mut(|r| r.set_picture(&picture_of, shot));
    });
    // Hidden in the registry too, or off-screen for an agent's awake view, one more in a panel.
    let step = VIEWS.with_borrow_mut(|r| r.hide(id));
    let offscreen = step.is_none();
    apply(
        &v,
        step.map_or(Step::Offscreen, |(since, over)| Step::Hide(since, over)),
    );
    if offscreen {
        agent::sleep_past_cap("");
    }
}

/// The host where the registry moved its view.
fn apply(v: &View, step: Step) {
    match step {
        Step::Stay => {}
        Step::Offscreen => {
            stop_timer(v);
            agent::offscreen(v);
        }
        Step::Cover => {
            panel::release(v);
            v.host.setHidden(true);
        }
        Step::Hide(since, over) => {
            panel::release(v);
            v.host.setHidden(true);
            let id = &v.delegate.ivars().id;
            if agent::routed(id) && agent::users(id).is_none() {
                agent::set_suspended(v, true);
            }
            v.delegate.ivars().hidden_at.set(Some(Instant::now()));
            start_timer(v, since, Duration::ZERO);
            for (id, since) in over {
                begin_park(&id, since);
            }
        }
    }
}

/// The hide numbered `since`'s one park timer, never a poll, from `elapsed` into it: a show
/// stops it, a later hide replaces it, and with parking off there is none.
fn start_timer(v: &View, since: u64, elapsed: Duration) {
    stop_timer(v);
    let minutes = PARK_AFTER.get();
    if minutes == 0 {
        return;
    }
    let after = Duration::from_secs(u64::from(minutes) * 60).saturating_sub(elapsed);
    let since = NSNumber::new_u64(since);
    unsafe {
        v.delegate.performSelector_withObject_afterDelay(
            sel!(gvParkDue:),
            Some(&since),
            after.as_secs_f64(),
        )
    };
    *v.delegate.ivars().timer.borrow_mut() = Some(since);
}

fn stop_timer(v: &View) {
    if let Some(since) = v.delegate.ivars().timer.take() {
        unsafe {
            NSObject::cancelPreviousPerformRequestsWithTarget_selector_object(
                &v.delegate,
                sel!(gvParkDue:),
                Some(&since),
            )
        };
    }
}

/// How many hidden views stay alive, after how many minutes one parks (0: never), and how many
/// agents' tabs draw out of sight at once: past a lower cap, the longest unused sleep at once.
/// Agents' tabs are muted or not as well.
pub fn configure(
    live_hidden: u32,
    park_after_min: u32,
    agent_drawn: u32,
    console: bool,
    agent_muted: bool,
) {
    if main_thread().is_err() {
        return;
    }
    let views: Vec<View> = VIEWS.with_borrow(|r| r.live().into_iter().cloned().collect());
    page_tools::capture(console, &views);
    PARK_AFTER.set(park_after_min);
    // The pages already hidden go by the new timing, from when each hid.
    for (id, since) in VIEWS.with_borrow(|r| r.hidden()) {
        if let Some(v) = view(&id) {
            let elapsed = v.delegate.ivars().hidden_at.get().map(|at| at.elapsed());
            start_timer(&v, since, elapsed.unwrap_or_default());
        }
    }
    // Settings bound it (BROWSER_LIVE_HIDDEN); this only keeps a stray value in reach.
    let live_hidden = usize::try_from(live_hidden.min(4)).unwrap_or(4);
    for (id, since) in VIEWS.with_borrow_mut(|r| r.set_live_hidden(live_hidden)) {
        begin_park(&id, since);
    }
    // Settings bound it too (BROWSER_AGENT_DRAWN).
    let agent_drawn = usize::try_from(agent_drawn.clamp(1, 24)).unwrap_or(24);
    VIEWS.with_borrow_mut(|r| r.set_awake_drawn(agent_drawn));
    agent::sleep_past_cap("");
    agent::set_muted(agent_muted);
}

/// Parks a hidden view at once, with the picture taken as it hid (or none): never waiting on
/// WebKit, which may not draw a hidden view at all.
fn begin_park(id: &str, since: u64) {
    let Some(v) = view(id) else {
        return;
    };
    // Not while it reloads after its process ended: it parks once that's done.
    if crashes::hold_park(&v, id, since) {
        return;
    }
    // Nor with a download going: it would end with the view. It parks when the last ends.
    if user_downloads::hold_park(id, since) {
        return;
    }
    let parked = Parked {
        url: url_text(unsafe { v.web.URL() }),
        snapshot: None,
    };
    if let Some(v) = VIEWS.with_borrow_mut(|r| r.park(id, since, parked)) {
        let app = v.delegate.ivars().app.clone();
        destroy(v);
        emit(&app, "browser-parked", Id { id });
    }
}

/// Download `key` of a user's tab stops (user_downloads.rs).
pub fn cancel_download(key: u64) -> Res<()> {
    main_thread()?;
    user_downloads::cancel(key);
    Ok(())
}

pub fn close(id: &str) {
    if main_thread().is_ok() {
        forget(id);
        agent::forget_tab(id);
        if let Some(v) = VIEWS.with_borrow_mut(|r| r.remove(id)) {
            destroy(v);
        }
    }
}

/// A worktree removed (`root` as root_key wrote it before the folder went): its pages go too.
pub fn close_root(root: &str) {
    if main_thread().is_ok() {
        for v in VIEWS.with_borrow_mut(|r| r.remove_root(root)) {
            forget(&v.delegate.ivars().id);
            agent::forget_tab(&v.delegate.ivars().id);
            destroy(v);
        }
    }
}

/// The app page reloaded: its tabs come back as new views.
pub fn close_all() {
    if main_thread().is_ok() {
        agent::forget_all();
        VIEWS
            .with_borrow_mut(|r| r.take_all())
            .into_iter()
            .for_each(destroy);
    }
}

/// In this order: a page left loading, observed, with its message handlers (the controller holds
/// them strongly) or with a delegate would keep its web content process alive.
fn destroy(v: View) {
    unsafe {
        v.web.stopLoading();
        NSObject::cancelPreviousPerformRequestsWithTarget(&v.delegate);
        for key in OBSERVED {
            v.web
                .removeObserver_forKeyPath(&v.delegate, &NSString::from_str(key));
        }
        page_tools::uninstall(&v.web.configuration().userContentController());
        v.web.setNavigationDelegate(None);
        v.web.setUIDelegate(None);
    }
    release_focus(&v);
    // Out of its panel only once it's let go of being key there (a password field's secure input).
    panel::resign(&v);
    v.host.removeFromSuperview();
    if let Some(panel) = v.delegate.ivars().panel.take() {
        panel::spare(panel);
    }
    #[cfg(debug_assertions)]
    log_process(&v.web, "closed");
}

/// The user sends the page somewhere: a crash after this may reload it again.
fn sent(v: &View) {
    v.delegate.ivars().crashes.borrow_mut().sent();
}

pub fn navigate(id: &str, url: &str) -> Res<()> {
    main_thread()?;
    let page = web_page(url)?;
    let v = view(id).ok_or(GONE)?;
    sent(&v);
    load(&v.web, &page);
    Ok(())
}

pub fn go(id: &str, to: Go) -> Res<()> {
    main_thread()?;
    let v = view(id).ok_or(GONE)?;
    sent(&v);
    let web = &v.web;
    // A page that never loaded has nothing for WebKit to reload: its address loads again, as
    // Try Again does (a dev server that wasn't up yet).
    if matches!(to, Go::Reload | Go::HardReload) {
        let failed = v.delegate.ivars().failed.borrow().clone();
        if let Some(page) = failed.and_then(|f| web_page(&f.url).ok()) {
            // Hard: past the cache, as reloadFromOrigin is.
            let policy = if to == Go::HardReload {
                NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData
            } else {
                NSURLRequestCachePolicy::UseProtocolCachePolicy
            };
            let request =
                NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(&page, policy, 60.0);
            unsafe { web.loadRequest(&request) };
            return Ok(());
        }
    }
    unsafe {
        match to {
            Go::Back => drop(web.goBack()),
            Go::Forward => drop(web.goForward()),
            Go::Reload => drop(web.reload()),
            Go::HardReload => drop(web.reloadFromOrigin()),
            Go::Stop => web.stopLoading(),
        }
    }
    Ok(())
}

/// An agent finished in `dir`: the pages of its worktree load again, but for one a dev server
/// already reloads by itself, or one that never loaded.
pub fn agent_done(dir: &str) {
    if main_thread().is_err() {
        return;
    }
    let root = root_key(dir);
    let views: Vec<View> = VIEWS.with_borrow(|r| r.within(&root).into_iter().cloned().collect());
    for v in views {
        if v.delegate.ivars().failed.borrow().is_some() {
            continue;
        }
        // Asked now, of the page as it is: reloaded when no dev server does it already.
        let web = Weak::new(&*v.web);
        let reload = RcBlock::new(move |found: *mut AnyObject, _error: *mut NSError| {
            // SAFETY: WebKit's answer, an object or nil, alive for this call.
            let found = unsafe { found.as_ref() };
            let hot = found
                .and_then(|f| f.downcast_ref::<NSNumber>())
                .is_some_and(|n| n.boolValue());
            if let (false, Some(web)) = (hot, web.load()) {
                unsafe { drop(web.reload()) };
            }
        });
        let probe = NSString::from_str(HMR_PROBE);
        unsafe {
            v.web
                .evaluateJavaScript_completionHandler(&probe, Some(&reload))
        };
    }
}

/// Opens Web Inspector for the page; false where WebKit has no private way to (the page's
/// menu still has Inspect Element).
pub fn inspect(id: &str) -> Res<bool> {
    main_thread()?;
    let v = view(id).ok_or(GONE)?;
    if !v.web.respondsToSelector(sel!(_inspector)) {
        return Ok(false);
    }
    let inspector: *mut AnyObject = unsafe { msg_send![&*v.web, _inspector] };
    let Some(inspector) = (unsafe { inspector.as_ref() }) else {
        return Ok(false);
    };
    if !inspector.class().responds_to(sel!(show)) {
        return Ok(false);
    }
    let _: () = unsafe { msg_send![inspector, show] };
    Ok(true)
}

/// Every cookie, cache and storage of the browser's own data store; the app page's is another.
pub fn clear_data(app: &Handle) -> Res<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let done = RcBlock::new(move || {
            let _ = tx.send(());
        });
        unsafe {
            data_store(mtm).removeDataOfTypes_modifiedSince_completionHandler(
                &WKWebsiteDataStore::allWebsiteDataTypes(mtm),
                &NSDate::distantPast(),
                &done,
            )
        };
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "Clearing the browser's data took too long.".to_string())
}

/// A key GPUI heard while the page's area had its focus (the tab's `page_key`), to the page's
/// view if it has the keys: the event AppKit is dispatching now. One WebKit sends round again
/// unhandled, an editing chord, does what the Edit menu does to the page (its own Undo, Copy…),
/// never what a menu item of the app's with that key would (Undo Git Action).
pub fn key_to_page(id: &str) {
    let (Ok(mtm), Some(v)) = (main_thread(), view(id)) else {
        return;
    };
    if !v.web.focused() {
        return;
    }
    let app = NSApplication::sharedApplication(mtm);
    let Some(event) = app.currentEvent() else {
        return;
    };
    if event.r#type() != NSEventType::KeyDown {
        return;
    }
    let taken: Bool = unsafe { msg_send![&*v.web, performKeyEquivalent: &*event] };
    if taken.as_bool() {
        return;
    }
    let action = match keys::edit(&key_of(&event)) {
        Some(Edit::Undo) => sel!(undo:),
        Some(Edit::Redo) => sel!(redo:),
        Some(Edit::Cut) => sel!(cut:),
        Some(Edit::Copy) => sel!(copy:),
        Some(Edit::Paste) => sel!(paste:),
        Some(Edit::SelectAll) => sel!(selectAll:),
        None => return,
    };
    let _: Bool = unsafe {
        msg_send![&*app, sendAction: action, to: std::ptr::null::<AnyObject>(), from: &*v.web]
    };
}

/// Focus to the page (`page`) or back to the app page, as ⌘L does for the address bar.
pub fn focus(id: &str, page: bool) {
    let (Ok(_), Some(v)) = (main_thread(), view(id)) else {
        return;
    };
    if page {
        if let Some(window) = v.web.window() {
            window.makeFirstResponder(Some(&v.web));
        }
    } else {
        release_focus(&v);
    }
}

/// The page as it shows, as a JPEG data URL: stands in for the view while something of the app
/// page's covers it. None when the view is gone or WebKit had none. Waits on the main thread.
pub fn snapshot(app: &Handle, id: String) -> Res<Option<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || match view(&id) {
        Some(v) => take_snapshot(&v.web, move |shot| drop(tx.send(shot))),
        None => drop(tx.send(None)),
    })
    .map_err(|e| e.to_string())?;
    Ok(rx.recv_timeout(Duration::from_secs(2)).ok().flatten())
}

/// The page as it shows, as a JPEG data URL, handed to `done` on the main thread: for the
/// window's own view to stand in while something of its covers the page.
pub fn snapshot_then(id: &str, done: impl FnOnce(Option<String>) + 'static) {
    match (main_thread(), view(id)) {
        (Ok(_), Some(v)) => take_snapshot(&v.web, done),
        _ => done(None),
    }
}

/// The page as drawn now: not after the next screen update, which a view about to be hidden
/// may never have.
fn take_snapshot(web: &WKWebView, done: impl FnOnce(Option<String>) + 'static) {
    page_tools::picture(web, None, false, move |image| {
        done(image.as_deref().and_then(jpeg))
    });
}

fn jpeg(image: &NSImage) -> Option<String> {
    let tiff = image.TIFFRepresentation()?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let quality = NSNumber::new_f64(0.7);
    let properties = NSDictionary::<NSString, AnyObject>::from_slices(
        &[unsafe { NSImageCompressionFactor }],
        &[&*quality],
    );
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &properties)
    }?;
    let base64 = data.base64EncodedStringWithOptions(NSDataBase64EncodingOptions::empty());
    Some(format!("data:image/jpeg;base64,{base64}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::AnyClass;
    use objc2_foundation::NSURLProtectionSpace;

    /// Each would only fail on the main thread with a page open: registering a class checks its
    /// methods against their protocols (debug builds), and raw messages are checked here.
    #[test]
    fn classes_and_raw_messages_match_their_declarations() {
        let _ = (
            Host::class(),
            WebView::class(),
            Delegate::class(),
            NetworkGate::class(),
        );
        let layer = AnyClass::get(c"CALayer").unwrap();
        layer
            .verify_sel::<(*mut CGColor,), ()>(sel!(setBackgroundColor:))
            .unwrap();
        NSColor::class()
            .verify_sel::<(), *mut CGColor>(sel!(CGColor))
            .unwrap();
        NSURLProtectionSpace::class()
            .verify_sel::<(), *mut SecTrust>(sel!(serverTrust))
            .unwrap();
        layer
            .verify_sel::<(f64,), ()>(sel!(setCornerRadius:))
            .unwrap();
        layer
            .verify_sel::<(Bool,), ()>(sel!(setMasksToBounds:))
            .unwrap();
        layer
            .verify_sel::<(usize,), ()>(sel!(setMaskedCorners:))
            .unwrap();
        // Private: checked where this macOS has it.
        let scale = sel!(_setOverrideDeviceScaleFactor:);
        if WKWebView::class().instance_method(scale).is_some() {
            WKWebView::class().verify_sel::<(f64,), ()>(scale).unwrap();
        }
        // agent.rs's throttling switches, each a BOOL setter.
        let preferences = AnyClass::get(c"WKPreferences").unwrap();
        for (class, sel) in [
            (preferences, sel!(_setHiddenPageDOMTimerThrottlingEnabled:)),
            (
                preferences,
                sel!(_setPageVisibilityBasedProcessSuppressionEnabled:),
            ),
            (
                WKWebView::class(),
                sel!(_setWindowOcclusionDetectionEnabled:),
            ),
        ] {
            if class.instance_method(sel).is_some() {
                class.verify_sel::<(Bool,), ()>(sel).unwrap();
            }
        }
        let last = sel!(_findLastViewInKeyViewLoop);
        if WKWebView::class().instance_method(last).is_some() {
            WKWebView::class()
                .verify_sel::<(), *mut NSView>(last)
                .unwrap();
        }
        // Public macOS 12+ media suspend API & private animation pause/play selectors used on sleep.
        let suspend = sel!(setAllMediaPlaybackSuspended:completionHandler:);
        assert!(WKWebView::class().instance_method(suspend).is_some());
        for anim_sel in [
            sel!(_pauseAllAnimationsWithCompletionHandler:),
            sel!(_playAllAnimationsWithCompletionHandler:),
        ] {
            if WKWebView::class().instance_method(anim_sel).is_some() {
                WKWebView::class()
                    .verify_sel::<(&DynBlock<dyn Fn()>,), ()>(anim_sel)
                    .unwrap();
            }
        }
        NSURLCredential::class()
            .metaclass()
            .verify_sel::<(*mut SecTrust,), *mut NSURLCredential>(sel!(credentialForTrust:))
            .unwrap();
    }

    /// The user's tabs' store id, made as a debug build checks it (from its bytes, it panicked)
    /// and still the one the old app kept the user's logins under.
    #[test]
    fn the_user_store_keeps_its_id() {
        assert_eq!(store_id().UUIDString().to_string(), STORE);
        assert_eq!(STORE, "6F1D2A93-5C4E-4B7A-9E31-0B8D52C6A417");
    }

    #[test]
    fn host_overrides_cursor_rect_lifecycle_selectors() {
        let cls = Host::class();
        cls.verify_sel::<(NSRect,), ()>(sel!(setFrame:)).unwrap();
        cls.verify_sel::<(), ()>(sel!(viewDidHide)).unwrap();
        cls.verify_sel::<(), ()>(sel!(viewDidUnhide)).unwrap();
        cls.verify_sel::<(), ()>(sel!(viewDidMoveToWindow)).unwrap();
        cls.verify_sel::<(), ()>(sel!(viewDidMoveToSuperview))
            .unwrap();
    }

    #[test]
    fn only_web_pages_become_addresses() {
        assert!(web_page("http://localhost:5173/").is_ok());
        assert!(web_page("about:blank").is_ok());
        for no in ["javascript:alert(1)", "file:///etc/hosts", "not a url", ""] {
            assert!(web_page(no).is_err(), "{no}");
        }
    }

    #[test]
    fn safari_version_parses_plist_and_builds_ua_suffix() {
        let plist = "<dict><key>CFBundleShortVersionString</key><string>27.2</string></dict>";
        assert_eq!(parse_safari_version(plist).as_deref(), Some("27.2"));
        assert_eq!(
            parse_safari_version(
                "<dict><key>CFBundleShortVersionString</key><string>bad ver!</string></dict>"
            ),
            None
        );
        let suffix = safari_user_agent_suffix();
        assert!(suffix.starts_with("Version/"), "{suffix}");
        assert!(suffix.ends_with(" Safari/605.1.15"), "{suffix}");
    }

    #[test]
    fn blob_and_data_downloads_only_allow_explicit_downloads() {
        assert!(is_blob_or_data_download(
            "blob:https://giris.turkiye.gov.tr/abc",
            true
        ));
        assert!(is_blob_or_data_download(
            "data:application/pdf;base64,AA==",
            true
        ));
        assert!(!is_blob_or_data_download(
            "blob:https://giris.turkiye.gov.tr/abc",
            false
        ));
        assert!(!is_blob_or_data_download("file:///etc/hosts", true));
        assert!(!is_blob_or_data_download("javascript:alert(1)", true));
        assert!(is_http_blob("blob:https://turkiye.gov.tr/uuid-1"));
        assert!(is_http_blob("blob:http://localhost:3000/uuid-2"));
        assert!(!is_http_blob("blob:file:///etc/hosts"));
        assert!(!is_http_blob("blob:null/uuid-3"));
        assert!(!is_http_blob("https://turkiye.gov.tr/"));
    }
}
