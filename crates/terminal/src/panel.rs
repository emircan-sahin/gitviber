//! The terminal panel: the window's tabs, each one pane or a split of them, with the toolbar,
//! numbered pane headers, zoom, find and the keys around them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gitviber_core::Core;
use gitviber_core::api::repo::FolderRepo;
use gpui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, DispatchPhase, Entity,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, PathPromptOptions, Pixels, Point,
    PromptLevel, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    StyleRefinement, Styled as _, Subscription, Task, WeakEntity, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};

use crate::config::{
    CursorStyle, OptionAsMeta, TerminalConfig, TerminalTheme, ansi_colors, preset_palette,
};
use crate::find::FindOptions;
use crate::layout::{self, Dir, Direction, Layout, PaneId, Rect};
use crate::linkhost::LinkSite;
use crate::marks::CommandEnd;
use crate::pane::{FindResult, LinkCtx, PaneEvent, TerminalPane, new_pane};
use crate::{CloseFind, FindNext, FindPrev, PANEL_CONTEXT};
use gitviber_ui::actions::{editor, tab, terminal};
use gitviber_ui::settings::{OptionKey, TerminalCursor};
use gitviber_ui::widgets::{OpenTab, Toggle as _, keep_open_tab_whole};
use gitviber_ui::workspace::{
    PanelContext, PanelSpec, Project, ProjectEvent, Slot, Workspace, WorkspaceEvent,
};
use gitviber_ui::{ActiveAppTheme as _, AppTheme, Settings};

mod agents_menu;
mod attention;
mod closed;
mod popout;
mod reorder;
mod resume;
mod saved;
pub(crate) mod sessions_sidebar;
mod swipe;
mod tab_dots;
mod usage;

pub use attention::{agents_in, calling, paste_to_agent, stopped_by_quit, worktree_agent};
pub(crate) use saved::import_legacy;
pub use usage::{SessionShell, session_shells};

/// A worktree the panel can open a terminal in, as the app lists them.
#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PanelEvent {
    /// The last terminal closed: the app hides the panel.
    Empty,
    /// The panel covers the workspace, or is back in its place.
    MaximizeChanged(bool),
    /// The toolbar's hide button.
    Hide,
    /// ⌘= / ⌘− / ⌘0 or a pinch sized the font: the app keeps it as `terminalFontSize`.
    FontSize(f32),
    CommandEnded {
        pane: PaneId,
        end: CommandEnd,
    },
    Bell {
        pane: PaneId,
    },
}

/// Live terminal tabs/panes extracted from a `TerminalPanel` to move into a pop-out window (or
/// dock back into the main window) without killing any PTY or agent.
struct DetachedTerminal {
    groups: Vec<Group>,
    active: Option<u64>,
    slots: Vec<(PaneId, PaneSlot)>,
    root: PathBuf,
    worktrees: Vec<WorktreeInfo>,
    config: TerminalConfig,
    theme: TerminalTheme,
    core: Arc<Core>,
}

/// What the tab strip's labels and colors come from.
struct StripLook {
    listed: Vec<WorktreeInfo>,
    /// The open project's worktrees' colors, and those the user picked.
    hues: HashMap<String, Option<usize>>,
    picked: std::collections::BTreeMap<String, String>,
}

/// A tab: one or more panes, split right and down.
#[derive(Clone)]
struct Group {
    id: u64,
    /// The user's name for the tab, over the folder's.
    name: Option<String>,
    /// In the layout's tree order.
    panes: Vec<PaneId>,
    layout: Layout,
    focused: PaneId,
    /// Only the focused pane fills this tab; cleared on split or when its pane closes.
    zoomed: bool,
}

#[derive(Default)]
struct TabSet {
    groups: Vec<Group>,
    active: Option<u64>,
}

struct PaneSlot {
    view: Entity<TerminalPane>,
    /// The user's name for it, over the program's title in its header.
    name: Option<String>,
    /// It needs the user: it rang, sent a notification, or its agent finished or asked, while
    /// not looked at.
    rang: bool,
    /// That was told to the OS: once until it's looked at.
    told: bool,
    /// The coding agent running in it, until the shell prompts again.
    agent: Option<crate::agent::PaneAgent>,
    /// The agent it was restored with, kept in the save until it runs again (`saved.rs`).
    resume: Option<crate::agent::SavedAgent>,
    /// Its agent reports its state in-band, in order with its output: its state file's changes,
    /// read on another thread, can arrive out of turn and only say it's gone.
    in_band: bool,
    /// Reports can arrive before process discovery. Only terminal reports override future file updates.
    pending_state: Option<attention::PendingState>,
    /// When an in-band report last asked which agent runs here: ssh or an agent not in the table
    /// reports on and on, and a lookup is a process walk.
    asked: Option<std::time::Instant>,
    /// When its agent was first seen or last changed state (Unix seconds), or when the pane opened.
    since: f64,
    /// Optional user-selected companion avatar index (persisted in `terminals.json`).
    avatar: Option<u8>,
    /// Its history's file in the session save, and whether it's been written.
    history_file: Option<String>,
    history_saved: bool,
    /// When its history was last serialized (ms since `epoch`).
    serialized_at: u64,
    _events: Subscription,
}

#[derive(Clone, Copy, PartialEq)]
enum RenameTarget {
    Pane(PaneId),
    Tab(u64),
}

struct Rename {
    target: RenameTarget,
    input: Entity<InputState>,
    _events: Subscription,
}

struct FindBar {
    input: Entity<InputState>,
    options: FindOptions,
    result: Result<FindResult, String>,
    pane: Option<PaneId>,
    _events: Subscription,
}

struct DividerDrag {
    group: u64,
    path: Vec<usize>,
    index: usize,
    dir: Dir,
    start: Point<Pixels>,
    sizes: Vec<f64>,
    /// The split's room for its children, dividers left out.
    free: f32,
}

/// Each split's bounds as last laid out, for its dividers' drags.
type SplitBounds = Rc<RefCell<HashMap<(u64, Vec<usize>), Bounds<Pixels>>>>;

const HEADER_HEIGHT: f32 = 24.;
const TOOLBAR_HEIGHT: f32 = 36.;
/// A tab strip narrower than this has no room for more than a tab's icon, name and state.
const TIGHT_STRIP: f32 = 140.;
/// A pane's least room as a divider is dragged.
const MIN_WIDTH: f32 = 160.;
const MIN_HEIGHT: f32 = 80.;

/// A new pane or tab id. One count for every window's panel: the Agents menu, notifications and
/// element ids find a pane by its id alone, so two windows' "pane 1" would be mixed up.
fn fresh_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What kind of drag this panel initiated (used to dim the source tab/pane and handle tear-off).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveTermDrag {
    Tab(u64),
    Pane(PaneId),
}

pub struct TerminalPanel {
    core: Arc<Core>,
    config: TerminalConfig,
    theme: TerminalTheme,
    /// The open project's worktree (the home folder before one opens): new terminals start
    /// there and links resolve against it. The tabs are the window's, wherever they run.
    root: PathBuf,
    tabs: TabSet,
    panes: HashMap<PaneId, PaneSlot>,
    maximized: bool,
    worktrees: Vec<WorktreeInfo>,
    find: Option<FindBar>,
    rename: Option<Rename>,
    flash: Option<(PaneId, Task<()>)>,
    /// A link being followed that asked git or GitHub first.
    follow: Option<Task<()>>,
    /// What find had when it closed, for its next open.
    last_find: (String, FindOptions),
    link_cache: crate::linkhost::SharedCache,
    link_ctx: Option<Rc<LinkCtx>>,
    /// Agent lookups in flight.
    agent_tasks: Vec<Task<()>>,
    /// The session save's next round.
    round: Option<Task<()>>,
    epoch: std::time::Instant,
    /// This window's place in the session save.
    save_key: u64,
    divider: Option<DividerDrag>,
    split_bounds: SplitBounds,
    /// Viewport bounds of the active terminal body, used for outer-edge root split detection.
    body_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Target pane or root edge highlighted while dragging a pane or tab over the viewport.
    pane_drop: Option<reorder::PaneDropTarget>,
    /// Target tab and mode (edge reorder/detach vs center merge) highlighted in the tab strip.
    tab_drop: Option<reorder::TabDropHover>,
    /// Spring-loaded tab activation (and center dwell-to-merge for dragged tabs).
    spring_load: Option<(u64, Task<()>)>,
    /// Active tab before spring-loading switched it, restored if the drag is cancelled.
    pre_spring_active: Option<u64>,
    /// Tabs temporarily unzoomed by spring-loading during a drag, restored on cancel or if another
    /// tab took the drop.
    drag_unzoomed: Vec<u64>,
    /// Drag initiated from this panel, cleared once GPUI reports no active drag.
    active_drag: Option<ActiveTermDrag>,
    /// The pane header that took the first click, so a double-click on a header button that moves
    /// a newly split pane's header under the pointer doesn't rename it.
    last_header_click: Option<PaneId>,
    killing: bool,
    /// The idle terminal closed last, while its notice offers it back.
    closed: Option<closed::Closed>,
    focus: FocusHandle,
    /// The tab strip, reached by keyboard only (a click goes into the terminal).
    strip_focus: FocusHandle,
    strip_scroll: ScrollHandle,
    /// Two-finger horizontal trackpad swipe state for switching panes and tabs.
    swipe: swipe::SwipeState,
    /// Keeps the open tab whole in the strip.
    strip_open: OpenTab,
    /// Tabs outside the repo's worktrees, read once each time one leaves them: nothing watches
    /// that folder, so a checkout there while it's outside shows on a new tab.
    outside: HashMap<u64, FolderRepo>,
    outside_reads: HashMap<u64, Task<()>>,
    /// The window hosting this panel (main window or a pop-out window).
    own_window: gpui::AnyWindowHandle,
    /// Set when hosted in a pop-out window: the root main window that owns the workspace.
    source_window: Option<gpui::AnyWindowHandle>,
    /// Set when hosted in a pop-out window: the root main `TerminalPanel` to dock back into.
    source_panel: Option<WeakEntity<TerminalPanel>>,
    /// Set when the panel lives in a workspace: its project's worktree, Settings and theme.
    bound: Option<Bound>,
    /// The home folder it started in while no project was open, until the first one opens.
    home: Option<PathBuf>,
    /// The saved projects, for the new-terminal menu: kept so other UiState writes (bounds,
    /// panel sizes) don't redraw the panel.
    recent: Vec<String>,
    _subscriptions: Vec<Subscription>,
    _live: gitviber_ui::memory::Live,
}

fn recent_projects(cx: &App) -> &[String] {
    cx.try_global::<gitviber_ui::UiState>()
        .map_or(&[], |s| s.recent_projects.as_slice())
}

struct Bound {
    workspace: WeakEntity<Workspace>,
    _project: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PanelEvent> for TerminalPanel {}

impl gitviber_ui::workspace::Panel for TerminalPanel {
    fn panel_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.active_pane().map(|p| p.read(cx).focus_handle(cx))
    }
}

#[derive(Clone)]
pub(super) struct LivePanelEntry {
    pub(super) panel: WeakEntity<TerminalPanel>,
    pub(super) window: gpui::AnyWindowHandle,
    pub(super) is_popout: bool,
}

/// The workspaces' panels, weakly: refs asks how many terminals run in a folder.
/// Window handle and pop-out flag live here too so cross-window drag hit-testing and routing
/// never have to `.read(cx)` a panel that is currently being updated.
#[derive(Default)]
struct LivePanels(Vec<LivePanelEntry>);

impl gpui::Global for LivePanels {}

impl LivePanels {
    fn register(
        panel: WeakEntity<TerminalPanel>,
        window: gpui::AnyWindowHandle,
        is_popout: bool,
        cx: &mut App,
    ) {
        let live = cx.default_global::<Self>();
        live.0.retain(|e| e.panel.upgrade().is_some());
        live.0.push(LivePanelEntry {
            panel,
            window,
            is_popout,
        });
        Self::notify_deferred(cx);
    }

    fn prune_and_notify(cx: &mut App) {
        if cx.has_global::<Self>() {
            cx.global_mut::<Self>()
                .0
                .retain(|e| e.panel.upgrade().is_some());
        }
        Self::notify_deferred(cx);
    }

    fn notify_deferred(cx: &mut App) {
        cx.defer(|cx| {
            gpui::BorrowAppContext::update_global::<Self, _>(cx, |live, _| {
                live.0.retain(|e| e.panel.upgrade().is_some());
            });
        });
    }
}

/// Every window's terminals saved for the next run, their agents as last known: the app calls it
/// as it quits, before ending the shells (which would leave no agent to save).
pub fn save_before_quit(cx: &mut App) {
    let Some(live) = cx.try_global::<LivePanels>() else {
        return;
    };
    for panel in live.0.clone().iter().filter_map(|e| e.panel.upgrade()) {
        panel.update(cx, |p, cx| p.save_at_quit(cx));
    }
}

/// A split's pane in its tab's tooltip, by the number its header shows: "2 · api — Claude Code
/// working".
fn pane_line(n: usize, title: &str, look: Option<&str>) -> String {
    match look {
        Some(look) => format!("{n} · {title} — {look}"),
        None => format!("{n} · {title}"),
    }
}

/// A tab's tooltip, and what a screen reader says for it: its name, where it runs (and what, for
/// one pane), then a split's panes a line each, or the one dot's state. Read aloud, what shows
/// beside its title (`aside`) is in it and "; pane" goes between panes so one doesn't run into
/// the next.
fn tab_label(
    name: Option<&str>,
    cwd: &str,
    program: Option<&str>,
    aside: Option<&str>,
    lines: &[String],
    look: Option<&str>,
) -> (String, String) {
    let split = !lines.is_empty();
    let where_ = match program.filter(|_| !split) {
        Some(p) => format!("{cwd} · {p}"),
        None => cwd.to_string(),
    };
    let head = match name {
        Some(n) => format!("{n} · {where_}"),
        None => where_,
    };
    let tip = match (split, look) {
        (true, _) => std::iter::once(head.clone())
            .chain(lines.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n"),
        (false, Some(look)) => format!("{head} · {look}"),
        (false, None) => head.clone(),
    };
    let count = split.then(|| format!("{} panes", lines.len()));
    let mut aria = [
        Some(head),
        aside.map(String::from),
        count.or(look.map(String::from)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    for l in lines {
        aria.push_str(&format!("; pane {l}"));
    }
    (tip, aria)
}

/// What a tab outside the open repo's worktrees says beside its title: its branch, after its
/// project's name when that's another project's and the title doesn't say it already.
fn tab_aside(title: &str, branch: Option<&str>, project: Option<&str>) -> Option<String> {
    match (project.filter(|p| *p != title), branch) {
        (Some(p), Some(b)) => Some(format!("{p} · {b}")),
        (p, b) => p.or(b).map(String::from),
    }
}

/// The key that flips a find option, Monaco's: ⌥⌘C / ⌥⌘W / ⌥⌘R on macOS, Alt+C / Alt+W / Alt+R
/// elsewhere (0 case, 1 whole word, 2 regex).
fn find_option_key(key: &str, m: &gpui::Modifiers, mac: bool) -> Option<u8> {
    if !m.alt || m.shift || m.control || m.platform != mac {
        return None;
    }
    match key {
        "c" => Some(0),
        "w" => Some(1),
        "r" => Some(2),
        _ => None,
    }
}

fn visible_voice_panel(window: &mut Window, cx: &mut App) -> Option<Entity<TerminalPanel>> {
    if let Some(ws) = Workspace::for_window(window, cx) {
        if !ws.read(cx).is_open(Slot::Bottom) {
            return None;
        }
        window_panel(window, cx, false)
    } else {
        cx.try_global::<LivePanels>()?
            .0
            .iter()
            .find(|e| e.is_popout && e.window == window.window_handle())?
            .panel
            .upgrade()
    }
}

fn visible_voice_pane(window: &mut Window, cx: &mut App) -> Option<Entity<TerminalPane>> {
    visible_voice_panel(window, cx)?
        .read(cx)
        .active_pane()
        .filter(|pane| !pane.read(cx).has_exited())
}

/// What dictation calls the pane it types into when its tab has several; None when "Terminal"
/// says enough.
pub fn voice_pane_name(window: &mut Window, cx: &mut App) -> Option<String> {
    let panel = visible_voice_panel(window, cx)?;
    let panel = panel.read(cx);
    let group = panel.active_group()?;
    (group.panes.len() > 1).then(|| panel.pane_title(group.focused, cx))
}

pub fn voice_target(window: &mut Window, cx: &mut App) -> Option<WeakEntity<TerminalPane>> {
    visible_voice_pane(window, cx).map(|pane| pane.downgrade())
}

/// A delayed response must never paste or press Enter in a different terminal.
pub fn inject_dictated_text(
    window: &mut Window,
    target: Option<&WeakEntity<TerminalPane>>,
    text: &str,
    auto_submit: bool,
    cx: &mut App,
) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || !window.is_window_active() {
        return false;
    }
    let Some(pane) = visible_voice_pane(window, cx) else {
        return false;
    };
    if target.map(|t| t.entity_id()) != Some(pane.entity_id()) {
        return false;
    }
    pane.update(cx, |pane, cx| {
        pane.paste_text(trimmed.to_string(), window, cx);
        if auto_submit {
            pane.session.write("\r");
        }
    });
    true
}

/// A new terminal in `dir`, another project's say, the window staying on its own.
pub(super) fn open_session_in(dir: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(ws) = Workspace::for_window(window, cx) else {
        return;
    };
    // Built before it's shown, so showing it doesn't open a terminal of its own too.
    let Some(panel) = Workspace::ensure_panel(&ws, "terminal", window, cx)
        .and_then(|p| p.view().downcast::<TerminalPanel>().ok())
    else {
        return;
    };
    ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
    panel.update(cx, |p, cx| p.open_terminal(dir, None, window, cx));
}

/// Opens a fresh terminal session in `window`'s terminal panel without double-spawning when
/// the bottom dock was closed and empty.
pub(super) fn open_new_session(window: &mut Window, cx: &mut App) {
    let existed = window_panel(window, cx, false);
    let had_tabs = existed.as_ref().is_some_and(|p| p.read(cx).has_terminals());
    let Some(panel) = window_panel(window, cx, true) else {
        return;
    };
    if had_tabs || !panel.read(cx).has_terminals() {
        panel.update(cx, |p, cx| p.open_session_from_sidebar(window, cx));
    }
}

/// The window's terminal panel; `show`: shown, and built if it wasn't yet. None in a window
/// without a workspace.
pub fn window_panel(
    window: &mut Window,
    cx: &mut App,
    show: bool,
) -> Option<Entity<TerminalPanel>> {
    let ws = Workspace::for_window(window, cx)?;
    let panel = if show {
        ws.update(cx, |ws, cx| ws.show_panel("terminal", cx));
        // Built outside the workspace's update: the panel reads the workspace as it's made.
        Workspace::ensure_panel(&ws, "terminal", window, cx)
    } else {
        ws.read(cx).built_panel("terminal").cloned()
    }?;
    panel.view().downcast::<TerminalPanel>().ok()
}

/// All live terminal PTYs across every window (docked and popped-out) whose cwd is under `root`.
pub fn all_ptys_in(root: &str, cx: &App) -> Vec<u32> {
    let Some(live) = cx.try_global::<LivePanels>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for panel in live.0.iter().filter_map(|e| e.panel.upgrade()) {
        for pane in panel.read(cx).panes() {
            let p = pane.read(cx);
            if p.cwd().starts_with(root)
                && let Some(pty) = p.pty_id()
            {
                out.push(pty);
            }
        }
    }
    out
}

/// The main workspace and its window for the terminal holding `pty` (docked or popped-out).
pub fn workspace_of_pty(pty: u32, cx: &App) -> Option<(gpui::AnyWindowHandle, Entity<Workspace>)> {
    let live = cx.try_global::<LivePanels>()?;
    for panel in live.0.iter().filter_map(|e| e.panel.upgrade()) {
        let p = panel.read(cx);
        if p.panes().any(|pane| pane.read(cx).pty_id() == Some(pty))
            && let Some(ws) = p.workspace()
        {
            return Some((p.source_window.unwrap_or(p.own_window), ws));
        }
    }
    None
}

/// `line` run in a new tab of the window's terminal, opened in `cwd`, the panel shown. Falls back
/// to the main window's docked terminal when invoked from a pop-out tab window. False when no
/// workspace terminal exists.
pub fn run_in_new_tab(cwd: PathBuf, line: &str, window: &mut Window, cx: &mut App) -> bool {
    // The pane only types it: without its Enter it sat at the prompt.
    let run = Some(format!("{line}\r"));
    if let Some(panel) = window_panel(window, cx, true) {
        panel.update(cx, |p, cx| p.open_terminal(cwd, run, window, cx));
        return true;
    }
    let main_target = cx.try_global::<LivePanels>().and_then(|live| {
        live.0
            .iter()
            .find_map(|e| (!e.is_popout && e.panel.upgrade().is_some()).then_some(e.window))
    });
    let Some(main_win) = main_target else {
        return false;
    };
    main_win
        .update(cx, |_, main_window, cx| {
            let Some(panel) = window_panel(main_window, cx, true) else {
                return false;
            };
            panel.update(cx, |p, cx| p.open_terminal(cwd, run, main_window, cx));
            main_window.activate_window();
            true
        })
        .unwrap_or(false)
}

/// Runs `f` on the terminal panel of the window in front once the key dispatch is over (the
/// window is busy during it); `show`: the panel opened for it. Works in both the main window and
/// pop-out terminal windows.
fn in_front(
    cx: &mut App,
    show: bool,
    f: impl FnOnce(&mut TerminalPanel, &mut Window, &mut Context<TerminalPanel>) + 'static,
) {
    let Some(handle) = cx.active_window() else {
        return;
    };
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            let popout_panel = cx.try_global::<LivePanels>().and_then(|live| {
                live.0.iter().find_map(|e| {
                    (e.is_popout && e.window == handle)
                        .then(|| e.panel.upgrade())
                        .flatten()
                })
            });
            if let Some(p) = popout_panel {
                p.update(cx, |p, cx| f(p, window, cx));
                return;
            }
            let Some(ws) = Workspace::for_window(window, cx) else {
                return;
            };
            if show {
                ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
            }
            // Built outside the workspace's update: the panel reads the workspace as it's made.
            let panel = Workspace::ensure_panel(&ws, "terminal", window, cx);
            if let Some(p) = panel.and_then(|p| p.view().downcast::<TerminalPanel>().ok()) {
                p.update(cx, |p, cx| f(p, window, cx));
            }
        });
    });
}

/// The terminal in every workspace's bottom slot, kept across project switches.
pub(crate) fn register(cx: &mut App) {
    gitviber_refs::hooks::set_terminals_in(
        cx,
        Rc::new(|dir: &str, cx: &App| {
            let Some(live) = cx.try_global::<LivePanels>() else {
                return 0;
            };
            let dir = Path::new(dir);
            live.0
                .iter()
                .filter_map(|e| e.panel.upgrade())
                .map(|p| p.read(cx).running_in(dir, cx))
                .sum()
        }),
    );
    gitviber_refs::hooks::set_agents_in(
        cx,
        Rc::new(|dir: &str, cx: &App| agents_in(Path::new(dir), cx)),
    );
    agents_menu::register(cx);
    // Global as they were: they work whatever has the keys, the panel shown for them.
    cx.on_action(|_: &terminal::ResumeConversation, cx| {
        in_front(cx, false, |p, window, cx| {
            p.ask_conversation(p.root.clone(), window, cx)
        })
    });
    cx.on_action(|_: &terminal::New, cx| {
        in_front(cx, true, |p, window, cx| p.new_terminal(window, cx))
    });
    cx.on_action(|_: &terminal::RestoreLast, cx| {
        in_front(cx, true, |p, window, cx| p.accept_restore(window, cx))
    });
    cx.on_action(|_: &terminal::EqualizePanes, cx| {
        in_front(cx, true, |p, _, cx| {
            if let Some(gid) = p.active_group().map(|g| g.id) {
                p.equalize(gid, None, cx);
            }
        })
    });
    gitviber_ui::workspace::register_panel(
        cx,
        PanelSpec::new("terminal", Slot::Bottom, "Terminal", |ctx, window, cx| {
            cx.new(|cx| TerminalPanel::for_workspace(ctx, window, cx))
        })
        .per_window(),
    );
}

/// The terminal's settings from the app's: fonts resolved by the theme, the rest as stored.
pub fn config_from(s: &Settings, t: &AppTheme) -> TerminalConfig {
    TerminalConfig {
        font_family: t.fonts.terminal.clone(),
        font_size: f32::from(t.fonts.terminal_size),
        font_weight: t.fonts.terminal_weight.0,
        line_height: s.terminal_line_height,
        bold_is_bright: s.terminal_bold_is_bright,
        cursor: match s.terminal_cursor {
            TerminalCursor::Block => CursorStyle::Block,
            TerminalCursor::Bar => CursorStyle::Bar,
            TerminalCursor::Underline => CursorStyle::Underline,
        },
        cursor_blink: s.terminal_cursor_blink,
        scrollback: s.terminal_scrollback as usize,
        smooth_scroll: s.terminal_smooth_scroll,
        swipe: s.terminal_swipe,
        option_as_meta: match s.option_as_meta {
            OptionKey::Off => OptionAsMeta::Off,
            OptionKey::Left => OptionAsMeta::Left,
            OptionKey::Right => OptionAsMeta::Right,
            OptionKey::Both => OptionAsMeta::Both,
        },
        shell_integration: s.shell_integration,
        inactive_dim: s.terminal_inactive_dim as f32,
        screen_reader: s.terminal_screen_reader,
    }
}

/// Contrast text keeps at least while the app is light: programs set up for a dark terminal print
/// near-white text.
const LIGHT_CONTRAST: f32 = 3.0;

/// The terminal's colors from Settings and the app's theme: the picked palette in a dark app,
/// otherwise the app's surfaces and ANSI set.
pub fn theme_from(s: &Settings, t: &AppTheme) -> TerminalTheme {
    let picked = preset_palette(s.terminal_theme.as_str());
    // Every palette on offer is a dark one, so a light app keeps its own colors.
    let light_app = !t.dark;
    let (background, foreground, cursor, cursor_text, selection, selection_text, ansi) =
        match picked.filter(|_| t.dark) {
            Some(p) => {
                let bg = match t.glass {
                    Some(g) if g.terminal => p.background.opacity(g.code),
                    _ => p.background,
                };
                (
                    bg,
                    p.foreground,
                    p.cursor,
                    p.cursor_text,
                    p.selection,
                    p.selection_text,
                    p.ansi,
                )
            }
            None => (
                t.terminal_background(),
                t.foreground,
                t.primary,
                t.background,
                t.primary.opacity(0x55 as f32 / 255.),
                None,
                ansi_colors(t.id.as_str(), t.dark),
            ),
        };
    TerminalTheme {
        background,
        foreground,
        cursor,
        cursor_text,
        selection,
        selection_text,
        ansi,
        panel: t.panel,
        chrome_foreground: t.foreground,
        elevated: t.elevated,
        hover: t.hover,
        active: t.active,
        border: t.border,
        border_strong: t.border_strong,
        muted_foreground: t.muted_foreground,
        subtle: t.subtle,
        primary: t.primary,
        primary_foreground: t.primary_foreground,
        destructive: t.destructive,
        find_match: t.find_match,
        find_current: t.find_current,
        minimum_contrast: match light_app {
            true => s.terminal_minimum_contrast.max(LIGHT_CONTRAST),
            false => s.terminal_minimum_contrast,
        },
        light_app,
    }
}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// "Terminal 3", a pane of a split "Terminal 3.2": what a terminal nobody named is told by.
fn terminal_number(tab: usize, pane: usize, panes: usize) -> String {
    let mut label = format!("Terminal {}", tab + 1);
    if panes > 1 {
        label.push_str(&format!(".{}", pane + 1));
    }
    label
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

impl TerminalPanel {
    /// The panel for the worktree at `root`; no terminal starts until one is opened.
    pub fn new(
        core: Arc<Core>,
        root: PathBuf,
        config: TerminalConfig,
        theme: TerminalTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![cx.observe_window_activation(window, |this, window, cx| {
            // Minimizing or switching away mid-drag can drop the mouse-up; end the drag so
            // returning doesn't drag the divider with no button held.
            if !window.is_window_active() {
                let mut changed = this.divider.take().is_some();
                if this.swipe.is_visible() {
                    changed = true;
                }
                this.swipe.reset();
                if changed {
                    cx.notify();
                }
            }
        })];
        TerminalPanel {
            core,
            config,
            theme,
            root,
            tabs: TabSet::default(),
            panes: HashMap::new(),
            maximized: false,
            worktrees: Vec::new(),
            find: None,
            rename: None,
            flash: None,
            follow: None,
            last_find: Default::default(),
            link_cache: Default::default(),
            link_ctx: None,
            agent_tasks: Vec::new(),
            round: None,
            epoch: std::time::Instant::now(),
            save_key: fresh_id(),
            divider: None,
            split_bounds: Rc::default(),
            body_bounds: Rc::default(),
            pane_drop: None,
            tab_drop: None,
            spring_load: None,
            pre_spring_active: None,
            drag_unzoomed: Vec::new(),
            active_drag: None,
            last_header_click: None,
            killing: false,
            closed: None,
            focus: cx.focus_handle(),
            strip_focus: cx.focus_handle().tab_stop(true),
            strip_scroll: ScrollHandle::new(),
            swipe: swipe::SwipeState::new(),
            strip_open: OpenTab::default(),
            outside: HashMap::new(),
            outside_reads: HashMap::new(),
            own_window: window.window_handle(),
            source_window: None,
            source_panel: None,
            bound: None,
            home: None,
            recent: Vec::new(),
            _subscriptions: subscriptions,
            _live: gitviber_ui::memory::Live::new("TerminalPanel"),
        }
    }

    /// Builds a standalone `TerminalPanel` (inside a pop-out window) populated with live panes
    /// detached from another panel, preserving every PTY and agent session.
    fn from_detached(
        detached: DetachedTerminal,
        source_panel: WeakEntity<TerminalPanel>,
        source_window: gpui::AnyWindowHandle,
        workspace: Option<WeakEntity<Workspace>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self::new(
            detached.core,
            detached.root,
            detached.config,
            detached.theme,
            window,
            cx,
        );
        panel.source_window = Some(source_window);
        panel.source_panel = Some(source_panel);
        panel.worktrees = detached.worktrees;
        panel.recent = recent_projects(cx).to_vec();
        let mut subscriptions = vec![
            cx.observe_global::<Settings>(|this, cx| this.sync_look(cx)),
            cx.observe_global::<AppTheme>(|this, cx| this.sync_look(cx)),
            cx.observe_global::<gitviber_refs::store::Saved>(|_, cx| cx.notify()),
            cx.observe_global::<gitviber_ui::UiState>(|this, cx| {
                if recent_projects(cx) != this.recent.as_slice() {
                    this.recent = recent_projects(cx).to_vec();
                    cx.notify();
                }
            }),
        ];
        if gitviber_ui::has_core(cx) {
            let events = gitviber_ui::CoreEvents::global(cx);
            subscriptions.push(cx.subscribe_in(&events, window, |this, _, e, window, cx| {
                this.on_core_event(e, window, cx)
            }));
        }
        if let Some(workspace) = workspace {
            panel.bound = Some(Bound {
                workspace,
                _project: Vec::new(),
                _subscriptions: subscriptions,
            });
        } else {
            panel._subscriptions.extend(subscriptions);
        }
        let weak = cx.weak_entity();
        LivePanels::register(weak, window.window_handle(), true, cx);
        cx.on_release(|_, cx| LivePanels::prune_and_notify(cx))
            .detach();
        for (id, slot) in detached.slots {
            panel.attach_slot(id, slot, window, cx);
        }
        panel.tabs.groups = detached.groups;
        panel.tabs.active = detached
            .active
            .filter(|id| panel.tabs.groups.iter().any(|g| g.id == *id))
            .or_else(|| panel.tabs.groups.first().map(|g| g.id));
        let listed = panel.repo_worktrees(cx);
        panel.read_outside(&listed, cx);
        panel.apply_dims(cx);
        panel.focus_active(window, cx);
        panel
    }

    fn attach_slot(
        &mut self,
        id: PaneId,
        mut slot: PaneSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        slot.view.update(cx, |p, cx| p.rebind_window(window, cx));
        slot._events = cx.subscribe_in(&slot.view, window, move |this, _, event, window, cx| {
            this.on_pane_event(id, event, window, cx)
        });
        self.panes.insert(id, slot);
    }

    /// Title of the currently active terminal tab, if any (for pop-out window titlebars).
    fn active_group_title(&self, cx: &App) -> Option<String> {
        let gid = self.tabs.active?;
        Some(self.group_title(gid, cx))
    }

    /// Removes tab `gid` and its live `PaneSlot`s without killing any PTY.
    fn detach_group_for_popout(
        &mut self,
        gid: u64,
        cx: &mut Context<Self>,
    ) -> Option<DetachedTerminal> {
        let idx = self.tabs.groups.iter().position(|g| g.id == gid)?;
        self.swipe.reset();
        let group = self.tabs.groups.remove(idx);
        if self.divider.as_ref().is_some_and(|d| d.group == gid) {
            self.divider = None;
        }
        if self.rename.as_ref().is_some_and(|r| match r.target {
            RenameTarget::Tab(t) => t == gid,
            RenameTarget::Pane(p) => group.panes.contains(&p),
        }) {
            self.rename = None;
        }
        if self
            .find
            .as_ref()
            .and_then(|f| f.pane)
            .is_some_and(|p| group.panes.contains(&p))
        {
            self.close_find_bar(cx);
        }
        self.outside.remove(&gid);
        self.outside_reads.remove(&gid);
        let mut slots = Vec::with_capacity(group.panes.len());
        for id in &group.panes {
            if let Some(slot) = self.panes.remove(id) {
                slots.push((*id, slot));
            }
        }
        if self.tabs.active == Some(gid) {
            self.tabs.active = self
                .tabs
                .groups
                .get(idx)
                .or_else(|| self.tabs.groups.last())
                .map(|g| g.id);
        }
        if self.tabs.groups.is_empty() {
            if self.source_window.is_none()
                && let Some(ws) = self.workspace()
            {
                ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, false, cx));
            }
            cx.emit(PanelEvent::Empty);
        }
        self.save_soon(cx);
        cx.notify();
        Some(DetachedTerminal {
            active: Some(group.id),
            groups: vec![group],
            slots,
            root: self.root.clone(),
            worktrees: self.worktrees.clone(),
            config: self.config.clone(),
            theme: self.theme.clone(),
            core: self.core.clone(),
        })
    }

    /// Detaches a single live `pane` without killing its PTY (delegates to tab detach if alone).
    fn detach_pane_for_popout(
        &mut self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> Option<DetachedTerminal> {
        self.swipe.reset();
        let idx = self
            .tabs
            .groups
            .iter()
            .position(|g| g.panes.contains(&pane))?;
        if self.tabs.groups[idx].panes.len() <= 1 {
            let gid = self.tabs.groups[idx].id;
            return self.detach_group_for_popout(gid, cx);
        }
        let from_gid = self.tabs.groups[idx].id;
        if self.divider.as_ref().is_some_and(|d| d.group == from_gid) {
            self.divider = None;
        }
        if self
            .rename
            .as_ref()
            .is_some_and(|r| r.target == RenameTarget::Pane(pane))
        {
            self.rename = None;
        }
        if self.find.as_ref().is_some_and(|f| f.pane == Some(pane)) {
            self.close_find_bar(cx);
        }
        let next = layout::remove_pane(&self.tabs.groups[idx].layout, pane)?;
        {
            let src = &mut self.tabs.groups[idx];
            src.layout = next;
            src.panes = layout::leaves(&src.layout);
            if !src.panes.contains(&src.focused) {
                src.focused = src.panes[0];
            }
            src.zoomed &= src.panes.len() > 1;
        }
        let slot = self.panes.remove(&pane)?;
        let name = slot.name.clone();
        let gid = fresh_id();
        self.refresh_outside_for(from_gid, cx);
        self.save_soon(cx);
        cx.notify();
        Some(DetachedTerminal {
            active: Some(gid),
            groups: vec![Group {
                id: gid,
                name,
                panes: vec![pane],
                layout: Layout::Pane(pane),
                focused: pane,
                zoomed: false,
            }],
            slots: vec![(pane, slot)],
            root: self.root.clone(),
            worktrees: self.worktrees.clone(),
            config: self.config.clone(),
            theme: self.theme.clone(),
            core: self.core.clone(),
        })
    }

    /// Extracts every live tab and pane from this panel (used when docking a pop-out window back).
    fn detach_all_for_dock_back(&mut self, cx: &mut Context<Self>) -> Option<DetachedTerminal> {
        self.swipe.reset();
        if self.tabs.groups.is_empty() {
            return None;
        }
        let groups = std::mem::take(&mut self.tabs.groups);
        let active = self.tabs.active.take();
        let slots: Vec<(PaneId, PaneSlot)> = self.panes.drain().collect();
        self.outside.clear();
        self.outside_reads.clear();
        self.forget_saved_window(cx);
        cx.notify();
        Some(DetachedTerminal {
            groups,
            active,
            slots,
            root: self.root.clone(),
            worktrees: self.worktrees.clone(),
            config: self.config.clone(),
            theme: self.theme.clone(),
            core: self.core.clone(),
        })
    }

    /// Docks live panes back from a pop-out window into this panel, opening the dock and focusing
    /// the returned tab.
    fn dock_back(
        &mut self,
        detached: DetachedTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.swipe.reset();
        for (id, slot) in detached.slots {
            self.attach_slot(id, slot, window, cx);
        }
        let focus_gid = detached
            .active
            .filter(|id| detached.groups.iter().any(|g| g.id == *id))
            .or_else(|| detached.groups.first().map(|g| g.id));
        self.tabs.groups.extend(detached.groups);
        if let Some(gid) = focus_gid {
            self.tabs.active = Some(gid);
        }
        let listed = self.worktrees.clone();
        self.read_outside(&listed, cx);
        if self.source_window.is_none()
            && let Some(ws) = self.workspace()
        {
            ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
        }
        self.apply_dims(cx);
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Pops tab `gid` out into its own native window without restarting its PTYs.
    pub fn pop_out_group(&mut self, gid: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.pop_out_group_at(gid, None, window, cx);
    }

    /// Pops tab `gid` out into its own native window, optionally positioned under `drop_screen`.
    fn pop_out_group_at(
        &mut self,
        gid: u64,
        drop_screen: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_drag_transient(None, cx);
        let Some(detached) = self.detach_group_for_popout(gid, cx) else {
            return;
        };
        let source = self
            .source_panel
            .clone()
            .unwrap_or_else(|| cx.weak_entity());
        let source_window = self.source_window.unwrap_or_else(|| window.window_handle());
        let bounds_window = window.window_handle();
        let workspace = self.bound.as_ref().map(|b| b.workspace.clone());
        popout::open_at(
            detached,
            source,
            source_window,
            bounds_window,
            drop_screen,
            workspace,
            cx,
        );
    }

    /// Pops a single pane out into its own native window without restarting its PTY.
    pub fn pop_out_pane(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.pop_out_pane_at(pane, None, window, cx);
    }

    /// Pops a single pane out into its own native window, optionally positioned under `drop_screen`.
    fn pop_out_pane_at(
        &mut self,
        pane: PaneId,
        drop_screen: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_drag_transient(None, cx);
        let Some(detached) = self.detach_pane_for_popout(pane, cx) else {
            return;
        };
        let source = self
            .source_panel
            .clone()
            .unwrap_or_else(|| cx.weak_entity());
        let source_window = self.source_window.unwrap_or_else(|| window.window_handle());
        let bounds_window = window.window_handle();
        let workspace = self.bound.as_ref().map(|b| b.workspace.clone());
        popout::open_at(
            detached,
            source,
            source_window,
            bounds_window,
            drop_screen,
            workspace,
            cx,
        );
    }

    /// Finds another live `TerminalPanel` on the same display whose window contains `screen_pt`
    /// (for cross-window drag-to-dock-back). Matching `source_display` prevents false hits across
    /// monitors because GPUI's `window.bounds()` is display-relative on macOS.
    ///
    /// Skips `exclude_panel` and `exclude_window` using `LivePanels`'s cached metadata so it never
    /// reads a `TerminalPanel` that is currently being updated.
    fn find_other_panel_at(
        exclude_panel: gpui::EntityId,
        exclude_window: gpui::AnyWindowHandle,
        source_display: Option<gpui::DisplayId>,
        screen_pt: Point<Pixels>,
        cx: &mut App,
    ) -> Option<(Entity<TerminalPanel>, gpui::AnyWindowHandle)> {
        let candidates: Vec<(Entity<TerminalPanel>, gpui::AnyWindowHandle)> = cx
            .try_global::<LivePanels>()?
            .0
            .iter()
            .rev()
            .filter(|e| e.panel.entity_id() != exclude_panel && e.window != exclude_window)
            .filter_map(|e| Some((e.panel.upgrade()?, e.window)))
            .collect();
        for (panel, win) in candidates {
            let hit = win
                .update(cx, |_, w, cx| {
                    let same_display = match (source_display, w.display(cx).map(|d| d.id())) {
                        (Some(a), Some(b)) => a == b,
                        _ => true,
                    };
                    same_display && w.bounds().contains(&screen_pt)
                })
                .unwrap_or(false);
            if hit {
                return Some((panel, win));
            }
        }
        None
    }

    /// Updates the floating drag chip hint as the pointer moves outside this window or over
    /// another GitViber terminal window.
    fn handle_drag_move(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_drag.is_none() {
            return;
        }
        let left_window = reorder::is_outside_viewport(pos, window.viewport_size(), 0.);
        let tear_out =
            reorder::is_outside_viewport(pos, window.viewport_size(), reorder::TEAR_OUT_MARGIN);
        let screen_pt = window.bounds().origin + pos;
        let source_display = window.display(cx).map(|d| d.id());
        let mode = if left_window
            && Self::find_other_panel_at(
                cx.entity_id(),
                self.own_window,
                source_display,
                screen_pt,
                cx,
            )
            .is_some()
        {
            reorder::DragOutsideMode::DockToWindow
        } else if tear_out && !self.is_sole_popout_pane() {
            reorder::DragOutsideMode::TearOut
        } else {
            reorder::DragOutsideMode::Inside
        };
        if reorder::drag_outside_mode(cx) != mode {
            reorder::set_drag_outside(mode, cx);
            cx.notify();
        }
    }

    /// True when this panel is a pop-out window holding only a single pane (tearing it out into
    /// yet another identical pop-out window would be a pointless no-op).
    fn is_sole_popout_pane(&self) -> bool {
        self.source_window.is_some()
            && self.tabs.groups.len() == 1
            && self.tabs.groups[0].panes.len() <= 1
    }

    /// Handles a mouse-up that was not consumed by any in-window drop target: docks into another
    /// terminal window if released outside this window over one, tears off into a new pop-out
    /// window if pulled cleanly outside, or cancels and restores pre-spring-load state.
    fn handle_drag_release(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.active_drag else {
            return;
        };
        let left_window = reorder::is_outside_viewport(pos, window.viewport_size(), 0.);
        let screen_pt = window.bounds().origin + pos;
        let source_display = window.display(cx).map(|d| d.id());
        if left_window
            && let Some((target_panel, target_win)) = Self::find_other_panel_at(
                cx.entity_id(),
                self.own_window,
                source_display,
                screen_pt,
                cx,
            )
        {
            self.clear_drag_transient(None, cx);
            let detached = match drag {
                ActiveTermDrag::Tab(gid) => self.detach_group_for_popout(gid, cx),
                ActiveTermDrag::Pane(pane) => self.detach_pane_for_popout(pane, cx),
            };
            if let Some(detached) = detached {
                let fallback_panel = self
                    .source_panel
                    .clone()
                    .unwrap_or_else(|| cx.weak_entity());
                let fallback_win = self.source_window.unwrap_or(self.own_window);
                cx.defer(move |cx| {
                    let mut detached = Some(detached);
                    let docked = target_win
                        .update(cx, |_, w, cx| {
                            if let Some(d) = detached.take() {
                                target_panel.update(cx, |p, cx| p.dock_back(d, w, cx));
                                w.activate_window();
                            }
                        })
                        .is_ok();
                    if !docked
                        && let Some(d) = detached.take()
                        && let Some(panel) = fallback_panel.upgrade()
                    {
                        let _ = fallback_win.update(cx, |_, w, cx| {
                            panel.update(cx, |p, cx| p.dock_back(d, w, cx));
                        });
                    }
                });
            }
            return;
        }
        if reorder::is_outside_viewport(pos, window.viewport_size(), reorder::TEAR_OUT_MARGIN)
            && !self.is_sole_popout_pane()
        {
            match drag {
                ActiveTermDrag::Tab(gid) => self.pop_out_group_at(gid, Some(screen_pt), window, cx),
                ActiveTermDrag::Pane(pane) => {
                    self.pop_out_pane_at(pane, Some(screen_pt), window, cx)
                }
            }
            return;
        }
        self.cancel_drag_state(window, cx);
    }

    /// Pops the currently active terminal tab out into its own window.
    pub fn pop_out_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(gid) = self.tabs.active {
            self.pop_out_group(gid, window, cx);
        }
    }

    /// Pops the currently focused terminal pane out into its own window.
    pub fn pop_out_focused_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_group().map(|g| g.focused) {
            self.pop_out_pane(pane, window, cx);
        }
    }

    /// Detaches the currently focused split pane into its own tab beside the current tab.
    pub fn move_focused_pane_to_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self
            .active_group()
            .filter(|g| g.panes.len() > 1)
            .map(|g| g.focused)
        {
            self.detach_pane_to_new_group(pane, window, cx);
        }
    }

    /// The panel for a workspace: the Core, Settings and theme are the app's, and a new terminal
    /// starts in the project's worktree.
    pub fn for_workspace(ctx: &PanelContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A per-window panel is given no project: the workspace's is the one open now.
        let project = ctx.project.clone().or_else(|| {
            let ws = ctx.workspace.upgrade()?;
            ws.read(cx).project().cloned()
        });
        let root = project
            .as_ref()
            .map(|p| p.read(cx).root().to_path_buf())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_default();
        let (config, theme) = (
            config_from(Settings::get(cx), cx.app_theme()),
            theme_from(Settings::get(cx), cx.app_theme()),
        );
        let mut this = Self::new(gitviber_ui::core(cx), root, config, theme, window, cx);
        this.home = project.is_none().then(|| this.root.clone());
        this.recent = recent_projects(cx).to_vec();
        let mut subscriptions = vec![
            cx.observe_global::<Settings>(|this, cx| this.sync_look(cx)),
            cx.observe_global::<AppTheme>(|this, cx| this.sync_look(cx)),
            // A worktree's color picked: its tabs take it.
            cx.observe_global::<gitviber_refs::store::Saved>(|_, cx| cx.notify()),
            cx.observe_global::<gitviber_ui::UiState>(|this, cx| {
                if recent_projects(cx) != this.recent.as_slice() {
                    this.recent = recent_projects(cx).to_vec();
                    cx.notify();
                }
            }),
        ];
        let mut open = false;
        if let Some(ws) = ctx.workspace.upgrade() {
            open = ws.read(cx).is_open(Slot::Bottom);
            this.maximized = ws.read(cx).terminal_maximized();
            subscriptions.push(cx.subscribe_in(
                &ws,
                window,
                |this, ws, event: &WorkspaceEvent, window, cx| {
                    this.on_workspace(ws, event, window, cx)
                },
            ));
        }
        let worktrees = gitviber_refs::worktrees::WorktreeEvents::global(cx);
        subscriptions.push(
            cx.subscribe_in(&worktrees, window, |this, _, event, window, cx| {
                // The window it was asked in.
                let here = window.window_handle();
                if cx.active_window().is_none_or(|w| w == here) {
                    this.on_worktree(event, window, cx);
                }
            }),
        );
        let me = cx.entity().downgrade();
        LivePanels::register(me, window.window_handle(), false, cx);
        cx.on_release(|_, cx| LivePanels::prune_and_notify(cx))
            .detach();
        if gitviber_ui::has_core(cx) {
            let events = gitviber_ui::CoreEvents::global(cx);
            subscriptions.push(cx.subscribe_in(&events, window, |this, _, e, window, cx| {
                this.on_core_event(e, window, cx)
            }));
        }
        subscriptions.push(cx.on_app_quit(|this, cx| {
            // Leaving by our own quit, `save_before_quit` saved them while their shells ran.
            if !gitviber_ui::windows::is_quitting(cx) {
                this.save_at_quit(cx);
            }
            async {}
        }));
        let project = project
            .as_ref()
            .map_or_else(Vec::new, |p| this.watch(p, window, cx));
        this.bound = Some(Bound {
            workspace: ctx.workspace.clone(),
            _project: project,
            _subscriptions: subscriptions,
        });
        this.restore(cx);
        // Shown for the first time: with a terminal in it, as ⌘J opens one.
        if open {
            cx.defer_in(window, |this, window, cx| {
                if !this.has_terminals() {
                    this.new_terminal(window, cx);
                }
            });
        }
        this
    }

    fn watch(
        &mut self,
        project: &Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let repo = gitviber_refs::RepoState::get(project, cx);
        vec![
            cx.subscribe_in(
                project,
                window,
                |this, project, event: &ProjectEvent, _, cx| match event {
                    ProjectEvent::Switched { to, .. } => this.set_worktree(to.clone(), cx),
                    ProjectEvent::Opened => {
                        let root = project.read(cx).root().to_path_buf();
                        this.set_worktree(root, cx);
                    }
                    ProjectEvent::RepoChanged(_) => this.update_links(cx),
                    _ => {}
                },
            ),
            // The repo's worktrees land after RepoChanged; tab labels, colors and the
            // worktree menu are drawn from them.
            cx.observe(&repo, |this, _, cx| {
                this.update_links(cx);
                cx.notify();
            }),
        ]
    }

    fn on_workspace(
        &mut self,
        ws: &Entity<Workspace>,
        event: &WorkspaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorkspaceEvent::ProjectChanged => {
                let project = ws.read(cx).project().cloned();
                if let Some(p) = &project {
                    let root = p.read(cx).root().to_path_buf();
                    self.set_worktree(root, cx);
                    if let Some(home) = self.home.take() {
                        let open = ws.read(cx).is_open(Slot::Bottom);
                        self.leave_home(home, open, window, cx);
                    }
                } else {
                    self.worktrees.clear();
                    self.update_links(cx);
                }
                let sub = project
                    .as_ref()
                    .map_or_else(Vec::new, |p| self.watch(p, window, cx));
                if let Some(b) = self.bound.as_mut() {
                    b._project = sub;
                }
            }
            WorkspaceEvent::LayoutChanged => {
                let (open, maximized) = {
                    let ws = ws.read(cx);
                    (ws.is_open(Slot::Bottom), ws.terminal_maximized())
                };
                self.maximized = maximized;
                if open && !self.has_terminals() {
                    self.new_terminal(window, cx);
                }
                cx.notify();
            }
            WorkspaceEvent::TabsChanged => {}
        }
    }

    /// The first project opened: when the window's only terminals are untouched ones started in
    /// the home folder before it (a launch draws one before its project is there), they give way
    /// to one in the project.
    fn leave_home(
        &mut self,
        home: PathBuf,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if home == self.root {
            return;
        }
        let untouched = self.panes.values().all(|s| {
            let p = s.view.read(cx);
            p.cwd() == home && !p.was_used() && !p.session.busy()
        });
        if untouched && self.has_terminals() {
            self.close_all(cx);
            self.save_soon(cx);
        }
        if open && !self.has_terminals() {
            self.new_terminal(window, cx);
        }
    }

    fn on_worktree(
        &mut self,
        event: &gitviber_refs::worktrees::WorktreeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gitviber_refs::worktrees::WorktreeEvent;
        let (path, run) = match event {
            WorktreeEvent::Created { command: None, .. } => return,
            // An empty Run field still asks for the terminal: its Enter alone drew a second
            // prompt.
            WorktreeEvent::Created {
                path,
                command: Some(c),
            } => (path, (!c.is_empty()).then(|| format!("{c}\r"))),
            WorktreeEvent::OpenTerminal { path } => (path, None),
            WorktreeEvent::ResumeConversation { path } => {
                return self.ask_conversation(PathBuf::from(path), window, cx);
            }
        };
        let path = PathBuf::from(path);
        self.open_terminal(path.clone(), run, window, cx);
        if let Some(ws) = self.workspace() {
            ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
        }
        self.focus_active(window, cx);
    }

    /// Terminals whose shell runs in `dir` or below it, which removing it would end.
    fn running_in(&self, dir: &Path, cx: &App) -> usize {
        self.panes
            .values()
            .filter(|s| {
                let p = s.view.read(cx);
                !p.has_exited() && p.cwd().starts_with(dir)
            })
            .count()
    }

    fn sync_look(&mut self, cx: &mut Context<Self>) {
        let (config, theme) = (
            config_from(Settings::get(cx), cx.app_theme()),
            theme_from(Settings::get(cx), cx.app_theme()),
        );
        self.set_config(config, cx);
        self.set_theme(theme, cx);
    }

    fn workspace(&self) -> Option<Entity<Workspace>> {
        self.bound.as_ref()?.workspace.upgrade()
    }

    /// What links resolve against: the open worktree, the repo's others, its state on disk, and
    /// origin's GitHub page.
    fn link_site(&self, cx: &App) -> LinkSite {
        let project = self
            .workspace()
            .and_then(|ws| ws.read(cx).project().cloned());
        let repo = project
            .as_ref()
            .and_then(|p| gitviber_refs::RepoState::existing(p, cx));
        let mut worktrees: Vec<String> = self
            .worktrees
            .iter()
            .map(|w| w.path.to_string_lossy().into_owned())
            .collect();
        let mut repos = vec![];
        if let Some(repo) = &repo {
            let repo = repo.read(cx);
            worktrees.extend(repo.worktrees.iter().map(|w| w.path.clone()));
            repos.extend(
                repo.status
                    .as_ref()
                    .and_then(|s| s.web_url.clone().flatten()),
            );
        }
        let root = if self.bound.is_some() && project.is_none() {
            String::new()
        } else {
            self.root.to_string_lossy().into_owned()
        };
        LinkSite {
            root,
            worktrees: Arc::new(worktrees),
            revision: project.map_or(0, |p| p.read(cx).revision()),
            repos,
        }
    }

    /// The repo's worktrees a terminal can open in, with their branches; empty until refs has
    /// listed them.
    fn repo_worktrees(&self, cx: &App) -> Vec<WorktreeInfo> {
        let mut out: Vec<WorktreeInfo> = self.worktrees.clone();
        if let Some(repo) = self
            .workspace()
            .and_then(|ws| ws.read(cx).project().cloned())
            .and_then(|p| gitviber_refs::RepoState::existing(&p, cx))
        {
            for w in gitviber_refs::worktrees::list(&repo.read(cx).worktrees) {
                let path = PathBuf::from(&w.path);
                if !w.bare && !w.prunable && !out.iter().any(|o| o.path == path) {
                    out.push(WorktreeInfo {
                        path,
                        branch: w.branch,
                    });
                }
            }
        }
        out
    }

    /// The repo's other worktrees, for the ▾ menu.
    fn other_worktrees(&self, cx: &App) -> Vec<WorktreeInfo> {
        let mut out = self.repo_worktrees(cx);
        out.retain(|w| w.path != self.root);
        out
    }

    /// Invalidates cached outside-folder metadata for `gid` and re-reads if needed.
    fn refresh_outside_for(&mut self, gid: u64, cx: &mut Context<Self>) {
        self.outside.remove(&gid);
        self.outside_reads.remove(&gid);
        let listed = self.worktrees.clone();
        self.read_outside(&listed, cx);
    }

    /// Reads each tab outside `listed` once per stay there: a tab that came back in is read
    /// again when it leaves, as its branch may have moved meanwhile.
    fn read_outside(&mut self, listed: &[WorktreeInfo], cx: &mut Context<Self>) {
        // Worktrees not listed yet: every tab would look outside, so only forget closed tabs.
        if listed.is_empty() {
            let live: std::collections::HashSet<u64> =
                self.tabs.groups.iter().map(|g| g.id).collect();
            self.outside.retain(|id, _| live.contains(id));
            self.outside_reads.retain(|id, _| live.contains(id));
            return;
        }
        let now: Vec<(u64, PathBuf)> = self
            .tabs
            .groups
            .iter()
            .filter_map(|g| {
                Some((
                    g.id,
                    self.panes
                        .get(&g.panes[0])?
                        .view
                        .read(cx)
                        .cwd()
                        .to_path_buf(),
                ))
            })
            .filter(|(_, cwd)| !listed.iter().any(|w| &w.path == cwd))
            .collect();
        self.outside
            .retain(|id, _| now.iter().any(|(g, _)| g == id));
        self.outside_reads
            .retain(|id, _| now.iter().any(|(g, _)| g == id));
        let new: Vec<(u64, PathBuf)> = now
            .into_iter()
            .filter(|(g, _)| !self.outside.contains_key(g))
            .collect();
        for (gid, cwd) in new {
            self.outside.insert(gid, FolderRepo::default());
            let core = self.core.clone();
            let path = cwd.to_string_lossy().into_owned();
            let read = cx.spawn(async move |this, cx| {
                let read = cx
                    .background_spawn(async move {
                        gitviber_core::api::repo::folder_repo(&core, path).unwrap_or_default()
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.outside_reads.remove(&gid);
                    if let Some(slot) = this.outside.get_mut(&gid)
                        && read != FolderRepo::default()
                    {
                        *slot = read;
                        cx.notify();
                    }
                });
            });
            self.outside_reads.insert(gid, read);
        }
    }

    /// The open project's main worktree (its root before refs has listed it).
    fn project_main(&self, cx: &App) -> Option<PathBuf> {
        let p = self.workspace()?.read(cx).project()?.read(cx);
        Some(p.main_worktree().unwrap_or(p.root()).to_path_buf())
    }

    /// The saved projects other than this one: a terminal there leaves the window on this one.
    fn other_projects(&self, cx: &App) -> Vec<String> {
        let main = self.project_main(cx).unwrap_or_else(|| self.root.clone());
        self.recent
            .iter()
            .filter(|p| Path::new(p) != main)
            .cloned()
            .collect()
    }

    /// What the tabs' labels and colors come from, read once for the whole strip.
    fn strip_look(&self, listed: Vec<WorktreeInfo>, cx: &mut App) -> StripLook {
        use gitviber_refs::worktrees::worktree_hues;
        let picked = gitviber_refs::store::colors(cx);
        let list: Vec<(String, bool)> = self
            .workspace()
            .and_then(|ws| ws.read(cx).project().cloned())
            .and_then(|p| gitviber_refs::RepoState::existing(&p, cx))
            .map(|r| {
                gitviber_refs::worktrees::list(&r.read(cx).worktrees)
                    .into_iter()
                    .map(|w| (w.path, w.main))
                    .collect()
            })
            .unwrap_or_default();
        StripLook {
            listed,
            hues: worktree_hues(&list, &picked),
            picked,
        }
    }

    /// A tab's color: its worktree's, as the picker shows it (picked, else its name's); a tab
    /// in another repo's `main` worktree or outside any only one picked for its folder.
    fn tab_hue(&self, cwd: &Path, main: bool, look: &StripLook, cx: &App) -> Option<gpui::Hsla> {
        use gitviber_refs::worktrees::{hue_color, worktree_hue};
        let key = cwd.to_string_lossy().into_owned();
        let hue = match look.hues.get(&key) {
            Some(h) => *h,
            None => worktree_hue(&key, main, &look.picked),
        };
        let t = cx.try_global::<AppTheme>()?;
        hue.map(|h| hue_color(h, t.tint_l, t.tint_c, 1.))
    }

    fn update_links(&mut self, cx: &mut Context<Self>) {
        let site = self.link_site(cx);
        if self.link_ctx.as_ref().is_some_and(|c| c.site == site) {
            return;
        }
        let ctx = Rc::new(LinkCtx {
            site,
            cache: self.link_cache.clone(),
        });
        self.link_ctx = Some(ctx.clone());
        for slot in self.panes.values() {
            slot.view
                .update(cx, |p, cx| p.set_links(Some(ctx.clone()), cx));
        }
    }

    /// The worktree new terminals start in and links resolve against. Every tab stays as it is:
    /// they're the window's, not a worktree's.
    pub fn set_worktree(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if root == self.root {
            return;
        }
        self.root = root;
        self.update_links(cx);
        cx.notify();
    }

    pub fn worktree(&self) -> &Path {
        &self.root
    }

    /// The worktrees offered in the toolbar's menu.
    pub fn set_worktrees(&mut self, worktrees: Vec<WorktreeInfo>, cx: &mut Context<Self>) {
        self.worktrees = worktrees;
        cx.notify();
    }

    pub fn set_config(&mut self, config: TerminalConfig, cx: &mut Context<Self>) {
        if config == self.config {
            return;
        }
        if config.swipe != self.config.swipe {
            self.swipe.reset();
        }
        self.config = config.clone();
        for slot in self.panes.values() {
            slot.view
                .update(cx, |p, cx| p.set_config(config.clone(), cx));
        }
        self.apply_dims(cx);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        if theme == self.theme {
            return;
        }
        self.theme = theme.clone();
        for slot in self.panes.values() {
            slot.view.update(cx, |p, cx| p.set_theme(theme.clone(), cx));
        }
        cx.notify();
    }

    pub fn is_maximized(&self) -> bool {
        self.maximized
    }

    pub fn has_terminals(&self) -> bool {
        !self.tabs.groups.is_empty()
    }

    /// Terminals started in `dir` or below it.
    pub fn terminals_in(&self, dir: &Path, cx: &App) -> usize {
        self.panes
            .values()
            .filter(|s| s.view.read(cx).cwd().starts_with(dir))
            .count()
    }

    /// Every pane, for what reads them (links, agents).
    pub fn panes(&self) -> impl Iterator<Item = &Entity<TerminalPane>> {
        self.panes.values().map(|s| &s.view)
    }

    fn active_group(&self) -> Option<&Group> {
        self.tabs
            .groups
            .iter()
            .find(|g| Some(g.id) == self.tabs.active)
    }

    /// The focused pane of the open tab.
    pub fn active_pane(&self) -> Option<Entity<TerminalPane>> {
        let g = self.active_group()?;
        self.panes.get(&g.focused).map(|s| s.view.clone())
    }

    fn make_pane(
        &mut self,
        cwd: PathBuf,
        folder: Option<PathBuf>,
        run: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let id = fresh_id();
        let view = new_pane(
            id,
            self.core.clone(),
            cwd,
            folder,
            run,
            self.config.clone(),
            self.theme.clone(),
            window,
            cx,
        );
        let events = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &PaneEvent, window, cx| this.on_pane_event(id, event, window, cx),
        );
        self.update_links(cx);
        let links = self.link_ctx.clone();
        view.update(cx, |p, cx| p.set_links(links, cx));
        self.panes.insert(
            id,
            PaneSlot {
                view,
                name: None,
                rang: false,
                told: false,
                agent: None,
                resume: None,
                in_band: false,
                pending_state: None,
                asked: None,
                since: attention::now_secs(),
                avatar: None,
                history_file: None,
                history_saved: false,
                serialized_at: 0,
                _events: events,
            },
        );
        self.save_soon(cx);
        id
    }

    /// A new tab in `cwd` (any folder), shown and focused; `run` is typed at its first prompt.
    pub fn open_terminal(
        &mut self,
        cwd: PathBuf,
        run: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.make_pane(cwd, None, run, window, cx);
        let gid = fresh_id();
        self.tabs.groups.push(Group {
            id: gid,
            name: None,
            panes: vec![id],
            layout: Layout::Pane(id),
            focused: id,
            zoomed: false,
        });
        self.divider = None;
        self.tabs.active = Some(gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    pub fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.open_terminal(root, None, window, cx);
    }

    /// Asks for a folder and opens a terminal there, the window staying on this worktree.
    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("New Terminal".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(dir) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.open_terminal(dir, None, window, cx)
                });
            }
        })
        .detach();
    }

    /// A pane right of or below `at` (the focused one), where its shell is now, in the same worktree.
    pub fn split(
        &mut self,
        dir: Dir,
        at: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_running(dir, at, None, window, cx);
    }

    /// `split`, with `run` typed at the new shell's first prompt.
    pub fn split_running(
        &mut self,
        dir: Dir,
        at: Option<PaneId>,
        run: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(g) = self.active_group() else { return };
        let from = at.unwrap_or(g.focused);
        let Some(slot) = self.panes.get(&from) else {
            return;
        };
        let (cwd, folder) = {
            let p = slot.view.read(cx);
            let now = p
                .session
                .cwd()
                .map(PathBuf::from)
                .unwrap_or_else(|| p.dir().to_path_buf());
            (p.cwd().to_path_buf(), Some(now))
        };
        let id = self.make_pane(cwd, folder, run, window, cx);
        let Some(g) = self
            .tabs
            .groups
            .iter_mut()
            .find(|g| g.panes.contains(&from))
        else {
            return;
        };
        let i = g.panes.iter().position(|&p| p == from).unwrap_or(0);
        g.panes.insert(i + 1, id);
        g.layout = layout::split_pane(&g.layout, from, id, dir);
        g.focused = id;
        // A zoomed pane's split shows the two side by side.
        g.zoomed = false;
        let gid = g.id;
        self.divider = None;
        self.tabs.active = Some(gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Closes `id`: its shell goes, and the memory with it.
    fn close_pane(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        match self.take_pane(id, window, cx) {
            Some(slot) => Self::end_pane(slot, cx),
            // Its shell ended while it was kept for Undo: nothing to bring back.
            None => self.end_closed_if(id, cx),
        }
    }

    fn end_pane(slot: PaneSlot, cx: &mut Context<Self>) {
        slot.view.update(cx, |p, _| p.session.close());
        drop(slot);
        Self::release_memory_soon(cx);
    }

    /// Takes `id` out of its tab, its shell still running: what's shown moves on as for a close.
    fn take_pane(
        &mut self,
        id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneSlot> {
        let slot = self.panes.remove(&id)?;
        self.swipe.reset();
        let had_focus = window.focused(cx).is_some();
        // What goes with the pane: keys in any of it move on once the close is done.
        let mut going = vec![slot.view.read(cx).focus_handle(cx)];
        if let Some(f) = self.find.as_ref().filter(|f| f.pane == Some(id)) {
            going.push(f.input.focus_handle(cx));
            self.close_find_bar(cx);
        }
        self.divider = None;
        let mut last = false;
        if let Some(gi) = self.tabs.groups.iter().position(|g| g.panes.contains(&id)) {
            let g = &mut self.tabs.groups[gi];
            let was_focused = g.focused == id;
            let i = g.panes.iter().position(|&p| p == id).unwrap_or(0);
            g.panes.retain(|&p| p != id);
            match layout::remove_pane(&g.layout, id) {
                Some(l) => {
                    g.layout = l;
                    if was_focused {
                        g.focused = g.panes[i.min(g.panes.len() - 1)];
                    }
                    if g.zoomed && (was_focused || g.panes.len() <= 1) {
                        g.zoomed = false;
                    }
                }
                None => {
                    let removed = self.tabs.groups.remove(gi);
                    self.outside.remove(&removed.id);
                    self.outside_reads.remove(&removed.id);
                    if self
                        .tabs
                        .active
                        .is_some_and(|a| !self.tabs.groups.iter().any(|g| g.id == a))
                    {
                        self.tabs.active = self
                            .tabs
                            .groups
                            .get(gi.min(self.tabs.groups.len().saturating_sub(1)))
                            .map(|g| g.id);
                    }
                    last = self.tabs.groups.is_empty();
                }
            }
        }
        // A name being typed for the pane, or for its tab that went with it.
        let renamed_gone = self.rename.as_ref().is_some_and(|r| match r.target {
            RenameTarget::Pane(p) => p == id,
            RenameTarget::Tab(gid) => !self.tabs.groups.iter().any(|g| g.id == gid),
        });
        if renamed_gone && let Some(r) = self.rename.take() {
            going.push(r.input.focus_handle(cx));
        }
        self.apply_dims(cx);
        attention::agents_changed(cx);
        self.save_soon(cx);
        if last {
            self.set_maximized(false, cx);
            if self.source_window.is_none()
                && let Some(ws) = self.workspace()
            {
                ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, false, cx));
            }
            if self.source_window.is_some() {
                self.forget_saved_window(cx);
            }
            cx.emit(PanelEvent::Empty);
        }
        // Only keys the close took away move on, once a menu that killed it has put its focus
        // back: a shell exiting in the background leaves the commit box alone, ⌫ on the tabs
        // stays on them.
        cx.defer_in(window, move |this, window, cx| {
            let lost = match window.focused(cx) {
                None => had_focus,
                Some(_) => {
                    going.iter().any(|f| f.contains_focused(window, cx))
                        || (last && this.focus.contains_focused(window, cx))
                }
            };
            if !lost {
                return;
            }
            if last {
                if this.source_window.is_none()
                    && let Some(ws) = this.workspace()
                {
                    ws.update(cx, |ws, cx| ws.focus_center(window, cx));
                }
            } else {
                this.focus_active(window, cx);
            }
        });
        cx.notify();
        Some(slot)
    }

    /// Once the closed terminal's reader thread has let go of it (its next read at the latest).
    fn release_memory_soon(cx: &mut Context<Self>) {
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            crate::session::release_freed_memory();
        })
        .detach();
    }

    /// Closes `ids`, asking first when one of them runs a command (an agent, a dev server), never
    /// for a shell at its prompt. `what` names them in the question.
    fn kill(
        &mut self,
        ids: Vec<PaneId>,
        what: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.killing || ids.is_empty() {
            return;
        }
        let busy = ids
            .iter()
            .filter(|id| {
                self.panes
                    .get(id)
                    .is_some_and(|s| s.view.read(cx).session.busy())
            })
            .count();
        if busy == 0 {
            // One terminal can be taken back; several at once were meant.
            if let [id] = ids[..] {
                self.close_keeping(id, window, cx);
            } else {
                for id in ids {
                    self.close_pane(id, window, cx);
                }
            }
            return;
        }
        self.killing = true;
        let commands = if busy == 1 {
            "1 command is".to_string()
        } else {
            format!("{busy} commands are")
        };
        // A tab holding several is still one thing.
        let inside = if what.ends_with("terminals") {
            "them"
        } else {
            "it"
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Close {what}?"),
            Some(&format!(
                "{commands} still running in {inside} and will stop."
            )),
            &["Close", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let close = answer.await.ok() == Some(0);
            let _ = this.update_in(cx, |this, window, cx| {
                this.killing = false;
                if close {
                    for id in ids {
                        this.close_pane(id, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn close_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(g) = self.active_group() {
            let id = g.focused;
            self.kill(vec![id], "this terminal", window, cx);
        }
    }

    fn close_group(&mut self, gid: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.swipe.reset();
        let ids = self
            .tabs
            .groups
            .iter()
            .find(|g| g.id == gid)
            .map(|g| g.panes.clone())
            .unwrap_or_default();
        let what = if ids.len() == 1 {
            "this terminal"
        } else {
            "this tab"
        };
        self.kill(ids, what, window, cx);
    }

    /// Kills the tab at `index`, asking first as ⌘W does.
    pub fn close_tab_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(gid) = self.tabs.groups.get(index).map(|g| g.id) {
            self.close_group(gid, window, cx);
        }
    }

    fn close_other_groups(&mut self, gid: u64, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self
            .tabs
            .groups
            .iter()
            .filter(|g| g.id != gid)
            .flat_map(|g| g.panes.clone())
            .collect::<Vec<_>>();
        let what = if ids.len() == 1 {
            "the other terminal"
        } else {
            "the other terminals"
        };
        self.kill(ids, what, window, cx);
    }

    /// Kills every pane in this panel, asking first if any command or agent is still running.
    pub(super) fn kill_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<PaneId> = self.panes.keys().copied().collect();
        let what = if ids.len() == 1 {
            "this terminal"
        } else {
            "these terminals"
        };
        self.kill(ids, what, window, cx);
    }

    /// Ends every terminal: the workspace closed.
    pub fn close_all(&mut self, cx: &mut Context<Self>) {
        self.end_closed(cx);
        for (_, slot) in self.panes.drain() {
            slot.view.update(cx, |p, _| p.session.close());
        }
        Self::release_memory_soon(cx);
        self.tabs = TabSet::default();
        self.divider = None;
        self.swipe.reset();
        self.find = None;
        self.rename = None;
        self.forget_saved_window(cx);
        attention::agents_changed(cx);
        cx.notify();
    }

    fn on_pane_event(
        &mut self,
        id: PaneId,
        event: &PaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Leaving: the last save is made and the app ends the shells itself, with its event
        // loop still running when macOS asked it to end. Their exits aren't panes being closed,
        // nor is anything else they do on the way the user's.
        if gitviber_ui::windows::is_quitting(cx) {
            return;
        }
        match event {
            PaneEvent::Exited { quick: false } => self.close_pane(id, window, cx),
            PaneEvent::Focused => {
                self.update_links(cx);
                self.looked_at(id, cx);
                self.focus_pane(id, cx);
            }
            PaneEvent::Bell => {
                self.needs_you(id, None, None, cx);
                cx.emit(PanelEvent::Bell { pane: id });
            }
            PaneEvent::Attention(note) => self.needs_you(id, Some(note.clone()), None, cx),
            PaneEvent::AgentStatus(state) => self.agent_reported(id, *state, cx),
            PaneEvent::CommandEnded(end) => {
                self.command_ended(id, end, window, cx);
                cx.emit(PanelEvent::CommandEnded {
                    pane: id,
                    end: end.clone(),
                });
            }
            PaneEvent::Output => self.save_soon(cx),
            PaneEvent::Prompt => {
                self.agent_prompted(id, cx);
                cx.notify();
            }
            PaneEvent::FontStep(dir) => self.step_font(*dir, cx),
            PaneEvent::OpenLink(target) => {
                if let Some(ws) = self.workspace() {
                    let weak_ws = ws.downgrade();
                    if let Some(main_win) = self.source_window {
                        let target = target.clone();
                        if let Ok(task) = main_win.update(cx, |_, main_window, cx| {
                            main_window.activate_window();
                            crate::follow::follow(target, &weak_ws, main_window, cx)
                        }) {
                            self.follow = task;
                        }
                    } else {
                        self.follow = crate::follow::follow(target.clone(), &weak_ws, window, cx);
                    }
                }
            }
            PaneEvent::Copied(text) => gitviber_ui::workspace::Toast::success(text.clone())
                .title("Copied")
                .show(window, cx),
            PaneEvent::FindChanged => {
                if let Some(f) = self.find.as_mut().filter(|f| f.pane == Some(id)) {
                    if let Some(slot) = self.panes.get(&id) {
                        f.result = Ok(slot.view.read(cx).find_result());
                    }
                    cx.notify();
                }
            }
            PaneEvent::TitleChanged | PaneEvent::Exited { quick: true } => cx.notify(),
        }
    }

    /// Makes `id` its tab's focused pane, and its tab the open one.
    fn focus_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if let Some(slot) = self.panes.get_mut(&id) {
            slot.rang = false;
        }
        let Some(g) = self.tabs.groups.iter_mut().find(|g| g.panes.contains(&id)) else {
            return;
        };
        let changed = g.focused != id || self.tabs.active != Some(g.id);
        g.focused = id;
        self.tabs.active = Some(g.id);
        if changed {
            self.apply_dims(cx);
            cx.notify();
        }
    }

    /// The panes of a split other than the focused one fade by the setting.
    fn apply_dims(&self, cx: &mut Context<Self>) {
        let dim = self.config.inactive_dim / 100.;
        for g in &self.tabs.groups {
            for &id in &g.panes {
                let d = if g.panes.len() > 1 && id != g.focused {
                    dim
                } else {
                    0.
                };
                if let Some(slot) = self.panes.get(&id) {
                    slot.view.update(cx, |p, cx| {
                        if p.dim != d {
                            p.dim = d;
                            cx.notify();
                        }
                    });
                }
            }
        }
    }

    /// Keys to the open tab's focused pane.
    pub fn focus_active(&self, window: &mut Window, cx: &mut App) {
        match self.active_pane() {
            Some(p) => {
                let focus = p.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            None => window.focus(&self.focus, cx),
        }
    }

    fn activate_group(&mut self, gid: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.strip_open.show_again();
        self.divider = None;
        self.tabs.active = Some(gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Keys to the tab strip (terminal.focusTabs): from a pane Tab is the shell's. Again from
    /// the strip, back into the terminal. Not `focus_back`: the chord is bound only inside the
    /// terminal, so the active pane is where focus came from.
    pub fn focus_strip(&self, window: &mut Window, cx: &mut App) {
        if self.strip_focus.is_focused(window) {
            return self.focus_active(window, cx);
        }
        if !self.tabs.groups.is_empty() {
            window.focus(&self.strip_focus, cx);
        }
    }

    /// Keys on the focused tab strip: ←/→ (Home/End) open another tab and stay on the strip, ↵,
    /// Space or Esc go into the terminal, ⌫ kills it (⌘W too, as tab.close). ⌥←/⌥→ are
    /// tab.moveLeft/moveRight (`move_group`).
    fn strip_key(&mut self, e: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Its binding is the panes' own: on the strip, its chord (as bound now) goes back in.
        let again = cx
            .all_bindings_for_input(std::slice::from_ref(&e.keystroke))
            .iter()
            .any(|b| b.action().partial_eq(&terminal::FocusTabs));
        if again && self.strip_focus.is_focused(window) {
            self.focus_active(window, cx);
            return cx.stop_propagation();
        }
        // A tab's name field has its own keys (a space is typed).
        if !self.strip_focus.is_focused(window)
            || e.keystroke.modifiers.modified()
            || self.tabs.groups.is_empty()
        {
            return;
        }
        let ids: Vec<u64> = self.tabs.groups.iter().map(|g| g.id).collect();
        let at = ids
            .iter()
            .position(|id| Some(*id) == self.tabs.active)
            .unwrap_or(0);
        let last = ids.len() - 1;
        match e.keystroke.key.as_str() {
            "left" | "right" | "home" | "end" => {
                let to = match e.keystroke.key.as_str() {
                    "left" => at.saturating_sub(1),
                    "right" => (at + 1).min(last),
                    "home" => 0,
                    _ => last,
                };
                self.tabs.active = Some(ids[to]);
                self.apply_dims(cx);
                cx.notify();
            }
            "enter" => self.start_rename(RenameTarget::Tab(ids[at]), window, cx),
            "space" | "escape" => self.focus_active(window, cx),
            "backspace" | "delete" => self.close_group(ids[at], window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn step_group(&mut self, dir: i32, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.groups.len();
        if n < 2 {
            return;
        }
        let at = self
            .tabs
            .groups
            .iter()
            .position(|g| Some(g.id) == self.tabs.active)
            .unwrap_or(0);
        let gid = self.tabs.groups[(at as i64 + dir as i64).rem_euclid(n as i64) as usize].id;
        self.activate_group(gid, window, cx);
    }

    /// ⌘1–⌘9 pick the terminal's tabs; a tab number's other keys (the VS Code preset's ⌃1) go on
    /// to the code area's.
    fn go_group(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if !gitviber_ui::keymap::for_focused_tabs() {
            return cx.propagate();
        }
        let g = match index {
            Some(i) => self.tabs.groups.get(i),
            None => self.tabs.groups.last(),
        };
        if let Some(gid) = g.map(|g| g.id) {
            self.activate_group(gid, window, cx);
        }
    }

    /// The pane the keys moved to shows its number a moment.
    fn show_switch(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(700))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.flash = None;
                cx.notify();
            });
        });
        self.flash = Some((id, task));
    }

    fn step_pane(&mut self, dir: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.active_group() else { return };
        let Some(id) = layout::step_in(&layout::pane_order(&g.layout), g.focused, dir) else {
            return;
        };
        self.focus_pane(id, cx);
        self.focus_active(window, cx);
        self.show_switch(id, cx);
    }

    fn focus_toward(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.active_group() else { return };
        // As drawn: a pane's least size can outweigh its share.
        let rects: Vec<(PaneId, Rect)> = g
            .panes
            .iter()
            .filter_map(|&id| {
                let m = self.panes.get(&id)?.view.read(cx).metrics?;
                let b = m.bounds;
                Some((
                    id,
                    Rect {
                        x: f32::from(b.origin.x) as f64,
                        y: f32::from(b.origin.y) as f64,
                        width: f32::from(b.size.width) as f64,
                        height: f32::from(b.size.height) as f64,
                    },
                ))
            })
            .collect();
        let Some(id) = layout::neighbor(&rects, g.focused, dir) else {
            return;
        };
        self.focus_pane(id, cx);
        self.focus_active(window, cx);
        self.show_switch(id, cx);
    }

    fn set_maximized(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.source_window.is_some() {
            return;
        }
        if let Some(ws) = self.workspace() {
            ws.update(cx, |ws, cx| {
                if ws.terminal_maximized() != on {
                    ws.set_terminal_maximized(on, cx);
                }
            });
        }
        if self.maximized != on {
            self.maximized = on;
            self.divider = None;
            cx.emit(PanelEvent::MaximizeChanged(on));
            cx.notify();
        }
    }

    pub fn toggle_maximize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_maximized(!self.maximized, cx);
        self.focus_active(window, cx);
    }

    /// The open tab's focused pane alone, or all of them again.
    pub fn toggle_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.divider = None;
        self.swipe.reset();
        if let Some(g) = self
            .tabs
            .groups
            .iter_mut()
            .find(|g| Some(g.id) == self.tabs.active)
            && g.panes.len() > 1
        {
            g.zoomed = !g.zoomed;
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn step_font(&mut self, dir: i32, cx: &mut Context<Self>) {
        let size = self.config.stepped_font(dir);
        if self.bound.is_some() {
            // The theme resolves it from Settings; sync_look brings it back here.
            Settings::update(cx, |s| s.terminal_font_size = size);
            cx.emit(PanelEvent::FontSize(size));
            return;
        }
        if size != self.config.font_size {
            let config = TerminalConfig {
                font_size: size,
                ..self.config.clone()
            };
            self.set_config(config, cx);
            cx.emit(PanelEvent::FontSize(size));
        }
    }

    fn equalize(&mut self, gid: u64, path: Option<Vec<usize>>, cx: &mut Context<Self>) {
        self.divider = None;
        if let Some(g) = self.tabs.groups.iter_mut().find(|g| g.id == gid) {
            g.layout = match &path {
                Some(p) => layout::equalize(&g.layout, p, false),
                None => layout::equalize(&g.layout, &[], true),
            };
        }
        cx.notify();
    }

    fn start_rename(&mut self, target: RenameTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.swipe.reset();
        let current = match target {
            RenameTarget::Pane(id) => self.pane_title(id, cx),
            RenameTarget::Tab(gid) => self.group_title(gid, cx),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                let enter = match event {
                    InputEvent::PressEnter { .. } => true,
                    // A click elsewhere keeps its focus. The window going to the back blurs it
                    // too: the field is still there to come back to.
                    InputEvent::Blur if window.is_window_active() => false,
                    _ => return,
                };
                let name = input.read(cx).value().trim().to_string();
                this.finish_rename(Some(name), cx);
                if enter {
                    this.focus_active(window, cx);
                }
            },
        );
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.rename = Some(Rename {
            target,
            input,
            _events: events,
        });
        cx.notify();
    }

    /// Names the pane or tab; an empty name gives back the program's title or folder's.
    fn finish_rename(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        if let Some(name) = name {
            let shown = match rename.target {
                RenameTarget::Pane(id) => self.pane_title(id, cx),
                RenameTarget::Tab(gid) => self.group_title(gid, cx),
            };
            // Left as it was, the shown title isn't a name the user gave.
            if name != shown {
                let name = (!name.is_empty()).then_some(name);
                match rename.target {
                    RenameTarget::Pane(id) => {
                        if let Some(slot) = self.panes.get_mut(&id) {
                            slot.name = name;
                        }
                    }
                    RenameTarget::Tab(gid) => {
                        if let Some(g) = self.tabs.groups.iter_mut().find(|g| g.id == gid) {
                            g.name = name;
                        }
                    }
                }
                self.save_soon(cx);
            }
        }
        cx.notify();
    }

    /// Read-only snapshot of every live pane across all tab groups in this panel for
    /// [`sessions_sidebar::SessionsSidebar`]. Each split pane is emitted as its own entry so
    /// split AI agents are always visible, searchable, and individually focusable.
    fn session_entries(
        &self,
        weak: &WeakEntity<Self>,
        cx: &App,
    ) -> Vec<sessions_sidebar::SessionEntry> {
        let mut out = Vec::with_capacity(self.panes.len());
        let is_popout = self.source_window.is_some();
        let listed = self.repo_worktrees(cx);
        for (tab, g) in self.tabs.groups.iter().enumerate() {
            let group_len = g.panes.len();
            let active_group = self.tabs.active == Some(g.id);
            // A tab is one card: its first pane says which project it's listed under.
            let tab_dir: Arc<Path> = g
                .panes
                .first()
                .and_then(|id| self.panes.get(id))
                .map_or_else(|| Path::new("").into(), |s| s.view.read(cx).cwd().into());
            for (pane, &pane_id) in g.panes.iter().enumerate() {
                let Some(slot) = self.panes.get(&pane_id) else {
                    continue;
                };
                let pane_view = slot.view.read(cx);
                let cwd = pane_view.cwd();
                let folder = folder_name(cwd);
                let agent_name = slot.agent.as_ref().map(|a| a.name.clone());
                let look = self.look_of_pane(pane_id);
                let title = if let Some(n) = &slot.name {
                    n.clone()
                } else if group_len == 1
                    && let Some(n) = &g.name
                {
                    n.clone()
                } else if let Some(agent) = &agent_name {
                    agent.clone()
                } else if let Some(t) = pane_view.title().filter(|title| {
                    // Shell prompts often repeat the same user@host prefix across every pane.
                    !title
                        .split_once(':')
                        .is_some_and(|(host, _)| host.contains('@') && !host.contains(' '))
                }) {
                    t.to_string()
                } else {
                    folder.clone()
                };
                let state = look.map(|look| match look {
                    crate::agent::Look::Working => "Working",
                    crate::agent::Look::Done => "Done",
                    crate::agent::Look::Needs => "Needs you",
                    crate::agent::Look::Unread
                        if slot
                            .agent
                            .as_ref()
                            .is_some_and(|a| a.state == Some(crate::agent::AgentState::Idle)) =>
                    {
                        "Done"
                    }
                    crate::agent::Look::Unread => "Unread activity",
                });
                // A plain terminal's number; the list adds where it runs.
                let subtitle = if agent_name.is_none() && look.is_none() {
                    terminal_number(tab, pane, group_len)
                } else {
                    String::new()
                };
                let branch = match listed.iter().find(|w| w.path == cwd) {
                    Some(w) => w.branch.clone(),
                    None => (cwd == &*tab_dir)
                        .then(|| self.outside.get(&g.id)?.branch.clone())
                        .flatten(),
                };
                out.push(sessions_sidebar::SessionEntry {
                    panel: weak.clone(),
                    window: self.own_window,
                    group_id: g.id,
                    pane_id,
                    group_len,
                    is_popout,
                    title,
                    subtitle,
                    state,
                    folder,
                    branch,
                    agent_name,
                    avatar: slot.avatar,
                    look,
                    since: slot.since,
                    is_active: active_group && g.focused == pane_id,
                    zoomed: group_len > 1 && g.zoomed && g.focused == pane_id,
                    tab_dir: tab_dir.clone(),
                });
            }
        }
        out
    }

    /// Renames a pane directly from [`sessions_sidebar::SessionsSidebar`]. Mirrors `g.name` when
    /// the pane is alone in its tab so the tab strip and sidebar stay in sync.
    pub(super) fn rename_pane_from_sidebar(
        &mut self,
        pane_id: PaneId,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let custom = (!name.is_empty()).then_some(name);
        if let Some(slot) = self.panes.get_mut(&pane_id) {
            slot.name = custom.clone();
        } else {
            return;
        }
        if let Some(g) = self
            .tabs
            .groups
            .iter_mut()
            .find(|g| g.panes.len() == 1 && g.panes[0] == pane_id)
        {
            g.name = custom;
        }
        self.save_soon(cx);
        cx.notify();
    }

    /// Cycles and persists a pane's companion avatar choice.
    pub(super) fn cycle_pane_avatar(
        &mut self,
        pane_id: PaneId,
        current_index: usize,
        cx: &mut Context<Self>,
    ) {
        let next = ((current_index + 1) % gitviber_ui::avatars::ALL.len()) as u8;
        if let Some(slot) = self.panes.get_mut(&pane_id) {
            slot.avatar = Some(next);
            self.save_soon(cx);
            cx.notify();
        }
    }

    /// Reveals and focuses a specific pane selected in [`sessions_sidebar::SessionsSidebar`]
    /// without opening the main window's bottom dock for popped-out sessions.
    pub(super) fn activate_pane_from_sidebar(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_pane(pane_id, window, cx);
    }

    /// Closes one pane from [`sessions_sidebar::SessionsSidebar`], asking first as every other
    /// close does when a command runs in it.
    pub(super) fn close_from_sidebar(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.kill(vec![pane_id], "this terminal", window, cx);
    }

    /// Splits the pane of a sidebar row, whichever tab it's in.
    pub(super) fn split_from_sidebar(
        &mut self,
        pane_id: PaneId,
        dir: Dir,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_pane(pane_id, window, cx);
        self.split_running(dir, Some(pane_id), None, window, cx);
    }

    /// The row's pane alone in its tab, or, when it is already, all of them again.
    pub(super) fn zoom_from_sidebar(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = !self
            .tabs
            .groups
            .iter()
            .any(|g| g.zoomed && g.focused == pane_id);
        self.reveal_pane(pane_id, window, cx);
        self.divider = None;
        self.swipe.reset();
        if let Some(g) = self
            .tabs
            .groups
            .iter_mut()
            .find(|g| g.panes.contains(&pane_id))
        {
            g.zoomed = on && g.panes.len() > 1;
        }
        cx.notify();
    }

    /// The row's pane out of its split, into a tab of its own.
    pub(super) fn own_tab_from_sidebar(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_here(window, cx);
        self.detach_pane_to_new_group(pane_id, window, cx);
    }

    /// A sidebar row dropped on another: its pane goes beside that one, in that one's tab. A row
    /// of another window's panel stays where it is.
    pub(super) fn drop_from_sidebar(
        &mut self,
        pane_id: PaneId,
        onto: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let of = |id: PaneId| self.tabs.groups.iter().find(|g| g.panes.contains(&id));
        let (Some(from), Some(to)) = (of(pane_id).map(|g| g.id), of(onto).map(|g| g.id)) else {
            return;
        };
        if pane_id == onto {
            return;
        }
        self.show_here(window, cx);
        let target = reorder::PaneDropTarget::Pane(onto, layout::DropSide::Right);
        if from == to {
            self.move_pane_within_group_target(to, pane_id, target, window, cx);
        } else {
            self.move_pane_to_group_target(pane_id, to, Some(target), window, cx);
        }
    }

    /// Opens a fresh terminal session from [`sessions_sidebar::SessionsSidebar`].
    pub(super) fn open_session_from_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.source_window.is_none()
            && let Some(ws) = self.workspace()
        {
            ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
        }
        let dir = self.root.clone();
        self.open_terminal(dir, None, window, cx);
    }

    /// What a pane's header calls it: the user's name, else the program's title, else its folder.
    fn pane_title(&self, id: PaneId, cx: &App) -> String {
        let Some(slot) = self.panes.get(&id) else {
            return String::new();
        };
        if let Some(n) = &slot.name {
            return n.clone();
        }
        let p = slot.view.read(cx);
        p.title()
            .map(String::from)
            .unwrap_or_else(|| folder_name(p.dir()))
    }

    fn group_title(&self, gid: u64, cx: &App) -> String {
        let Some(g) = self.tabs.groups.iter().find(|g| g.id == gid) else {
            return String::new();
        };
        if let Some(n) = &g.name {
            return n.clone();
        }
        let cwd = self
            .panes
            .get(&g.panes[0])
            .map(|s| s.view.read(cx).cwd().to_path_buf())
            .unwrap_or_default();
        folder_name(&cwd)
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
            let events =
                cx.subscribe_in(
                    &input,
                    window,
                    |this, _, event: &InputEvent, _, cx| match event {
                        InputEvent::Change => this.search(0, cx),
                        InputEvent::PressEnter { shift, .. } => {
                            this.search(if *shift { -1 } else { 1 }, cx)
                        }
                        _ => {}
                    },
                );
            // Opened again: the last query, its options and its matches come back.
            let (query, options) = self.last_find.clone();
            if !query.is_empty() {
                input.update(cx, |i, cx| i.set_value(query, window, cx));
            }
            self.find = Some(FindBar {
                input,
                options,
                result: Ok(FindResult::default()),
                pane: None,
                _events: events,
            });
        }
        if let Some(f) = &self.find {
            f.input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
        self.search(0, cx);
        cx.notify();
    }

    /// Opens find with `query` in it, searched: ⌘F with a selection, or the app's own Find.
    pub fn find_text(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(window, cx);
        if let Some(f) = &self.find {
            let query = query.to_string();
            f.input.update(cx, |i, cx| i.set_value(query, window, cx));
        }
        self.search(0, cx);
    }

    /// Find in the open tab's focused pane: `step` 0 as the query is typed, ±1 for next/previous.
    fn search(&mut self, step: i32, cx: &mut Context<Self>) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        let id = pane.read(cx).id();
        let Some(f) = self.find.as_mut() else { return };
        // Another pane: the last one's marks go.
        if let Some(old) = f.pane.filter(|&p| p != id).and_then(|p| self.panes.get(&p)) {
            old.view.update(cx, |p, cx| p.clear_find(cx));
        }
        f.pane = Some(id);
        let query = f.input.read(cx).value().to_string();
        let options = f.options;
        f.result = pane.update(cx, |p, cx| p.find(&query, options, step, cx));
        cx.notify();
    }

    fn close_find_bar(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.find.take() {
            self.last_find = (f.input.read(cx).value().to_string(), f.options);
            if let Some(slot) = f.pane.and_then(|p| self.panes.get(&p)) {
                slot.view.update(cx, |p, cx| p.clear_find(cx));
            }
        }
        cx.notify();
    }

    fn toggle_find_option(&mut self, which: u8, cx: &mut Context<Self>) {
        if let Some(f) = self.find.as_mut() {
            match which {
                0 => f.options.match_case = !f.options.match_case,
                1 => f.options.whole_word = !f.options.whole_word,
                _ => f.options.regex = !f.options.regex,
            }
        }
        self.search(0, cx);
    }

    fn start_divider_drag(&mut self, gid: u64, path: Vec<usize>, index: usize, pos: Point<Pixels>) {
        self.swipe.reset();
        let Some(g) = self.tabs.groups.iter().find(|g| g.id == gid) else {
            return;
        };
        let mut node = &g.layout;
        for &i in &path {
            match node {
                Layout::Split(s) => match s.children.get(i) {
                    Some(child) => node = child,
                    None => return,
                },
                Layout::Pane(_) => return,
            }
        }
        let Layout::Split(s) = node else { return };
        if index + 1 >= s.children.len() || s.sizes.len() != s.children.len() {
            return;
        }
        let Some(bounds) = self
            .split_bounds
            .borrow()
            .get(&(gid, path.clone()))
            .copied()
        else {
            return;
        };
        let extent = match s.dir {
            Dir::Row => f32::from(bounds.size.width),
            Dir::Col => f32::from(bounds.size.height),
        };
        let free = extent - (s.children.len() as f32 - 1.);
        if !free.is_finite() || free <= 0. {
            return;
        }
        self.divider = Some(DividerDrag {
            group: gid,
            path,
            index,
            dir: s.dir,
            start: pos,
            sizes: s.sizes.clone(),
            free,
        });
    }

    fn drag_divider(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(d) = self.divider.as_ref() else {
            return;
        };
        let (delta, min) = match d.dir {
            Dir::Row => (f32::from(pos.x - d.start.x), MIN_WIDTH),
            Dir::Col => (f32::from(pos.y - d.start.y), MIN_HEIGHT),
        };
        if !d.free.is_finite() || d.free <= 0. || d.index + 1 >= d.sizes.len() {
            return;
        }
        let pct = |v: f32| (v / d.free * 100.) as f64;
        let mut sizes = d.sizes.clone();
        let (a, b) = (sizes[d.index], sizes[d.index + 1]);
        let least = pct(min).min((a + b) / 2.);
        let moved = pct(delta).clamp(least - a, b - least);
        sizes[d.index] = a + moved;
        sizes[d.index + 1] = b - moved;
        let (gid, path) = (d.group, d.path.clone());
        if let Some(g) = self.tabs.groups.iter_mut().find(|g| g.id == gid) {
            g.layout = layout::resize(&g.layout, &path, &sizes);
        }
        cx.notify();
    }

    fn icon_button(id: &'static str, icon: IconName, tip: impl Into<SharedString>) -> Button {
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(icon))
            .tooltip(tip)
    }

    fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme.clone();
        let set_groups: Vec<(u64, usize)> = self
            .tabs
            .groups
            .iter()
            .map(|g| (g.id, g.panes.len()))
            .collect();
        let active = self.tabs.active;
        let listed = self.repo_worktrees(cx);
        self.read_outside(&listed, cx);
        let look = self.strip_look(listed, cx);
        let strip_focused = self.strip_focus.is_focused(window);
        let mut tabs = h_flex()
            .id("terminal-tabs")
            .track_focus(&self.strip_focus)
            .track_scroll(&self.strip_scroll)
            .key_context("TabStrip")
            .role(gpui::Role::TabList)
            .aria_label("Terminals")
            // A click goes into the terminal (the tab's own handler), not to the strip.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_key_down(cx.listener(Self::strip_key))
            .on_action(cx.listener(|this, _: &tab::MoveLeft, _, cx| this.move_group(-1, cx)))
            .on_action(cx.listener(|this, _: &tab::MoveRight, _, cx| this.move_group(1, cx)))
            .on_action(cx.listener(|this, _: &tab::Close, window, cx| {
                if let Some(gid) = this.tabs.active {
                    this.close_group(gid, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &terminal::RenamePane, window, cx| {
                if let Some(gid) = this.tabs.active {
                    this.start_rename(RenameTarget::Tab(gid), window, cx);
                }
            }))
            .on_drag_move(cx.listener(
                |this, e: &gpui::DragMoveEvent<reorder::DraggedTerminal>, _, cx| {
                    let b = e.bounds;
                    if b.contains(&e.event.position)
                        && reorder::auto_scroll_strip(
                            &this.strip_scroll,
                            f32::from(e.event.position.x - b.left()),
                            f32::from(b.size.width),
                        )
                    {
                        cx.notify();
                    }
                },
            ))
            .on_drag_move(cx.listener(
                |this, e: &gpui::DragMoveEvent<reorder::DraggedPane>, _, cx| {
                    let b = e.bounds;
                    if b.contains(&e.event.position)
                        && reorder::auto_scroll_strip(
                            &this.strip_scroll,
                            f32::from(e.event.position.x - b.left()),
                            f32::from(b.size.width),
                        )
                    {
                        cx.notify();
                    }
                },
            ))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll();
        for (at, (gid, _)) in set_groups.iter().enumerate() {
            let active = Some(*gid) == active;
            let ring = active && strip_focused;
            let place = (at, set_groups.len());
            tabs = tabs.child(self.render_tab(*gid, place, active, ring, &look, cx));
        }
        let group = self.active_group().map(|g| {
            (
                g.id,
                g.panes.len(),
                g.focused,
                g.zoomed,
                layout::pane_order(&g.layout),
            )
        });
        let split = group.as_ref().is_some_and(|g| g.1 > 1);
        let zoomed = group.as_ref().is_some_and(|g| g.3 && g.1 > 1);
        let has = group.is_some();
        let root_name = folder_name(&self.root);
        let weak = cx.entity().downgrade();
        let worktrees = self.other_worktrees(cx);
        let projects = self.other_projects(cx);
        // The strip's bottom line is drawn by everything but the open tab, which it would cut.
        // Dropping a dragged pane onto the trailing space detaches it into a new tab at the end;
        // dropping a dragged tab moves it to the end.
        let tail_accent = t.primary;
        let last_tab = set_groups.len().saturating_sub(1);
        let tabs = tabs.child(
            div()
                .id("terminal-tab-strip-tail")
                .flex_1()
                .min_w(px(36.))
                .h_full()
                .border_b_1()
                .border_color(t.border)
                .on_click(cx.listener(|this, e: &gpui::ClickEvent, window, cx| {
                    if e.click_count() == 2 {
                        this.new_terminal(window, cx);
                    }
                }))
                .drag_over::<reorder::DraggedPane>(move |s, _, _, _| {
                    s.bg(tail_accent.opacity(0.14))
                        .border_l_2()
                        .border_color(tail_accent)
                })
                .on_drop(
                    cx.listener(|this, pane: &reorder::DraggedPane, window, cx| {
                        this.detach_pane_to_new_group_at(pane.pane, true, window, cx);
                    }),
                )
                .drag_over::<reorder::DraggedTerminal>(move |s, tab, _, _| {
                    if tab.from < last_tab {
                        s.border_l_2().border_color(tail_accent)
                    } else {
                        s
                    }
                })
                .on_drop(cx.listener(|this, tab: &reorder::DraggedTerminal, _, cx| {
                    let last = this.tabs.groups.len().saturating_sub(1);
                    this.move_group_to(tab.gid, last, cx);
                })),
        );
        let docked = self.source_window.is_none();
        let app_theme = cx.app_theme().clone();
        h_flex()
            .h(app_theme.scaled(TOOLBAR_HEIGHT))
            .overflow_hidden()
            .flex_none()
            .items_stretch()
            .bg(t.panel)
            .child(tabs)
            .child(keep_open_tab_whole(
                &self.strip_scroll,
                &self.strip_open,
                set_groups
                    .iter()
                    .enumerate()
                    .find(|(_, (g, _))| Some(*g) == active)
                    .map(|(at, (g, _))| (at, (*g).into())),
            ))
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .border_b_1()
                    .border_color(t.border)
                    .gap_0p5()
                    .px_1p5()
                    // Leftmost: the buttons are right-aligned, so it moves none of them as it comes
                    // and goes with a split (a second click on "Split down" mustn't hit the trash).
                    .when(split, |d| {
                        d.child(
                            Self::icon_button(
                                "zoom",
                                if zoomed {
                                    IconName::ZoomOut
                                } else {
                                    IconName::ZoomIn
                                },
                                if zoomed {
                                    "Show all panes"
                                } else {
                                    "Zoom pane"
                                },
                            )
                            .debug_selector(|| "toolbar-zoom".into())
                            .on_click(cx.listener(|this, _, w, cx| this.toggle_zoom(w, cx))),
                        )
                    })
                    .child(
                        div()
                            .id("new-terminal-drop")
                            .rounded_sm()
                            .drag_over::<reorder::DraggedPane>(move |s, _, _, _| {
                                s.bg(tail_accent.opacity(0.2))
                                    .border_1()
                                    .border_color(tail_accent)
                            })
                            .on_drop(cx.listener(
                                |this, pane: &reorder::DraggedPane, window, cx| {
                                    this.detach_pane_to_new_group_at(pane.pane, true, window, cx);
                                },
                            ))
                            .child(
                                Self::icon_button(
                                    "new-terminal",
                                    IconName::Plus,
                                    format!("New terminal in {root_name}"),
                                )
                                .on_click(cx.listener(|this, _, w, cx| this.new_terminal(w, cx))),
                            ),
                    )
                    .child(
                        Self::icon_button(
                            "new-elsewhere",
                            IconName::ChevronDown,
                            "New terminal in another folder, or resume a conversation",
                        )
                        .dropdown_menu(move |menu, _, cx| {
                            let menu = saved::offer_items(menu, &weak, cx);
                            build_new_elsewhere_menu(menu, weak.clone(), &worktrees, &projects)
                        }),
                    )
                    .child(
                        Self::icon_button("split-right", IconName::Columns2, "Split right")
                            .disabled(!has)
                            .debug_selector(|| "toolbar-split-right".into())
                            .on_click(
                                cx.listener(|this, _, w, cx| this.split(Dir::Row, None, w, cx)),
                            ),
                    )
                    .child(
                        Self::icon_button("split-down", IconName::Rows2, "Split down")
                            .disabled(!has)
                            .debug_selector(|| "toolbar-split-down".into())
                            .on_click(
                                cx.listener(|this, _, w, cx| this.split(Dir::Col, None, w, cx)),
                            ),
                    )
                    .child(
                        Self::icon_button("kill", IconName::Trash, "Close terminal")
                            .disabled(!has)
                            .debug_selector(|| "toolbar-close".into())
                            .on_click(cx.listener(|this, _, w, cx| this.close_focused(w, cx))),
                    )
                    .child(
                        div()
                            .mx_0p5()
                            .h(app_theme.scaled(16.))
                            .w(px(1.))
                            .bg(t.border_strong),
                    )
                    .when(docked, |d| {
                        d.when_some(self.workspace(), |d, ws| {
                            let dock = ws.read(cx).terminal_dock();
                            let ws_dock = ws.downgrade();
                            let weak_pop = cx.entity().downgrade();
                            let dock_icon = match dock {
                                gitviber_ui::state::TerminalDock::Bottom => IconName::PanelBottom,
                                gitviber_ui::state::TerminalDock::Right => IconName::PanelRight,
                                gitviber_ui::state::TerminalDock::Left => IconName::PanelLeft,
                            };
                            d.child(
                                Self::icon_button("terminal-dock", dock_icon, "Move terminal dock")
                                    .dropdown_menu(move |menu, _, _| {
                                        let opt = |label: &'static str,
                                                   target: gitviber_ui::state::TerminalDock| {
                                            let ws = ws_dock.clone();
                                            PopupMenuItem::new(label)
                                                .checked(dock == target)
                                                .on_click(move |_, _, cx| {
                                                    let _ = ws.update(cx, |ws, cx| {
                                                        ws.set_terminal_dock(target, cx);
                                                    });
                                                })
                                        };
                                        let weak_pop = weak_pop.clone();
                                        menu.label("Dock position")
                                            .item(opt(
                                                "Bottom",
                                                gitviber_ui::state::TerminalDock::Bottom,
                                            ))
                                            .item(opt(
                                                "Right",
                                                gitviber_ui::state::TerminalDock::Right,
                                            ))
                                            .item(opt(
                                                "Left",
                                                gitviber_ui::state::TerminalDock::Left,
                                            ))
                                            .when(has, |m| {
                                                m.separator().item(
                                                    PopupMenuItem::new("Pop Out to Window")
                                                        .icon(IconName::SquareArrowOutUpRight)
                                                        .on_click(move |_, window, cx| {
                                                            let _ =
                                                                weak_pop.update(cx, |this, cx| {
                                                                    this.pop_out_active(window, cx);
                                                                });
                                                        }),
                                                )
                                            })
                                    }),
                            )
                        })
                        .child(
                            Self::icon_button(
                                "maximize",
                                if self.maximized {
                                    IconName::Minimize2
                                } else {
                                    IconName::Maximize2
                                },
                                if self.maximized {
                                    "Exit maximized terminal"
                                } else {
                                    "Maximize terminal"
                                },
                            )
                            .on_click(cx.listener(|this, _, w, cx| this.toggle_maximize(w, cx))),
                        )
                        .child(
                            Self::icon_button("hide", IconName::ChevronDown, "Hide terminal")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(ws) = this.workspace() {
                                        ws.update(cx, |ws, cx| {
                                            ws.set_open(Slot::Bottom, false, cx);
                                            ws.focus_center(window, cx);
                                        });
                                    }
                                    cx.emit(PanelEvent::Hide);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// `place`: the tab's index among the strip's, and their count.
    fn render_tab(
        &self,
        gid: u64,
        (at, count): (usize, usize),
        active: bool,
        ring: bool,
        look: &StripLook,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let Some(g) = self.tabs.groups.iter().find(|g| g.id == gid) else {
            return div().into_any_element();
        };
        let renaming = self
            .rename
            .as_ref()
            .filter(|r| r.target == RenameTarget::Tab(gid))
            .map(|r| r.input.clone());
        let title = self.group_title(gid, cx);
        let cwd = self
            .panes
            .get(&g.panes[0])
            .map(|s| s.view.read(cx).cwd().to_path_buf())
            .unwrap_or_default();
        let outside = self.outside.get(&gid);
        let aside = match look.listed.iter().find(|w| w.path == cwd) {
            Some(w) => w.branch.clone(),
            None => {
                let open = self.project_main(cx);
                let project = outside
                    .and_then(|o| o.main.as_deref())
                    .filter(|m| open.as_deref() != Some(Path::new(m)))
                    .map(|m| folder_name(Path::new(m)));
                let branch = outside.and_then(|o| o.branch.as_deref());
                tab_aside(&title, branch, project.as_deref())
            }
        };
        let here = cwd == self.root;
        let hue = self.tab_hue(&cwd, !outside.is_some_and(|o| o.linked), look, cx);
        let order = layout::pane_order(&g.layout);
        let look = crate::agent::most_urgent(g.panes.iter().map(|id| self.look_of_pane(*id)));
        let look_tip = look.map(|l| self.look_label(&g.panes, l));
        let lines: Vec<String> = if order.len() > 1 {
            order
                .iter()
                .enumerate()
                .map(|(i, &id)| {
                    let look = self.look_of_pane(id).map(|l| self.look_label(&[id], l));
                    pane_line(i + 1, &self.pane_title(id, cx), look.as_deref())
                })
                .collect()
        } else {
            vec![]
        };
        let program = self
            .panes
            .get(&g.panes[0])
            .and_then(|s| s.view.read(cx).title().map(String::from));
        let (tip, aria) = tab_label(
            g.name.as_deref(),
            &cwd.to_string_lossy(),
            program.as_deref(),
            aside.as_deref(),
            &lines,
            look_tip.as_deref(),
        );
        let focused = g.focused;
        let other_tabs: Vec<(u64, String)> = self
            .tabs
            .groups
            .iter()
            .filter(|other| other.id != gid)
            .map(|other| (other.id, self.group_title(other.id, cx)))
            .collect();
        // A tab is no wider than the strip, so the open one can be seen whole in it. In a strip
        // too narrow for all a tab carries, it's down to its icon, name and state.
        let room = Some(self.strip_scroll.bounds().size.width)
            .filter(|w| *w > px(0.) && renaming.is_none());
        let (tight, widest) = {
            let app = cx.app_theme();
            (
                room.is_some_and(|w| w < app.scaled(TIGHT_STRIP)),
                app.scaled(256.),
            )
        };
        // A split's panes by number, each in its agent's look; else the tab's one dot.
        let dots = if order.len() > 1 && !tight {
            let panes: Vec<_> = order
                .iter()
                .enumerate()
                .map(|(i, &id)| tab_dots::PaneDot {
                    id,
                    look: self.look_of_pane(id),
                    focused: id == focused,
                    label: lines.get(i).cloned().unwrap_or_default(),
                })
                .collect();
            let swipe_pane = active.then(|| self.swipe.target_pane_progress()).flatten();
            Some(tab_dots::split_dots(
                gid,
                active,
                &panes,
                &other_tabs,
                swipe_pane,
                cx,
            ))
        } else {
            look.map(|l| attention::look_dot(l, cx))
        };
        let dots = dots.map(|d| div().flex().flex_none().h_full().items_center().child(d));
        let weak = cx.entity().downgrade();
        let alone = count == 1;
        let dragged = reorder::DraggedTerminal::new(gid, at, g.panes.len(), title.clone());
        let dragging_this = self.active_drag == Some(ActiveTermDrag::Tab(gid));
        let tab_drop_mode = self.tab_drop.filter(|h| h.gid == gid).map(|h| h.mode);
        let swipe_tab_p = (!active)
            .then(|| self.swipe.target_tab())
            .flatten()
            .filter(|(target_gid, _)| *target_gid == gid)
            .map(|(_, p)| p);
        let weak_drag = weak.clone();
        let line = t.primary;
        let (focus_ring, medium) = {
            let app = cx.app_theme();
            (app.ring, app.medium())
        };
        div()
            .id(("terminal-tab", gid))
            .debug_selector(move || format!("terminal-tab-{gid}"))
            .role(gpui::Role::Tab)
            .aria_label(aria)
            .aria_selected(active)
            // The dot's state, where it runs, a split's panes a line each.
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .group("terminal-tab")
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .max_w(room.map_or(widest, |w| w.min(widest)))
            .overflow_hidden()
            .items_center()
            .gap_1p5()
            .pl_3()
            .pr_1p5()
            .border_r_1()
            .border_color(t.border)
            .text_size(gpui::rems(0.75))
            .cursor_pointer()
            // The open tab is the panes' own surface with no line under it, so it reads as part
            // of them; the others sit back on the strip, over its bottom line.
            .when(active, |d| d.bg(t.background).text_color(t.foreground))
            .when(!active, |d| {
                d.bg(t.panel)
                    .border_b_1()
                    .text_color(t.muted_foreground)
                    .hover(|s| s.bg(t.hover).text_color(t.chrome_foreground))
            })
            .when_some(swipe_tab_p, |d, p| {
                d.child(div().absolute().inset_0().bg(t.primary.opacity(0.14 * p)))
            })
            .when(active, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(t.primary),
                )
            })
            // The strip has the keys: the open tab says so.
            .when(ring, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_2()
                        .border_color(focus_ring),
                )
            })
            // Its worktree's color, as the worktree picker shows it.
            .when_some(hue, |d, hue| {
                d.child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .bottom(px(8.))
                        .left_0()
                        .w(px(2.))
                        .rounded_r_full()
                        .bg(hue),
                )
            })
            .when(dragging_this, |d| d.opacity(0.45))
            .when_some(tab_drop_mode, |d, mode| match mode {
                reorder::TabDropMode::Edge(right) => d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(line)
                        .when(right, |d| d.right_0())
                        .when(!right, |d| d.left_0()),
                ),
                reorder::TabDropMode::Merge => {
                    d.bg(line.opacity(0.18)).border_1().border_color(line)
                }
            })
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                if e.click_count() >= 2 {
                    this.start_rename(RenameTarget::Tab(gid), window, cx);
                } else {
                    // The open tab too: its click is the way back to typing in its terminal.
                    this.activate_group(gid, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close_group(gid, window, cx)),
            )
            .when(renaming.is_none(), |d| {
                d.on_drag(dragged, move |tab, _, _, cx| {
                    let _ = weak_drag.update(cx, |this, cx| {
                        this.begin_tab_drag(gid, cx);
                    });
                    cx.new(|_| tab.clone())
                })
            })
            .on_drag_move(cx.listener(
                move |this, e: &gpui::DragMoveEvent<reorder::DraggedTerminal>, window, cx| {
                    let dragged = e.drag(cx);
                    if dragged.gid == gid {
                        if this.tab_drop.is_some_and(|h| h.gid == gid) {
                            this.tab_drop = None;
                            cx.notify();
                        }
                        return;
                    }
                    if e.bounds.contains(&e.event.position) {
                        let local_x = f32::from(e.event.position.x - e.bounds.left());
                        let width = f32::from(e.bounds.size.width);
                        let zone = reorder::tab_zone(local_x, width);
                        let right = reorder::pointer_on_right(local_x, width);
                        let from = this
                            .tabs
                            .groups
                            .iter()
                            .position(|g| g.id == dragged.gid)
                            .unwrap_or(dragged.from);
                        let edge_mode = (reorder::reorder_target(from, at, right) != from)
                            .then_some(reorder::TabDropHover {
                                gid,
                                mode: reorder::TabDropMode::Edge(right),
                            });
                        match zone {
                            reorder::TabZone::Center => {
                                let already_merge = this.tab_drop
                                    == Some(reorder::TabDropHover {
                                        gid,
                                        mode: reorder::TabDropMode::Merge,
                                    });
                                if !already_merge {
                                    if this.tab_drop != edge_mode {
                                        this.tab_drop = edge_mode;
                                        cx.notify();
                                    }
                                    this.schedule_spring_load(gid, 220, true, window, cx);
                                }
                            }
                            reorder::TabZone::Left | reorder::TabZone::Right => {
                                if this.spring_load.as_ref().is_some_and(|(g, _)| *g == gid) {
                                    this.spring_load = None;
                                }
                                if this.tab_drop != edge_mode {
                                    this.tab_drop = edge_mode;
                                    cx.notify();
                                }
                            }
                        }
                    } else {
                        if this.spring_load.as_ref().is_some_and(|(g, _)| *g == gid) {
                            this.spring_load = None;
                        }
                        if this.tab_drop.is_some_and(|h| h.gid == gid) {
                            this.tab_drop = None;
                            cx.notify();
                        }
                    }
                },
            ))
            .on_drop(
                cx.listener(move |this, tab: &reorder::DraggedTerminal, window, cx| {
                    if tab.gid == gid {
                        this.cancel_drag_state(window, cx);
                        return;
                    }
                    match this.tab_drop.filter(|h| h.gid == gid).map(|h| h.mode) {
                        Some(reorder::TabDropMode::Merge) => {
                            this.merge_group_into(tab.gid, gid, Dir::Row, window, cx);
                        }
                        Some(reorder::TabDropMode::Edge(right)) => {
                            let from = this
                                .tabs
                                .groups
                                .iter()
                                .position(|g| g.id == tab.gid)
                                .unwrap_or(tab.from);
                            let to = reorder::reorder_target(from, at, right);
                            this.move_group_to(tab.gid, to, cx);
                        }
                        // No indicator was shown (adjacent no-op edge): cancel cleanly.
                        None => {
                            this.cancel_drag_state(window, cx);
                        }
                    }
                }),
            )
            .on_drag_move(cx.listener(
                move |this, e: &gpui::DragMoveEvent<reorder::DraggedPane>, window, cx| {
                    let dragged = e.drag(cx);
                    if e.bounds.contains(&e.event.position) {
                        let local_x = f32::from(e.event.position.x - e.bounds.left());
                        let width = f32::from(e.bounds.size.width);
                        let zone = reorder::tab_zone(local_x, width);
                        let right = reorder::pointer_on_right(local_x, width);
                        match zone {
                            reorder::TabZone::Center => {
                                if dragged.from_group != gid {
                                    let merge = Some(reorder::TabDropHover {
                                        gid,
                                        mode: reorder::TabDropMode::Merge,
                                    });
                                    if this.tab_drop != merge {
                                        this.tab_drop = merge;
                                        cx.notify();
                                    }
                                    if this.tabs.active != Some(gid) {
                                        this.schedule_spring_load(gid, 300, false, window, cx);
                                    }
                                } else {
                                    if this.tab_drop.is_some_and(|h| h.gid == gid) {
                                        this.tab_drop = None;
                                        cx.notify();
                                    }
                                    // Spring-load back to the pane's own tab if another tab was
                                    // previously spring-loaded (or a dot was dragged from an
                                    // inactive tab).
                                    if this.tabs.active != Some(gid) {
                                        this.schedule_spring_load(gid, 260, false, window, cx);
                                    }
                                }
                            }
                            reorder::TabZone::Left | reorder::TabZone::Right => {
                                if this.spring_load.as_ref().is_some_and(|(g, _)| *g == gid) {
                                    this.spring_load = None;
                                }
                                let edge = Some(reorder::TabDropHover {
                                    gid,
                                    mode: reorder::TabDropMode::Edge(right),
                                });
                                if this.tab_drop != edge {
                                    this.tab_drop = edge;
                                    cx.notify();
                                }
                            }
                        }
                    } else {
                        if this.spring_load.as_ref().is_some_and(|(g, _)| *g == gid) {
                            this.spring_load = None;
                        }
                        if this.tab_drop.is_some_and(|h| h.gid == gid) {
                            this.tab_drop = None;
                            cx.notify();
                        }
                    }
                },
            ))
            .on_drop(
                cx.listener(move |this, dragged: &reorder::DraggedPane, window, cx| {
                    match this.tab_drop.filter(|h| h.gid == gid).map(|h| h.mode) {
                        Some(reorder::TabDropMode::Edge(right)) => {
                            let idx = reorder::insert_index(at, right);
                            this.detach_pane_to_new_group_at_index(
                                dragged.pane,
                                Some(idx),
                                window,
                                cx,
                            );
                        }
                        Some(reorder::TabDropMode::Merge) if dragged.from_group != gid => {
                            this.move_pane_to_group(dragged.pane, gid, None, window, cx);
                        }
                        None if dragged.from_group != gid => {
                            this.move_pane_to_group(dragged.pane, gid, None, window, cx);
                        }
                        _ => {
                            this.cancel_drag_state(window, cx);
                        }
                    }
                }),
            )
            .child(
                Icon::new(IconName::SquareTerminal)
                    .size(px(14.))
                    .text_color(hue.unwrap_or(if here { t.primary } else { t.subtle })),
            )
            .child(match renaming {
                Some(input) => self.rename_field(&input, 140., cx),
                None => div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .truncate()
                    .when(active, |d| d.font_weight(medium))
                    .child(gitviber_ui::widgets::single_line(&title))
                    .into_any_element(),
            })
            .when_some(aside.filter(|_| !tight), |d, b| {
                d.child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(gpui::rems(0.65625))
                        .text_color(t.subtle)
                        .child(gitviber_ui::widgets::single_line(&b)),
                )
            })
            .children(dots)
            .when(!tight, |d| {
                d.child(
                    div()
                        .id(("close-tab", gid))
                        .flex_none()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(t.subtle)
                        .hover(|s| {
                            s.bg(t.active).text_color(if active {
                                t.foreground
                            } else {
                                t.chrome_foreground
                            })
                        })
                        .when(!active, |d| {
                            d.invisible().group_hover("terminal-tab", |s| s.visible())
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_group(gid, window, cx);
                        }))
                        .child(Icon::new(IconName::X).size(px(12.))),
                )
            })
            .context_menu(move |menu, window, cx| {
                let item = |label: &'static str,
                            f: fn(
                    &mut TerminalPanel,
                    u64,
                    &mut Window,
                    &mut Context<TerminalPanel>,
                )| {
                    let weak = weak.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| f(this, gid, window, cx));
                    })
                };
                menu.item(item("Rename…", |this, gid, w, cx| {
                    this.start_rename(RenameTarget::Tab(gid), w, cx)
                }))
                .separator()
                .item(item("Split Right", |this, gid, w, cx| {
                    this.activate_group(gid, w, cx);
                    this.split(Dir::Row, None, w, cx);
                }))
                .item(item("Split Down", |this, gid, w, cx| {
                    this.activate_group(gid, w, cx);
                    this.split(Dir::Col, None, w, cx);
                }))
                .item(item("Clear", |this, gid, w, cx| {
                    this.activate_group(gid, w, cx);
                    if let Some(p) = this.active_pane() {
                        p.update(cx, |p, cx| p.clear(cx));
                    }
                }))
                .when(!alone, |m| {
                    let other_tabs = other_tabs.clone();
                    let weak_merge = weak.clone();
                    m.separator()
                        .item(
                            item("Move Left", |this, gid, _, cx| {
                                this.nudge_group(gid, -1, cx)
                            })
                            .disabled(at == 0),
                        )
                        .item(
                            item("Move Right", |this, gid, _, cx| {
                                this.nudge_group(gid, 1, cx)
                            })
                            .disabled(at + 1 == count),
                        )
                        .submenu("Merge into Tab", window, cx, move |mut sub, _, _| {
                            for (target_gid, label) in &other_tabs {
                                let target_gid = *target_gid;
                                let weak = weak_merge.clone();
                                sub = sub.item(PopupMenuItem::new(label.clone()).on_click(
                                    move |_, window, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.merge_group_into(
                                                gid,
                                                target_gid,
                                                Dir::Row,
                                                window,
                                                cx,
                                            );
                                        });
                                    },
                                ));
                            }
                            sub
                        })
                })
                .separator()
                .item(
                    item("Pop Out to Window", |this, gid, w, cx| {
                        this.pop_out_group(gid, w, cx)
                    })
                    .icon(IconName::SquareArrowOutUpRight),
                )
                .separator()
                .item(item("Close Terminal", |this, gid, w, cx| {
                    this.close_group(gid, w, cx)
                }))
                .when(!alone, |m| {
                    m.item(item("Close Others", |this, gid, w, cx| {
                        this.close_other_groups(gid, w, cx)
                    }))
                })
            })
            .into_any_element()
    }

    fn render_node(
        &self,
        gid: u64,
        node: &Layout,
        path: Vec<usize>,
        split: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        match node {
            Layout::Pane(id) => {
                let Some(slot) = self.panes.get(id) else {
                    return div().into_any_element();
                };
                let view =
                    AnyView::from(slot.view.clone()).cached(StyleRefinement::default().size_full());
                let zoomed = self
                    .tabs
                    .groups
                    .iter()
                    .find(|g| g.id == gid)
                    .is_some_and(|g| g.zoomed && g.panes.len() > 1);
                let header = (split && (!path.is_empty() || zoomed))
                    .then(|| self.render_header(gid, *id, zoomed, cx));
                let flash = self.flash.as_ref().filter(|(f, _)| f == id).map(|_| {
                    let g = self.active_group();
                    let order = g.map(|g| layout::pane_order(&g.layout)).unwrap_or_default();
                    let n = order.iter().position(|p| p == id).map_or(0, |i| i + 1);
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .rounded_full()
                                .border_1()
                                .border_color(t.border_strong)
                                .bg(t.elevated)
                                .px_3()
                                .py_1()
                                .text_size(px(13.))
                                .text_color(t.chrome_foreground)
                                .child(format!("{n} / {}", order.len())),
                        )
                });
                let pane_id = *id;
                let drop_preview = self
                    .pane_drop
                    .and_then(|target| match target {
                        reorder::PaneDropTarget::Pane(p, side) if p == pane_id => Some(side),
                        _ => None,
                    })
                    .map(|side| Self::drop_side_overlay(side, t.primary));
                let swipe_preview = self.render_pane_swipe_overlay(pane_id, cx);
                // A pane of the split that asks is ringed until it's looked at.
                let asks = split
                    && !zoomed
                    && self.look_of_pane(pane_id) == Some(crate::agent::Look::Needs)
                    && self
                        .tabs
                        .groups
                        .iter()
                        .any(|g| g.id == gid && g.focused != pane_id);
                let ring = asks.then(|| {
                    let color = cx.app_theme().conflict;
                    div()
                        .debug_selector(move || format!("pane-asks-{pane_id}"))
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(color)
                });
                v_flex()
                    .id(("pane-node", pane_id))
                    .drag_over::<sessions_sidebar::DraggedSkill>({
                        let color = t.primary;
                        move |s, _, _, _| s.border_1().border_color(color)
                    })
                    .on_drop(cx.listener(
                        move |this, skill: &sessions_sidebar::DraggedSkill, window, cx| {
                            if let Some(slot) = this.panes.get(&pane_id) {
                                let tag =
                                    skill.mention(slot.agent.as_ref().map(|a| a.name.as_str()));
                                slot.view.update(cx, |p, cx| p.paste_text(tag, window, cx));
                                this.reveal_pane(pane_id, window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .relative()
                    .on_drag_move(cx.listener(
                        move |this, e: &gpui::DragMoveEvent<reorder::DraggedPane>, _, cx| {
                            if !e.bounds.contains(&e.event.position) {
                                if matches!(
                                    this.pane_drop,
                                    Some(reorder::PaneDropTarget::Pane(p, _)) if p == pane_id
                                ) {
                                    this.pane_drop = None;
                                    cx.notify();
                                }
                                return;
                            }
                            let dragged = e.drag(cx);
                            let same_group_pane =
                                (dragged.from_group == gid).then_some(dragged.pane);
                            if let Some(root_side) =
                                this.root_band_side(gid, e.event.position, false, same_group_pane)
                            {
                                let target = Some(reorder::PaneDropTarget::Root(root_side));
                                if this.pane_drop != target {
                                    this.pane_drop = target;
                                    cx.notify();
                                }
                                return;
                            }
                            if dragged.pane == pane_id {
                                if this.pane_drop.is_some() {
                                    this.pane_drop = None;
                                    cx.notify();
                                }
                                return;
                            }
                            let b = e.bounds;
                            let side = layout::drop_side(
                                f32::from(e.event.position.x - b.left()),
                                f32::from(e.event.position.y - b.top()),
                                f32::from(b.size.width),
                                f32::from(b.size.height),
                            );
                            let target = Some(reorder::PaneDropTarget::Pane(pane_id, side));
                            if this.pane_drop != target {
                                this.pane_drop = target;
                                cx.notify();
                            }
                        },
                    ))
                    .on_drop(cx.listener(
                        move |this, dragged: &reorder::DraggedPane, window, cx| {
                            let target = match this.pane_drop {
                                Some(reorder::PaneDropTarget::Root(side)) => {
                                    reorder::PaneDropTarget::Root(side)
                                }
                                Some(reorder::PaneDropTarget::Pane(p, side)) if p == pane_id => {
                                    reorder::PaneDropTarget::Pane(pane_id, side)
                                }
                                _ => {
                                    reorder::PaneDropTarget::Pane(pane_id, layout::DropSide::Right)
                                }
                            };
                            if dragged.from_group == gid {
                                this.move_pane_within_group_target(
                                    gid,
                                    dragged.pane,
                                    target,
                                    window,
                                    cx,
                                );
                            } else {
                                this.move_pane_to_group_target(
                                    dragged.pane,
                                    gid,
                                    Some(target),
                                    window,
                                    cx,
                                );
                            }
                        },
                    ))
                    .on_drag_move(cx.listener(
                        move |this, e: &gpui::DragMoveEvent<reorder::DraggedTerminal>, _, cx| {
                            let dragged = e.drag(cx);
                            if dragged.gid == gid {
                                return;
                            }
                            if !e.bounds.contains(&e.event.position) {
                                if matches!(
                                    this.pane_drop,
                                    Some(reorder::PaneDropTarget::Pane(p, _)) if p == pane_id
                                ) {
                                    this.pane_drop = None;
                                    cx.notify();
                                }
                                return;
                            }
                            // Multi-pane tabs always merge at the root, so their drop preview
                            // always highlights the full panel edge (never a single sub-pane).
                            if let Some(root_side) = this.root_band_side(
                                gid,
                                e.event.position,
                                dragged.pane_count > 1,
                                None,
                            ) {
                                let target = Some(reorder::PaneDropTarget::Root(root_side));
                                if this.pane_drop != target {
                                    this.pane_drop = target;
                                    cx.notify();
                                }
                                return;
                            }
                            let b = e.bounds;
                            let side = layout::drop_side(
                                f32::from(e.event.position.x - b.left()),
                                f32::from(e.event.position.y - b.top()),
                                f32::from(b.size.width),
                                f32::from(b.size.height),
                            );
                            let target = Some(reorder::PaneDropTarget::Pane(pane_id, side));
                            if this.pane_drop != target {
                                this.pane_drop = target;
                                cx.notify();
                            }
                        },
                    ))
                    .on_drop(cx.listener(
                        move |this, dragged: &reorder::DraggedTerminal, window, cx| {
                            if dragged.gid == gid {
                                this.cancel_drag_state(window, cx);
                                return;
                            }
                            let target = match this.pane_drop {
                                Some(reorder::PaneDropTarget::Root(side)) => {
                                    reorder::PaneDropTarget::Root(side)
                                }
                                Some(reorder::PaneDropTarget::Pane(p, side)) if p == pane_id => {
                                    reorder::PaneDropTarget::Pane(pane_id, side)
                                }
                                _ if dragged.pane_count > 1 => {
                                    reorder::PaneDropTarget::Root(layout::DropSide::Right)
                                }
                                _ => {
                                    reorder::PaneDropTarget::Pane(pane_id, layout::DropSide::Right)
                                }
                            };
                            this.merge_group_into_target(dragged.gid, gid, target, window, cx);
                        },
                    ))
                    .children(header)
                    .child(div().flex_1().min_w_0().min_h_0().child(view))
                    .children(ring)
                    .children(drop_preview)
                    .children(swipe_preview)
                    .children(flash)
                    .into_any_element()
            }
            Layout::Split(s) => {
                let row = s.dir == Dir::Row;
                let store = self.split_bounds.clone();
                let key = (gid, path.clone());
                let mut el = div()
                    .flex()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .relative()
                    .when(row, |d| d.flex_row())
                    .when(!row, |d| d.flex_col());
                el = el.child(
                    canvas(
                        move |bounds, _, _| {
                            store.borrow_mut().insert(key.clone(), bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
                for (i, (child, size)) in s.children.iter().zip(&s.sizes).enumerate() {
                    if i > 0 {
                        let (p, index) = (path.clone(), i - 1);
                        let hit = div()
                            .id(gpui::ElementId::Name(
                                format!("divider-{gid}-{p:?}-{index}").into(),
                            ))
                            .absolute()
                            .when(row, |d| {
                                d.top_0()
                                    .bottom_0()
                                    .left(px(-3.))
                                    .w(px(7.))
                                    .cursor_col_resize()
                            })
                            .when(!row, |d| {
                                d.left_0()
                                    .right_0()
                                    .top(px(-3.))
                                    .h(px(7.))
                                    .cursor_row_resize()
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if e.click_count >= 2 {
                                        this.divider = None;
                                        this.equalize(gid, Some(p.clone()), cx);
                                    } else {
                                        this.start_divider_drag(gid, p.clone(), index, e.position);
                                    }
                                }),
                            );
                        el = el.child(
                            div()
                                .flex_none()
                                .relative()
                                // Nothing is painted behind the line: on a light app a see-through
                                // one comes out near black.
                                .bg(if t.light_app {
                                    t.border
                                } else {
                                    t.foreground.opacity(0.2)
                                })
                                .when(row, |d| d.w(px(1.)).h_full())
                                .when(!row, |d| d.h(px(1.)).w_full())
                                .child(hit),
                        );
                    }
                    let mut sub = path.clone();
                    sub.push(i);
                    let weight = if size.is_finite() && *size > 0. {
                        *size as f32
                    } else {
                        1.
                    };
                    el = el.child(
                        div()
                            .flex_grow(weight)
                            .flex_shrink(1.)
                            .flex_basis(px(0.))
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.render_node(gid, child, sub, split, cx)),
                    );
                }
                el.into_any_element()
            }
        }
    }

    /// The name being typed, in a tab or a pane's header: clicks in it (a double-click selects a
    /// word) aren't the tab's or the header's, and Escape cancels without saving.
    fn rename_field(
        &self,
        input: &Entity<InputState>,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("rename")
            .debug_selector(|| "terminal-rename".into())
            .w(px(width))
            .cursor_text()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                    this.finish_rename(None, cx);
                    this.focus_active(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(Input::new(input).xsmall())
            .into_any_element()
    }

    fn drop_side_overlay(side: layout::DropSide, accent: gpui::Hsla) -> gpui::Div {
        let mut box_el = div()
            .absolute()
            .bg(accent.opacity(0.16))
            .border_2()
            .border_color(accent);
        box_el = match side {
            layout::DropSide::Left => box_el.top_0().bottom_0().left_0().w_1_2(),
            layout::DropSide::Right => box_el.top_0().bottom_0().right_0().w_1_2(),
            layout::DropSide::Top => box_el.left_0().right_0().top_0().h_1_2(),
            layout::DropSide::Bottom => box_el.left_0().right_0().bottom_0().h_1_2(),
        };
        box_el
    }

    /// Returns a root-level drop side when `force_root` is true (multi-pane tab merges) or when
    /// the pointer is in the outer root-split margin of a multi-pane tab. For same-group pane
    /// drags (`same_group_pane`), skips edges that wouldn't change the layout shape.
    fn root_band_side(
        &self,
        gid: u64,
        pos: Point<Pixels>,
        force_root: bool,
        same_group_pane: Option<PaneId>,
    ) -> Option<layout::DropSide> {
        let b = self.body_bounds.get()?;
        let x = f32::from(pos.x - b.left());
        let y = f32::from(pos.y - b.top());
        let w = f32::from(b.size.width);
        let h = f32::from(b.size.height);
        if force_root {
            return Some(layout::drop_side(x, y, w, h));
        }
        let g = self.tabs.groups.iter().find(|g| g.id == gid)?;
        if g.panes.len() <= 1 {
            return None;
        }
        let side = layout::root_drop_side(x, y, w, h)?;
        if let Some(pane) = same_group_pane {
            let next = layout::move_pane_to_root(&g.layout, pane, side)?;
            if layout::shape(&next) == layout::shape(&g.layout) {
                return None;
            }
        }
        Some(side)
    }

    pub(super) fn begin_tab_drag(&mut self, gid: u64, cx: &mut Context<Self>) {
        self.swipe.reset();
        self.active_drag = Some(ActiveTermDrag::Tab(gid));
        reorder::set_drag_outside(reorder::DragOutsideMode::Inside, cx);
        cx.notify();
    }

    pub(super) fn begin_pane_drag(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.swipe.reset();
        self.active_drag = Some(ActiveTermDrag::Pane(pane));
        reorder::set_drag_outside(reorder::DragOutsideMode::Inside, cx);
        cx.notify();
    }

    /// Spring-loads tab `gid` after hovering for `delay_ms` so the user can glide into the tab's
    /// viewport and drop onto any specific pane edge. When `set_merge` is true (tab-on-tab center
    /// dwell), also switches the tab's hover mode to `TabDropMode::Merge`.
    fn schedule_spring_load(
        &mut self,
        gid: u64,
        delay_ms: u64,
        set_merge: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spring_load.as_ref().is_some_and(|(g, _)| *g == gid) {
            return;
        }
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.spring_load.as_ref().is_some_and(|(g, _)| *g == gid) {
                    this.spring_load = None;
                    if !cx.has_active_drag() {
                        return;
                    }
                    if set_merge {
                        this.tab_drop = Some(reorder::TabDropHover {
                            gid,
                            mode: reorder::TabDropMode::Merge,
                        });
                    }
                    if this.tabs.active != Some(gid) {
                        if this.pre_spring_active.is_none() {
                            this.pre_spring_active = this.tabs.active;
                        }
                        // Temporarily unzoom a zoomed split tab so all panes are visible as drop
                        // targets; restored if the drag is cancelled or completes elsewhere.
                        if let Some(g) = this.tabs.groups.iter_mut().find(|g| g.id == gid)
                            && g.zoomed
                            && g.panes.len() > 1
                        {
                            g.zoomed = false;
                            if !this.drag_unzoomed.contains(&gid) {
                                this.drag_unzoomed.push(gid);
                            }
                        }
                        this.activate_group(gid, window, cx);
                    } else {
                        cx.notify();
                    }
                }
            });
        });
        self.spring_load = Some((gid, task));
    }

    /// Subtle 2×3 dot grip handle indicating a split pane header can be dragged individually.
    fn drag_grip(color: gpui::Hsla) -> AnyElement {
        let dot = move || div().size(px(2.)).rounded_full().bg(color);
        v_flex()
            .flex_none()
            .gap(px(2.))
            .py(px(2.))
            .pr(px(2.))
            .children((0..3).map(|_| h_flex().gap(px(2.)).child(dot()).child(dot())))
            .into_any_element()
    }

    /// The other panes of a zoomed split are still there: "2 of 4", and all of them again.
    fn render_zoomed(&self, order: &[PaneId], shown: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let at = order.iter().position(|&p| p == shown).map_or(0, |i| i + 1);
        h_flex()
            .ml_auto()
            .flex_none()
            .items_center()
            .gap_1()
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(self.theme.muted_foreground)
                    .child(format!("{at} of {}", order.len())),
            )
            .child(
                Button::new(gpui::ElementId::Name(format!("unzoom-{shown}").into()))
                    .ghost()
                    .xsmall()
                    .label("Show All")
                    .tooltip("Restore split panes")
                    .debug_selector(|| "show-all-panes".into())
                    .on_click(cx.listener(|this, _, w, cx| {
                        cx.stop_propagation();
                        this.toggle_zoom(w, cx);
                    })),
            )
            .into_any_element()
    }

    /// A split pane's title bar: its drag grip, number, name or what runs there, and its own split
    /// and kill.
    fn render_header(
        &self,
        gid: u64,
        id: PaneId,
        zoomed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let g = self.tabs.groups.iter().find(|g| g.id == gid);
        let order = g.map(|g| layout::pane_order(&g.layout)).unwrap_or_default();
        let n = order.iter().position(|&p| p == id).map_or(0, |i| i + 1);
        let focused = g.is_some_and(|g| g.focused == id);
        let renaming = self
            .rename
            .as_ref()
            .filter(|r| r.target == RenameTarget::Pane(id))
            .map(|r| r.input.clone());
        let title = self.pane_title(id, cx);
        let weak = cx.entity().downgrade();
        // Not the header's click or double-click (a focus jump, a rename), and a double-click's
        // second click doesn't act again on what moved under it.
        let action =
            |name: &'static str,
             icon: IconName,
             tip: &'static str,
             run: fn(&mut Self, PaneId, &mut Window, &mut Context<Self>)| {
                let key = format!("{name}-{id}");
                let weak = weak.clone();
                Button::new(gpui::ElementId::Name(key.clone().into()))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .tooltip(tip)
                    .debug_selector(move || key)
                    .on_click(move |e, window, cx| {
                        cx.stop_propagation();
                        if e.click_count() < 2 {
                            let _ = weak.update(cx, |this, cx| {
                                this.last_header_click = None;
                                run(this, id, window, cx);
                            });
                        }
                    })
            };
        let dragged_pane = reorder::DraggedPane::new(id, gid, title.clone());
        let dragging_pane = self.active_drag == Some(ActiveTermDrag::Pane(id));
        let weak_drag = weak.clone();
        let other_tabs: Vec<(u64, String)> = self
            .tabs
            .groups
            .iter()
            .filter(|other| other.id != gid)
            .map(|other| (other.id, self.group_title(other.id, cx)))
            .collect();
        let can_detach = g.is_some_and(|g| g.panes.len() > 1);
        let weak_menu = weak.clone();
        let header_h = cx.app_theme().scaled(HEADER_HEIGHT);
        h_flex()
            .id(("pane-header", id))
            .group("pane-header")
            .relative()
            .h(header_h)
            .min_w_0()
            .overflow_hidden()
            .flex_none()
            .items_center()
            .gap_1p5()
            .pl_2p5()
            .pr_1()
            .border_b_1()
            .border_color(t.border)
            .bg(t.panel)
            .text_size(gpui::rems(0.71875))
            .when(dragging_pane, |d| d.opacity(0.45))
            .when(renaming.is_none(), |d| {
                d.cursor_grab().on_drag(dragged_pane, move |p, _, _, cx| {
                    let _ = weak_drag.update(cx, |this, cx| {
                        this.begin_pane_drag(id, cx);
                    });
                    cx.new(|_| p.clone())
                })
            })
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.kill(vec![id], "this terminal", window, cx);
                }),
            )
            .when(renaming.is_some(), |d| d.cursor_pointer())
            .when(focused, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(t.primary),
                )
            })
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                if e.click_count() >= 2 {
                    if this.last_header_click == Some(id) {
                        this.last_header_click = None;
                        this.start_rename(RenameTarget::Pane(id), window, cx);
                    }
                } else {
                    this.last_header_click = Some(id);
                    this.focus_pane(id, cx);
                    this.focus_active(window, cx);
                }
            }))
            .child(Self::drag_grip(if focused {
                t.muted_foreground
            } else {
                t.subtle
            }))
            .child(
                div()
                    .flex_none()
                    .rounded_sm()
                    .px_1()
                    .text_size(gpui::rems(0.625))
                    .when(focused, |d| {
                        d.bg(t.primary).text_color(t.primary_foreground)
                    })
                    .when(!focused, |d| {
                        d.bg(t.elevated).text_color(t.muted_foreground)
                    })
                    .child(n.to_string()),
            )
            .child(match renaming {
                Some(input) => self.rename_field(&input, 180., cx),
                None => div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .truncate()
                    .text_color(if focused {
                        t.chrome_foreground
                    } else {
                        t.muted_foreground
                    })
                    .child(gitviber_ui::widgets::single_line(&title))
                    .into_any_element(),
            })
            .children(self.look_of_pane(id).map(|l| attention::look_dot(l, cx)))
            .when(zoomed, |d| d.child(self.render_zoomed(&order, id, cx)))
            .child(
                h_flex()
                    .when(!zoomed, |d| d.ml_auto())
                    .flex_none()
                    .items_center()
                    .when(!focused, |d| {
                        d.invisible().group_hover("pane-header", |s| s.visible())
                    })
                    .child(action(
                        "split-right",
                        IconName::Columns2,
                        "Split right",
                        |this, id, w, cx| this.split(Dir::Row, Some(id), w, cx),
                    ))
                    .child(action(
                        "split-down",
                        IconName::Rows2,
                        "Split down",
                        |this, id, w, cx| this.split(Dir::Col, Some(id), w, cx),
                    ))
                    .child(action(
                        "kill-pane",
                        IconName::X,
                        "Close pane",
                        |this, id, w, cx| this.kill(vec![id], "this terminal", w, cx),
                    )),
            )
            .context_menu(move |menu, window, cx| {
                let item = |label: &'static str,
                            f: fn(
                    &mut TerminalPanel,
                    PaneId,
                    &mut Window,
                    &mut Context<TerminalPanel>,
                )| {
                    let weak = weak_menu.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| f(this, id, window, cx));
                    })
                };
                let other_tabs = other_tabs.clone();
                let weak_tabs = weak_menu.clone();
                menu.item(item("Rename…", |this, id, w, cx| {
                    this.start_rename(RenameTarget::Pane(id), w, cx)
                }))
                .separator()
                .item(item("Split Right", |this, id, w, cx| {
                    this.split(Dir::Row, Some(id), w, cx)
                }))
                .item(item("Split Down", |this, id, w, cx| {
                    this.split(Dir::Col, Some(id), w, cx)
                }))
                .separator()
                .item(
                    item("Move to New Tab", |this, id, w, cx| {
                        this.detach_pane_to_new_group(id, w, cx)
                    })
                    .disabled(!can_detach),
                )
                .when(!other_tabs.is_empty(), |m| {
                    m.submenu("Move to Tab", window, cx, move |mut sub, _, _| {
                        for (target_gid, label) in &other_tabs {
                            let target_gid = *target_gid;
                            let weak = weak_tabs.clone();
                            sub = sub.item(PopupMenuItem::new(label.clone()).on_click(
                                move |_, window, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.move_pane_to_group(id, target_gid, None, window, cx);
                                    });
                                },
                            ));
                        }
                        sub
                    })
                })
                .separator()
                .item(
                    item("Pop Out to Window", |this, id, w, cx| {
                        this.pop_out_pane(id, w, cx)
                    })
                    .icon(IconName::SquareArrowOutUpRight),
                )
                .separator()
                .item(item("Close Pane", |this, id, w, cx| {
                    this.kill(vec![id], "this terminal", w, cx)
                }))
            })
            .into_any_element()
    }

    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.find.as_ref()?;
        let t = &self.theme;
        let count = match &f.result {
            Err(e) => e.clone(),
            Ok(r) if f.input.read(cx).value().is_empty() => {
                let _ = r;
                String::new()
            }
            Ok(r) if r.total == 0 => "No results".into(),
            Ok(r) if r.more => format!("{} of {}+", r.index, r.total),
            Ok(r) => format!("{} of {}", r.index, r.total),
        };
        let toggle = |id: &'static str, icon: IconName, tip: &'static str, on: bool, which: u8| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(tip)
                .toggle(on, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_find_option(which, cx)))
        };
        Some(
            h_flex()
                .occlude()
                .key_context("TerminalFind")
                .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| {
                    let k = &e.keystroke;
                    if let Some(which) =
                        find_option_key(&k.key, &k.modifiers, cfg!(target_os = "macos"))
                    {
                        cx.stop_propagation();
                        this.toggle_find_option(which, cx);
                    }
                }))
                .absolute()
                .top(px(8.))
                .right(px(20.))
                .gap_1()
                .p_1()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(t.border_strong)
                .bg(t.elevated)
                .on_action(cx.listener(|this, _: &CloseFind, window, cx| {
                    this.close_find_bar(cx);
                    this.focus_active(window, cx);
                }))
                .on_action(cx.listener(|this, _: &FindPrev, _, cx| this.search(-1, cx)))
                .on_action(cx.listener(|this, _: &FindNext, _, cx| this.search(1, cx)))
                .child(div().w(px(200.)).child(Input::new(&f.input).xsmall()))
                .child(toggle(
                    "find-case",
                    IconName::CaseSensitive,
                    "Match case",
                    f.options.match_case,
                    0,
                ))
                .child(toggle(
                    "find-word",
                    IconName::WholeWord,
                    "Match whole word",
                    f.options.whole_word,
                    1,
                ))
                .child(toggle(
                    "find-regex",
                    IconName::Regex,
                    "Use regular expression",
                    f.options.regex,
                    2,
                ))
                .child(
                    div()
                        .min_w(px(56.))
                        .text_size(px(11.))
                        .text_color(if f.result.is_err() {
                            t.destructive
                        } else {
                            t.muted_foreground
                        })
                        .child(count),
                )
                .child(
                    Self::icon_button("find-prev", IconName::ArrowUp, "Previous match")
                        .on_click(cx.listener(|this, _, _, cx| this.search(-1, cx))),
                )
                .child(
                    Self::icon_button("find-next", IconName::ArrowDown, "Next match")
                        .on_click(cx.listener(|this, _, _, cx| this.search(1, cx))),
                )
                .child(
                    Self::icon_button("find-close", IconName::X, "Close").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.close_find_bar(cx);
                            this.focus_active(window, cx);
                        },
                    )),
                )
                .into_any_element(),
        )
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            let needs_restore = self.pre_spring_active.is_some() || !self.drag_unzoomed.is_empty();
            if needs_restore {
                let restore_gid = self.pre_spring_active.take();
                for zgid in self.drag_unzoomed.drain(..) {
                    if let Some(g) = self.tabs.groups.iter_mut().find(|g| g.id == zgid)
                        && g.panes.len() > 1
                    {
                        g.zoomed = true;
                    }
                }
                if let Some(gid) = restore_gid
                    && self.tabs.groups.iter().any(|g| g.id == gid)
                {
                    self.tabs.active = Some(gid);
                }
                let weak = cx.weak_entity();
                cx.defer_in(window, move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.apply_dims(cx);
                        this.focus_active(window, cx);
                        cx.notify();
                    });
                });
            }
            self.pane_drop = None;
            self.tab_drop = None;
            self.spring_load = None;
            self.active_drag = None;
            reorder::set_drag_outside(reorder::DragOutsideMode::Inside, cx);
        }
        let reduce_motion = cx.reduce_motion();
        if self
            .swipe
            .step_spring(cx.background_executor().now(), reduce_motion)
        {
            let weak = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
        let swipe_offset_x = self.swipe.offset_x(reduce_motion);
        let swipe_overlay = self.render_swipe_overlay(cx);
        let t = self.theme.clone();
        let toolbar = self.render_toolbar(window, cx);
        let group = self
            .active_group()
            .map(|g| (g.id, g.layout.clone(), g.focused, g.panes.len(), g.zoomed));
        let active_gid = group.as_ref().map(|g| g.0);
        self.split_bounds.borrow_mut().clear();
        let body: AnyElement = match group {
            Some((gid, layout, focused, n, zoomed)) => {
                let zoomed = zoomed && n > 1;
                let node = if zoomed {
                    Layout::Pane(focused)
                } else {
                    layout
                };
                self.render_node(gid, &node, vec![], n > 1, cx)
            }
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .text_size(px(12.))
                .text_color(t.foreground.opacity(0.65))
                .child("No terminal in this worktree")
                .child(
                    Button::new("empty-new")
                        .small()
                        .label("New Terminal")
                        .on_click(cx.listener(|this, _, w, cx| this.new_terminal(w, cx))),
                )
                .into_any_element(),
        };
        let root_drop_preview = self
            .pane_drop
            .and_then(|target| match target {
                reorder::PaneDropTarget::Root(side) => Some(side),
                reorder::PaneDropTarget::Pane(..) => None,
            })
            .map(|side| Self::drop_side_overlay(side, t.primary));
        let body_bounds_store = self.body_bounds.clone();
        let body_bounds_probe = canvas(
            move |bounds, _, _| body_bounds_store.set(Some(bounds)),
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let find = self.render_find(cx);
        let dragging = self.divider.is_some().then(|| {
            let weak = cx.entity().downgrade();
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let moving = weak.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = moving.update(cx, |this, cx| {
                                if e.pressed_button != Some(MouseButton::Left) {
                                    if this.divider.take().is_some() {
                                        this.focus_active(window, cx);
                                        cx.notify();
                                    }
                                    return;
                                }
                                this.drag_divider(e.position, cx);
                            });
                        }
                    });
                    let up = weak.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = up.update(cx, |this, cx| {
                                this.divider = None;
                                this.focus_active(window, cx);
                                cx.notify();
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full()
        });
        let drag_watcher = self.active_drag.is_some().then(|| {
            let weak = cx.entity().downgrade();
            // Placed first in the panel tree so its Bubble MouseUp listener runs strictly AFTER
            // every child `.on_drop` handler (GPUI dispatches Bubble in reverse paint order).
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let moving = weak.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = moving.update(cx, |this, cx| {
                                this.handle_drag_move(e.position, window, cx);
                            });
                        }
                    });
                    let up = weak.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = up.update(cx, |this, cx| {
                                this.handle_drag_release(e.position, window, cx);
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });
        v_flex()
            .id("terminal-panel")
            .track_focus(&self.focus)
            .key_context(PANEL_CONTEXT)
            .capture_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                if this.active_drag.is_some() && e.keystroke.key == "escape" {
                    cx.stop_active_drag(window);
                    this.cancel_drag_state(window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            // Each pane paints its own background. Stacking translucent fills hides the desktop.
            .when(active_gid.is_none(), |d| d.bg(t.background))
            .on_action(cx.listener(|this, _: &terminal::New, w, cx| this.new_terminal(w, cx)))
            .on_action(
                cx.listener(|this, _: &terminal::Split, w, cx| this.split(Dir::Row, None, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &terminal::SplitDown, w, cx| {
                    this.split(Dir::Col, None, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &terminal::Close, w, cx| this.close_focused(w, cx)))
            .on_action(cx.listener(|this, _: &terminal::FocusTabs, w, cx| this.focus_strip(w, cx)))
            .on_action(cx.listener(|this, _: &terminal::PrevPane, w, cx| this.step_pane(-1, w, cx)))
            .on_action(cx.listener(|this, _: &terminal::NextPane, w, cx| this.step_pane(1, w, cx)))
            .on_action(cx.listener(|this, _: &terminal::FocusLeft, w, cx| {
                this.focus_toward(Direction::Left, w, cx)
            }))
            .on_action(cx.listener(|this, _: &terminal::FocusRight, w, cx| {
                this.focus_toward(Direction::Right, w, cx)
            }))
            .on_action(cx.listener(|this, _: &terminal::FocusUp, w, cx| {
                this.focus_toward(Direction::Up, w, cx)
            }))
            .on_action(cx.listener(|this, _: &terminal::FocusDown, w, cx| {
                this.focus_toward(Direction::Down, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &terminal::ToggleMaximize, w, cx| {
                    this.toggle_maximize(w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &terminal::PopOut, w, cx| this.pop_out_active(w, cx)))
            .on_action(cx.listener(|this, _: &terminal::PopOutPane, w, cx| {
                if let Some(pane) = this.active_group().map(|g| g.focused) {
                    this.pop_out_pane(pane, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &terminal::MovePaneToNewTab, w, cx| {
                if let Some(pane) = this
                    .active_group()
                    .filter(|g| g.panes.len() > 1)
                    .map(|g| g.focused)
                {
                    this.detach_pane_to_new_group(pane, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &terminal::ZoomPane, w, cx| {
                if this.active_group().is_some_and(|g| g.panes.len() > 1) {
                    this.toggle_zoom(w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &terminal::RenamePane, w, cx| {
                if let Some(g) = this.active_group() {
                    let target = if g.panes.len() > 1 && !g.zoomed {
                        RenameTarget::Pane(g.focused)
                    } else {
                        RenameTarget::Tab(g.id)
                    };
                    this.start_rename(target, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &terminal::EqualizePanes, _, cx| {
                if let Some(gid) = this.active_group().map(|g| g.id) {
                    this.equalize(gid, None, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &terminal::FontZoomIn, _, cx| this.step_font(1, cx)))
            .on_action(cx.listener(|this, _: &terminal::FontZoomOut, _, cx| this.step_font(-1, cx)))
            .on_action(
                cx.listener(|this, _: &terminal::FontZoomReset, _, cx| this.step_font(0, cx)),
            )
            .on_action(cx.listener(|this, _: &editor::Find, w, cx| this.open_find(w, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.search(1, cx)))
            .on_action(cx.listener(|this, _: &FindPrev, _, cx| this.search(-1, cx)))
            .on_action(cx.listener(|this, _: &tab::Next, w, cx| this.step_group(1, w, cx)))
            .on_action(cx.listener(|this, _: &tab::Prev, w, cx| this.step_group(-1, w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto1, w, cx| this.go_group(Some(0), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto2, w, cx| this.go_group(Some(1), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto3, w, cx| this.go_group(Some(2), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto4, w, cx| this.go_group(Some(3), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto5, w, cx| this.go_group(Some(4), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto6, w, cx| this.go_group(Some(5), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto7, w, cx| this.go_group(Some(6), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Goto8, w, cx| this.go_group(Some(7), w, cx)))
            .on_action(cx.listener(|this, _: &tab::Last, w, cx| this.go_group(None, w, cx)))
            .children(drag_watcher)
            .child(toolbar)
            .child(
                div()
                    .id("terminal-body")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .on_drag_move(cx.listener(
                        move |this, e: &gpui::DragMoveEvent<reorder::DraggedPane>, _, cx| {
                            if !e.bounds.contains(&e.event.position) {
                                if this.pane_drop.is_some() {
                                    this.pane_drop = None;
                                    cx.notify();
                                }
                                return;
                            }
                            if let Some(gid) = active_gid {
                                let dragged = e.drag(cx);
                                let same_group =
                                    (dragged.from_group == gid).then_some(dragged.pane);
                                if let Some(side) =
                                    this.root_band_side(gid, e.event.position, false, same_group)
                                {
                                    let target = Some(reorder::PaneDropTarget::Root(side));
                                    if this.pane_drop != target {
                                        this.pane_drop = target;
                                        cx.notify();
                                    }
                                }
                            }
                        },
                    ))
                    .on_drop(cx.listener(
                        move |this, dragged: &reorder::DraggedPane, window, cx| {
                            let Some(gid) = active_gid else { return };
                            let Some(target) = this.pane_drop else {
                                return;
                            };
                            if dragged.from_group == gid {
                                this.move_pane_within_group_target(
                                    gid,
                                    dragged.pane,
                                    target,
                                    window,
                                    cx,
                                );
                            } else {
                                this.move_pane_to_group_target(
                                    dragged.pane,
                                    gid,
                                    Some(target),
                                    window,
                                    cx,
                                );
                            }
                        },
                    ))
                    .on_drag_move(cx.listener(
                        move |this, e: &gpui::DragMoveEvent<reorder::DraggedTerminal>, _, cx| {
                            let Some(gid) = active_gid else { return };
                            let dragged = e.drag(cx);
                            if dragged.gid == gid {
                                return;
                            }
                            if !e.bounds.contains(&e.event.position) {
                                if this.pane_drop.is_some() {
                                    this.pane_drop = None;
                                    cx.notify();
                                }
                                return;
                            }
                            if let Some(side) = this.root_band_side(
                                gid,
                                e.event.position,
                                dragged.pane_count > 1,
                                None,
                            ) {
                                let target = Some(reorder::PaneDropTarget::Root(side));
                                if this.pane_drop != target {
                                    this.pane_drop = target;
                                    cx.notify();
                                }
                            }
                        },
                    ))
                    .on_drop(cx.listener(
                        move |this, dragged: &reorder::DraggedTerminal, window, cx| {
                            let Some(gid) = active_gid else { return };
                            if dragged.gid == gid {
                                this.cancel_drag_state(window, cx);
                                return;
                            }
                            let Some(target) = this.pane_drop else {
                                return;
                            };
                            this.merge_group_into_target(dragged.gid, gid, target, window, cx);
                        },
                    ))
                    .child(body_bounds_probe)
                    .child(swipe::SwipeViewport::new(
                        "terminal-swipe-viewport",
                        cx.entity().downgrade(),
                        swipe_offset_x,
                        body,
                    ))
                    .children(root_drop_preview)
                    .children(swipe_overlay)
                    .children(find),
            )
            .children(dragging)
    }
}

/// Builds the `+` chevron dropdown for opening a terminal in another worktree/project or resuming.
fn build_new_elsewhere_menu(
    menu: PopupMenu,
    weak: WeakEntity<TerminalPanel>,
    worktrees: &[WorktreeInfo],
    projects: &[String],
) -> PopupMenu {
    let resume = weak.clone();
    let mut menu = menu
        .min_w(px(260.))
        .scrollable(true)
        .max_h(px(420.))
        .item(
            PopupMenuItem::new("Resume a Conversation…").on_click(move |_, window, cx| {
                let _ = resume.update(cx, |this, cx| {
                    this.ask_conversation(this.root.clone(), window, cx)
                });
            }),
        )
        .separator();
    if !worktrees.is_empty() {
        menu = menu.label("New terminal in worktree");
        for (ix, w) in worktrees.iter().enumerate() {
            let (weak, path) = (weak.clone(), w.path.clone());
            let name: SharedString = folder_name(&w.path).into();
            let branch: Option<SharedString> = w.branch.clone().map(SharedString::from);
            menu = menu.item(
                PopupMenuItem::element(move |_, _| {
                    h_flex()
                        .debug_selector(move || format!("new-elsewhere-wt-{ix}"))
                        .flex_1()
                        .min_w_0()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        .when_some(branch.clone(), |row, b| {
                            row.child(
                                div()
                                    .flex_none()
                                    .max_w(px(120.))
                                    .truncate()
                                    .opacity(0.65)
                                    .child(b),
                            )
                        })
                })
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.open_terminal(path.clone(), None, window, cx)
                    });
                }),
            );
        }
        menu = menu.separator();
    }
    if !projects.is_empty() {
        menu = menu.label("New terminal in project");
        for (ix, path) in projects.iter().enumerate() {
            let (weak, at) = (weak.clone(), PathBuf::from(path));
            // Where it is, as a worktree shows its branch: same-named
            // projects tell apart.
            let name: SharedString = folder_name(&at).into();
            let parent: Option<SharedString> = at
                .parent()
                .map(folder_name)
                .filter(|s| !s.is_empty())
                .map(SharedString::from);
            menu = menu.item(
                PopupMenuItem::element(move |_, _| {
                    h_flex()
                        .debug_selector(move || format!("new-elsewhere-proj-{ix}"))
                        .flex_1()
                        .min_w_0()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        .when_some(parent.clone(), |row, p| {
                            row.child(
                                div()
                                    .flex_none()
                                    .max_w(px(120.))
                                    .truncate()
                                    .opacity(0.65)
                                    .child(p),
                            )
                        })
                })
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.open_terminal(at.clone(), None, window, cx)
                    });
                }),
            );
        }
        menu = menu.separator();
    }
    menu.item(
        PopupMenuItem::new("Choose Folder…").on_click(move |_, window, cx| {
            let _ = weak.update(cx, |this, cx| this.choose_folder(window, cx));
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_options_flip_on_monacos_keys() {
        let m = |alt, platform, shift, control| gpui::Modifiers {
            alt,
            platform,
            shift,
            control,
            ..Default::default()
        };
        assert_eq!(
            find_option_key("c", &m(true, true, false, false), true),
            Some(0)
        );
        assert_eq!(
            find_option_key("w", &m(true, true, false, false), true),
            Some(1)
        );
        assert_eq!(
            find_option_key("r", &m(true, false, false, false), false),
            Some(2)
        );
        // ⌥C alone types ç on a Mac; ⌥⌘C elsewhere is the desktop's; Shift is another key.
        assert_eq!(
            find_option_key("c", &m(true, false, false, false), true),
            None
        );
        assert_eq!(
            find_option_key("c", &m(true, true, false, false), false),
            None
        );
        assert_eq!(
            find_option_key("c", &m(true, true, true, false), true),
            None
        );
        assert_eq!(
            find_option_key("x", &m(true, true, false, false), true),
            None
        );
    }
    #[test]
    fn a_tab_says_where_it_runs_and_a_split_each_pane() {
        let (tip, aria) = tab_label(
            None,
            "/w/a",
            Some("vim"),
            Some("main"),
            &[],
            Some("Claude Code working"),
        );
        assert_eq!(tip, "/w/a · vim · Claude Code working");
        assert_eq!(aria, "/w/a · vim · main · Claude Code working");
        let lines = [
            pane_line(1, "srv", None),
            pane_line(2, "claude", Some("Claude Code asks")),
        ];
        let (tip, aria) = tab_label(Some("api"), "/w/b", Some("ignored"), None, &lines, None);
        assert_eq!(tip, "api · /w/b\n1 · srv\n2 · claude — Claude Code asks");
        assert_eq!(
            aria,
            "api · /w/b · 2 panes; pane 1 · srv; pane 2 · claude — Claude Code asks"
        );
        assert_eq!(
            tab_label(None, "/", None, None, &[], None),
            ("/".into(), "/".into())
        );
    }

    /// Another project's tab names it beside its branch, unless its title does already.
    #[test]
    fn another_projects_tab_says_which() {
        assert_eq!(tab_aside("fix", Some("fix"), None), Some("fix".into()));
        assert_eq!(
            tab_aside("fix", Some("fix"), Some("api")),
            Some("api · fix".into())
        );
        assert_eq!(
            tab_aside("api", Some("main"), Some("api")),
            Some("main".into())
        );
        assert_eq!(tab_aside("src", None, Some("api")), Some("api".into()));
        assert_eq!(tab_aside("tmp", None, None), None);
    }

    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn a_picked_palette_holds_only_while_the_app_is_dark(cx: &mut TestAppContext) {
        use gitviber_ui::settings::{Appearance, TerminalColorTheme};
        gitviber_ui::test_support::config_dir("terminal-light-palette");
        cx.update(gitviber_ui::init);
        let colors =
            |light: bool, theme: TerminalColorTheme, floor: f32, cx: &mut TestAppContext| {
                cx.update(|cx| {
                    Settings::update(cx, |s| {
                        s.appearance = if light {
                            Appearance::Light
                        } else {
                            Appearance::Dark
                        };
                        s.terminal_theme = theme;
                        s.terminal_minimum_contrast = floor;
                    });
                });
                cx.run_until_parked();
                cx.update(|cx| {
                    (
                        theme_from(Settings::get(cx), cx.app_theme()),
                        cx.app_theme().clone(),
                    )
                })
            };
        let gruber = TerminalColorTheme::GruberDarker;

        // Dark: the palette's own colors, to the byte, and the contrast as set.
        let (term, app) = colors(false, gruber, 1., cx);
        let p = preset_palette("gruber-darker").expect("preset");
        assert_eq!(
            (
                term.background,
                term.foreground,
                term.cursor,
                term.cursor_text
            ),
            (p.background, p.foreground, p.cursor, p.cursor_text)
        );
        assert_eq!(
            (term.selection, term.selection_text, term.ansi),
            (p.selection, p.selection_text, p.ansi)
        );
        assert_eq!(term.minimum_contrast, 1.);
        assert!(!term.light_app);
        assert!(app.dark);

        // Light: the app's colors, as if it were followed, with a floor under the contrast.
        let (term, app) = colors(true, gruber, 1., cx);
        assert_eq!(term.background, app.terminal_background());
        assert_eq!(term.foreground, app.foreground);
        assert_eq!(term.ansi, ansi_colors(app.id.as_str(), false));
        assert_eq!(term.minimum_contrast, 3.);
        assert!(term.light_app);
        assert_eq!(colors(true, gruber, 4.5, cx).0.minimum_contrast, 4.5);
        // Following the app, a light one is as readable.
        let (followed, _) = colors(true, TerminalColorTheme::App, 1., cx);
        assert_eq!(followed.minimum_contrast, 3.);
        assert!(followed.light_app);
        assert_eq!(followed.background, term.background);
        // A dark one that follows gets no floor.
        let (followed, _) = colors(false, TerminalColorTheme::App, 1., cx);
        assert_eq!(followed.minimum_contrast, 1.);
        assert!(!followed.light_app);
    }

    /// Open terminals follow the app at once, and a program that asked (mode 2031) is told once.
    #[gpui::test]
    fn switching_the_app_to_light_tells_the_program_once(cx: &mut TestAppContext) {
        use gitviber_ui::settings::Appearance;
        cx.executor().allow_parking();
        gitviber_ui::test_support::config_dir("terminal-light-switch");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
        });
        let appearance = |to: Appearance, cx: &mut VisualTestContext| {
            cx.update(|_, cx| Settings::update(cx, |s| s.appearance = to));
            cx.run_until_parked();
        };
        let (host, cx) = cx.add_window_view(|_, cx| WsHost(cx.new(Workspace::new)));
        appearance(Appearance::Dark, cx);
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let panel = cx.update(|window, cx| {
            let ctx = PanelContext {
                workspace: ws.downgrade(),
                project: None,
            };
            cx.new(|cx| TerminalPanel::for_workspace(&ctx, window, cx))
        });
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(std::env::temp_dir(), None, window, cx)
        });
        let pane = panel.read_with(cx, |p, _| p.active_pane()).expect("a pane");
        let writes = pane.update(cx, |p, _| {
            p.session.emu.lock().feed(b"\x1b[?2031h");
            p.session.outbox.capture()
        });
        let background = |cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, _| {
                (p.theme.background, p.session.outbox.answers().background)
            })
        };
        let dark = background(cx);

        appearance(Appearance::Light, cx);
        assert_eq!(writes(), ["\x1b[?997;2n"]);
        let (shown, answered) = background(cx);
        assert_eq!(
            shown,
            cx.update(|_, cx| cx.app_theme().terminal_background())
        );
        // OSC 11 and `CSI ? 996 n` are answered from the new colors.
        assert_eq!(answered, crate::config::to_rgb(shown));
        pane.update(cx, |p, _| p.session.emu.lock().feed(b"\x1b[?996n"));
        assert_eq!(writes(), ["\x1b[?997;2n"]);

        appearance(Appearance::Dark, cx);
        assert_eq!(writes(), ["\x1b[?997;1n"]);
        assert_eq!(background(cx), dark);
        panel.update(cx, |p, cx| p.close_all(cx));
    }

    /// The status bar's tooltip says the user's name or a number, never a title, which a shell
    /// may set to the command it runs, password and all.
    #[gpui::test]
    fn a_sessions_name_is_never_a_title(cx: &mut TestAppContext) {
        real_shells(cx);
        gitviber_ui::test_support::config_dir("terminal-session-names");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx)
        });
        // As a workspace's panel joins them.
        let weak = panel.downgrade();
        cx.update(|window, cx| LivePanels::register(weak, window.window_handle(), false, cx));
        let pane = panel.read_with(cx, |p, _| p.active_pane()).expect("a pane");
        let names = |cx: &mut VisualTestContext| -> Vec<String> {
            cx.update(|_, cx| session_shells(cx).into_iter().map(|s| s.name).collect())
        };
        // A pane's shell starts with its first layout, on its own thread.
        let started = (0..100).any(|_| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            std::thread::sleep(std::time::Duration::from_millis(50));
            cx.run_until_parked();
            !names(cx).is_empty()
        });
        assert!(started, "a shell");
        pane.update(cx, |p, _| {
            p.set_title_for_test("mysql -u root -pSECRET shop")
        });
        assert_eq!(names(cx), ["Terminal 1"]);
        let id = panel.read_with(cx, |p, _| *p.panes.keys().next().expect("a pane"));
        panel.update(cx, |p, cx| p.rename_pane_from_sidebar(id, "db".into(), cx));
        assert_eq!(names(cx), ["db"]);
        panel.update(cx, |p, cx| p.close_all(cx));
    }

    struct WsHost(Entity<Workspace>);

    impl Render for WsHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// Drawn panes start shells, whose reader threads wake them as in the app: the test scheduler
    /// would fail the test on such a wake (one came on a loaded machine).
    fn real_shells(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
    }

    /// The terminal button's dot: a pane with news calls whatever folder it runs in.
    #[gpui::test]
    fn a_pane_anywhere_with_news_calls(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        for _ in 0..2 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        // As a workspace's panel joins them.
        let weak = panel.downgrade();
        cx.update(|window, cx| LivePanels::register(weak, window.window_handle(), false, cx));
        let calling = |cx: &mut VisualTestContext| cx.update(|_, cx| super::calling(cx));
        assert_eq!(calling(cx), None);
        panel.update(cx, |p, _| {
            p.panes.values_mut().next().expect("a pane").rang = true;
        });
        assert_eq!(calling(cx), Some(gitviber_ui::widgets::Look::Unread));
        panel.update(cx, |p, cx| p.close_all(cx));
        assert_eq!(calling(cx), None);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// The focused strip: arrows open tabs and keep the keys, ⌥→ moves the open tab, ↵ goes in;
    /// a screen reader gets the pane's screen without trailing blanks.
    #[gpui::test]
    fn the_focused_tab_strip_takes_the_arrows(cx: &mut TestAppContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        for _ in 0..3 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        let groups = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                let s = &p.tabs;
                (s.groups.iter().map(|g| g.id).collect::<Vec<_>>(), s.active)
            })
        };
        let (ids, active) = groups(cx);
        assert_eq!(active, Some(ids[2]));
        panel.update_in(cx, |p, window, cx| window.focus(&p.strip_focus, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("home");
        assert_eq!(groups(cx).1, Some(ids[0]));
        cx.simulate_keystrokes("right left right");
        assert_eq!(groups(cx).1, Some(ids[1]));
        cx.simulate_keystrokes("end right");
        assert_eq!(groups(cx).1, Some(ids[2]));
        assert!(cx.update(|window, cx| panel.read(cx).strip_focus.is_focused(window)));
        panel.update(cx, |p, cx| p.move_group(-1, cx));
        assert_eq!(groups(cx), (vec![ids[0], ids[2], ids[1]], Some(ids[2])));
        panel.update(cx, |p, cx| p.move_group(-1, cx));
        panel.update(cx, |p, cx| p.move_group(-1, cx));
        assert_eq!(groups(cx).0, vec![ids[2], ids[0], ids[1]]);
        // A drop and the tab's menu move any tab, not just the open one, which stays open.
        panel.update(cx, |p, cx| p.move_group_to(ids[1], 0, cx));
        assert_eq!(groups(cx), (vec![ids[1], ids[2], ids[0]], Some(ids[2])));
        panel.update(cx, |p, cx| p.nudge_group(ids[1], -1, cx));
        panel.update(cx, |p, cx| p.nudge_group(ids[0], 1, cx));
        assert_eq!(groups(cx).0, vec![ids[1], ids[2], ids[0]]);
        panel.update(cx, |p, cx| p.nudge_group(ids[1], 1, cx));
        panel.update(cx, |p, cx| p.move_group_to(ids[0], 1, cx));
        assert_eq!(groups(cx), (vec![ids[2], ids[0], ids[1]], Some(ids[2])));
        cx.simulate_keystrokes("enter");
        assert!(panel.read_with(cx, |p, _| p.rename.is_some()));
        cx.simulate_keystrokes("escape");
        assert!(panel.read_with(cx, |p, _| p.rename.is_none()));
        let pane = panel.read_with(cx, |p, _| p.active_pane()).expect("a pane");
        assert!(cx.update(|window, cx| pane.read(cx).focus_handle(cx).is_focused(window)));
        let text = pane.update(cx, |p, _| {
            p.session.emu.lock().feed(b"\x1b[2J\x1b[Hone  \r\ntwo\r\n");
            p.screen_text()
        });
        assert!(text.starts_with("one\ntwo"), "{text:?}");
        assert!(text.lines().all(|l| l.trim_end() == l));
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// Row 7: a tab opened past a narrow strip's edge scrolls into view, by as much as it needs; a
    /// redraw with the same tab open leaves the strip where the user scrolled it.
    #[gpui::test]
    fn the_open_tab_scrolls_into_view(cx: &mut TestAppContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(360.), px(300.)));
        for _ in 0..8 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        draw(cx);
        // The open tab's place in the strip as drawn, and the strip's.
        let shown = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                let s = &p.tabs;
                let at = s
                    .groups
                    .iter()
                    .position(|g| Some(g.id) == s.active)
                    .unwrap();
                let mut tab = p.strip_scroll.bounds_for_item(at).expect("a tab");
                tab.origin += p.strip_scroll.offset();
                (tab, p.strip_scroll.bounds())
            })
        };
        let (tab, strip) = shown(cx);
        assert!(strip.size.width < tab.size.width * 8., "the tabs overflow");
        assert_eq!(tab.right(), strip.right());
        panel.update_in(cx, |p, window, cx| window.focus(&p.strip_focus, cx));
        draw(cx);
        cx.simulate_keystrokes("home");
        draw(cx);
        let (tab, strip) = shown(cx);
        assert_eq!(tab.left(), strip.left());
        let scrolled = gpui::point(px(-40.), px(0.));
        panel.update(cx, |p, _| p.strip_scroll.set_offset(scrolled));
        draw(cx);
        assert_eq!(
            panel.read_with(cx, |p, _| p.strip_scroll.offset()),
            scrolled
        );
        // Whole again after whatever changes the strip's room or the tab's width: here a
        // narrower panel, a split (a wider tab, and Zoom in the toolbar) and a rename.
        let whole = |cx: &mut VisualTestContext, after: &str| {
            draw(cx);
            let (tab, strip) = shown(cx);
            assert!(
                tab.left() >= strip.left() && tab.right() <= strip.right(),
                "cut after {after}: {tab:?} in {strip:?}"
            );
        };
        // To the strip's far end again, from where the last tab is in sight.
        cx.simulate_keystrokes("end");
        draw(cx);
        cx.simulate_resize(gpui::size(px(300.), px(300.)));
        whole(cx, "a narrower panel");
        panel.update_in(cx, |p, window, cx| p.split(Dir::Row, None, window, cx));
        whole(cx, "a split");
        panel.update(cx, |p, cx| {
            let active = p.tabs.active.expect("a tab");
            let group = p.tabs.groups.iter_mut().find(|g| g.id == active);
            group.expect("the open tab").name = Some("a much longer name for it".into());
            cx.notify();
        });
        whole(cx, "a rename");
        // Scrolled away by hand it stays away, until the tab is picked again.
        panel.update(cx, |p, cx| {
            p.strip_scroll.set_offset(gpui::point(px(0.), px(0.)));
            cx.notify();
        });
        draw(cx);
        assert_eq!(
            panel.read_with(cx, |p, _| p.strip_scroll.offset()),
            gpui::point(px(0.), px(0.))
        );
        let last = panel.read_with(cx, |p, _| p.tabs.active.expect("a tab"));
        panel.update_in(cx, |p, window, cx| p.activate_group(last, window, cx));
        whole(cx, "picking the open tab again");
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    struct Host;
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// A launch draws the terminal before its project opens: that first terminal, untouched, gives
    /// way to one in the project; one typed into stays. A project already open when the panel is
    /// built is where its first terminal starts. The tabs are the window's: another project
    /// opened keeps them all and the open one, and a new terminal starts in that project.
    #[gpui::test]
    fn the_first_terminal_starts_in_the_project(cx: &mut TestAppContext) {
        let base = std::env::temp_dir().join(format!("gitviber-term-home-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        // Plain folders open as projects under their real path ($TMPDIR is a link on macOS).
        let base = base.canonicalize().unwrap();
        let (home, a, b) = (base.join("home"), base.join("a"), base.join("b"));
        for d in [&home, &a, &b] {
            std::fs::create_dir_all(d).unwrap();
        }
        // SAFETY: nextest gives each test its own process; nothing else reads these meanwhile.
        unsafe {
            std::env::set_var("GITVIBER_CONFIG_DIR", base.join("config"));
            std::env::set_var("HOME", &home);
        }
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let panel_of = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                Workspace::ensure_panel(ws, "terminal", window, cx)
                    .and_then(|p| p.view().downcast::<TerminalPanel>().ok())
                    .expect("the terminal panel")
            })
        };
        let cwds = |panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, cx| {
                let mut all: Vec<PathBuf> = p.panes().map(|v| v.read(cx).cwd().into()).collect();
                all.sort();
                all
            })
        };
        let open = |ws: &Entity<Workspace>, root: &Path, cx: &mut VisualTestContext| {
            let root = root.to_path_buf();
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(root, window, cx)));
            cx.run_until_parked();
        };
        let workspace = |cx: &mut VisualTestContext| {
            let ws = cx.update(|_, cx| cx.new(Workspace::new));
            ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
            ws
        };

        // Shown before the project: its terminal starts at home, then moves to the project.
        let ws = workspace(cx);
        let panel = panel_of(&ws, cx);
        cx.run_until_parked();
        assert_eq!(cwds(&panel, cx), vec![home.clone()]);
        open(&ws, &a, cx);
        assert_eq!(panel.read_with(cx, |p, _| p.worktree().to_path_buf()), a);
        assert_eq!(cwds(&panel, cx), vec![a.clone()]);
        let tabs = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| (p.tabs.groups.len(), p.active_pane()))
        };
        let in_a = tabs(cx);
        // Another project later is a switch: the first one's terminal stays, still the open one.
        open(&ws, &b, cx);
        assert_eq!(panel.read_with(cx, |p, _| p.worktree().to_path_buf()), b);
        assert_eq!(cwds(&panel, cx), vec![a.clone()]);
        assert_eq!(tabs(cx), in_a);
        panel.update_in(cx, |p, window, cx| p.new_terminal(window, cx));
        assert_eq!(cwds(&panel, cx), vec![a.clone(), b.clone()]);
        let in_b = tabs(cx);
        assert_eq!(in_b.0, 2);
        assert_ne!(in_b.1, in_a.1);
        // And back: both tabs, the one open before the switch still open.
        open(&ws, &a, cx);
        assert_eq!(cwds(&panel, cx), vec![a.clone(), b.clone()]);
        assert_eq!(tabs(cx), in_b);
        panel.update(cx, |p, cx| p.close_all(cx));

        // Typed into before the project came: kept.
        let ws = workspace(cx);
        let panel = panel_of(&ws, cx);
        cx.run_until_parked();
        let first = panel
            .read_with(cx, |p, _| p.active_pane())
            .expect("a terminal");
        first.update_in(cx, |p, window, cx| p.paste_text("ls".into(), window, cx));
        open(&ws, &a, cx);
        assert_eq!(cwds(&panel, cx), vec![home.clone()]);
        assert_eq!(panel.read_with(cx, |p, _| p.active_pane()), Some(first));
        panel.update(cx, |p, cx| p.close_all(cx));

        // Built with the project open (⌘J later on): it starts there.
        let ws = workspace(cx);
        open(&ws, &b, cx);
        let panel = panel_of(&ws, cx);
        cx.run_until_parked();
        assert_eq!(cwds(&panel, cx), vec![b.clone()]);
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// ⌘T (the menu's and the palette's New Terminal) on a hidden panel that was never built:
    /// built outside the workspace's update (its constructor reads the workspace), shown, one
    /// new terminal, last run's offered beside it. Hidden again it adds one; emptied, ⌘J starts one.
    #[gpui::test]
    fn new_terminal_opens_a_hidden_or_unbuilt_panel(cx: &mut TestAppContext) {
        let base = std::env::temp_dir().join(format!("gitviber-term-new-{}", std::process::id()));
        let (home, config) = (base.join("home"), base.join("config"));
        for d in [&home, &config] {
            std::fs::create_dir_all(d).unwrap();
        }
        let saved = serde_json::json!({ home.to_string_lossy(): {
            "savedAt": 1.0, "active": 0, "groups": [{"focused": 0, "panes": [{"cwd": home}]}]
        }});
        std::fs::write(config.join("terminals.json"), saved.to_string()).unwrap();
        // SAFETY: nextest gives each test its own process; nothing else reads these meanwhile.
        unsafe {
            std::env::set_var("GITVIBER_CONFIG_DIR", &config);
            std::env::set_var("HOME", &home);
        }
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let ws = cx.update(|window, cx| {
            let ws = cx.new(Workspace::new);
            Workspace::register_window(&ws, window, cx);
            window.activate_window();
            ws
        });
        let shown = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.is_open(Slot::Bottom));
        let panel = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.built_panel("terminal").cloned())
                .and_then(|p| p.view().downcast::<TerminalPanel>().ok())
        };
        let count = |p: &Entity<TerminalPanel>, cx: &mut VisualTestContext| {
            p.read_with(cx, |p, _| p.panes.len())
        };
        assert!(!shown(cx) && panel(cx).is_none());

        cx.dispatch_action(terminal::New);
        cx.run_until_parked();
        let p = panel(cx).expect("built by ⌘T");
        assert!(shown(cx));
        assert_eq!(count(&p, cx), 1);
        assert_eq!(ws.update(cx, |ws, _| ws.take_toasts()).len(), 1);
        p.update_in(cx, |p, window, cx| p.accept_restore(window, cx));
        assert_eq!(count(&p, cx), 2);

        let original = cx
            .update(super::voice_target)
            .expect("visible voice target");
        ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, false, cx));
        assert!(cx.update(super::voice_target).is_none());
        cx.dispatch_action(terminal::New);
        cx.run_until_parked();
        assert!(shown(cx));
        assert_eq!(count(&p, cx), 3);
        cx.update(|window, cx| {
            assert_ne!(
                super::voice_target(window, cx).unwrap().entity_id(),
                original.entity_id()
            );
            assert!(!super::inject_dictated_text(
                window,
                Some(&original),
                "old draft",
                false,
                cx
            ));
        });

        // And into the one on screen it arrives, with Enter only when asked for.
        let target = cx.update(super::voice_target).unwrap();
        let pane = target.upgrade().unwrap();
        let _ = pane.read_with(cx, |p, _| p.session.written());
        for (auto_submit, sent) in [
            (false, vec!["git status"]),
            (true, vec!["git status", "\r"]),
        ] {
            cx.update(|window, cx| {
                assert!(super::inject_dictated_text(
                    window,
                    Some(&target),
                    " git status ",
                    auto_submit,
                    cx
                ));
            });
            assert_eq!(pane.read_with(cx, |p, _| p.session.written()), sent);
        }

        p.update_in(cx, |p, window, cx| {
            while p.has_terminals() {
                p.close_tab_at(0, window, cx);
            }
        });
        cx.run_until_parked();
        assert!(!shown(cx));
        ws.update(cx, |ws, cx| ws.toggle(Slot::Bottom, cx));
        cx.run_until_parked();
        assert_eq!(count(&p, cx), 1);

        p.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Another view's line runs in a new tab of the window's terminal, built outside the
    /// workspace's update (built inside, its constructor reading the workspace panicked); a
    /// look without `show` neither builds nor shows it.
    #[gpui::test]
    fn a_line_runs_in_a_new_tab_of_an_unbuilt_panel(cx: &mut TestAppContext) {
        let base = std::env::temp_dir().join(format!("gitviber-term-run-{}", std::process::id()));
        let (home, repo) = (base.join("home"), base.join("repo"));
        for d in [&home, &repo] {
            std::fs::create_dir_all(d).unwrap();
        }
        // SAFETY: nextest gives each test its own process; nothing else reads these meanwhile.
        unsafe {
            std::env::set_var("GITVIBER_CONFIG_DIR", base.join("config"));
            std::env::set_var("HOME", &home);
        }
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let ws = cx.update(|window, cx| {
            let ws = cx.new(Workspace::new);
            Workspace::register_window(&ws, window, cx);
            ws
        });
        assert!(
            cx.update(|window, cx| window_panel(window, cx, false))
                .is_none()
        );
        assert!(!ws.read_with(cx, |ws, _| ws.is_open(Slot::Bottom)));

        assert!(cx.update(|window, cx| run_in_new_tab(repo.clone(), "gh auth login", window, cx)));
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.is_open(Slot::Bottom)));
        let p = cx
            .update(|window, cx| window_panel(window, cx, false))
            .expect("built for the line");
        let (cwd, run) = p.read_with(cx, |p, cx| {
            let pane = p.active_pane().expect("the new tab");
            let pane = pane.read(cx);
            (pane.cwd().to_path_buf(), pane.run.clone())
        });
        assert_eq!(cwd, repo);
        // Typed alone, it waited at the prompt for an Enter.
        assert_eq!(run.as_deref(), Some("gh auth login\r"));

        p.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A new worktree's terminal with nothing to run types nothing: an Enter at its first
    /// prompt showed the prompt twice.
    #[gpui::test]
    fn a_new_worktrees_terminal_types_only_a_command(cx: &mut TestAppContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        let mut typed = |command: &str| {
            panel.update_in(cx, |p, window, cx| {
                let made = gitviber_refs::worktrees::WorktreeEvent::Created {
                    path: dir.to_string_lossy().into_owned(),
                    command: Some(command.into()),
                };
                p.on_worktree(&made, window, cx);
                let pane = p.active_pane().expect("its terminal");
                pane.read(cx).run.clone()
            })
        };
        assert_eq!(typed(""), None);
        assert_eq!(typed("claude").as_deref(), Some("claude\r"));
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// The panel under a focusable stand-in for the commit box.
    struct Beside {
        panel: Entity<TerminalPanel>,
        elsewhere: FocusHandle,
    }

    impl Render for Beside {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let elsewhere = self.elsewhere.clone();
            v_flex()
                .key_context(gitviber_ui::keymap::ROOT_CONTEXT)
                .size_full()
                .child(
                    div()
                        .id("elsewhere")
                        .track_focus(&self.elsewhere)
                        .h(px(40.))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.focus(&elsewhere, cx)
                        }),
                )
                .child(div().flex_1().min_h_0().child(self.panel.clone()))
        }
    }

    fn beside(
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalPanel>, FocusHandle, &mut VisualTestContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (host, cx) = cx.add_window_view(|window, cx| Beside {
            panel: cx.new(|cx| {
                TerminalPanel::new(
                    core,
                    std::env::temp_dir(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                )
            }),
            elsewhere: cx.focus_handle(),
        });
        let (panel, elsewhere) = host.read_with(cx, |h, _| (h.panel.clone(), h.elsewhere.clone()));
        cx.update(|window, _| window.activate_window());
        (panel, elsewhere, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    /// A click on the tab already open leaves the keys in its terminal, where the next letter or
    /// ⌫ is meant; a double click still renames it.
    #[gpui::test]
    fn clicking_the_open_tab_keeps_the_keys_in_its_terminal(cx: &mut TestAppContext) {
        let (panel, elsewhere, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        for _ in 0..2 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        cx.update(|window, cx| window.focus(&elsewhere, cx));
        draw(cx);
        let tab = panel.read_with(cx, |p, _| {
            let mut tab = p.strip_scroll.bounds_for_item(1).expect("the open tab");
            tab.origin += p.strip_scroll.offset();
            tab.center()
        });
        cx.simulate_click(tab, gpui::Modifiers::none());
        draw(cx);
        let pane = panel.read_with(cx, |p, _| p.active_pane()).expect("a pane");
        assert!(cx.update(|window, cx| pane.read(cx).focus_handle(cx).is_focused(window)));
        cx.simulate_keystrokes("backspace");
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.groups.len()), 2);

        cx.simulate_event(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: tab,
            modifiers: gpui::Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: tab,
            modifiers: gpui::Modifiers::none(),
            click_count: 2,
        });
        assert!(panel.read_with(cx, |p, _| p.rename.is_some()));
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A pane of a split that asks is ringed until it has the keys.
    #[gpui::test]
    fn a_pane_that_asks_is_ringed_until_focused(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            p.split(Dir::Row, None, window, cx);
        });
        let panes = panel.read_with(cx, |p, _| p.tabs.groups[0].panes.clone());
        panel.update(cx, |p, cx| {
            p.panes.get_mut(&panes[0]).unwrap().agent = Some(crate::agent::PaneAgent {
                name: "Claude Code".into(),
                command: None,
                session: None,
                cwd: None,
                state: Some(crate::agent::AgentState::Waiting),
            });
            cx.notify();
        });
        draw(cx);
        let ring = format!("pane-asks-{}", panes[0]);
        let ring: &'static str = ring.leak();
        assert!(cx.debug_bounds(ring).is_some(), "asking, not looked at");
        panel.update_in(cx, |p, window, cx| {
            p.focus_pane(panes[0], cx);
            p.focus_active(window, cx);
        });
        draw(cx);
        assert!(cx.debug_bounds(ring).is_none(), "looked at");
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// ⌘1–⌘9 pick the terminal's tabs in both presets; the VS Code preset's ⌃1–⌃9 go on to the
    /// code area's (none here), leaving the terminal's open tab as it was.
    #[gpui::test]
    fn cmd_digits_pick_the_terminals_tabs_and_ctrl_digits_go_on(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("term-tab-numbers");
        // The keymap as the app has it, VS Code's: `pressed` tells the keys apart.
        cx.update(gitviber_ui::init);
        let (panel, _, cx) = beside(cx);
        cx.update(|_, cx| gitviber_ui::keymap::install(cx));
        let dir = std::env::temp_dir();
        for _ in 0..3 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        draw(cx);
        let groups = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                let s = &p.tabs;
                (s.groups.iter().map(|g| g.id).collect::<Vec<_>>(), s.active)
            })
        };
        let (ids, _) = groups(cx);
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            draw(cx);
            groups(cx).1
        };
        // The terminal's digits are ⌘ on macOS and Ctrl on Linux; the code area's are ⌃ and Alt.
        let (term, code) = if cfg!(target_os = "macos") {
            ("cmd", "ctrl")
        } else {
            ("ctrl", "alt")
        };
        assert_eq!(press(&format!("{term}-1"), cx), Some(ids[0]));
        assert_eq!(press(&format!("{term}-2"), cx), Some(ids[1]));
        assert_eq!(
            press(&format!("{code}-3"), cx),
            Some(ids[1]),
            "the code area's"
        );
        assert_eq!(press(&format!("{code}-0"), cx), Some(ids[1]));
        assert_eq!(press(&format!("{term}-9"), cx), Some(ids[2]));
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// Row 66: a pane's Tab is the shell's, so terminal.focusTabs takes the keys to the strip.
    /// There ←/→ open tabs, ⌥← moves one, ⌘W closes it and the keys stay, Esc and ↵ go back in.
    #[gpui::test]
    fn focus_tabs_steps_out_to_the_strip_and_esc_goes_back(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        let mac = cfg!(target_os = "macos");
        cx.update(|_, cx| {
            cx.bind_keys(gitviber_ui::keymap::key_bindings(
                Default::default(),
                &Default::default(),
                mac,
            ))
        });
        let dir = std::env::temp_dir();
        for _ in 0..3 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        draw(cx);
        let groups = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                let s = &p.tabs;
                (s.groups.iter().map(|g| g.id).collect::<Vec<_>>(), s.active)
            })
        };
        let on_strip = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| panel.read(cx).strip_focus.is_focused(window))
        };
        let in_pane = |cx: &mut VisualTestContext| {
            let pane = panel.read_with(cx, |p, _| p.active_pane()).expect("a pane");
            cx.update(|window, cx| pane.read(cx).focus_handle(cx).is_focused(window))
        };
        // Unbound off macOS: there the palette runs it.
        let focus_tabs = |cx: &mut VisualTestContext| {
            if mac {
                cx.simulate_keystrokes("ctrl-cmd-t");
            } else {
                cx.dispatch_action(terminal::FocusTabs);
            }
            draw(cx);
        };
        let (ids, _) = groups(cx);
        assert!(in_pane(cx));
        focus_tabs(cx);
        assert!(on_strip(cx));
        cx.simulate_keystrokes("left");
        assert_eq!(groups(cx).1, Some(ids[1]));
        cx.simulate_keystrokes("alt-left");
        assert_eq!(groups(cx), (vec![ids[1], ids[0], ids[2]], Some(ids[1])));
        cx.simulate_keystrokes("escape");
        assert!(in_pane(cx));
        focus_tabs(cx);
        cx.simulate_keystrokes("secondary-w");
        draw(cx);
        assert_eq!(groups(cx).0, vec![ids[0], ids[2]]);
        assert!(on_strip(cx));
        cx.simulate_keystrokes("enter");
        assert!(panel.read_with(cx, |p, _| p.rename.is_some()));
        cx.simulate_keystrokes("escape");
        assert!(panel.read_with(cx, |p, _| p.rename.is_none()));
        assert!(in_pane(cx));
        focus_tabs(cx);
        assert!(on_strip(cx));
        cx.simulate_keystrokes("space");
        assert!(in_pane(cx));
        focus_tabs(cx);
        assert!(on_strip(cx));
        focus_tabs(cx);
        assert!(in_pane(cx), "pressed again, the shortcut goes back in");
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A tab read outside the repo is read again once it was back in and leaves again: its
    /// branch may have moved meanwhile.
    #[gpui::test]
    fn a_tab_that_leaves_the_repo_again_is_read_again(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        let b = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(b.clone(), None, window, cx)
        });
        let gid = panel.read_with(cx, |p, _| p.tabs.groups[0].id);
        let worktree = |path: PathBuf| WorktreeInfo { path, branch: None };
        let a = worktree(PathBuf::from("/gitviber-test/a"));
        // Drawn without parking: a read started by the draw is still pending.
        let shown_with = |list: Vec<WorktreeInfo>, cx: &mut VisualTestContext| {
            panel.update(cx, |p, cx| p.set_worktrees(list, cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            panel.read_with(cx, |p, _| {
                (
                    p.outside.contains_key(&gid),
                    p.outside_reads.contains_key(&gid),
                )
            })
        };
        assert_eq!(shown_with(vec![a.clone()], cx), (true, true));
        cx.run_until_parked();
        assert_eq!(shown_with(vec![a.clone()], cx), (true, false), "read once");
        assert_eq!(shown_with(vec![a.clone(), worktree(b)], cx), (false, false));
        assert_eq!(shown_with(vec![a], cx), (true, true), "read again");
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    fn has_keys(handle: &FocusHandle, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| handle.is_focused(window))
    }

    /// Only a close that takes the keys moves them: a shell exiting (or its worktree removed)
    /// while the user types elsewhere leaves them there; the focused pane's exit gives them to the
    /// open tab's pane, as does a menu's Close that put its focus back on the pane it closed. The
    /// last one going leaves the panel empty and the keys where they were.
    #[gpui::test]
    fn a_close_moves_the_keys_only_when_it_took_them(cx: &mut TestAppContext) {
        let (panel, elsewhere, cx) = beside(cx);
        let dir = std::env::temp_dir();
        for _ in 0..4 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        let active = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| p.active_pane()).expect("a pane")
        };
        let exit = |pane: &Entity<TerminalPane>, cx: &mut VisualTestContext| {
            pane.update(cx, |_, cx| cx.emit(PaneEvent::Exited { quick: false }));
            cx.run_until_parked();
            draw(cx);
        };
        let keys_of = |pane: &Entity<TerminalPane>, cx: &mut VisualTestContext| {
            let handle = pane.read_with(cx, |p, cx| p.focus_handle(cx));
            has_keys(&handle, cx)
        };
        let count = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.panes.len());

        cx.update(|window, cx| window.focus(&elsewhere, cx));
        draw(cx);
        let open = active(cx);
        exit(&open, cx);
        let background = panel.read_with(cx, |p, _| {
            let open = p.active_pane();
            p.panes().find(|v| Some(*v) != open.as_ref()).cloned()
        });
        exit(&background.expect("a tab in the back"), cx);
        assert_eq!(count(cx), 2);
        assert!(has_keys(&elsewhere, cx));

        let open = active(cx);
        open.update_in(cx, |p, window, cx| p.focus(window, cx));
        draw(cx);
        exit(&open, cx);
        assert_eq!(count(cx), 1);
        assert!(keys_of(&active(cx), cx));

        // Close Terminal in a tab's menu: the menu has the keys, its dismiss gives them back to the
        // pane it closed, after the close.
        let menu = cx.update(|_, cx| cx.focus_handle());
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx)
        });
        draw(cx);
        let (victim, survivor) = panel.read_with(cx, |p, _| {
            let open = p.active_pane().expect("a pane");
            let other = p.panes().find(|v| **v != open).cloned().expect("another");
            (open, other)
        });
        panel.update_in(cx, |p, window, cx| {
            let handle = victim.read(cx).focus_handle(cx);
            window.focus(&menu, cx);
            p.close_pane(victim.read(cx).id(), window, cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        draw(cx);
        assert!(keys_of(&survivor, cx));

        cx.update(|window, cx| window.focus(&elsewhere, cx));
        draw(cx);
        exit(&survivor, cx);
        assert_eq!(count(cx), 0);
        assert!(has_keys(&elsewhere, cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A split adds Zoom to the toolbar: the buttons under the pointer stay where they are.
    #[gpui::test]
    fn a_split_leaves_the_toolbar_buttons_where_they_were(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(std::env::temp_dir(), None, window, cx);
        });
        let buttons = |cx: &mut VisualTestContext| {
            draw(cx);
            ["toolbar-split-right", "toolbar-split-down", "toolbar-close"]
                .map(|button| cx.debug_bounds(button).expect("on screen"))
        };
        let alone = buttons(cx);
        assert!(cx.debug_bounds("toolbar-zoom").is_none());
        panel.update_in(cx, |p, window, cx| p.split(Dir::Col, None, window, cx));
        assert_eq!(buttons(cx), alone);
        let zoom = cx.debug_bounds("toolbar-zoom").expect("a split zooms");
        assert!(zoom.right() <= alone[0].left(), "left of every button");
    }

    /// A pane header's buttons are theirs alone: Split right splits once and leaves the keys in
    /// the new pane, and a double-click's second click on the button under it splits nothing
    /// more and names nothing. Clicks in a name being typed stay in it; a click elsewhere ends it
    /// and keeps the keys where it went, ↵ gives them back to the terminal.
    #[gpui::test]
    fn header_buttons_and_names_keep_their_clicks(cx: &mut TestAppContext) {
        let (panel, elsewhere, cx) = beside(cx);
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            p.split(Dir::Row, None, window, cx);
        });
        let order = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                layout::pane_order(&p.active_group().expect("a tab").layout)
            })
        };
        let first = order(cx)[0];
        let keys_in = |id: PaneId, cx: &mut VisualTestContext| {
            let handle = panel.read_with(cx, |p, cx| p.panes[&id].view.read(cx).focus_handle(cx));
            has_keys(&handle, cx)
        };
        let renaming = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.rename.is_some());
        let bounds = |selector: String, cx: &mut VisualTestContext| {
            cx.debug_bounds(Box::leak(selector.into_boxed_str()))
                .expect("on screen")
        };
        let click = |at: Point<Pixels>, count: usize, cx: &mut VisualTestContext| {
            let modifiers = gpui::Modifiers::none();
            cx.simulate_event(gpui::MouseDownEvent {
                position: at,
                modifiers,
                button: MouseButton::Left,
                click_count: count,
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                modifiers,
                button: MouseButton::Left,
                click_count: count,
            });
            draw(cx);
        };
        panel.update_in(cx, |p, window, cx| {
            p.focus_pane(first, cx);
            p.focus_active(window, cx);
        });
        draw(cx);

        let split = bounds(format!("split-right-{first}"), cx).center();
        click(split, 1, cx);
        let after = order(cx);
        assert_eq!(after.len(), 3);
        assert!(keys_in(after[1], cx), "the new pane has the keys");
        click(split, 2, cx);
        assert_eq!(order(cx).len(), 3);
        assert!(!renaming(cx));

        // A double-click on the header itself names its pane.
        let button = bounds(format!("split-right-{}", after[1]), cx);
        let title = gpui::point(button.left() - px(60.), button.center().y);
        click(title, 1, cx);
        click(title, 2, cx);
        assert!(renaming(cx));
        let field = bounds("terminal-rename".into(), cx).center();
        let input = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| p.rename.as_ref().map(|r| r.input.clone()))
        };
        let naming = input(cx).expect("naming");
        for count in [1, 2] {
            click(field, count, cx);
            assert_eq!(input(cx).as_ref(), Some(&naming), "the same name field");
            assert!(has_keys(
                &naming.read_with(cx, |i, cx| i.focus_handle(cx)),
                cx
            ));
        }

        click(gpui::point(px(10.), px(20.)), 1, cx);
        assert!(!renaming(cx));
        assert!(has_keys(&elsewhere, cx), "the click's focus stays");

        panel.update_in(cx, |p, window, cx| {
            p.start_rename(RenameTarget::Pane(first), window, cx)
        });
        draw(cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(!renaming(cx));
        assert!(keys_in(
            panel.read_with(cx, |p, _| p.active_group().expect("a tab").focused),
            cx
        ));

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// Terminals opened and closed leave no entity behind: no task, subscription or callback
    /// holds a pane, so its terminal and scrollback go with it.
    #[gpui::test]
    fn closing_terminals_gives_back_their_entities(cx: &mut TestAppContext) {
        real_shells(cx);
        // /bin/sh in a home of its own: the owner's shell and rc files ran commands at startup,
        // which on a loaded machine were still running when the test closed the tab.
        let home = gitviber_ui::test_support::config_dir("term-close");
        // SAFETY: nextest gives each test its own process; no shell has started yet.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("SHELL", "/bin/sh");
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let before = cx.update(|cx| cx.leak_detector_snapshot());
        {
            let (panel, cx) = cx.add_window_view(|window, cx| {
                TerminalPanel::new(
                    core.clone(),
                    dir.clone(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                )
            });
            for round in 0..3 {
                for _ in 0..3 {
                    panel.update_in(cx, |p, window, cx| {
                        p.open_terminal(dir.clone(), None, window, cx)
                    });
                }
                panel.update_in(cx, |p, window, cx| p.split(Dir::Row, None, window, cx));
                cx.update(|window, _| window.activate_window());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
                // Exercise horizontal swipe commit, cancel, and wall bounce under the leak check.
                if let Some(center) = panel
                    .read_with(cx, |p, _| p.body_bounds.get())
                    .map(|b| b.center())
                {
                    for (steps, end_phase) in [
                        (&[-30.0_f32, -50.0][..], gpui::TouchPhase::Ended),
                        (&[20.0_f32, 10.0][..], gpui::TouchPhase::Cancelled),
                        (&[40.0_f32, 40.0][..], gpui::TouchPhase::Ended),
                    ] {
                        cx.simulate_event(gpui::ScrollWheelEvent {
                            position: center,
                            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
                            touch_phase: gpui::TouchPhase::Started,
                            ..Default::default()
                        });
                        for &dx in steps {
                            cx.simulate_event(gpui::ScrollWheelEvent {
                                position: center,
                                delta: gpui::ScrollDelta::Pixels(gpui::point(px(dx), px(0.))),
                                touch_phase: gpui::TouchPhase::Moved,
                                ..Default::default()
                            });
                            cx.update(|window, cx| window.draw(cx).clear(cx));
                        }
                        cx.simulate_event(gpui::ScrollWheelEvent {
                            position: center,
                            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
                            touch_phase: end_phase,
                            ..Default::default()
                        });
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                    }
                    cx.run_until_parked();
                }
                // Links looked up under a held ⌘, and labels asked for: their tasks go with the panes.
                panel.update_in(cx, |p, window, cx| {
                    for v in p.panes().cloned().collect::<Vec<_>>() {
                        v.update(cx, |v, cx| {
                            v.session
                                .emu
                                .lock()
                                .feed(b"see src/lib.rs:3 and https://example.com\r\n");
                            v.hover_links(Some(gpui::point(px(40.), px(12.))), true, cx);
                            v.toggle_hints(window, cx);
                        });
                    }
                });
                cx.run_until_parked();
                // What refs asks before removing a worktree: the folder's terminals, none above it.
                assert_eq!(panel.read_with(cx, |p, cx| p.running_in(&dir, cx)), 4);
                assert_eq!(
                    panel.read_with(cx, |p, cx| p.running_in(&dir.join("elsewhere"), cx)),
                    0
                );
                let terms: Vec<_> = panel.read_with(cx, |p, cx| {
                    p.panes()
                        .map(|v| Arc::downgrade(&v.read(cx).session.emu))
                        .collect()
                });
                assert_eq!(terms.len(), 4);
                if round == 0 {
                    // Tab by tab as ⌘W does; one whose shell is still busy starting asks first.
                    for _ in 0..20 {
                        if !panel.read_with(cx, |p, _| p.has_terminals()) {
                            break;
                        }
                        panel.update_in(cx, |p, window, cx| p.close_tab_at(0, window, cx));
                        if cx.has_pending_prompt() {
                            cx.simulate_prompt_answer("Close");
                        }
                        cx.run_until_parked();
                    }
                } else {
                    panel.update(cx, |p, cx| p.close_all(cx));
                }
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
                assert_eq!(panel.read_with(cx, |p, _| p.panes.len()), 0);
                assert_eq!(panel.read_with(cx, |p, cx| p.running_in(&dir, cx)), 0);
                // The terminals, scrollback and all, went with their panes: a reader thread holds
                // one only for the read it's parsing.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while terms.iter().any(|t| t.strong_count() > 0)
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(terms.iter().all(|t| t.strong_count() == 0));
            }
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        }
        cx.update(|cx| cx.assert_no_new_leaks(&before));
    }

    /// Once its agent reports in-band, a state file change read before a report can't undo it;
    /// the file going still ends the agent. A pane with no agent known asks which runs there
    /// once a while, not at every report.
    #[gpui::test]
    fn in_band_reports_stand_over_the_state_file(cx: &mut TestAppContext) {
        use crate::agent::{AgentState, PaneAgent};
        // The agents' states are saved with the terminals.
        gitviber_ui::test_support::config_dir("term-in-band");
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx)
        });
        let state = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                let slot = p.panes.values().next().expect("a pane");
                slot.agent.as_ref().map(|a| a.state)
            })
        };
        panel.update(cx, |p, cx| {
            let id = *p.panes.keys().next().expect("a pane");
            p.agent_reported(id, AgentState::Working, cx);
            let asked = p.panes[&id].asked.expect("asked which agent runs");
            p.agent_reported(id, AgentState::Idle, cx);
            assert_eq!(p.panes[&id].asked, Some(asked));

            p.agent_file_changed(id, Some("working"), cx);
            assert!(p.panes[&id].agent.is_none(), "no agent known to change");
            let discovered = PaneAgent {
                name: "Agent".into(),
                command: None,
                session: None,
                cwd: None,
                state: Some(AgentState::Working),
            };
            p.apply_agent(id, Some(discovered.clone()), false, cx);
            assert_eq!(
                p.panes[&id].agent.as_ref().unwrap().state,
                Some(AgentState::Idle)
            );
            assert!(p.panes[&id].in_band);
            p.agent_file_changed(id, None, cx);
            p.agent_file_changed(id, Some("working"), cx);
            p.apply_agent(id, Some(discovered), false, cx);
            assert!(!p.panes[&id].in_band);
            p.agent_file_changed(id, Some("idle"), cx);
            assert_eq!(
                p.panes[&id].agent.as_ref().unwrap().state,
                Some(AgentState::Idle)
            );
            p.agent_reported(id, AgentState::Working, cx);
            p.agent_reported(id, AgentState::Idle, cx);
            p.agent_file_changed(id, Some("working"), cx);
        });
        assert_eq!(state(cx), Some(Some(AgentState::Idle)));
        panel.update(cx, |p, cx| {
            let id = *p.panes.keys().next().expect("a pane");
            p.agent_file_changed(id, None, cx);
        });
        assert_eq!(state(cx), None);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// Five panes split in one tab stay equally sized when exiting maximized mode, hiding/showing,
    /// shrinking/restoring the window, or closing panes in any order — the leftmost pane never
    /// grows to full width while squishing the rest.
    #[gpui::test]
    fn five_panes_in_a_tab_stay_balanced_across_maximize_minimize_and_close(
        cx: &mut TestAppContext,
    ) {
        struct CachedHost {
            panel: Entity<TerminalPanel>,
            maximized: bool,
            hidden: bool,
        }
        impl Render for CachedHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let bottom = (!self.hidden).then(|| {
                    let view = AnyView::from(self.panel.clone())
                        .cached(StyleRefinement::default().size_full());
                    div()
                        .id("bottom-panel")
                        .flex()
                        .flex_col()
                        .w_full()
                        .map(|d| {
                            if self.maximized {
                                d.flex_1().min_h_0()
                            } else {
                                d.flex_none().h(px(300.))
                            }
                        })
                        .child(div().flex_1().min_h_0().child(view))
                });
                if self.maximized {
                    v_flex().size_full().children(bottom)
                } else {
                    v_flex().size_full().child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(div().w(px(320.)).flex_none())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().flex_1().min_h_0())
                                    .children(bottom),
                            )
                            .child(div().w(px(260.)).flex_none()),
                    )
                }
            }
        }
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (host, cx) = cx.add_window_view(|window, cx| CachedHost {
            panel: cx.new(|cx| {
                TerminalPanel::new(
                    core,
                    dir.clone(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                )
            }),
            maximized: true,
            hidden: false,
        });
        let panel = host.read_with(cx, |h, _| h.panel.clone());
        cx.simulate_resize(gpui::size(px(1480.), px(920.)));
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..4 {
                p.split(Dir::Row, None, window, cx);
            }
        });
        draw(cx);

        let assert_even =
            |label: &str, expected_total: f32, count: usize, cx: &mut VisualTestContext| {
                let widths: Vec<f32> = panel.read_with(cx, |p, cx| {
                    let g = p.active_group().expect("active tab");
                    assert_eq!(g.panes.len(), count, "{label}: pane count");
                    g.panes
                        .iter()
                        .map(|id| {
                            f32::from(
                                p.panes[id]
                                    .view
                                    .read(cx)
                                    .metrics
                                    .expect("laid out")
                                    .bounds
                                    .size
                                    .width,
                            )
                        })
                        .collect()
                });
                let dividers = (count.saturating_sub(1)) as f32;
                let want = (expected_total - dividers) / count as f32;
                for (i, w) in widths.iter().enumerate() {
                    assert!(
                        (*w - want).abs() <= 2.0,
                        "{label}: pane {i} width {w} diverged from {want} (all: {widths:?})"
                    );
                }
            };

        assert_even("maximized 5 panes", 1480., 5, cx);

        // Exit maximized terminal back to the bottom slot between both sidebars (900px wide).
        host.update(cx, |h, cx| {
            h.maximized = false;
            cx.notify();
        });
        draw(cx);
        assert_even("exit maximized 5 panes", 900., 5, cx);

        // Hide and re-show the bottom panel.
        host.update(cx, |h, cx| {
            h.hidden = true;
            cx.notify();
        });
        draw(cx);
        host.update(cx, |h, cx| {
            h.hidden = false;
            cx.notify();
        });
        draw(cx);
        assert_even("after hide+show", 900., 5, cx);

        // Window collapses to 0x0 and restores.
        cx.simulate_resize(gpui::size(px(0.), px(0.)));
        draw(cx);
        cx.simulate_resize(gpui::size(px(1480.), px(920.)));
        draw(cx);
        assert_even("after 0x0 restore", 900., 5, cx);

        // Close pane 2 (middle), then pane 0 (leftmost), then last, then next -> always even.
        let pane_at = |idx: usize, cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| p.active_group().unwrap().panes[idx])
        };
        let mid = pane_at(1, cx);
        panel.update_in(cx, |p, window, cx| p.close_pane(mid, window, cx));
        draw(cx);
        assert_even("after closing middle (4 left)", 900., 4, cx);

        let first = pane_at(0, cx);
        panel.update_in(cx, |p, window, cx| p.close_pane(first, window, cx));
        draw(cx);
        assert_even("after closing leftmost (3 left)", 900., 3, cx);

        let last = pane_at(2, cx);
        panel.update_in(cx, |p, window, cx| p.close_pane(last, window, cx));
        draw(cx);
        assert_even("after closing rightmost (2 left)", 900., 2, cx);

        let one = pane_at(0, cx);
        panel.update_in(cx, |p, window, cx| p.close_pane(one, window, cx));
        draw(cx);
        assert_even("last pane full width", 900., 1, cx);

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// Zoom belongs to its tab, never leaks to another tab, and clears when the zoomed pane or
    /// the last split pane closes.
    #[gpui::test]
    fn zoom_is_per_tab_and_resets_when_closing_the_zoomed_or_last_split_pane(
        cx: &mut TestAppContext,
    ) {
        let (panel, _, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..4 {
                p.split(Dir::Row, None, window, cx);
            }
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..3 {
                p.split(Dir::Row, None, window, cx);
            }
        });
        draw(cx);
        let (tab_a, tab_b) = panel.read_with(cx, |p, _| (p.tabs.groups[0].id, p.tabs.groups[1].id));

        // Zoom Tab A's pane 0.
        let a_panes = panel.read_with(cx, |p, _| p.tabs.groups[0].panes.clone());
        panel.update_in(cx, |p, window, cx| {
            p.activate_group(tab_a, window, cx);
            p.focus_pane(a_panes[0], cx);
            p.toggle_zoom(window, cx);
        });
        draw(cx);
        assert!(panel.read_with(cx, |p, _| p.active_group().unwrap().zoomed));
        let zoomed_w = panel.read_with(cx, |p, cx| {
            f32::from(
                p.panes[&a_panes[0]]
                    .view
                    .read(cx)
                    .metrics
                    .unwrap()
                    .bounds
                    .size
                    .width,
            )
        });
        assert!((zoomed_w - 1000.).abs() <= 2.0, "zoomed width {zoomed_w}");

        // Switch to Tab B: it must NOT be zoomed; all 4 panes stay ~250px wide.
        panel.update_in(cx, |p, window, cx| p.activate_group(tab_b, window, cx));
        draw(cx);
        assert!(!panel.read_with(cx, |p, _| p.active_group().unwrap().zoomed));
        let b_widths: Vec<f32> = panel.read_with(cx, |p, cx| {
            p.active_group()
                .unwrap()
                .panes
                .iter()
                .map(|id| f32::from(p.panes[id].view.read(cx).metrics.unwrap().bounds.size.width))
                .collect()
        });
        assert!(
            b_widths.iter().all(|w| (*w - 249.25).abs() <= 2.0),
            "Tab B panes should stay unzoomed: {b_widths:?}"
        );

        // Back to Tab A: closing a background pane keeps zoom; closing the zoomed pane unzooms
        // and restores balanced widths for the remaining 3 panes.
        panel.update_in(cx, |p, window, cx| {
            p.activate_group(tab_a, window, cx);
            p.close_pane(a_panes[4], window, cx);
        });
        draw(cx);
        assert!(panel.read_with(cx, |p, _| p.active_group().unwrap().zoomed));

        panel.update_in(cx, |p, window, cx| p.close_pane(a_panes[0], window, cx));
        draw(cx);
        assert!(!panel.read_with(cx, |p, _| p.active_group().unwrap().zoomed));
        let a_widths: Vec<f32> = panel.read_with(cx, |p, cx| {
            p.active_group()
                .unwrap()
                .panes
                .iter()
                .map(|id| f32::from(p.panes[id].view.read(cx).metrics.unwrap().bounds.size.width))
                .collect()
        });
        assert_eq!(a_widths.len(), 3);
        assert!(
            a_widths.iter().all(|w| (*w - 332.67).abs() <= 2.0),
            "remaining 3 panes should be balanced: {a_widths:?}"
        );

        // Zooming a 2-pane tab and closing the background pane clears `zoomed` when 1 pane stays.
        panel.update_in(cx, |p, window, cx| p.close_pane(a_panes[3], window, cx));
        draw(cx);
        panel.update_in(cx, |p, window, cx| {
            p.focus_pane(a_panes[1], cx);
            p.toggle_zoom(window, cx);
        });
        draw(cx);
        assert!(panel.read_with(cx, |p, _| p.active_group().unwrap().zoomed));
        panel.update_in(cx, |p, window, cx| p.close_pane(a_panes[2], window, cx));
        draw(cx);
        assert!(!panel.read_with(cx, |p, _| p.active_group().unwrap().zoomed));

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A session picked from the sidebar (or the Agents menu) keeps the layout on screen: from a
    /// zoomed pane the target shows zoomed too, in its own tab or another split one. With nothing
    /// zoomed, each tab keeps its own state, and the maximized panel is never touched.
    #[gpui::test]
    fn going_to_a_session_keeps_the_zoomed_layout(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..3 {
                p.split(Dir::Row, None, window, cx);
            }
            p.open_terminal(dir.clone(), None, window, cx);
            p.split(Dir::Row, None, window, cx);
            p.open_terminal(dir.clone(), None, window, cx);
        });
        draw(cx);
        let (a, b, c) = panel.read_with(cx, |p, _| {
            let of = |i: usize| (p.tabs.groups[i].id, p.tabs.groups[i].panes.clone());
            (of(0), of(1), of(2))
        });
        // What shows: the open tab, its focused pane and whether it alone fills the tab.
        let shown = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                let g = p.active_group().unwrap();
                (g.id, g.focused, g.zoomed && g.panes.len() > 1)
            })
        };
        let pick = |id: PaneId, cx: &mut VisualTestContext| {
            panel.update_in(cx, |p, window, cx| {
                p.activate_pane_from_sidebar(id, window, cx)
            });
            draw(cx);
        };
        panel.update_in(cx, |p, window, cx| {
            p.maximized = true;
            p.activate_group(a.0, window, cx);
            p.focus_pane(a.1[0], cx);
            p.toggle_zoom(window, cx);
        });
        draw(cx);

        // A zoomed pane passes its zoom on: to another of its tab's, or of another tab.
        pick(a.1[2], cx);
        assert_eq!(shown(cx), (a.0, a.1[2], true), "another pane of this tab");
        let width = panel.read_with(cx, |p, cx| {
            let m = p.panes[&a.1[2]].view.read(cx).metrics.expect("drawn");
            f32::from(m.bounds.size.width)
        });
        assert!((width - 1000.).abs() <= 2.0, "zoomed width {width}");
        pick(b.1[0], cx);
        assert_eq!(shown(cx), (b.0, b.1[0], true), "zoomed tab -> split tab");

        // A tab of one pane isn't zoomed: from it a split tab shows as it was left.
        pick(c.1[0], cx);
        assert_eq!(shown(cx), (c.0, c.1[0], false));
        pick(a.1[1], cx);
        assert_eq!(shown(cx), (a.0, a.1[1], true), "a tab left zoomed stays so");

        // Show All: the header's, then four panes show and a click in them moves the keys alone.
        draw(cx);
        let all = cx.debug_bounds("show-all-panes").expect("Show All");
        cx.simulate_click(all.center(), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(shown(cx), (a.0, a.1[1], false));
        pick(a.1[3], cx);
        assert_eq!(shown(cx), (a.0, a.1[3], false), "inside the split");
        // Another tab, from a split in view, shows as it was left: zoomed here, split there.
        pick(b.1[1], cx);
        assert_eq!(shown(cx), (b.0, b.1[1], true), "left zoomed");
        panel.update_in(cx, |p, window, cx| p.toggle_zoom(window, cx));
        pick(a.1[0], cx);
        assert_eq!(shown(cx), (a.0, a.1[0], false), "left split");
        panel.update_in(cx, |p, window, cx| p.activate_group(c.0, window, cx));
        assert_eq!(shown(cx), (c.0, c.1[0], false));
        panel.update_in(cx, |p, window, cx| p.activate_group(a.0, window, cx));
        assert_eq!(
            shown(cx),
            (a.0, a.1[0], false),
            "the tab strip changes no zoom"
        );

        // A tab of one pane, then a tab of four: all four.
        panel.update_in(cx, |p, window, cx| p.activate_group(c.0, window, cx));
        pick(a.1[2], cx);
        assert_eq!(
            shown(cx),
            (a.0, a.1[2], false),
            "single pane tab -> split tab"
        );
        let width = panel.read_with(cx, |p, cx| {
            let m = p.panes[&a.1[2]].view.read(cx).metrics.expect("drawn");
            f32::from(m.bounds.size.width)
        });
        assert!(width < 300., "all four show: {width}");
        // A split tab, then one left zoomed: zoomed, as left.
        panel.update_in(cx, |p, window, cx| {
            p.activate_group(b.0, window, cx);
            p.toggle_zoom(window, cx);
            p.activate_group(a.0, window, cx);
        });
        pick(b.1[0], cx);
        assert_eq!(shown(cx), (b.0, b.1[0], true), "split tab -> zoomed tab");

        assert!(panel.read_with(cx, |p, _| p.maximized));

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A divider drag ends if mouse-up is missed (e.g. minimized or switched away), or if a pane
    /// closes mid-drag, so subsequent pointer motion never drags the divider with no button held.
    #[gpui::test]
    fn divider_drag_cancels_without_left_button_or_on_pane_close(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..3 {
                p.split(Dir::Row, None, window, cx);
            }
        });
        draw(cx);

        let gid = panel.read_with(cx, |p, _| p.active_group().unwrap().id);
        let before = panel.read_with(cx, |p, _| p.active_group().unwrap().layout.clone());

        // Start dragging divider 0, then move pointer with NO mouse button pressed (missed up).
        panel.update(cx, |p, cx| {
            p.start_divider_drag(gid, vec![], 0, gpui::point(px(250.), px(200.)));
            cx.notify();
        });
        draw(cx);
        assert!(panel.read_with(cx, |p, _| p.divider.is_some()));

        cx.simulate_event(MouseMoveEvent {
            position: gpui::point(px(900.), px(200.)),
            pressed_button: None,
            modifiers: gpui::Modifiers::none(),
        });
        draw(cx);
        assert!(panel.read_with(cx, |p, _| p.divider.is_none()));
        assert_eq!(
            panel.read_with(cx, |p, _| p.active_group().unwrap().layout.clone()),
            before,
            "motion with no button held must not resize panes"
        );

        // Starting a drag and closing a pane mid-drag clears the drag.
        let last = panel.read_with(cx, |p, _| *p.active_group().unwrap().panes.last().unwrap());
        panel.update_in(cx, |p, window, cx| {
            p.start_divider_drag(gid, vec![], 0, gpui::point(px(250.), px(200.)));
            assert!(p.divider.is_some());
            p.close_pane(last, window, cx);
            assert!(p.divider.is_none());
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// The active tab's split dots clearly mark the focused pane with an aligned caret indicator
    /// even when multiple panes are running/pulsing, track focus across 5 panes, respond to dot
    /// clicks without shifting siblings, and follow closes and tab switches.
    #[gpui::test]
    fn active_pane_dot_indicator_tracks_focus_clicks_closes_and_tabs(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1200.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            // Tab A: 5 panes.
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..4 {
                p.split(Dir::Row, None, window, cx);
            }
            // Tab B: 3 panes.
            p.open_terminal(dir.clone(), None, window, cx);
            for _ in 0..2 {
                p.split(Dir::Row, None, window, cx);
            }
        });
        draw(cx);

        let (tab_a, a_panes, tab_b, b_panes) = panel.read_with(cx, |p, _| {
            let a = &p.tabs.groups[0];
            let b = &p.tabs.groups[1];
            (
                a.id,
                layout::pane_order(&a.layout),
                b.id,
                layout::pane_order(&b.layout),
            )
        });
        assert_eq!(a_panes.len(), 5);
        assert_eq!(b_panes.len(), 3);

        // Give Tab A's panes mixed active/pulsing states (3 working, 1 waiting, 1 idle) so the
        // test verifies the indicator works even when multiple dots are pulsing.
        panel.update_in(cx, |p, window, cx| {
            let states = [
                Some(crate::agent::AgentState::Working),
                Some(crate::agent::AgentState::Working),
                Some(crate::agent::AgentState::Working),
                Some(crate::agent::AgentState::Waiting),
                None,
            ];
            for (&id, state) in a_panes.iter().zip(states) {
                if let Some(slot) = p.panes.get_mut(&id) {
                    slot.agent = state.map(|st| crate::agent::PaneAgent {
                        name: "Claude Code".into(),
                        command: None,
                        session: None,
                        cwd: None,
                        state: Some(st),
                    });
                }
            }
            p.activate_group(tab_a, window, cx);
            p.focus_pane(a_panes[0], cx);
        });
        draw(cx);

        let bounds_of = |selector: String, cx: &mut VisualTestContext| {
            cx.debug_bounds(Box::leak(selector.into_boxed_str()))
        };
        let all_ids: Vec<PaneId> = a_panes.iter().chain(&b_panes).copied().collect();
        let assert_indicator =
            |expected_tab: u64, expected_pane: PaneId, label: &str, cx: &mut VisualTestContext| {
                let tab_b = bounds_of(format!("terminal-tab-{expected_tab}"), cx)
                    .unwrap_or_else(|| panic!("{label}: tab {expected_tab} not drawn"));
                let dot_b = bounds_of(format!("tab-pane-dot-{expected_pane}"), cx)
                    .unwrap_or_else(|| panic!("{label}: dot for pane {expected_pane} not drawn"));
                let ind_b = bounds_of(format!("tab-pane-active-indicator-{expected_pane}"), cx)
                    .unwrap_or_else(|| {
                        panic!("{label}: active indicator for pane {expected_pane} not drawn")
                    });
                // Aligned horizontally with the focused pane's dot and strictly inside the tab.
                assert!(
                    (f32::from(ind_b.center().x) - f32::from(dot_b.center().x)).abs() <= 1.0,
                    "{label}: indicator x {:?} not aligned with dot x {:?}",
                    ind_b.center().x,
                    dot_b.center().x
                );
                assert!(
                    ind_b.top() >= dot_b.center().y && ind_b.bottom() <= tab_b.bottom(),
                    "{label}: indicator {:?} clipped or mispositioned in tab {:?}",
                    ind_b,
                    tab_b
                );
                // No other pane (on active or inactive tab) carries an active indicator.
                for &id in &all_ids {
                    if id != expected_pane {
                        assert!(
                            bounds_of(format!("tab-pane-active-indicator-{id}"), cx).is_none(),
                            "{label}: stale active indicator shown for pane {id}"
                        );
                    }
                }
            };

        // Record baseline x-centers for all 5 dots; focus changes must never shift neighbors.
        let baseline_xs: Vec<f32> = a_panes
            .iter()
            .map(|id| {
                f32::from(
                    bounds_of(format!("tab-pane-dot-{id}"), cx)
                        .unwrap()
                        .center()
                        .x,
                )
            })
            .collect();

        // Cycle focus through all 5 panes.
        for (i, &id) in a_panes.iter().enumerate() {
            panel.update(cx, |p, cx| p.focus_pane(id, cx));
            draw(cx);
            assert_indicator(tab_a, id, &format!("focus pane {i}"), cx);
            let now_xs: Vec<f32> = a_panes
                .iter()
                .map(|id| {
                    f32::from(
                        bounds_of(format!("tab-pane-dot-{id}"), cx)
                            .unwrap()
                            .center()
                            .x,
                    )
                })
                .collect();
            assert_eq!(
                now_xs, baseline_xs,
                "focusing pane {i} shifted sibling dots"
            );
        }

        // Clicking pane 3's dot directly in the tab focuses pane 3 and moves the indicator there.
        let dot_3 = bounds_of(format!("tab-pane-dot-{}", a_panes[2]), cx).unwrap();
        cx.simulate_click(dot_3.center(), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(
            panel.read_with(cx, |p, _| p.active_group().unwrap().focused),
            a_panes[2]
        );
        assert_indicator(tab_a, a_panes[2], "clicked 3rd dot", cx);

        // Closing the focused 3rd pane moves the indicator to the newly focused remaining pane.
        panel.update_in(cx, |p, window, cx| p.close_pane(a_panes[2], window, cx));
        draw(cx);
        let next_focused = panel.read_with(cx, |p, _| p.active_group().unwrap().focused);
        assert_ne!(next_focused, a_panes[2]);
        assert!(
            bounds_of(format!("tab-pane-dot-{}", a_panes[2]), cx).is_none(),
            "closed pane's dot must be removed"
        );
        assert_indicator(tab_a, next_focused, "after closing focused pane", cx);

        // Switching to Tab B moves the active indicator to Tab B's focused pane and clears Tab A's.
        panel.update_in(cx, |p, window, cx| {
            p.activate_group(tab_b, window, cx);
            p.focus_pane(b_panes[1], cx);
            p.focus_active(window, cx);
        });
        draw(cx);
        assert_indicator(tab_b, b_panes[1], "switched to Tab B", cx);

        // Clicking a dot on inactive Tab A switches directly to Tab A and focuses that exact pane.
        let inactive_dot = bounds_of(format!("tab-pane-dot-{}", a_panes[4]), cx).unwrap();
        cx.simulate_click(inactive_dot.center(), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(
            panel.read_with(cx, |p, _| (
                p.tabs.active,
                p.active_group().unwrap().focused
            )),
            (Some(tab_a), a_panes[4])
        );
        assert_indicator(tab_a, a_panes[4], "clicked dot on inactive Tab A", cx);

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn panes_move_across_tabs_rearrange_detach_and_merge_with_live_ptys(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        // Tab 1 with 2 split panes (p1, p2) and Tab 2 with 1 pane (p3).
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
        });
        draw(cx);
        let (tab1, p1, p2, tab2, p3, p2_entity) = panel.read_with(cx, |p, _| {
            let g1 = &p.tabs.groups[0];
            let g2 = &p.tabs.groups[1];
            let p2_entity = p.panes[&g1.panes[1]].view.entity_id();
            (
                g1.id,
                g1.panes[0],
                g1.panes[1],
                g2.id,
                g2.panes[0],
                p2_entity,
            )
        });

        // Move p2 from Tab 1 into Tab 2 — Tab 1 keeps p1, Tab 2 now has [p3, p2] with same live Entity.
        panel.update_in(cx, |p, w, cx| {
            p.move_pane_to_group(p2, tab2, None, w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 2);
            assert_eq!(p.tabs.groups[0].panes, [p1]);
            assert_eq!(p.tabs.groups[1].panes, [p3, p2]);
            assert_eq!(p.tabs.active, Some(tab2));
            assert_eq!(p.panes[&p2].view.entity_id(), p2_entity);
        });

        // Rearrange inside Tab 2: move p2 to the Left of p3 -> [p2, p3].
        panel.update_in(cx, |p, w, cx| {
            p.move_pane_within_group(tab2, p2, p3, layout::DropSide::Left, w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups[1].panes, [p2, p3]);
        });

        // Detach p2 into its own Tab 3.
        panel.update_in(cx, |p, w, cx| {
            p.detach_pane_to_new_group(p2, w, cx);
        });
        draw(cx);
        let tab3 = panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 3);
            let g3 = &p.tabs.groups[2];
            assert_eq!(g3.panes, [p2]);
            assert_eq!(p.tabs.active, Some(g3.id));
            assert_eq!(p.panes[&p2].view.entity_id(), p2_entity);
            g3.id
        });

        // Merge Tab 3 back into Tab 1 -> 2 tabs left, Tab 1 has [p1, p2].
        panel.update_in(cx, |p, w, cx| {
            p.merge_group_into(tab3, tab1, Dir::Col, w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 2);
            assert_eq!(p.tabs.groups[0].panes, [p1, p2]);
            assert_eq!(p.tabs.active, Some(tab1));
            assert_eq!(p.panes[&p2].view.entity_id(), p2_entity);
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn detach_and_dock_back_terminal_preserves_live_entities_and_splits(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
        });
        draw(cx);
        let (tab1, p1, p2, p2_entity) = panel.read_with(cx, |p, _| {
            let g1 = &p.tabs.groups[0];
            (
                g1.id,
                g1.panes[0],
                g1.panes[1],
                p.panes[&g1.panes[1]].view.entity_id(),
            )
        });

        // Detach single pane p2 from Tab 1 (Tab 1 keeps p1 alive).
        let detached_pane = panel.update(cx, |p, cx| p.detach_pane_for_popout(p2, cx).unwrap());
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups[0].panes, [p1]);
            assert!(!p.panes.contains_key(&p2));
        });
        assert_eq!(detached_pane.slots.len(), 1);
        assert_eq!(detached_pane.slots[0].1.view.entity_id(), p2_entity);

        // Dock p2 back into the main panel — exact same Entity returns alive.
        panel.update_in(cx, |p, w, cx| p.dock_back(detached_pane, w, cx));
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 3);
            assert_eq!(p.panes[&p2].view.entity_id(), p2_entity);
        });

        // Detach entire Tab 1 and dock it back cleanly.
        let detached_group = panel.update(cx, |p, cx| p.detach_group_for_popout(tab1, cx).unwrap());
        assert_eq!(detached_group.groups.len(), 1);
        panel.update_in(cx, |p, w, cx| p.dock_back(detached_group, w, cx));
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 3);
            assert!(p.panes.contains_key(&p1));
            assert!(p.panes.contains_key(&p2));
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn dragging_terminal_tab_outside_window_does_not_reenter_self_in_live_panels(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
        });
        let weak = panel.downgrade();
        cx.update(|window, cx| LivePanels::register(weak, window.window_handle(), false, cx));
        let tab1 = panel.read_with(cx, |p, _| p.tabs.groups[0].id);

        // Moving the pointer outside the window while `panel` itself is mutably updated must
        // not panic by reading `panel` through `LivePanels`.
        panel.update_in(cx, |p, w, cx| {
            p.active_drag = Some(ActiveTermDrag::Tab(tab1));
            p.handle_drag_move(gpui::point(px(-60.), px(100.)), w, cx);
            assert_eq!(
                reorder::drag_outside_mode(cx),
                reorder::DragOutsideMode::TearOut
            );
            p.handle_drag_move(gpui::point(px(100.), px(100.)), w, cx);
            assert_eq!(
                reorder::drag_outside_mode(cx),
                reorder::DragOutsideMode::Inside
            );
            p.clear_drag_transient(None, cx);
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn moving_one_pane_between_two_split_tabs_updates_dims_and_tail_detach_appends(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        // Tab 1: [p1, p2], Tab 2: [p3, p4]
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
        });
        draw(cx);
        let (tab1, p1, p2, tab2, p3, p4) = panel.read_with(cx, |p, _| {
            let g1 = &p.tabs.groups[0];
            let g2 = &p.tabs.groups[1];
            (
                g1.id,
                g1.panes[0],
                g1.panes[1],
                g2.id,
                g2.panes[0],
                g2.panes[1],
            )
        });
        // Focus p1 in Tab 1 so p2 starts dimmed.
        panel.update_in(cx, |p, w, cx| {
            p.activate_group(tab1, w, cx);
            p.focus_pane(p1, cx);
            p.focus_active(w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, cx| {
            assert_eq!(p.panes[&p1].view.read(cx).dim, 0.0);
            assert!(p.panes[&p2].view.read(cx).dim > 0.0);
        });

        // Move single dimmed pane p2 from Tab 1 directly onto the Left of p3 in Tab 2.
        panel.update_in(cx, |p, w, cx| {
            p.move_pane_to_group(p2, tab2, Some((p3, layout::DropSide::Left)), w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, cx| {
            assert_eq!(p.tabs.groups.len(), 2);
            assert_eq!(p.tabs.groups[0].panes, [p1]);
            assert_eq!(p.tabs.groups[1].panes, [p2, p3, p4]);
            assert_eq!(p.tabs.active, Some(tab2));
            // Moved pane is focused & undimmed; other panes in Tab 2 are dimmed; sole pane in Tab 1 undimmed.
            assert_eq!(p.panes[&p2].view.read(cx).dim, 0.0);
            assert!(p.panes[&p3].view.read(cx).dim > 0.0);
            assert!(p.panes[&p4].view.read(cx).dim > 0.0);
            assert_eq!(p.panes[&p1].view.read(cx).dim, 0.0);
        });

        // Detaching p4 onto the tab-strip tail appends the new tab at the end.
        panel.update_in(cx, |p, w, cx| {
            p.detach_pane_to_new_group_at(p4, true, w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, cx| {
            assert_eq!(p.tabs.groups.len(), 3);
            assert_eq!(p.tabs.groups[2].panes, [p4]);
            assert_eq!(p.tabs.active, Some(p.tabs.groups[2].id));
            assert_eq!(p.panes[&p4].view.read(cx).dim, 0.0);
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn pull_out_pane_and_drop_tab_directly_back_in_without_selecting_first(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        // Start with 2 split panes [p1, p2] in Tab A.
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
        });
        draw(cx);
        let (tab_a, p1, p2, p2_entity) = panel.read_with(cx, |p, _| {
            let g = &p.tabs.groups[0];
            (
                g.id,
                g.panes[0],
                g.panes[1],
                p.panes[&g.panes[1]].view.entity_id(),
            )
        });

        // Pull p2 out into its own Tab B — Tab B is now active, Tab A is inactive.
        panel.update_in(cx, |p, w, cx| {
            p.detach_pane_to_new_group_at(p2, true, w, cx);
        });
        draw(cx);
        let tab_b = panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 2);
            let b = p.tabs.groups[1].id;
            assert_eq!(p.tabs.active, Some(b));
            b
        });

        let tab_a_bounds = cx
            .debug_bounds(Box::leak(format!("terminal-tab-{tab_a}").into_boxed_str()))
            .expect("tab A drawn");
        let tab_b_bounds = cx
            .debug_bounds(Box::leak(format!("terminal-tab-{tab_b}").into_boxed_str()))
            .expect("tab B drawn");

        // Drag active Tab B directly onto the center of inactive Tab A (never clicking Tab A first).
        cx.simulate_mouse_down(
            tab_b_bounds.center(),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            gpui::point(tab_b_bounds.center().x - px(12.), tab_b_bounds.center().y),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            tab_a_bounds.center(),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        // After the ~220 ms center dwell, Tab A spring-loads open and switches to Merge mode.
        cx.executor().advance_clock(Duration::from_millis(260));
        cx.run_until_parked();
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(
                p.tabs.active,
                Some(tab_a),
                "dwelling over Tab A must spring-load Tab A open"
            );
            assert_eq!(
                p.tab_drop,
                Some(reorder::TabDropHover {
                    gid: tab_a,
                    mode: reorder::TabDropMode::Merge,
                }),
                "dwelling over Tab A center must enter Merge mode"
            );
        });

        // Releasing right on Tab A merges Tab B back into Tab A with the same live PTY.
        cx.simulate_mouse_up(
            tab_a_bounds.center(),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 1);
            assert_eq!(p.tabs.groups[0].id, tab_a);
            assert_eq!(p.tabs.groups[0].panes, [p1, p2]);
            assert_eq!(p.panes[&p2].view.entity_id(), p2_entity);
            assert_eq!(p.tabs.active, Some(tab_a));
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn spring_load_restores_tab_and_zoom_on_cancel_and_detach_honors_exact_index(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        // Tab A: 2 zoomed panes [p1, p2]; Tab B: 1 pane [p3] (active).
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
            p.toggle_zoom(w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
        });
        draw(cx);
        let (tab_a, p2, tab_b) = panel.read_with(cx, |p, _| {
            assert!(p.tabs.groups[0].zoomed);
            (
                p.tabs.groups[0].id,
                p.tabs.groups[0].panes[1],
                p.tabs.groups[1].id,
            )
        });

        // Simulate spring-load during a drag over zoomed Tab A, then cancel.
        let tab_a_bounds = cx
            .debug_bounds(Box::leak(format!("terminal-tab-{tab_a}").into_boxed_str()))
            .unwrap();
        let tab_b_bounds = cx
            .debug_bounds(Box::leak(format!("terminal-tab-{tab_b}").into_boxed_str()))
            .unwrap();
        cx.simulate_mouse_down(
            tab_b_bounds.center(),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            gpui::point(tab_b_bounds.center().x - px(12.), tab_b_bounds.center().y),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            tab_a_bounds.center(),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(260));
        cx.run_until_parked();
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.active, Some(tab_a));
            assert!(
                !p.tabs.groups[0].zoomed,
                "zoomed target tab temporarily unzooms on spring-load so all panes are visible"
            );
        });

        // Cancel drag via Escape -> restores Tab B as active and Tab A's zoomed state.
        cx.simulate_keystrokes("escape");
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.active, Some(tab_b));
            assert!(
                p.tabs.groups[0].zoomed,
                "cancelling a drag must restore the target tab's zoomed state"
            );
            assert!(p.pane_drop.is_none());
            assert!(p.tab_drop.is_none());
        });

        // Detach p2 at index 0 (before Tab A) -> lands at slot 0.
        panel.update_in(cx, |p, w, cx| {
            p.detach_pane_to_new_group_at_index(p2, Some(0), w, cx);
        });
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 3);
            assert_eq!(p.tabs.groups[0].panes, [p2]);
            assert_eq!(p.tabs.groups[1].id, tab_a);
            assert_eq!(p.tabs.groups[2].id, tab_b);
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn noop_adjacent_edge_does_not_reorder_and_multi_zoom_spring_load_restores_first(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, _focus, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        // Tab A (zoomed split), Tab B (zoomed split), Tab C (single pane, active).
        panel.update_in(cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
            p.toggle_zoom(w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
            p.toggle_zoom(w, cx);
            p.open_terminal(dir.clone(), None, w, cx);
        });
        draw(cx);
        let (tab_a, tab_b, tab_c) = panel.read_with(cx, |p, _| {
            (
                p.tabs.groups[0].id,
                p.tabs.groups[1].id,
                p.tabs.groups[2].id,
            )
        });

        let bounds_of = |gid: u64, cx: &mut VisualTestContext| {
            cx.debug_bounds(Box::leak(format!("terminal-tab-{gid}").into_boxed_str()))
                .unwrap()
        };

        // 1. Drag Tab A (by its title, away from its split dots) onto the left 15% edge of Tab B
        // (already left of Tab B -> no-op edge).
        let a_b = bounds_of(tab_a, cx);
        let b_b = bounds_of(tab_b, cx);
        let a_title = gpui::point(a_b.left() + px(24.), a_b.center().y);
        let b_left = gpui::point(b_b.left() + b_b.size.width * 0.15, b_b.center().y);
        cx.simulate_mouse_down(a_title, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(
            gpui::point(a_title.x + px(12.), a_title.y),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(b_left, Some(MouseButton::Left), gpui::Modifiers::none());
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(
                p.tab_drop, None,
                "adjacent no-op edge must show no drop line"
            );
        });
        cx.simulate_mouse_up(b_left, MouseButton::Left, gpui::Modifiers::none());
        draw(cx);
        panel.read_with(cx, |p, _| {
            let ids: Vec<u64> = p.tabs.groups.iter().map(|g| g.id).collect();
            assert_eq!(
                ids,
                [tab_a, tab_b, tab_c],
                "dropping on an adjacent no-op edge must not reorder tabs"
            );
        });

        // 2. Drag Tab C over zoomed Tab A (spring-loads & unzooms Tab A), then over zoomed Tab B
        // (spring-loads & unzooms Tab B), and drop on Tab B -> Tab A must restore zoomed = true.
        let a_b = bounds_of(tab_a, cx);
        let b_b = bounds_of(tab_b, cx);
        let c_b = bounds_of(tab_c, cx);
        cx.simulate_mouse_down(c_b.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(
            gpui::point(c_b.center().x - px(12.), c_b.center().y),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            a_b.center(),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(260));
        cx.run_until_parked();
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert!(
                !p.tabs.groups[0].zoomed,
                "Tab A unzoomed during spring-load"
            );
        });

        cx.simulate_mouse_move(
            b_b.center(),
            Some(MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(260));
        cx.run_until_parked();
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert!(
                !p.tabs.groups[1].zoomed,
                "Tab B unzoomed during spring-load"
            );
        });

        cx.simulate_mouse_up(b_b.center(), MouseButton::Left, gpui::Modifiers::none());
        draw(cx);
        panel.read_with(cx, |p, _| {
            assert_eq!(p.tabs.groups.len(), 2);
            assert!(
                p.tabs.groups[0].zoomed,
                "Tab A must be re-zoomed when the drop lands on Tab B"
            );
            assert!(
                !p.tabs.groups[1].zoomed,
                "Tab B stays unzoomed because Tab C merged into it"
            );
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn new_elsewhere_menu_clamps_and_scrolls_many_worktrees_and_projects(
        cx: &mut gpui::TestAppContext,
    ) {
        struct MenuHost {
            _panel: Entity<TerminalPanel>,
            menu: Entity<PopupMenu>,
        }
        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(
                    div()
                        .debug_selector(|| "new-elsewhere-menu".into())
                        .child(self.menu.clone()),
                )
            }
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let worktrees: Vec<WorktreeInfo> = (0..20)
            .map(|i| WorktreeInfo {
                path: PathBuf::from(format!("/tmp/repo-wt-{i}")),
                branch: Some(format!("feat/branch-{i}")),
            })
            .collect();
        let projects: Vec<String> = (0..20)
            .map(|i| format!("/tmp/workspace-{i}/project-{i}"))
            .collect();

        let (host, vcx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| {
                TerminalPanel::new(
                    core,
                    std::env::temp_dir(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                )
            });
            let weak = panel.downgrade();
            let menu = PopupMenu::build(window, cx, |menu, _, _| {
                build_new_elsewhere_menu(menu, weak.clone(), &worktrees, &projects)
            });
            MenuHost {
                _panel: panel,
                menu,
            }
        });
        let _ = &host;
        vcx.simulate_resize(gpui::size(px(1000.), px(800.)));
        draw(vcx);

        let menu_bounds = vcx
            .debug_bounds("new-elsewhere-menu")
            .expect("new-elsewhere menu should render");
        assert!(
            menu_bounds.size.height <= px(430.),
            "menu height {:?} must clamp to ~420px cap",
            menu_bounds.size.height
        );
        assert!(
            menu_bounds.size.height >= px(400.),
            "menu height {:?} should fill up to the cap",
            menu_bounds.size.height
        );

        let wt0_before = vcx
            .debug_bounds("new-elsewhere-wt-0")
            .expect("first worktree row should render");
        assert!(
            wt0_before.size.height >= px(16.),
            "worktree row height {:?} must not crush",
            wt0_before.size.height
        );

        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: menu_bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-200.))),
            ..Default::default()
        });
        draw(vcx);

        let wt0_after = vcx
            .debug_bounds("new-elsewhere-wt-0")
            .expect("first worktree row should still have bounds after scroll");
        assert!(
            wt0_after.origin.y < wt0_before.origin.y - px(100.),
            "scrolling menu down must move rows upward: before={:?}, after={:?}",
            wt0_before.origin.y,
            wt0_after.origin.y
        );

        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();
    }

    /// A clearly sideways swipe switches tabs over a full-screen or mouse-reading program too;
    /// up, down, 45° and what a vertical scroll coasts on with stay the program's. From a zoomed
    /// pane the next tab's shows zoomed.
    #[gpui::test]
    fn a_sideways_swipe_switches_over_a_program_that_takes_the_screen(cx: &mut TestAppContext) {
        let (panel, _, cx) = beside(cx);
        cx.simulate_resize(gpui::size(px(1000.), px(500.)));
        let dir = std::env::temp_dir();
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            p.open_terminal(dir.clone(), None, window, cx);
        });
        let gids: Vec<u64> =
            panel.read_with(cx, |p, _| p.tabs.groups.iter().map(|g| g.id).collect());
        let show = |i: usize, cx: &mut VisualTestContext| {
            panel.update_in(cx, |p, window, cx| p.activate_group(gids[i], window, cx));
            draw(cx);
        };
        let open = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.tabs.active);
        let program = |i: usize, modes: &[u8], cx: &mut VisualTestContext| {
            show(i, cx);
            let pane = panel.read_with(cx, |p, _| p.active_pane()).expect("a pane");
            pane.update(cx, |p, _| p.session.emu.lock().feed(modes));
        };
        // Fingers down, the moves, fingers up, then what the trackpad coasts on with.
        let gesture = |moves: &[(f32, f32)], coast: &[(f32, f32)], cx: &mut VisualTestContext| {
            let at = panel
                .read_with(cx, |p, _| p.body_bounds.get())
                .expect("the body")
                .center();
            let mut send = |(dx, dy): (f32, f32), touch_phase| {
                cx.background_executor
                    .advance_clock(Duration::from_millis(16));
                cx.simulate_event(gpui::ScrollWheelEvent {
                    position: at,
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(dx), px(dy))),
                    touch_phase,
                    ..Default::default()
                });
            };
            send((0., 0.), gpui::TouchPhase::Started);
            for &step in moves {
                send(step, gpui::TouchPhase::Moved);
            }
            send((0., 0.), gpui::TouchPhase::Ended);
            for &step in coast {
                send(step, gpui::TouchPhase::Moved);
            }
            draw(cx);
            // Past the drain, so the next gesture is its own.
            cx.background_executor.advance_clock(Duration::from_secs(1));
        };
        let left = [(-30., -2.), (-50., -3.)];

        // A full screen program (ALT_SCREEN).
        program(0, b"\x1b[?1049h", cx);
        gesture(&[(-1., -30.), (0., -40.), (-2., -30.)], &[], cx);
        assert_eq!(open(cx), Some(gids[0]), "vertical");
        gesture(&[(-30., -30.), (-40., -40.)], &[], cx);
        assert_eq!(open(cx), Some(gids[0]), "45 degrees");
        gesture(&[(-2., -30.), (-2., -30.)], &[(-60., -4.); 6], cx);
        assert_eq!(open(cx), Some(gids[0]), "momentum after a vertical scroll");
        gesture(&[(-44., -20.), (-44., -20.)], &[], cx);
        assert_eq!(
            open(cx),
            Some(gids[0]),
            "not sideways enough over a program"
        );
        gesture(&left, &[], cx);
        assert_eq!(open(cx), Some(gids[1]), "sideways over a full screen");

        // One that reads the mouse on the normal screen.
        program(1, b"\x1b[?1000h", cx);
        gesture(&[(30., -30.), (40., -40.)], &[], cx);
        assert_eq!(open(cx), Some(gids[1]), "45 degrees");
        gesture(&[(30., 2.), (50., 3.)], &[], cx);
        assert_eq!(open(cx), Some(gids[0]), "sideways over mouse reporting");

        // At a shell's prompt the same slant is enough.
        program(0, b"\x1b[?1049l", cx);
        gesture(&[(-44., -20.), (-44., -20.)], &[], cx);
        assert_eq!(open(cx), Some(gids[1]));

        // Two splits; zoomed on the first tab's last pane, a swipe on keeps the zoom.
        program(1, b"\x1b[?1000l", cx);
        panel.update_in(cx, |p, window, cx| {
            p.split(Dir::Row, None, window, cx);
        });
        show(0, cx);
        panel.update_in(cx, |p, window, cx| {
            p.split(Dir::Row, None, window, cx);
            p.toggle_zoom(window, cx);
        });
        draw(cx);
        gesture(&left, &[], cx);
        panel.read_with(cx, |p, _| {
            let g = p.active_group().expect("a tab");
            assert_eq!(g.id, gids[1]);
            assert!(g.zoomed, "zoomed there too");
            assert_eq!(g.focused, layout::pane_order(&g.layout)[0]);
        });

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    fn simulate_horizontal_swipe(
        cx: &mut VisualTestContext,
        pos: Point<Pixels>,
        deltas: &[f32],
        end_phase: gpui::TouchPhase,
    ) {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
            touch_phase: gpui::TouchPhase::Started,
            ..Default::default()
        });
        for &dx in deltas {
            cx.background_executor
                .advance_clock(Duration::from_millis(16));
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: pos,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(dx), px(0.))),
                touch_phase: gpui::TouchPhase::Moved,
                ..Default::default()
            });
            draw(cx);
        }
        cx.background_executor
            .advance_clock(Duration::from_millis(16));
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
            touch_phase: end_phase,
            ..Default::default()
        });
        draw(cx);
    }

    #[gpui::test]
    fn horizontal_swipe_switches_single_pane_tabs_once_and_bounces_at_wall(
        cx: &mut TestAppContext,
    ) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        cx.update(|window, _| window.activate_window());
        for _ in 0..3 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        let gids: Vec<u64> =
            panel.read_with(cx, |p, _| p.tabs.groups.iter().map(|g| g.id).collect());
        assert_eq!(gids.len(), 3);
        panel.update_in(cx, |p, window, cx| p.activate_group(gids[0], window, cx));
        draw(cx);

        let body_center = panel
            .read_with(cx, |p, _| p.body_bounds.get())
            .expect("terminal body bounds")
            .center();

        // Swipe left: Tab 1 -> Tab 2.
        simulate_horizontal_swipe(cx, body_center, &[-30., -50.], gpui::TouchPhase::Ended);
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(gids[1]));

        // 20 trailing momentum Moved packets must not trigger a second step.
        for _ in 0..20 {
            cx.background_executor
                .advance_clock(Duration::from_millis(16));
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: body_center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(-40.), px(0.))),
                touch_phase: gpui::TouchPhase::Moved,
                ..Default::default()
            });
        }
        draw(cx);
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(gids[1]));

        // Fresh gesture moves Tab 2 -> Tab 3.
        simulate_horizontal_swipe(cx, body_center, &[-40., -40.], gpui::TouchPhase::Ended);
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(gids[2]));

        // Swiping past Tab 3 hits the hard rubber-band wall (no wrap) and springs back to 0.
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: body_center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
            touch_phase: gpui::TouchPhase::Started,
            ..Default::default()
        });
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: body_center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-60.), px(0.))),
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        });
        draw(cx);
        let wall_offset = panel.read_with(cx, |p, cx| p.swipe.offset_x(cx.reduce_motion()));
        assert!(
            wall_offset < 0.0 && wall_offset.abs() <= 24.0,
            "wall bounce offset {wall_offset} should stay within 24px"
        );
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: body_center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
            touch_phase: gpui::TouchPhase::Ended,
            ..Default::default()
        });
        for _ in 0..25 {
            cx.background_executor
                .advance_clock(Duration::from_millis(20));
            draw(cx);
        }
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(gids[2]));
        assert_eq!(
            panel.read_with(cx, |p, cx| p.swipe.offset_x(cx.reduce_motion())),
            0.0
        );

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn horizontal_swipe_steps_splits_first_then_crosses_tab_to_edge_pane(cx: &mut TestAppContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        cx.update(|window, _| window.activate_window());

        // Tab 1 with 2-pane Row split (p1 | p2).
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            p.split(Dir::Row, None, window, cx);
        });
        // Tab 2 with 2-pane Row split (p3 | p4).
        panel.update_in(cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            p.split(Dir::Row, None, window, cx);
        });
        let (g0, g1, p1, p2, p3) = panel.read_with(cx, |p, _| {
            let g0 = &p.tabs.groups[0];
            let g1 = &p.tabs.groups[1];
            let o0 = layout::pane_order(&g0.layout);
            let o1 = layout::pane_order(&g1.layout);
            (g0.id, g1.id, o0[0], o0[1], o1[0])
        });
        // Focus Tab 1's left pane (p1).
        panel.update_in(cx, |p, window, cx| {
            p.activate_group(g0, window, cx);
            p.focus_pane(p1, cx);
            p.focus_active(window, cx);
        });
        draw(cx);

        let body_center = panel
            .read_with(cx, |p, _| p.body_bounds.get())
            .expect("terminal body bounds")
            .center();

        // 1) Swipe Next (>= 48px): Pane 1 -> Pane 2 within Tab 1 (no viewport slide).
        simulate_horizontal_swipe(cx, body_center, &[-25., -30.], gpui::TouchPhase::Ended);
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(g0));
        assert_eq!(
            panel.read_with(cx, |p, _| p.active_group().map(|g| g.focused)),
            Some(p2)
        );

        // 2) Swipe Next (>= 72px) from right split edge: crosses into Tab 2 leftmost pane (p3).
        simulate_horizontal_swipe(cx, body_center, &[-40., -40.], gpui::TouchPhase::Ended);
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(g1));
        assert_eq!(
            panel.read_with(cx, |p, _| p.active_group().map(|g| g.focused)),
            Some(p3)
        );

        // 3) Swipe Prev (>= 72px) from Tab 2's left split edge: crosses back to Tab 1 rightmost pane (p2).
        simulate_horizontal_swipe(cx, body_center, &[40., 40.], gpui::TouchPhase::Ended);
        assert_eq!(panel.read_with(cx, |p, _| p.tabs.active), Some(g0));
        assert_eq!(
            panel.read_with(cx, |p, _| p.active_group().map(|g| g.focused)),
            Some(p2)
        );

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn horizontal_swipe_preview_keeps_pane_grid_size_unchanged(cx: &mut TestAppContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        cx.update(|window, _| window.activate_window());
        for _ in 0..2 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        let g0 = panel.read_with(cx, |p, _| p.tabs.groups[0].id);
        panel.update_in(cx, |p, window, cx| p.activate_group(g0, window, cx));
        draw(cx);

        let before = panel.read_with(cx, |p, cx| {
            let m = p
                .active_pane()
                .expect("active pane")
                .read(cx)
                .metrics
                .expect("pane metrics");
            (m.cols, m.rows, m.bounds.size)
        });
        let body_center = panel
            .read_with(cx, |p, _| p.body_bounds.get())
            .expect("terminal body bounds")
            .center();

        cx.simulate_event(gpui::ScrollWheelEvent {
            position: body_center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
            touch_phase: gpui::TouchPhase::Started,
            ..Default::default()
        });
        for dx in [-35.0_f32, -45.0] {
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: body_center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(dx), px(0.))),
                touch_phase: gpui::TouchPhase::Moved,
                ..Default::default()
            });
            draw(cx);
            let during = panel.read_with(cx, |p, cx| {
                let m = p
                    .active_pane()
                    .expect("active pane")
                    .read(cx)
                    .metrics
                    .expect("pane metrics");
                (
                    p.swipe.offset_x(cx.reduce_motion()),
                    m.cols,
                    m.rows,
                    m.bounds.size,
                )
            });
            assert!(during.0 < 0.0, "preview offset should slide horizontally");
            assert_eq!(
                (during.1, during.2, during.3),
                before,
                "pane cols/rows/size must stay identical during swipe preview (0 SIGWINCH)"
            );
        }
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: body_center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
            touch_phase: gpui::TouchPhase::Cancelled,
            ..Default::default()
        });
        draw(cx);

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn horizontal_swipe_over_tab_strip_does_not_switch_tabs(cx: &mut TestAppContext) {
        real_shells(cx);
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        cx.update(|window, _| window.activate_window());
        for _ in 0..2 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        let g0 = panel.read_with(cx, |p, _| p.tabs.groups[0].id);
        panel.update_in(cx, |p, window, cx| p.activate_group(g0, window, cx));
        draw(cx);

        let strip_center = panel.read_with(cx, |p, _| p.strip_scroll.bounds()).center();
        simulate_horizontal_swipe(cx, strip_center, &[-40., -40.], gpui::TouchPhase::Ended);
        assert_eq!(
            panel.read_with(cx, |p, _| p.tabs.active),
            Some(g0),
            "swiping over #terminal-tabs must not trigger terminal body tab swipe"
        );

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}
