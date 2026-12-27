//! A web page in a center tab: its address bar and tools here, the page a native view laid over
//! the area below (placer.rs). Its view is made as the tab first shows and lives on hidden while
//! another does, until it parks (Settings → Browser); closing the tab closes it.

use super::devices::{self, DeviceChoice, Fitted};
use super::format::{self, AskAbout, Pick, ShownAs};
use super::hub::{Hub, HubEvent};
use super::placer::{self, Painted};
use super::url::{self, BLANK};
use crate::console::Entry;
use crate::keys::Chord;
use crate::ports::Port;
use crate::reader::{self, Colors, Text};
use crate::{Go, Look, Screen};
use gitviber_ui::actions::browser as act;
use gitviber_ui::memory::Live;
use gitviber_ui::theme::Palette;
use gitviber_ui::workspace::{
    page_host, page_label, Selection, TabIcon, TabItem, Toast, Workspace, WorkspaceEvent,
};
use gitviber_ui::{ActiveAppTheme as _, AppTheme, Settings};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, img, px, relative, AnyElement, App, AppContext as _, Bounds, ClickEvent, Context,
    Entity, FocusHandle, Focusable, Hitbox, HitboxBehavior, Image, ImageFormat,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity,
    Window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Selectable as _, Sizable as _};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The tab's key context: the browser's own commands (⌘L, ⌘R, ⌘F…) listen in it.
pub const CONTEXT: &str = "Browser";

/// The page area's key context, with its tab's id as `page`: while the area has GPUI's focus,
/// the page has the keys, or takes them once it shows.
pub const PAGE_CONTEXT: &str = "BrowserPage";

/// A key GPUI hears while a page's area has its focus: AppKit offers the app's view every ⌘ key
/// before the page's, and every key while the page is hidden (covered, not placed yet). Only a
/// chord one of the app's commands is bound to there is the app's, never one that edits (⌘Z
/// isn't Undo Git Action in a page) nor a single key (J typed into a page isn't Next Changed
/// File). The rest is the page's, or no one's while it's hidden. The keymap as it is now
/// decides, rebound chords and all, and as GPUI reads a layout (Cyrillic ⌘W is ⌘W).
pub fn page_key(e: &gpui::KeystrokeEvent, _: &mut Window, cx: &mut App) {
    let Some(page) = e.context_stack.last().filter(|c| c.contains(PAGE_CONTEXT)) else {
        return;
    };
    let k = &e.keystroke;
    let m = &k.modifiers;
    let is = |t: &str| k.key == t;
    #[cfg(target_os = "macos")]
    let chord = crate::keys::chord(m.platform, m.control, m.alt, m.shift, is);
    // Elsewhere Ctrl edits where ⌘ does on a Mac, and no menu bar keeps keys of its own.
    #[cfg(not(target_os = "macos"))]
    let chord = match crate::keys::chord(m.control, m.platform, m.alt, m.shift, is) {
        Chord::System => Chord::Other,
        chord => chord,
    };
    match chord {
        Chord::System => return,
        Chord::Other if (m.platform || m.control) && app_binds(e, cx) => return,
        _ => {}
    }
    cx.stop_propagation();
    if let Some(id) = page.get("page") {
        // Linux's page has no native view to take it: the key is sent to it from here.
        #[cfg(target_os = "linux")]
        live::key_to_page(id, k, cx);
        #[cfg(not(target_os = "linux"))]
        crate::key_to_page(id);
    }
}

/// Whether one of the app's commands is bound to the keystroke where it was pressed.
fn app_binds(e: &gpui::KeystrokeEvent, cx: &App) -> bool {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let (bindings, _) =
        keymap.bindings_for_input(std::slice::from_ref(&e.keystroke), &e.context_stack);
    bindings
        .iter()
        .any(|b| gitviber_ui::keymap::command_for_action(b.action()).is_some())
}

/// Light or dark whatever the app is; None: as the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scheme {
    Light,
    Dark,
}

impl Scheme {
    fn parse(s: Option<&str>) -> Option<Self> {
        match s? {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// What the tab saves of itself: where its page is and how it shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    pub device: Option<DeviceChoice>,
    pub zoom: f64,
    pub scheme: Option<Scheme>,
}

impl Saved {
    pub fn of(selection: &Selection) -> Option<Self> {
        let Selection::Browser {
            id,
            url,
            title,
            device,
            zoom,
            scheme,
        } = selection
        else {
            return None;
        };
        Some(Self {
            id: id.clone(),
            url: url::canonical_page_url(url).unwrap_or_else(|| BLANK.into()),
            title: title.clone(),
            // A name no longer in devices.json shows the page as itself.
            device: device
                .clone()
                .and_then(|d| serde_json::from_value::<DeviceChoice>(d).ok())
                .filter(|d| devices::device_of(d).is_some()),
            zoom: zoom
                .filter(|z| devices::ZOOMS.iter().any(|s| (s - z).abs() < 1e-9))
                .unwrap_or(1.0),
            scheme: Scheme::parse(scheme.as_deref()),
        })
    }

    pub fn selection(&self) -> Selection {
        Selection::Browser {
            id: self.id.clone(),
            url: self.url.clone(),
            title: self.title.clone().filter(|t| !t.is_empty()),
            device: self
                .device
                .as_ref()
                .and_then(|d| serde_json::to_value(d).ok()),
            zoom: (self.zoom != 1.0).then_some(self.zoom),
            scheme: self.scheme.map(|s| s.name().to_string()),
        }
    }
}

struct Find {
    input: Entity<InputState>,
    match_case: bool,
    /// Whether the last find matched; None before one, or where WebKit can't say.
    found: Option<bool>,
    /// The latest find: an answer for a query typed over since says nothing of this one.
    latest: u64,
    task: Task<()>,
    _events: Subscription,
}

struct Ask {
    about: AskAbout,
    input: Entity<TextareaState>,
    include_errors: bool,
    /// The models offered and the one it starts on (Claude Code only).
    model: Option<(Vec<String>, String)>,
    /// Where it's anchored in the page area, its px.
    at: (f32, f32),
    /// Its height as last laid out: it grows with the question, and where it fits follows.
    height: Rc<Cell<f32>>,
    _events: Subscription,
}

/// The Ask box's height with its three lines, until it's laid out.
const ASK_HEIGHT: f32 = 230.;

/// Room around a device's body: Responsive's drag handles sit in it.
const PAD: f32 = 16.;

/// Responsive's right edge (`dx`), bottom edge (`dy`) or corner being dragged: where the drag
/// began, the scale then, and the size so far.
struct Drag {
    dx: f64,
    dy: f64,
    start: (f32, f32),
    scale: f64,
    from: (f64, f64),
    size: (f64, f64),
}

/// Responsive's Width × Height, typed: taken on ↵ or leaving the field, so "3" on the way to 320
/// isn't 200.
struct SizeFields {
    w: Entity<InputState>,
    h: Entity<InputState>,
    /// The size they last showed: a drag or a pick starts them over.
    shown: (f64, f64),
    _events: [Subscription; 2],
}

pub struct BrowserTab {
    saved: Saved,
    /// The worktree whose tab this is: its pages, sessions and terminals' ports.
    root: String,
    /// The project its workspace had open when it was added, where closing it closes its page:
    /// not `root` for an agent's tab from a terminal of another project.
    home: String,
    workspace: WeakEntity<Workspace>,
    hub: Option<Entity<Hub>>,
    focus: FocusHandle,
    /// Stands for the page in GPUI's focus: the browser's keys listen here while it has them.
    page_focus: FocusHandle,
    address: Entity<InputState>,
    editing: bool,
    invalid: bool,
    /// How often its view had parked when this one was made: another is due once it parks again.
    made: Option<u32>,
    error: Option<SharedString>,
    /// WebKit lets the page see a device's pixel ratio here.
    dpr: bool,
    /// A parked page's picture, standing in until it has loaded again.
    restoring: Option<Arc<RenderImage>>,
    /// The page's picture while something covers it.
    cover: Option<Arc<RenderImage>>,
    /// The page as the tab draws it itself (Linux).
    #[cfg(target_os = "linux")]
    live: live::LivePage,
    /// The page, not one of the tab's fields, had the keys last: they go back to it as the tab
    /// is shown again.
    page_had_keys: bool,
    find: Option<Find>,
    console_open: bool,
    /// How wide the address row was last drawn, for the buttons that fold.
    bar_width: Pixels,
    console: Vec<Entry>,
    picking: bool,
    gathered: Vec<Pick>,
    last_pick: Option<Pick>,
    picks: Option<Vec<Pick>>,
    ask: Option<Ask>,
    drag: Option<Drag>,
    size_fields: Option<SizeFields>,
    /// The page area's size as last laid out, for device mode's fit.
    area: Rc<Cell<(f32, f32)>>,
    persist: Task<()>,
    picture_task: Task<()>,
    bound_window: gpui::WindowId,
    window_subs: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
    _live: Live,
}

fn handle() -> Option<&'static crate::Handle> {
    crate::installed()
}

/// What reader mode's toggle does on the page now: show its article (true), go back to the page
/// (false), or nothing. Its button waits for the page's check to find an article; `asked` (⇧⌘R,
/// the palette) tries any loaded page, whose scripts may draw one the check missed.
fn reader_next(state: Option<&crate::PageState>, asked: bool) -> Option<bool> {
    let s = state?;
    if s.reader {
        Some(false)
    } else {
        ((s.readerable || asked) && !s.loading && s.failed.is_none()).then_some(true)
    }
}

/// The reader in the app's light and dark themes (the page picks by its appearance, which
/// follows the app's or the tab's own), with the text kept for every tab.
fn reader_look(cx: &App) -> reader::Look {
    let colors = |p: &Palette| Colors {
        bg: p.background.into(),
        fg: p.foreground.into(),
        muted: p.muted_foreground.into(),
        link: p.primary.into(),
        rule: p.border.into(),
        code: p.elevated.into(),
    };
    let settings = Settings::get(cx);
    reader::Look {
        light: colors(settings.light_theme.palette()),
        dark: colors(settings.dark_theme.palette()),
        text: super::store::reader_text(cx),
    }
}

/// A picture out of every window's atlas once the update running now is over: the window being
/// updated isn't among the app's meanwhile, so dropping it then missed the one that drew it (ten
/// tabs closed as their pages came back kept 90 MB of them).
pub(super) fn drop_picture(image: Arc<RenderImage>, cx: &mut App) {
    cx.defer(move |cx| cx.drop_image(image, None));
}

/// A JPEG data URL (a page's picture) as an image to draw; None for anything else.
fn decode_picture(data_url: &str, svg: gpui::SvgRenderer) -> Option<Arc<RenderImage>> {
    let b64 = data_url.strip_prefix("data:image/jpeg;base64,")?;
    let bytes = base64(b64)?;
    Image::from_bytes(ImageFormat::Jpeg, bytes)
        .to_image_data(svg)
        .ok()
}

fn base64(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let bytes: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|b| **b == b'=').count();
        let mut n = 0u32;
        for (i, b) in chunk.iter().enumerate() {
            let v = if *b == b'=' { 0 } else { value(*b)? };
            n |= v << (18 - 6 * i as u32);
        }
        let take = chunk.len().saturating_sub(1).saturating_sub(pad);
        out.extend(n.to_be_bytes()[1..].iter().take(take));
    }
    Some(out)
}

/// A tab let go closes its page when its workspace still has open the project it was added under
/// (`home`, or a folder in it: one added while `gitviber .` from a subfolder still loaded) and no
/// longer lists it: the user closed it, not a switch or memory.
fn closes_with_tab(home: &str, open: Option<&str>, listed: bool) -> bool {
    open.is_some_and(|root| std::path::Path::new(home).starts_with(crate::root_key(root)))
        && !listed
}

impl BrowserTab {
    pub fn new(
        saved: Saved,
        root: String,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = Hub::global(cx);
        let address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("A port (5173) or an address")
                .default_value(if saved.url == BLANK {
                    String::new()
                } else {
                    saved.url.clone()
                })
        });
        let page_focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_release(|this, cx| this.released(cx)),
            // Show agents' tabs switched: the strip asks `hidden` again. A theme changed: the
            // reader showing takes its colors.
            cx.observe_global::<gitviber_ui::Settings>(|this, cx| {
                if this.state(cx).is_some_and(|s| s.reader) {
                    let _ = crate::reader_style(&this.saved.id, &reader_look(cx));
                }
                cx.notify()
            }),
        ];
        // A tab opened on a page (a popup, one restored) gives it the keys, as a browser does.
        let page_had_keys = saved.url != BLANK;
        let root = crate::root_key(&root);
        let mut tab = Self {
            saved,
            home: root.clone(),
            root,
            workspace,
            hub,
            focus: cx.focus_handle(),
            page_focus,
            address,
            editing: false,
            invalid: false,
            made: None,
            error: None,
            dpr: true,
            restoring: None,
            cover: None,
            #[cfg(target_os = "linux")]
            live: Default::default(),
            page_had_keys,
            find: None,
            console_open: false,
            bar_width: px(0.),
            console: Vec::new(),
            picking: false,
            gathered: Vec::new(),
            last_pick: None,
            picks: None,
            ask: None,
            drag: None,
            size_fields: None,
            area: Rc::default(),
            persist: Task::ready(()),
            picture_task: Task::ready(()),
            bound_window: window.window_handle().window_id(),
            window_subs: Vec::new(),
            _subscriptions: subscriptions,
            _live: Live::new("BrowserTab"),
        };
        tab.install_window_subs(window, cx);
        tab
    }

    /// Re-binds window-scoped subscriptions (address bar, page focus/blur, hub, workspace draw,
    /// the open find box, Ask box and Responsive size fields, Linux's frames) when a live
    /// BrowserTab moves between windows (Pop-Out / Dock-Back): bound to a window that closed,
    /// they'd stop firing, and while it's open they'd answer in the wrong one.
    pub(super) fn bind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        if self.bound_window == id {
            return;
        }
        self.bound_window = id;
        self.install_window_subs(window, cx);
        self.rebind_inputs(window, cx);
        self.rebind_live(window, cx);
    }

    /// The find box's, the Ask box's and Responsive's fields' events, from `window` on.
    fn rebind_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.find.as_ref().map(|f| f.input.clone()) {
            let events = cx.subscribe_in(&input, window, Self::on_find_input);
            if let Some(f) = self.find.as_mut() {
                f._events = events;
            }
        }
        if let Some(input) = self.ask.as_ref().map(|a| a.input.clone()) {
            let events = cx.subscribe_in(&input, window, Self::on_ask_input);
            if let Some(a) = self.ask.as_mut() {
                a._events = events;
            }
        }
        if let Some((w, h)) = self
            .size_fields
            .as_ref()
            .map(|f| (f.w.clone(), f.h.clone()))
        {
            let events = Self::size_field_events(&w, &h, window, cx);
            if let Some(f) = self.size_fields.as_mut() {
                f._events = events;
            }
        }
    }

    fn install_window_subs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut subs = vec![
            cx.subscribe_in(&self.address, window, Self::on_address),
            // AppKit sends the keys to the page's view while it's first responder, whatever GPUI
            // focuses: the page has them exactly while its area does (typing into the terminal or
            // a field after a click in the page went to the page).
            cx.on_focus(&self.page_focus, window, |this, _, cx| {
                this.page_takes_keys(cx)
            }),
            cx.on_blur(&self.page_focus, window, |this, _, _| {
                crate::focus(&this.saved.id, false)
            }),
        ];
        if let Some(hub) = &self.hub {
            subs.push(cx.subscribe_in(hub, window, Self::on_hub));
        }
        // Another tab or a maximized terminal where the page was: no browser tab paints to say so.
        if let Some(ws) = self.workspace.upgrade() {
            subs.push(
                cx.subscribe_in(&ws, window, |_, _, _: &WorkspaceEvent, window, cx| {
                    placer::check_after_draw(window, cx)
                }),
            );
        }
        self.window_subs = subs;
    }

    pub fn id(&self) -> &str {
        &self.saved.id
    }

    fn key(&self) -> String {
        format!("browser::{}", self.saved.id)
    }

    fn state<'a>(&self, cx: &'a App) -> Option<&'a crate::PageState> {
        self.hub
            .as_ref()?
            .read(cx)
            .page(&self.saved.id)?
            .state
            .as_ref()
    }

    fn page_info<'a>(&self, cx: &'a App) -> Option<&'a super::hub::Page> {
        self.hub.as_ref()?.read(cx).page(&self.saved.id)
    }

    /// The page's title as it said, else as the tab was left; None till it has one.
    fn page_title(&self, cx: &App) -> Option<String> {
        self.state(cx)
            .map(|s| s.title.clone())
            .filter(|t| !t.is_empty())
            .or_else(|| self.saved.title.clone().filter(|t| !t.is_empty()))
    }

    /// Where the page is now: as it said, else where the tab was left.
    fn current_url(&self, cx: &App) -> String {
        self.state(cx)
            .map(|s| s.url.clone())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| self.saved.url.clone())
    }

    /// Added to a workspace with `project` open rather than its own worktree's.
    pub(super) fn set_home(&mut self, project: &str) {
        self.home = crate::root_key(project);
    }

    /// Closed in its workspace, its page goes with it (an agent's too: the user closed it). Let
    /// go only for memory, or its worktree switched away, it hides and parks in time; an
    /// agent's lives on out of sight.
    fn released(&mut self, cx: &mut App) {
        // Its pictures leave the window's atlas with it: a texture stays there until dropped.
        self.set_cover(None, cx);
        self.set_restoring(None, cx);
        self.drop_live(cx);
        let id = self.saved.id.clone();
        placer::forget(&id, cx);
        if super::take_explicitly_closed(&id, cx) {
            return;
        }
        let key = self.key();
        let agents = self
            .page_info(cx)
            .is_some_and(|p| (p.agent.is_some() || p.shown_by.is_some()) && !p.released);
        let closed = match self.workspace.upgrade() {
            Some(ws) => {
                let ws = ws.read(cx);
                let open = ws.project().map(|p| p.read(cx).root().to_string_lossy());
                closes_with_tab(&self.home, open.as_deref(), ws.has_tab(&key))
            }
            // Its window closed: an agent's tab stays with its pane.
            None => !agents,
        };
        if !closed {
            crate::hide(&id, false);
            return;
        }
        crate::close(&id);
        if let Some(hub) = &self.hub {
            hub.update(cx, |hub, _| hub.forget(&id));
        }
    }

    // MARK: The page's view

    /// Makes the page's view now, as its first show would: for a window that isn't drawing (a
    /// demo's behind others, which macOS stops drawing).
    pub fn load_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_made(window, cx);
    }

    /// The page's view made, on the tab's first show and after each park.
    fn ensure_made(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parks = self.page_info(cx).map_or(0, |p| p.parks);
        if self.made == Some(parks) || self.error.is_some() {
            return;
        }
        let Some(handle) = handle() else {
            self.error = Some("The browser isn't set up in this window.".into());
            return;
        };
        if let Some(view) = super::native_view(window) {
            crate::attach_window(view);
        }
        let device = self.device();
        let look = Look {
            ua: device
                .as_ref()
                .map(|(d, _)| d.ua.clone())
                .filter(|u| !u.is_empty()),
            device: device.as_ref().map(|(d, c)| d.emulated(c.rotated)),
            zoom: Some(self.saved.zoom),
            dark: self.saved.scheme.map(|s| s == Scheme::Dark),
        };
        match crate::create(
            handle,
            &self.saved.id,
            &self.root,
            &self.saved.url,
            &look,
            false,
        ) {
            Ok(created) => {
                self.made = Some(parks);
                self.dpr = created.dpr;
                self.watch_frames(window, cx);
                let id = self.saved.id.clone();
                let page = created.page;
                if let Some(hub) = &self.hub {
                    hub.update(cx, |hub, _| hub.page_mut(&id).state = Some(page));
                }
                if let Some(shot) = created.snapshot {
                    let svg = cx.svg_renderer();
                    self.picture_task = cx.spawn(async move |this, cx| {
                        let image = cx
                            .background_spawn(async move { decode_picture(&shot, svg) })
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            this.set_restoring(image, cx);
                            cx.notify();
                        });
                    });
                }
                // A new tab starts at its address bar.
                if self.saved.url == BLANK {
                    self.focus_address(window, cx);
                }
            }
            Err(e) => self.error = Some(e.into()),
        }
    }

    fn set_restoring(&mut self, image: Option<Arc<RenderImage>>, cx: &mut App) {
        if let Some(old) = std::mem::replace(&mut self.restoring, image) {
            drop_picture(old, cx);
        }
    }

    fn set_cover(&mut self, image: Option<Arc<RenderImage>>, cx: &mut App) {
        if let Some(old) = std::mem::replace(&mut self.cover, image) {
            drop_picture(old, cx);
        }
    }

    /// Something covers the page: its picture stands in (placer.rs), unless it shows again or
    /// its tab goes out of sight before the picture is decoded.
    pub fn covered(&mut self, shot: Option<String>, cx: &mut Context<Self>) {
        let svg = cx.svg_renderer();
        self.picture_task = cx.spawn(async move |this, cx| {
            let image = cx
                .background_spawn(async move { shot.and_then(|s| decode_picture(&s, svg)) })
                .await;
            let _ = this.update(cx, |this, cx| this.cover_came(image, cx));
        });
    }

    fn cover_came(&mut self, image: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if placer::covered_now(&self.saved.id, cx) {
            self.set_cover(image, cx);
            cx.notify();
        }
    }

    /// Shown on its tab again: the picture that stood in goes, and the page takes the keys back
    /// if its area has GPUI's focus (a menu closed over it, the user came back to the tab).
    pub fn shown(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.set_cover(None, cx);
        if self.page_focus.is_focused(window) {
            self.page_takes_keys(cx);
        }
        cx.notify();
    }

    /// Its tab no longer shows (another tab, a maximized terminal): what stood in for a covered
    /// page goes, and so does the element picker.
    pub fn out_of_sight(&mut self, cx: &mut Context<Self>) {
        self.set_cover(None, cx);
        if self.picking {
            let _ = crate::pick(&self.saved.id, false);
            self.picker_ended();
        }
        cx.notify();
    }

    fn picker_ended(&mut self) {
        self.picking = false;
        self.gathered.clear();
        self.last_pick = None;
    }

    fn device(&self) -> Option<(devices::Device, DeviceChoice)> {
        let choice = self.saved.device.clone()?;
        devices::device_of(&choice).map(|d| (d, choice))
    }

    /// The device as laid out in the page area, Responsive at its size as dragged so far.
    fn fitted(&self) -> Option<(devices::Device, DeviceChoice, Fitted)> {
        let mut choice = self.saved.device.clone()?;
        if let Some(d) = &self.drag {
            (choice.w, choice.h) = (Some(d.size.0), Some(d.size.1));
        }
        let device = devices::device_of(&choice)?;
        let area = self.area.get();
        let room = (
            f64::from((area.0 - 2. * PAD).max(0.)),
            f64::from((area.1 - 2. * PAD).max(0.)),
        );
        let mut f = devices::fit(&device, choice.rotated, room);
        let pad = f64::from(PAD);
        for b in [&mut f.frame, &mut f.screen, &mut f.page] {
            b.x += pad;
            b.y += pad;
        }
        Some((device, choice, f))
    }

    /// Responsive's size fields, made on its first show and set to `size` when it changed
    /// elsewhere (a drag), unless one is being typed in.
    fn size_fields(
        &mut self,
        size: (f64, f64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<InputState>, Entity<InputState>)> {
        let text = |n: f64| format!("{}", n.round());
        if self.size_fields.is_none() {
            let mut field = |n: f64, cx: &mut Context<Self>| {
                cx.new(|cx| InputState::new(window, cx).default_value(text(n)))
            };
            let (w, h) = (field(size.0, cx), field(size.1, cx));
            let events = Self::size_field_events(&w, &h, window, cx);
            self.size_fields = Some(SizeFields {
                w,
                h,
                shown: size,
                _events: events,
            });
        }
        let f = self.size_fields.as_mut()?;
        let typing =
            f.w.focus_handle(cx).is_focused(window) || f.h.focus_handle(cx).is_focused(window);
        if f.shown != size && !typing {
            f.shown = size;
            let (w, h) = (f.w.clone(), f.h.clone());
            w.update(cx, |i, cx| i.set_value(text(size.0), window, cx));
            h.update(cx, |i, cx| i.set_value(text(size.1), window, cx));
        }
        Some((f.w.clone(), f.h.clone()))
    }

    /// Responsive's Width and Height taken on ↵ or leaving the field, in `window`.
    fn size_field_events(
        w: &Entity<InputState>,
        h: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        let take = |side: usize| {
            move |this: &mut Self,
                  _: &Entity<InputState>,
                  e: &InputEvent,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
                if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.take_size(side, window, cx);
                }
            }
        };
        [
            cx.subscribe_in(w, window, take(0)),
            cx.subscribe_in(h, window, take(1)),
        ]
    }

    /// A side typed in, kept within Responsive's bounds; anything else shows the size again.
    fn take_size(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(f), Some((device, _))) = (self.size_fields.as_ref(), self.device()) else {
            return;
        };
        let field = if side == 0 { f.w.clone() } else { f.h.clone() };
        let typed = field.read(cx).value().trim().parse::<f64>().ok();
        match typed.filter(|n| n.is_finite()) {
            Some(n) => {
                let n = devices::clamp_side(n);
                let (w, h) = if side == 0 {
                    (n, device.h)
                } else {
                    (device.w, n)
                };
                if let Some(f) = self.size_fields.as_mut() {
                    // Shown as kept, clamped.
                    f.shown = (f64::NAN, f64::NAN);
                }
                if (w, h) != (device.w, device.h) {
                    let next = DeviceChoice {
                        name: devices::RESPONSIVE.into(),
                        w: Some(w),
                        h: Some(h),
                        ..DeviceChoice::default()
                    };
                    self.choose_device(Some(next), window, cx);
                }
            }
            None => {
                if let Some(f) = self.size_fields.as_mut() {
                    f.shown = (f64::NAN, f64::NAN);
                }
            }
        }
        cx.notify();
    }

    /// A drag of Responsive's edges begins.
    fn start_drag(&mut self, dx: f64, dy: f64, at: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some((device, _, f)) = self.fitted() else {
            return;
        };
        self.drag = Some(Drag {
            dx,
            dy,
            start: (f32::from(at.x), f32::from(at.y)),
            scale: f.scale.max(0.01),
            from: (device.w, device.h),
            size: (device.w, device.h),
        });
        cx.notify();
    }

    /// Twice the pointer's move: the screen stays centered, so each edge goes half the way.
    fn drag_to(&mut self, at: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(d) = self.drag.as_mut() else {
            return;
        };
        let moved = (
            f64::from(f32::from(at.x) - d.start.0),
            f64::from(f32::from(at.y) - d.start.1),
        );
        d.size = (
            devices::clamp_side(d.from.0 + d.dx * 2. * moved.0 / d.scale),
            devices::clamp_side(d.from.1 + d.dy * 2. * moved.1 / d.scale),
        );
        cx.notify();
    }

    /// Let go: the size is kept with the tab.
    fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.drag.take() else {
            return;
        };
        if d.size != d.from {
            let next = DeviceChoice {
                name: devices::RESPONSIVE.into(),
                w: Some(d.size.0),
                h: Some(d.size.1),
                ..DeviceChoice::default()
            };
            self.choose_device(Some(next), window, cx);
        }
        cx.notify();
    }

    // MARK: Events

    fn on_hub(
        &mut self,
        _: &Entity<Hub>,
        event: &HubEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HubEvent::Changed(id) if *id == self.saved.id => {
                self.page_changed(window, cx);
                cx.notify();
            }
            HubEvent::Focused(id) if *id == self.saved.id => {
                self.page_had_keys = true;
                self.page_focus.focus(window, cx);
                cx.notify();
            }
            // Its picker went with its view.
            HubEvent::Parked(id) if *id == self.saved.id => {
                self.picker_ended();
                cx.notify();
            }
            _ => {}
        }
    }

    fn page_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (url, title, loaded) = match self.state(cx) {
            Some(s) => (
                s.url.clone(),
                s.title.clone(),
                s.committed || s.failed.is_some(),
            ),
            None => return,
        };
        if loaded && self.restoring.is_some() {
            self.set_restoring(None, cx);
        }
        if !self.editing && !url.is_empty() {
            let shown = if url == BLANK {
                String::new()
            } else {
                url.clone()
            };
            if self.address.read(cx).value() != shown.as_str() {
                self.address
                    .update(cx, |a, cx| a.set_value(shown, window, cx));
            }
        }
        self.take_picks(window, cx);
        if self.console_open {
            self.read_console(cx);
        }
        // Kept for the next launch: once it settles, not every redirect.
        let title = Some(title).filter(|t| !t.is_empty());
        if !url.is_empty() && (url != self.saved.url || title != self.saved.title) {
            self.persist = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.saved.url = url;
                    this.saved.title = title;
                    this.save(window, cx);
                });
            });
        }
    }

    /// The tab's selection updated in its workspace, which saves it.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.upgrade() else {
            return;
        };
        // An agent's tab isn't kept with the workspace (agents.rs).
        if self
            .page_info(cx)
            .is_some_and(|p| p.agent.is_some() && !p.released)
        {
            cx.notify();
            return;
        }
        let selection = self.saved.selection();
        let key: SharedString = self.key().into();
        // After this update: the workspace reads the tab's view as it saves.
        window.defer(cx, move |_, cx| {
            ws.update(cx, |ws, cx| ws.set_selection(&key, selection, cx));
        });
        cx.notify();
    }

    fn on_address(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // Back from another window to an address being typed: it stays as it was.
            InputEvent::Focus if self.editing => {}
            InputEvent::Focus => {
                self.editing = true;
                self.page_had_keys = false;
                self.address.update(cx, |a, cx| a.select_all(window, cx));
            }
            // gpui blurs the field when the window goes inactive too; what was typed is kept for
            // the user's return (switching away to copy a link, say).
            InputEvent::Blur if !window.is_window_active() => {}
            InputEvent::Blur => {
                self.editing = false;
                self.invalid = false;
                let shown = self.current_url(cx);
                let shown = if shown == BLANK { String::new() } else { shown };
                self.address
                    .update(cx, |a, cx| a.set_value(shown, window, cx));
            }
            InputEvent::Change => self.invalid = false,
            InputEvent::PressEnter { .. } => {
                let typed = self.address.read(cx).value().to_string();
                match url::normalize_url(&typed) {
                    Some(next) => self.open_url(&next, window, cx),
                    None => self.invalid = true,
                }
            }
        }
        cx.notify();
    }

    fn open_url(&mut self, next: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = false;
        self.invalid = false;
        if let Err(e) = crate::navigate(&self.saved.id, next) {
            self.toast(Toast::error(e).title("Could not open the page"), window, cx);
            return;
        }
        self.keys_to_page(window, cx);
    }

    /// The keys to the page, unless it never loaded (its message is shown instead).
    fn keys_to_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state(cx).is_some_and(|s| s.failed.is_some()) {
            return;
        }
        self.page_focus.focus(window, cx);
        self.page_takes_keys(cx);
    }

    /// The page area focused: its view first responder, as the keys go there. Not while it's
    /// hidden: it takes them once shown (`shown`), and till then the area keeps them (`page_key`).
    fn page_takes_keys(&mut self, cx: &mut Context<Self>) {
        if self.state(cx).is_some_and(|s| s.failed.is_some()) {
            return;
        }
        self.page_had_keys = true;
        if placer::is_shown(&self.saved.id, cx) {
            crate::focus(&self.saved.id, true);
        }
    }

    fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The keys come back from the page first, or they'd still go to its view.
        crate::focus(&self.saved.id, false);
        self.page_had_keys = false;
        self.address.update(cx, |a, cx| {
            a.focus(window, cx);
            a.select_all(window, cx);
        });
    }

    fn go(&mut self, to: Go, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = crate::go(&self.saved.id, to) {
            self.toast(Toast::error(e).title("The page didn't respond"), window, cx);
        }
    }

    /// The workspace hosting this tab in `window`, or `None` while popped out into its own window.
    pub(super) fn docked_workspace(&self, window: &Window, cx: &App) -> Option<Entity<Workspace>> {
        let ws = self.workspace.upgrade()?;
        let in_window = Workspace::for_window(window, cx)?;
        (in_window == ws && ws.read(cx).has_tab(&self.key())).then_some(ws)
    }

    fn toast(&self, toast: Toast, window: &mut Window, cx: &mut App) {
        match self.docked_workspace(window, cx) {
            Some(ws) => ws.update(cx, |ws, cx| ws.toast(toast, cx)),
            None => toast.show(window, cx),
        }
    }

    // MARK: Look

    fn zoom_by(&mut self, by: i32, window: &mut Window, cx: &mut Context<Self>) {
        // Device mode zooms the page to fit, so its own zoom waits until that's off.
        if self.saved.device.is_some() {
            return;
        }
        self.saved.zoom = devices::step_zoom(self.saved.zoom, by);
        let _ = crate::zoom(&self.saved.id, self.saved.zoom);
        self.save(window, cx);
    }

    fn cycle_scheme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saved.scheme = match self.saved.scheme {
            None => Some(Scheme::Light),
            Some(Scheme::Light) => Some(Scheme::Dark),
            Some(Scheme::Dark) => None,
        };
        self.apply_scheme();
        self.save(window, cx);
    }

    fn apply_scheme(&self) {
        let _ = crate::appearance(&self.saved.id, self.saved.scheme.map(|s| s == Scheme::Dark));
    }

    pub fn set_scheme(&mut self, dark: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        self.saved.scheme = dark.map(|d| if d { Scheme::Dark } else { Scheme::Light });
        self.save(window, cx);
    }

    fn toggle_reader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An agent reads its tab's page its own way.
        let agents = self
            .page_info(cx)
            .is_some_and(|p| p.agent.is_some() && !p.released);
        let Some(on) = reader_next(self.state(cx), true).filter(|_| !agents) else {
            return;
        };
        let look = on.then(|| reader_look(cx));
        let (tx, rx) = futures::channel::oneshot::channel();
        let done = move |shown| {
            let _ = tx.send(shown);
        };
        match crate::reader_mode(&self.saved.id, look.as_ref(), done) {
            Ok(()) if on => {
                // Into the page: Space and the arrows scroll the article.
                self.keys_to_page(window, cx);
                cx.spawn_in(window, async move |this, cx| {
                    if rx.await == Ok(false) {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.toast(Toast::info("No article found on this page"), window, cx)
                        });
                    }
                })
                .detach();
            }
            Ok(()) => {}
            Err(e) => self.toast(
                Toast::error(e).title("Could not show the article"),
                window,
                cx,
            ),
        }
    }

    /// Reader mode's text changed: kept for every tab, and shown at once in this one.
    fn reader_text(&mut self, change: impl FnOnce(Text) -> Text, cx: &mut Context<Self>) {
        let text = change(super::store::reader_text(cx));
        super::store::set_reader_text(text, cx);
        let _ = crate::reader_style(&self.saved.id, &reader_look(cx));
        cx.notify();
    }

    fn choose_device(
        &mut self,
        next: Option<DeviceChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = &next {
            super::store::set_last_device(next, cx);
        }
        self.saved.device = next.filter(|d| devices::device_of(d).is_some());
        self.drop_size_fields(window, cx);
        self.apply_device();
        self.save(window, cx);
    }

    /// Responsive's fields go when it does; one typed in hands the keys to the page: a field no
    /// longer drawn kept the focus, and with it the tab's keys (⇧⌘C did nothing).
    fn drop_size_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .saved
            .device
            .as_ref()
            .is_some_and(|d| d.name == devices::RESPONSIVE)
        {
            return;
        }
        let Some(f) = self.size_fields.take() else {
            return;
        };
        if f.w.focus_handle(cx).contains_focused(window, cx)
            || f.h.focus_handle(cx).contains_focused(window, cx)
        {
            self.focus.focus(window, cx);
            self.keys_to_page(window, cx);
        }
    }

    /// The device's user agent and touch: the page loads again under them; its screen, turned
    /// or resized, reaches the page as it is.
    fn apply_device(&self) {
        if self.made.is_none() {
            return;
        }
        let device = self.device();
        let ua = device
            .as_ref()
            .map(|(d, _)| d.ua.clone())
            .filter(|u| !u.is_empty());
        let shown = device.as_ref().map(|(d, c)| d.emulated(c.rotated));
        let _ = crate::set_agent(&self.saved.id, ua.as_deref(), shown);
        if device.is_none() {
            let _ = crate::zoom(&self.saved.id, self.saved.zoom);
        }
    }

    /// An agent chose the tab's device (None: as itself).
    pub fn set_device(
        &mut self,
        device: Option<DeviceChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saved.device = device.filter(|d| devices::device_of(d).is_some());
        self.drop_size_fields(window, cx);
        self.save(window, cx);
    }

    fn toggle_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.saved.device {
            Some(_) => None,
            None => {
                Some(super::store::last_device(cx).unwrap_or_else(DeviceChoice::default_device))
            }
        };
        self.choose_device(next, window, cx);
    }

    // MARK: Tools

    fn inspect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match crate::inspect(&self.saved.id) {
            Ok(true) => {}
            Ok(false) => self.toast(
                Toast::info("Right-click the page and choose Inspect Element.")
                    .title("Web Inspector"),
                window,
                cx,
            ),
            Err(e) => self.toast(
                Toast::error(e).title("Could not open Web Inspector"),
                window,
                cx,
            ),
        }
    }

    fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::focus(&self.saved.id, false);
        self.page_had_keys = false;
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page"));
            let events = cx.subscribe_in(&input, window, Self::on_find_input);
            self.find = Some(Find {
                input,
                match_case: false,
                found: None,
                latest: 0,
                task: Task::ready(()),
                _events: events,
            });
        }
        if let Some(f) = &self.find {
            f.input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn on_find_input(
        &mut self,
        _: &Entity<InputState>,
        e: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match e {
            InputEvent::Change => self.run_find(false, cx),
            InputEvent::PressEnter { shift, .. } => self.run_find(*shift, cx),
            _ => {}
        }
    }

    /// The next match (⌘G), or the one before; with nothing to find yet, the box.
    fn find_step(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let has_query = self
            .find
            .as_ref()
            .is_some_and(|f| !f.input.read(cx).value().is_empty());
        if has_query {
            self.run_find(backwards, cx);
        } else {
            self.show_find(window, cx);
        }
    }

    fn run_find(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let Some(f) = self.find.as_mut() else {
            return;
        };
        let text = f.input.read(cx).value().to_string();
        f.latest += 1;
        let n = f.latest;
        if text.is_empty() {
            f.found = None;
            cx.notify();
            return;
        }
        let (Some(handle), id, case) = (handle(), self.saved.id.clone(), f.match_case) else {
            return;
        };
        f.task = cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { crate::find(handle, id, text, backwards, case) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(f) = this.find.as_mut().filter(|f| f.latest == n) {
                    f.found = found.ok().flatten();
                    cx.notify();
                }
            });
        });
    }

    fn toggle_match_case(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.find.as_mut() {
            f.match_case = !f.match_case;
        }
        self.run_find(false, cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        // WebKit on Linux marks every match until told the find is over.
        #[cfg(target_os = "linux")]
        crate::linux::find_done(&self.saved.id);
        self.keys_to_page(window, cx);
        cx.notify();
    }

    fn toggle_console(&mut self, cx: &mut Context<Self>) {
        self.console_open = !self.console_open;
        if self.console_open {
            self.read_console(cx);
        } else {
            self.console = Vec::new();
        }
        cx.notify();
    }

    fn read_console(&mut self, _: &mut Context<Self>) {
        self.console = crate::console_entries(&self.saved.id).unwrap_or_default();
    }

    fn page_shown_as(&self) -> Option<ShownAs> {
        let (device, _, f) = self.fitted()?;
        Some(ShownAs {
            name: device.name,
            viewport: f.viewport,
        })
    }

    fn errors_text(&self, cx: &App) -> String {
        let entries = crate::console_entries(&self.saved.id).unwrap_or_default();
        let url = self.current_url(cx);
        let shown = self.page_shown_as();
        format::format_errors(&entries, Some((&url, shown.as_ref())))
    }

    fn set_picking(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.picking = on;
        self.gathered.clear();
        self.last_pick = None;
        if on {
            self.picks = None;
            self.ask = None;
        }
        match crate::pick(&self.saved.id, on) {
            // Into the page: Esc there ends the picker.
            Ok(()) if on => self.keys_to_page(window, cx),
            Ok(()) => {}
            Err(e) => self.toast(
                Toast::error(e).title("Could not pick an element"),
                window,
                cx,
            ),
        }
        cx.notify();
    }

    /// The picker's news: ⇧-clicks gather a few on the way; a plain click picks the last.
    fn take_picks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else {
            return;
        };
        let picked = hub.update(cx, |hub, _| hub.take_picked(&self.saved.id));
        if picked.is_empty() {
            return;
        }
        for p in picked {
            match p {
                Some(p) if p.more => self.gathered.push(p),
                p => {
                    self.picking = false;
                    if p.is_none() {
                        self.gathered.clear();
                    }
                    self.last_pick = p;
                }
            }
        }
        let Some(last) = self.last_pick.clone() else {
            return;
        };
        if (self.gathered.len() as u32) < last.number.max(1) - 1 {
            return;
        }
        let mut done = std::mem::take(&mut self.gathered);
        done.push(last);
        done.sort_by_key(|p| p.number);
        self.last_pick = None;
        let shown = self.page_shown_as();
        if let Some(about) = format::picks_about(&done, shown.as_ref()) {
            // In the area's px: below the last pick, past the device's frame in device mode.
            let origin = self
                .fitted()
                .map_or((0., 0.), |(_, _, f)| (f.page.x, f.page.y));
            let at = done.last().map_or((8., 8.), |p| {
                let factor = self.factor();
                (
                    (origin.0 + p.bounds.x * factor) as f32,
                    (origin.1 + (p.bounds.y + p.bounds.h) * factor) as f32 + 6.,
                )
            });
            self.picks = Some(done);
            self.open_ask(about, at, window, cx);
        }
    }

    /// A page px in the tab's px: the device's scale in device mode, else the page's zoom.
    fn factor(&self) -> f64 {
        match self.fitted() {
            Some((_, _, f)) => f.scale,
            None => self.saved.zoom,
        }
    }

    fn open_ask(
        &mut self,
        about: AskAbout,
        at: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The keys come back from the page first, or the question's field would get none.
        crate::focus(&self.saved.id, false);
        self.page_had_keys = false;
        // Three lines, growing with what's typed to about sixteen; ↵ asks, ⇧↵ is a new line.
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Your question (optional). ↵ asks")
                .submit_on_enter(true)
                .auto_grow(3, 16)
        });
        let events = cx.subscribe_in(&input, window, Self::on_ask_input);
        input.update(cx, |i, cx| i.focus(window, cx));
        let last = super::store::ask_model(cx);
        let model = super::ask::model_choices(last.as_deref(), cx);
        self.ask = Some(Ask {
            about,
            input,
            include_errors: false,
            model,
            at,
            height: Rc::new(Cell::new(ASK_HEIGHT)),
            _events: events,
        });
        cx.notify();
    }

    fn on_ask_input(
        &mut self,
        input: &Entity<TextareaState>,
        e: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match e {
            // ↵ asks a question; without one, Skip is the button.
            InputEvent::PressEnter { shift: false, .. }
                if !input.read(cx).value().trim().is_empty() =>
            {
                self.send_ask(true, window, cx)
            }
            InputEvent::Change => cx.notify(),
            _ => {}
        }
    }

    /// The model picked to ask with, remembered for the next question of a page.
    fn pick_model(&mut self, model: String, cx: &mut Context<Self>) {
        super::store::set_ask_model(&model, cx);
        if let Some((_, m)) = self.ask.as_mut().and_then(|a| a.model.as_mut()) {
            *m = model;
        }
        cx.notify();
    }

    fn close_ask(&mut self, cx: &mut Context<Self>) {
        self.ask = None;
        self.picks = None;
        cx.notify();
    }

    /// Reads the saved encrypted sessions for this tab's repository and the global shelf off the
    /// UI thread: `(name, scope, origin, cookie_count)`.
    fn read_sessions(
        &self,
        cx: &Context<Self>,
    ) -> Task<Vec<(String, crate::Scope, String, usize)>> {
        let root = self.root.clone();
        let data = handle().and_then(|h| h.path().app_data_dir().ok());
        cx.background_spawn(async move {
            let Some(data) = data else {
                return vec![];
            };
            let global = crate::Shelf::global(&data);
            let list = match crate::sessions::repository(&root) {
                Ok(repo) => {
                    let project = crate::Shelf::of(&data, &repo);
                    crate::sessions::list_all(&project, &global)
                }
                Err(_) => global
                    .list()
                    .into_iter()
                    .map(|(n, s)| (n, crate::Scope::Global, s))
                    .collect(),
            };
            list.into_iter()
                .map(|(name, scope, s)| (name, scope, s.origin, s.cookies.len()))
                .collect()
        })
    }

    /// Opens a native file picker to import browser cookies JSON (Chrome, Safari, Firefox, Edge,
    /// Brave, Arc, Playwright) and saves it encrypted with AES-256-GCM to either this
    /// repository's shelf or the global shelf.
    fn import_session_from_dialog(
        &mut self,
        scope: crate::Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = handle().and_then(|h| h.path().app_data_dir().ok()) else {
            self.toast(
                Toast::error("App data folder isn't available.").title("Could not import session"),
                window,
                cx,
            );
            return;
        };
        let root = self.root.clone();
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import cookies JSON (Chrome, Safari, Firefox, Playwright)".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result: Result<(String, String, usize, usize), String> = cx
                .background_spawn(async move {
                    const MAX_IMPORT_BYTES: u64 = 16 << 20;
                    let meta = std::fs::metadata(&path)
                        .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
                    if !meta.is_file() {
                        return Err("Selected path isn't a regular file.".into());
                    }
                    if meta.len() > MAX_IMPORT_BYTES {
                        return Err("Import JSON is larger than 16 MiB.".into());
                    }
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    let (session, skipped) = crate::sessions::parse_import_json(&text, None, now)?;
                    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("t1");
                    let name = crate::sessions::auto_session_name(stem, &session.origin);
                    let shelf = match scope {
                        crate::Scope::Global => crate::Shelf::global(&data),
                        crate::Scope::Project => {
                            let repo = crate::sessions::repository(&root)?;
                            crate::Shelf::of(&data, &repo)
                        }
                    };
                    shelf.save(&name, &session, true)?;
                    Ok((name, session.origin, session.cookies.len(), skipped))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((name, origin, count, skipped)) => {
                    let extra = if skipped > 0 {
                        format!(" ({skipped} skipped)")
                    } else {
                        String::new()
                    };
                    let scope_note = if scope == crate::Scope::Global {
                        " · global (all projects)"
                    } else {
                        ""
                    };
                    this.toast(
                        Toast::success(format!(
                            "{count} cookies for {origin}, encrypted at rest{scope_note}{extra}"
                        ))
                        .title(format!("Imported session `{name}`")),
                        window,
                        cx,
                    );
                }
                Err(e) => {
                    this.toast(
                        Toast::error(e).title("Could not import cookies JSON"),
                        window,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Opens a saved session in a new isolated browser tab with its cookies and storage loaded.
    fn open_saved_session(
        &mut self,
        name: String,
        scope: crate::Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = handle().cloned() else {
            return;
        };
        let root = self.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_spawn(async move {
                    crate::agent::open_saved_session(&handle, &root, &name, scope)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match opened {
                Ok(msg) => this.toast(Toast::success(msg), window, cx),
                Err(e) => this.toast(
                    Toast::error(e).title("Could not open saved session"),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Moves a saved session between this repository's shelf and the global shelf off the UI
    /// thread, re-encrypting under the destination shelf's AAD.
    fn set_session_scope(
        &mut self,
        name: String,
        to: crate::Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = handle().and_then(|h| h.path().app_data_dir().ok()) else {
            return;
        };
        let root = self.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let moved = cx
                .background_spawn(async move {
                    let repo = crate::sessions::repository(&root)?;
                    let project = crate::Shelf::of(&data, &repo);
                    let global = crate::Shelf::global(&data);
                    match to {
                        crate::Scope::Global => project.move_to(&name, &global, true)?,
                        crate::Scope::Project => global.move_to(&name, &project, true)?,
                    };
                    Ok::<_, String>(name)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match moved {
                Ok(name) => {
                    let msg = match to {
                        crate::Scope::Global => format!(
                            "Session `{name}` is now global (available in all projects & worktrees)."
                        ),
                        crate::Scope::Project => {
                            format!("Session `{name}` is now limited to this project.")
                        }
                    };
                    this.toast(Toast::success(msg), window, cx);
                }
                Err(e) => this.toast(
                    Toast::error(e).title("Could not change session scope"),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Deletes a saved session from its shelf off the UI thread.
    fn delete_session(
        &mut self,
        name: String,
        scope: crate::Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = handle().and_then(|h| h.path().app_data_dir().ok()) else {
            return;
        };
        let root = self.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let deleted = cx
                .background_spawn(async move {
                    let shelf = match scope {
                        crate::Scope::Global => crate::Shelf::global(&data),
                        crate::Scope::Project => {
                            let repo = crate::sessions::repository(&root)?;
                            crate::Shelf::of(&data, &repo)
                        }
                    };
                    shelf.delete(&name)?;
                    Ok::<_, String>(name)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match deleted {
                Ok(name) => {
                    let kind = if scope == crate::Scope::Global {
                        "global session"
                    } else {
                        "saved session"
                    };
                    this.toast(
                        Toast::success(format!("Deleted {kind} `{name}`.")),
                        window,
                        cx,
                    );
                }
                Err(e) => this.toast(
                    Toast::error(e).title("Could not delete session"),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Ask (↵) starts a session with it sent; Skip one with it waiting in the prompt box.
    fn send_ask(&mut self, send: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = self.ask.take() else {
            return;
        };
        let question = if send {
            ask.input.read(cx).value().to_string()
        } else {
            String::new()
        };
        let mut content = ask.about.content.clone();
        if ask.include_errors {
            let errors = self.errors_text(cx);
            if !errors.is_empty() {
                content = format!("{content}\n\n{errors}");
            }
        }
        let model = ask.model.map(|(_, m)| m);
        super::ask::ask_agent(
            &self.root,
            &content,
            ask.about.name.clone(),
            &question,
            model,
            window,
            cx,
        );
        self.picks = None;
        cx.notify();
    }

    /// What this worktree's terminals serve, read off the UI thread.
    fn read_ports(&self, window: &mut Window, cx: &mut Context<Self>) -> Task<Vec<Port>> {
        let ptys = super::ask::ptys_in(&self.root, window, cx);
        let shells: Vec<u32> = match gitviber_ui::has_core(cx).then(|| gitviber_ui::core(cx)) {
            Some(core) => ptys.iter().filter_map(|&id| core.ptys.shell(id)).collect(),
            None => Vec::new(),
        };
        if shells.is_empty() {
            return Task::ready(Vec::new());
        }
        cx.background_spawn(async move { crate::ports::listening(&shells) })
    }
}

mod live;
mod render;
#[cfg(test)]
mod tests;
