//! The main window: top bar, the git panel on the left, the center's tabs over the terminal,
//! the files panel on the right, the status bar. It draws the window's `Workspace` and handles
//! the commands that move around it.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gitviber_ui::actions::{diff, editor, file, repo, review, tab, terminal, view, workbench};
use gitviber_ui::keymap::{CODE_AREA_CONTEXT, ROOT_CONTEXT};
use gitviber_ui::memory::{self, Live};
use gitviber_ui::settings::PinchZoom;
use gitviber_ui::state::{PanelSizes, SplitAxis, TerminalDock};
use gitviber_ui::widgets::{
    CountBadge, DragOutsideMode, PanelSkeleton, Pressable as _, TEAR_OUT_MARGIN, drag_outside_mode,
    is_outside_viewport, set_drag_outside,
};
use gitviber_ui::workspace::{
    ChangesOf, LeftPanelAsked, PanelContext, ProjectEvent, Registry, Selection, Slot, TabGroup,
    Toast, Workspace, WorkspaceEvent, clear_recent_projects,
};
use gitviber_ui::{ActiveAppTheme, Settings, UiState, theme, windows};
use gpui_kit::Focusable as _;
use gpui_kit::component::InteractiveElementExt as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::resizable::HandleEdge;
use gpui_kit::component::resize_handle;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, AnyView, AnyWindowHandle, App, AppContext as _, Axis, Context, DispatchPhase,
    DragMoveEvent, Empty, Entity, ExternalPaths, FocusHandle, Global, InteractiveElement as _,
    IntoElement, KeyDownEvent, ModifiersChangedEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PathPromptOptions, PinchEvent, Render, ScrollHandle,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription, Task, WeakEntity,
    Window, canvas, div, prelude::*, px, size,
};

use crate::layout;
use crate::menus::{ClearRecent, OpenRecent};
use crate::open_in_button::OpenInButton;
use crate::open_repo::{self, Found, Request};
use crate::overlay::ShortcutOverlay;
use crate::palette::{Mode, Palette};
use crate::status_bar::{STATUS_BAR_HEIGHT, status_bar};
use crate::tab_strip::{self, DraggedTab, StripKeys, secondary_tab_strip, tab_strip};
use crate::top_bar::top_bar;
use crate::voice_overlay::VoiceOverlay;
use crate::wake::Wake;
use crate::welcome;

pub const DEFAULT_SIZE: (f32, f32) = (1480., 920.);
pub const MIN_SIZE: (f32, f32) = (900., 560.);
/// The right sidebar, at scale 1, from which its header has room for Collapse folders beside its
/// tabs, neither cut short.
const COLLAPSE_FROM: f32 = 224.;

/// The drags of the panels' edges, drawn as nothing: the panel itself follows the pointer. A
/// sidebar's keeps the width it had when the drag began, which it reopens at after a drag closed it.
#[derive(Clone)]
struct ResizeLeft {
    from: Option<f32>,
}
#[derive(Clone)]
struct ResizeRight {
    from: Option<f32>,
}
#[derive(Clone)]
struct ResizeBottom;
#[derive(Clone)]
struct ResizeTerminalSide;
#[derive(Clone)]
struct ResizeCenterSplit;

macro_rules! drag_preview {
    ($($t:ty),*) => {
        $(impl Render for $t {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Empty
            }
        })*
    };
}
drag_preview!(
    ResizeLeft,
    ResizeRight,
    ResizeBottom,
    ResizeTerminalSide,
    ResizeCenterSplit
);

pub struct WorkspaceView {
    workspace: Entity<Workspace>,
    sessions_sidebar: Entity<gitviber_terminal::SessionsSidebar>,
    /// The project rail at the left edge, while it's on.
    rail: Entity<crate::projects::ProjectRail>,
    overlay: Entity<ShortcutOverlay>,
    voice: Entity<VoiceOverlay>,
    open_in: Entity<OpenInButton>,
    focus: FocusHandle,
    strip: StripKeys,
    /// The sidebars' header tabs, which scroll sideways when the panel is narrow: a double click
    /// on the divider widens it to show them.
    /// The Git side was asked for in a folder without Git, which otherwise shows Sessions.
    folder_git: bool,
    header_tabs: [ScrollHandle; 2],
    /// Their active panel as last drawn: a new one is scrolled into view.
    header_drawn: [Option<&'static str>; 2],
    /// As the user left them; what a window too small for them draws is `drawn_sides`.
    sizes: PanelSizes,
    /// Primary share when Center is split (0.2..=0.8).
    center_split_ratio: f32,
    /// The sidebars' widths in the last frame (None: not drawn), for the drags and double
    /// clicks, which never take room from the other side.
    drawn_sides: (Option<f32>, Option<f32>),
    /// The window's title as last set.
    title: String,
    /// ⌘F sent on to the active tab: set while it goes, so it can't come back here for good.
    find_resent: Rc<Cell<Resent>>,
    /// Repaints the memory readout now and then, while it shows.
    _memory_tick: Option<Task<()>>,
    _project: Option<Subscription>,
    /// Whether the open worktree is still there, while that's being looked at.
    _gone: Option<Task<()>>,
    /// The terminal's most urgent news, for its button's dot while it's hidden.
    terminal_news: Option<gitviber_ui::widgets::Look>,
    /// Reads the repo again when the window comes back to a change the watcher missed.
    wake: Entity<Wake>,
    /// Accumulates trackpad pinch deltas that no child view consumed, to step app zoom.
    pinch: PinchZoom,
    _live: Live,
    _subscriptions: Vec<Subscription>,
}

/// The main window and its workspace, for the other windows and the app's own commands
/// (Settings reads its project, a quit asks there, `gitviber <path>` opens there).
struct MainWindow {
    window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
}

impl Global for MainWindow {}

pub fn main_workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<MainWindow>()?.workspace.upgrade()
}

/// Makes `workspace` in `window` the main one, without the whole view.
#[cfg(test)]
pub(crate) fn set_main_for_test(window: AnyWindowHandle, ws: &Entity<Workspace>, cx: &mut App) {
    cx.set_global(MainWindow {
        window,
        workspace: ws.downgrade(),
    });
}

pub fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let main = cx.try_global::<MainWindow>()?;
    main.workspace.upgrade()?;
    Some(main.window)
}

/// Opens the main window on `project`, or on none.
pub fn open_main_window(project: Option<PathBuf>, cx: &mut App) {
    let min = size(px(MIN_SIZE.0), px(MIN_SIZE.1));
    let bounds = windows::restore_bounds(UiState::get(cx).window.as_ref(), min, cx);
    let options = windows::options(
        bounds,
        size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)),
        min,
        cx,
    );
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        main_view(project, window, cx)
    });
    if let Err(err) = opened {
        eprintln!("gitviber: couldn't open the window: {err}");
        cx.quit();
    }
}

/// The main window's view: its workspace, with `project` opened when there is one.
pub(crate) fn main_view(
    project: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<WorkspaceView> {
    let workspace = cx.new(Workspace::new);
    Workspace::register_window(&workspace, window, cx);
    workspace.update(cx, |ws, cx| ws.watch_focus(window, cx));
    cx.set_global(MainWindow {
        window: window.window_handle(),
        workspace: workspace.downgrade(),
    });
    // Closing it is quitting, which asks first while something runs.
    window.on_window_should_close(cx, |_, cx| {
        crate::quit::request(cx);
        false
    });
    if let Some(root) = project {
        workspace.update(cx, |ws, cx| ws.open_project(root, window, cx));
    }
    cx.new(|cx| WorkspaceView::new(workspace, window, cx))
}

impl WorkspaceView {
    fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = theme::attach(window, cx);
        subs.push(cx.observe(&workspace, |_, _, cx| cx.notify()));
        // Panels and tabs are cached, and many read a setting or two without observing them;
        // settings change by hand, so a full redraw then costs nothing.
        subs.push(cx.observe_global_in::<Settings>(window, |_, window, _| window.refresh()));
        subs.push(cx.observe_window_bounds(window, |_, window, cx| {
            let geometry = windows::geometry(window.window_bounds());
            UiState::update_later(cx, |s| s.window = Some(geometry));
        }));
        // ⌘Tab leaves without a keyup: a held overlay goes too. Back in front, a folder moved
        // meanwhile shows in the projects list, and a change the watcher missed in the repo.
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                crate::projects::mark_stale(cx);
                let project = this.workspace.read(cx).project().cloned();
                this.wake.update(cx, |w, cx| w.back(project, cx));
            } else {
                this.wake.update(cx, |w, cx| w.left(cx));
                this.overlay.update(cx, |o, cx| o.hide(cx));
                this.voice.update(cx, |v, cx| v.window_blurred(cx));
            }
        }));
        // Set by the terminal whenever an agent's look changes; drawn again only when news did.
        subs.push(
            cx.observe_global::<gitviber_refs::hooks::AgentLooks>(|this, cx| {
                let news = gitviber_terminal::calling(cx);
                if news != this.terminal_news {
                    this.terminal_news = news;
                    cx.notify();
                }
            }),
        );
        subs.push(cx.subscribe_in(
            &workspace,
            window,
            |this, _, e: &WorkspaceEvent, window, cx| {
                if *e == WorkspaceEvent::ProjectChanged {
                    this.folder_git = false;
                    this.follow_project(window, cx);
                }
            },
        ));
        // Whoever asked, a command, a commit's link or "Sign in…": Sessions gives way.
        subs.push(
            cx.subscribe_in(&workspace, window, |this, _, _: &LeftPanelAsked, _, cx| {
                this.git_side(cx)
            }),
        );
        subs.push(cx.on_focus_lost(window, Self::focus_drawn));
        let sessions_sidebar = cx.new(|cx| gitviber_terminal::SessionsSidebar::new(window, cx));
        let rail = cx.new(|cx| crate::projects::ProjectRail::new(window, cx));
        let overlay = cx.new(|_| ShortcutOverlay::new(workspace.clone()));
        let voice = cx.new(|cx| VoiceOverlay::new(window, cx));
        subs.push(cx.observe(&voice, |_, _, cx| cx.notify()));
        // The workspace's own key listeners miss what goes to a dialog, which sits beside it.
        let here = window.window_handle();
        subs.push(cx.observe_keystrokes(move |this, e, window, cx| {
            if window.window_handle() == here {
                let m = window.modifiers();
                let key = e.keystroke.key.as_str();
                this.overlay.update(cx, |o, cx| o.keystroke(key, &m, cx));
            }
        }));
        let open_in = cx.new(|cx| OpenInButton::new(workspace.clone(), cx));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let memory_tick = memory::readout_enabled().then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
        let mut this = Self {
            workspace,
            sessions_sidebar,
            rail,
            overlay,
            voice,
            open_in,
            focus,
            strip: StripKeys::new(cx),
            header_tabs: [ScrollHandle::new(), ScrollHandle::new()],
            folder_git: false,
            header_drawn: [None; 2],
            sizes: layout::saved(UiState::get(cx).panels.clone()),
            center_split_ratio: layout::fit_split_ratio(UiState::get(cx).center_split_ratio),
            drawn_sides: (None, None),
            title: String::new(),
            find_resent: Rc::default(),
            _memory_tick: memory_tick,
            _project: None,
            _gone: None,
            terminal_news: None,
            wake: cx.new(|_| Wake::new()),
            pinch: PinchZoom::new(),
            _live: Live::new("WorkspaceView"),
            _subscriptions: subs,
        };
        // The launch's project opened before this view was there to hear of it.
        this.follow_project(window, cx);
        this
    }

    /// The open project's events: one that opened asks for a git identity when there is none;
    /// a change on disk may be its worktree going away.
    fn follow_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.workspace.read(cx).project().cloned();
        self._gone = None;
        self.terminal_news = gitviber_terminal::calling(cx);
        self._project = project.map(|p| {
            cx.subscribe_in(
                &p,
                window,
                |this, p, e: &ProjectEvent, window, cx| match e {
                    // A plain folder commits nothing; once `git init` made it a repository, the
                    // git panel and the bar's git parts come in.
                    ProjectEvent::Opened => {
                        if p.read(cx).is_repo() {
                            crate::dialogs::identity::check(window, cx);
                        }
                        cx.notify();
                    }
                    ProjectEvent::RepoChanged(_) => this.check_gone(window, cx),
                    _ => {}
                },
            )
        });
    }

    /// The open worktree was deleted from outside (an agent done with it, `git worktree remove`):
    /// the first of its main folder, a project it was in, the other projects that's still there
    /// takes its place, as at launch. Off the UI thread: a gone network mount takes seconds.
    fn check_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._gone.is_some() {
            return;
        }
        let Some(project) = self.workspace.read(cx).project().cloned() else {
            return;
        };
        let (root, main) = {
            let p = project.read(cx);
            (
                p.root().to_path_buf(),
                p.main_worktree().map(Path::to_path_buf),
            )
        };
        let candidates = fallback_order(&UiState::get(cx).recent_projects, &root, main.as_deref());
        let found = cx.background_spawn(async move {
            if open_repo::missing(&root) != Some(Found::Gone) {
                return None;
            }
            let next = candidates
                .into_iter()
                .find_map(|p| match open_repo::look(&p) {
                    Found::Repo(top) => Some(top),
                    Found::NotARepo => Some(p),
                    _ => None,
                });
            Some((root, next))
        });
        self._gone = Some(cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this._gone = None;
                let Some((gone, next)) = found else { return };
                // Too late: another repo is open, or on its way.
                let ws = this.workspace.clone();
                if ws.read(cx).project().map(|p| p.read(cx).root()) != Some(gone.as_path()) {
                    return;
                }
                let name = gitviber_ui::projects::project_name(&gone.to_string_lossy()).to_string();
                let toast = match next {
                    Some(next) => {
                        let opened = gitviber_ui::projects::project_name(&next.to_string_lossy())
                            .to_string();
                        ws.update(cx, |ws, cx| ws.open_project(next, window, cx));
                        Toast::info(format!("Opened {opened} in its place."))
                            .title(format!("{name} no longer exists"))
                    }
                    None => {
                        ws.update(cx, |ws, cx| ws.close_project(cx));
                        Toast::info(format!("{name} no longer exists"))
                    }
                };
                ws.update(cx, |ws, cx| ws.toast(toast, cx));
            });
        }));
    }

    fn context(&self, cx: &App) -> PanelContext {
        PanelContext {
            workspace: self.workspace.downgrade(),
            project: self.workspace.read(cx).project().cloned(),
        }
    }

    fn save_sizes(&self, cx: &mut App) {
        let sizes = self.sizes.clone();
        let ratio = self.center_split_ratio;
        UiState::update_later(cx, move |s| {
            s.panels.left.size = sizes.left.size;
            s.panels.right.size = sizes.right.size;
            s.panels.bottom.size = sizes.bottom.size;
            s.panels.terminal_side.size = sizes.terminal_side.size;
            s.center_split_ratio = Some(ratio);
        });
    }

    /// A sidebar's divider double-clicked: as wide as its header needs, at least its base.
    fn fit_side(&mut self, slot: Slot, drawn: f32, total: f32, cx: &mut Context<Self>) {
        let limits = layout::sides(Settings::get(cx).ui_scale, total);
        let (limits, at, other) = match slot {
            Slot::Left => (limits.0, 0, self.drawn_sides.1),
            _ => (limits.1, 1, self.drawn_sides.0),
        };
        let tabs = &self.header_tabs[at];
        let n = Registry::get(cx).panels(slot).len();
        let (Some(first), Some(last)) = (
            tabs.bounds_for_item(0),
            n.checked_sub(1).and_then(|i| tabs.bounds_for_item(i)),
        ) else {
            return;
        };
        let spare = f32::from(tabs.bounds().size.width - (last.right() - first.left()));
        let size = Some(layout::fit_header(
            limits,
            drawn,
            spare,
            total,
            other.unwrap_or(0.),
        ));
        match slot {
            Slot::Left => self.sizes.left.size = size,
            _ => self.sizes.right.size = size,
        }
        self.save_sizes(cx);
        cx.notify();
    }

    /// A sidebar's edge dragged to `want` in a body `total` wide: it follows within its limits,
    /// never into the other side's room. Pulled under half its min it closes, keeping the width
    /// the drag began at (`from`); dragged back out in the same drag, it opens again.
    fn drag_side(
        &mut self,
        slot: Slot,
        want: f32,
        total: f32,
        from: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        let limits = layout::sides(Settings::get(cx).ui_scale, total);
        let (limits, other, saved) = match slot {
            Slot::Left => (limits.0, self.drawn_sides.1, &mut self.sizes.left.size),
            _ => (limits.1, self.drawn_sides.0, &mut self.sizes.right.size),
        };
        let size = layout::dragged(want, limits, total, other.unwrap_or(0.));
        *saved = size.or(from);
        self.save_sizes(cx);
        self.workspace
            .update(cx, |ws, cx| ws.set_open(slot, size.is_some(), cx));
        cx.notify();
    }

    fn open_folder(&mut self, _: &file::OpenRepo, _: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if let Some(folder) = paths.into_iter().next() {
                cx.update(|cx| open_repo::open(Request::folder(folder), cx));
            }
        })
        .detach();
    }

    fn open_recent(&mut self, action: &OpenRecent, _: &mut Window, cx: &mut Context<Self>) {
        open_repo::open_saved(PathBuf::from(action.path.as_ref()), cx);
    }

    /// ⌃1–⌃4 in the classic preset, ⌃⇧G Changes in the VS Code one.
    fn show_left(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Before the focus toggle, which may give focus back without asking for the panel.
        self.git_side(cx);
        self.workspace.update(cx, |ws, cx| {
            ws.focus_panel(Slot::Left, Some(id), window, cx);
        });
    }

    /// The left sidebar on its Git side, from here on.
    fn git_side(&mut self, cx: &mut Context<Self>) {
        self.folder_git = true;
        if UiState::get(cx).left_mode != gitviber_ui::state::LeftSidebarMode::Git {
            UiState::update_later(cx, |s| {
                s.left_mode = gitviber_ui::state::LeftSidebarMode::Git;
            });
        }
        cx.notify();
    }

    /// A panel's button and its show/hide command.
    pub(crate) fn toggle_panel(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |ws, cx| ws.toggle_shown(slot, window, cx));
    }

    /// Focus went to something the frame just drawn doesn't have (a panel the Sessions side
    /// stands in for, one a narrow window left out). No key or command answers there, and no
    /// further frame would come to say otherwise: it goes to what is on screen.
    fn focus_drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focused) = window.focused(cx) else {
            return;
        };
        // A dialog and a sheet sit beside the workspace, not in it.
        if self.focus.contains(&focused, window)
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
        {
            return;
        }
        let ws = self.workspace.read(cx);
        let sessions = self.drawn_sides.0.is_some()
            && self.effective_left_mode(cx) == gitviber_ui::state::LeftSidebarMode::Sessions
            && ws
                .active_panel(Slot::Left, cx)
                .and_then(|id| ws.built_panel(id))
                .and_then(|p| p.focus_handle(cx))
                .is_some_and(|h| h == focused);
        if sessions {
            self.sessions_sidebar.focus_handle(cx).focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        // Moved while drawing, which asks for no frame by itself.
        cx.defer_in(window, |_, window, _| window.refresh());
    }

    /// ⌃5 / Alt+5: switches the left sidebar to Sessions mode and focuses it.
    fn show_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.folder_git = false;
        if UiState::get(cx).left_mode != gitviber_ui::state::LeftSidebarMode::Sessions {
            UiState::update_later(cx, |s| {
                s.left_mode = gitviber_ui::state::LeftSidebarMode::Sessions;
            });
        }
        self.focus_sessions(window, cx);
    }

    fn focus_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |ws, cx| {
            ws.set_open(Slot::Left, true, cx);
        });
        let handle = self.sessions_sidebar.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// The side the left sidebar shows: the one last picked, but Sessions in a folder without
    /// Git, which has nothing for the Git side, until that side is asked for.
    fn effective_left_mode(&self, cx: &App) -> gitviber_ui::state::LeftSidebarMode {
        let folder = self
            .workspace
            .read(cx)
            .project()
            .is_some_and(|p| p.read(cx).is_folder());
        if folder && !self.folder_git {
            gitviber_ui::state::LeftSidebarMode::Sessions
        } else {
            UiState::get(cx).left_mode
        }
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn preview_voice_for_snapshot(
        &self,
        state: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.voice
            .update(cx, |v, cx| v.preview_for_snapshot(state, window, cx));
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn preview_agent_for_snapshot(&self, what: &str, window: &mut Window, cx: &mut App) {
        self.sessions_sidebar
            .update(cx, |s, cx| s.preview_agent(what, window, cx));
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn spawn_session_for_snapshot(&self, window: &mut Window, cx: &mut App) {
        self.sessions_sidebar
            .update(cx, |s, cx| s.spawn_new_session(window, cx));
    }

    fn left_mode_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        use gitviber_ui::state::LeftSidebarMode;
        let mode = self.effective_left_mode(cx);
        let t = cx.app_theme().clone();
        let has_news = self.terminal_news.is_some();
        let ws = self.workspace.clone();
        let pill = |id: &'static str, label: &'static str, target: LeftSidebarMode, dot: bool| {
            let active = mode == target;
            div()
                .id(id)
                .pressable(cx)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .h(t.scaled(22.))
                .px_2p5()
                .rounded(px(6.))
                .text_size(gpui_kit::rems(0.75))
                .font_weight(if active { t.semibold() } else { t.medium() })
                .text_color(if active {
                    t.foreground
                } else {
                    t.muted_foreground
                })
                .when(active, |d| d.bg(t.elevated).shadow_xs())
                .when(!active, |d| d.hover(|s| s.text_color(t.foreground)))
                .child(label)
                .when(dot && !active, |d| {
                    d.child(div().w(px(5.5)).h(px(5.5)).rounded_full().bg(t.primary))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.folder_git = target == LeftSidebarMode::Git;
                    UiState::update_later(cx, |s| s.left_mode = target);
                    if target == LeftSidebarMode::Sessions {
                        let handle = this.sessions_sidebar.focus_handle(cx);
                        window.focus(&handle, cx);
                    }
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(t.scaled(40.))
            .px_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(8.))
                    .bg(t.hover.opacity(0.65))
                    .child(pill("left-mode-git", "Git", LeftSidebarMode::Git, false))
                    .child(pill(
                        "left-mode-sessions",
                        "Sessions",
                        LeftSidebarMode::Sessions,
                        has_news,
                    )),
            )
            .child(
                div().flex().items_center().gap(px(2.)).child(
                    gpui_kit::component::button::Button::new(("hide-slot", Slot::Left as usize))
                        .ghost()
                        .xsmall()
                        .icon(gpui_kit::assets::IconName::PanelLeftClose)
                        .tooltip("Hide Sidebar")
                        .on_click(move |_, window, cx| {
                            ws.update(cx, |ws, cx| ws.hide(Slot::Left, window, cx))
                        }),
                ),
            )
            .into_any_element()
    }

    fn toggle_setting(cx: &mut App, f: fn(&mut Settings)) {
        Settings::update(cx, f);
    }

    #[cfg(feature = "snapshot")]
    pub fn open_rail_for_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rail
            .update(cx, |r, cx| r.open_for_snapshot(window, cx));
    }

    /// The project rail: its column, or, hidden until pointed at, a strip over the left edge.
    fn render_rail(
        &mut self,
        project: &Entity<gitviber_ui::Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = project.read(cx);
        let main = p
            .main_worktree()
            .unwrap_or(p.root())
            .to_string_lossy()
            .into_owned();
        let root = p.root().to_string_lossy().into_owned();
        let away = gitviber_refs::RepoState::existing(project, cx)
            .and_then(|s| crate::projects::away_of(&root, &main, &s.read(cx).worktrees));
        let docked = Settings::get(cx).rail_docked();
        self.rail
            .update(cx, |r, cx| r.sync(main, away, docked, window, cx));
        // Drawn again only when it changes, not at every frame a terminal asks for.
        let view = AnyView::from(self.rail.clone())
            .cached(StyleRefinement::default().flex_1().min_h_0().w_full());
        if !docked {
            return div()
                .flex()
                .flex_col()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(4.))
                .child(view)
                .into_any_element();
        }
        let t = cx.app_theme().clone();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(t.scaled(crate::projects::RAIL_WIDTH))
            .bg(t.chrome(t.sidebar))
            .border_r_1()
            .border_color(t.border)
            .child(view)
            .into_any_element()
    }

    fn side_header(
        &mut self,
        slot: Slot,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let specs = Registry::get(cx).panels(slot);
        let active = self.workspace.read(cx).active_panel(slot, cx);
        let at = usize::from(slot != Slot::Left);
        if active != self.header_drawn[at] {
            if let Some(i) = active.and_then(|a| specs.iter().position(|s| s.id == a)) {
                self.header_tabs[at].scroll_to_item(i);
            }
            self.header_drawn[at] = active;
        }
        let t = cx.app_theme().clone();
        let is_left = slot == Slot::Left;
        let tabs = specs.into_iter().map(|spec| {
            let is_active = active == Some(spec.id);
            let badge = self
                .workspace
                .read(cx)
                .built_panel(spec.id)
                .and_then(|p| p.badge(cx));
            let ws = self.workspace.clone();
            let id = spec.id;
            if is_left {
                div()
                    .id(spec.id)
                    .pressable(cx)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(3.))
                    .h_full()
                    // All four tabs fit the narrowest sidebar, a Changes count included.
                    .px(px(4.))
                    .whitespace_nowrap()
                    .text_size(gpui_kit::rems(0.75))
                    .font_weight(if is_active { t.semibold() } else { t.medium() })
                    .text_color(if is_active {
                        t.foreground
                    } else {
                        t.muted_foreground
                    })
                    .when(!is_active, |d| d.hover(|s| s.text_color(t.foreground)))
                    .child(spec.title.clone())
                    .when_some(badge, |d, badge| {
                        d.child(CountBadge::new(badge).active(is_active))
                    })
                    .when(is_active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_1()
                                .right_1()
                                .h(px(2.))
                                .rounded_full()
                                .bg(t.primary),
                        )
                    })
                    .on_click(move |_, window, cx| {
                        ws.update(cx, |ws, cx| {
                            ws.show_panel(id, cx);
                            ws.focus_slot(slot, window, cx);
                        })
                    })
                    .into_any_element()
            } else {
                div()
                    .id(spec.id)
                    .debug_selector(move || format!("header-tab-{id}"))
                    .pressable(cx)
                    .flex()
                    // Cut short with an ellipsis before the header's buttons are.
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .h(t.scaled(24.))
                    .px_2()
                    .rounded(px(4.))
                    .whitespace_nowrap()
                    .text_size(t.ui_text())
                    .font_weight(t.medium())
                    .text_color(if is_active { t.foreground } else { t.subtle })
                    .when(is_active, |d| d.bg(t.active))
                    .when(!is_active, |d| {
                        d.hover(|s| s.bg(t.hover).text_color(t.foreground))
                    })
                    .child(div().min_w_0().truncate().child(spec.title.clone()))
                    .when_some(badge, |d, badge| {
                        d.child(CountBadge::new(badge).active(is_active))
                    })
                    .on_click(move |_, window, cx| {
                        ws.update(cx, |ws, cx| {
                            ws.show_panel(id, cx);
                            ws.focus_slot(slot, window, cx);
                        })
                    })
                    .into_any_element()
            }
        });
        let (close_icon, close_title, close) = match slot {
            Slot::Left => (
                gpui_kit::assets::IconName::PanelLeftClose,
                "Hide Git Panel",
                Slot::Left,
            ),
            _ => (
                gpui_kit::assets::IconName::PanelRightClose,
                "Hide Explorer",
                Slot::Right,
            ),
        };
        let ws = self.workspace.clone();
        let _ = window;
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(t.scaled(if is_left { 30. } else { 40. }))
            .overflow_hidden()
            .px(px(if is_left { 5. } else { 6. }))
            .border_b_1()
            .border_color(t.border)
            .child(
                div()
                    .id(("header-tabs", slot as usize))
                    .flex()
                    .flex_1()
                    .items_center()
                    .h_full()
                    .gap(if is_left { px(2.) } else { px(4.) })
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.header_tabs[at])
                    .children(tabs),
            )
            .when(active == Some(gitviber_files::explorer::PANEL_ID), |d| {
                d.children(self.collapse_button(width, cx))
                    .children(self.filter_button(cx))
            })
            .when(!is_left, |d| {
                d.child(
                    gpui_kit::component::button::Button::new(("hide-slot", slot as usize))
                        .debug_selector(|| "hide-slot".into())
                        .ghost()
                        .xsmall()
                        .icon(close_icon)
                        .tooltip(close_title)
                        .on_click(move |_, window, cx| {
                            ws.update(cx, |ws, cx| ws.hide(close, window, cx))
                        }),
                )
            })
            .into_any_element()
    }

    /// The explorer's panel, once built.
    fn explorer(&self, cx: &App) -> Option<Entity<gitviber_files::explorer::ExplorerPanel>> {
        let ws = self.workspace.read(cx);
        let panel = ws.built_panel(gitviber_files::explorer::PANEL_ID)?;
        panel.view().downcast().ok()
    }

    /// The explorer's Filter (⌘F in the tree), in the header so it's always in sight, marked
    /// while the tree is filtered.
    fn filter_button(&self, cx: &App) -> Option<AnyElement> {
        use gitviber_ui::widgets::Toggle as _;
        use gpui_kit::component::button::Button;
        let explorer = self.explorer(cx)?;
        let on = explorer.read(cx).filtering();
        let find = gitviber_ui::widgets::command_kbd("editor.find", cx);
        let button = Button::new("explorer-filter")
            .debug_selector(|| "explorer-filter".into())
            .ghost()
            .xsmall()
            .icon(gpui_kit::assets::IconName::ListFilter)
            .tooltip("Filter files")
            .tooltip_key_binding(find)
            .toggle(on, cx)
            .on_click(move |_, window, cx| {
                explorer.update(cx, |e, cx| e.toggle_filter(window, cx))
            });
        Some(button.into_any_element())
    }

    /// The explorer's Collapse folders, while a folder is open: left of Filter, and the first to
    /// go in a header too narrow for it.
    fn collapse_button(&self, width: f32, cx: &App) -> Option<AnyElement> {
        use gpui_kit::component::button::Button;
        let explorer = self.explorer(cx)?;
        if width < f32::from(cx.app_theme().scaled(COLLAPSE_FROM))
            || !explorer.read(cx).can_collapse()
        {
            return None;
        }
        let button = Button::new("explorer-collapse")
            .debug_selector(|| "explorer-collapse".into())
            .ghost()
            .xsmall()
            .icon(gpui_kit::assets::IconName::ChevronsDownUp)
            .tooltip("Collapse folders")
            .on_click(move |_, _, cx| explorer.update(cx, |e, cx| e.collapse_all(cx)));
        Some(button.into_any_element())
    }

    fn side(
        &mut self,
        slot: Slot,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sessions_mode = slot == Slot::Left
            && self.effective_left_mode(cx) == gitviber_ui::state::LeftSidebarMode::Sessions;
        let switcher = (slot == Slot::Left).then(|| self.left_mode_switcher(cx));
        let header = (!sessions_mode).then(|| self.side_header(slot, width, window, cx));
        let active = self.workspace.read(cx).active_panel(slot, cx);
        let project = self.workspace.read(cx).project().cloned();
        // The left side is git's when in Git mode: a plain folder gets `git init` there.
        let folder = project
            .clone()
            .filter(|p| slot == Slot::Left && !sessions_mode && p.read(cx).is_folder());
        // One git couldn't open has nothing for either side to read: what git said, once.
        let failed = (!sessions_mode)
            .then(|| {
                project.as_ref().and_then(|p| match p.read(cx).state() {
                    gitviber_ui::workspace::RepoState::Failed(e) => {
                        Some(failed_state(p.read(cx).name(), e, cx))
                    }
                    _ => None,
                })
            })
            .flatten();
        let panel = active
            .filter(|_| !sessions_mode && folder.is_none() && failed.is_none())
            .and_then(|id| Workspace::ensure_panel(&self.workspace, id, window, cx));
        // Its panel is built once the repo is open; till then it shows nothing of the last one.
        let waiting = !sessions_mode
            && panel.is_none()
            && active.is_some()
            && self.workspace.read(cx).project_loading(cx);
        reachable(panel.as_ref().and_then(|p| p.focus_handle(cx)));
        let t = cx.app_theme().clone();
        let focus = self.workspace.read(cx).slot_focus(slot).clone();
        let edge = if slot == Slot::Left {
            HandleEdge::Trailing
        } else {
            HandleEdge::Leading
        };
        let view = cx.entity().downgrade();
        let fit = move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
            let total = f32::from(window.viewport_size().width);
            let _ = view.update(cx, |this, cx| this.fit_side(slot, width, total, cx));
        };
        let handle = match slot {
            Slot::Left => resize_handle::<ResizeLeft, ResizeLeft>("resize-left", Axis::Horizontal)
                .inside(edge)
                .on_double_click(fit)
                .on_drag(
                    ResizeLeft {
                        from: self.sizes.left.size,
                    },
                    |d, _, _, cx| cx.new(|_| d.clone()),
                )
                .into_any_element(),
            _ => resize_handle::<ResizeRight, ResizeRight>("resize-right", Axis::Horizontal)
                .inside(edge)
                .on_double_click(fit)
                .on_drag(
                    ResizeRight {
                        from: self.sizes.right.size,
                    },
                    |d, _, _, cx| cx.new(|_| d.clone()),
                )
                .into_any_element(),
        };
        div()
            .id(if slot == Slot::Left {
                "left-panel"
            } else {
                "right-panel"
            })
            .debug_selector(move || format!("{slot:?}-panel"))
            .track_focus(&focus)
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(t.chrome(t.panel))
            .when(slot == Slot::Left, |d| d.border_r_1())
            .when(slot == Slot::Right, |d| d.border_l_1())
            .border_color(t.border)
            .children(switcher)
            .children(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .when(sessions_mode, |d| {
                        d.debug_selector(|| "sessions-side".into())
                            .child(cached(self.sessions_sidebar.clone().into()))
                    })
                    .when(!sessions_mode, |d| {
                        d.children(panel.map(|p| cached(p.view())))
                            .when(waiting, |d| d.child(PanelSkeleton::new()))
                            .children(folder.map(|p| gitviber_refs::folder::empty_state(&p, cx)))
                            .children(failed)
                    }),
            )
            .child(handle)
            .children(focus_line(&focus, window, cx))
            .into_any_element()
    }

    fn bottom(
        &self,
        dock: TerminalDock,
        size: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = self
            .workspace
            .read(cx)
            .active_panel(Slot::Bottom, cx)
            .and_then(|id| Workspace::ensure_panel(&self.workspace, id, window, cx));
        reachable(panel.as_ref().and_then(|p| p.focus_handle(cx)));
        let t = cx.app_theme().clone();
        let focus = self.workspace.read(cx).slot_focus(Slot::Bottom).clone();
        let side_dock = dock != TerminalDock::Bottom;
        div()
            .id("bottom-panel")
            .debug_selector(|| "Bottom-panel".into())
            .key_context("BottomPanel")
            .track_focus(&focus)
            .relative()
            .flex()
            .flex_col()
            .when(!side_dock, |d| d.w_full())
            .when(side_dock, |d| d.h_full())
            .map(|d| match (dock, size) {
                (TerminalDock::Bottom, Some(h)) => {
                    d.flex_none().h(px(h)).border_t_1().border_color(t.border)
                }
                (TerminalDock::Right, Some(w)) => {
                    d.flex_none().w(px(w)).border_l_1().border_color(t.border)
                }
                (TerminalDock::Left, Some(w)) => {
                    d.flex_none().w(px(w)).border_r_1().border_color(t.border)
                }
                (_, None) => d.flex_1().min_w_0().min_h_0(),
            })
            .when(panel.is_none(), |d| d.bg(t.terminal_background()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .children(panel.map(|p| cached(p.view()))),
            )
            .children(focus_line(&focus, window, cx))
            .when(size.is_some() && !side_dock, |d| {
                // A double click puts it back to its share of the column (the next frame sizes it).
                let view = cx.entity().downgrade();
                d.child(
                    resize_handle::<ResizeBottom, ResizeBottom>("resize-bottom", Axis::Vertical)
                        .inside(HandleEdge::Leading)
                        .on_double_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.sizes.bottom.size = None;
                                this.save_sizes(cx);
                                cx.notify();
                            });
                        })
                        .on_drag(ResizeBottom, |d, _, _, cx| cx.new(|_| d.clone())),
                )
            })
            .when(size.is_some() && side_dock, |d| {
                let edge = if dock == TerminalDock::Right {
                    HandleEdge::Leading
                } else {
                    HandleEdge::Trailing
                };
                let view = cx.entity().downgrade();
                d.child(
                    resize_handle::<ResizeTerminalSide, ResizeTerminalSide>(
                        "resize-terminal-side",
                        Axis::Horizontal,
                    )
                    .inside(edge)
                    .on_double_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.sizes.terminal_side.size = None;
                            this.save_sizes(cx);
                            cx.notify();
                        });
                    })
                    .on_drag(ResizeTerminalSide, |d, _, _, cx| cx.new(|_| d.clone())),
                )
            })
            .into_any_element()
    }

    fn center(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ws = self.workspace.read(cx);
        let visible = tab_strip::visible_tabs(ws, cx);
        let shows = center_shows(&visible, ws.tabs().active_index());
        let has_secondary = ws.has_secondary();
        let split_axis = ws.split_axis();
        let view = (shows == CenterShows::Active)
            .then(|| {
                self.workspace
                    .update(cx, |ws, cx| ws.active_view(window, cx))
            })
            .flatten();
        let ws = self.workspace.read(cx);
        if shows == CenterShows::Active {
            reachable(ws.tabs().active().and_then(|t| t.item.focus_handle(cx)));
        }
        let t = cx.app_theme().clone();
        let focus = ws.center_focus().clone();
        let has_tabs = !visible.is_empty();
        let cacheable = ws.tabs().active().is_none_or(|t| t.item.cacheable(cx));
        let content = match (shows, view) {
            (CenterShows::Empty, _) => welcome::empty_center(cx),
            (_, Some(view)) if cacheable => cached(view).into_any_element(),
            (_, Some(view)) => view.into_any_element(),
            (_, None) => div().into_any_element(),
        };
        let line = focus_line(&focus, window, cx);
        let active_drag = crate::tab_strip::active_dragged_tab(cx);
        let dragging_tab = active_drag.is_some();
        let dragging_from_secondary = active_drag.as_ref().is_some_and(|d| d.from_secondary);
        let ws_drop_l = self.workspace.clone();
        let ws_drop_r = self.workspace.clone();
        let ws_drop_t = self.workspace.clone();
        let ws_drop_b = self.workspace.clone();
        let ws_drop_primary_body = self.workspace.clone();
        let tab_drag_watcher = dragging_tab.then(|| {
            let ws_weak = self.workspace.downgrade();
            // Placed first so its Bubble MouseUp listener runs strictly AFTER every `.on_drop`
            // handler across both primary and secondary strips/panes.
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && crate::tab_strip::is_dragging_tab(cx)
                        {
                            let outside = is_outside_viewport(
                                e.position,
                                window.viewport_size(),
                                TEAR_OUT_MARGIN,
                            );
                            let mode = if outside {
                                DragOutsideMode::TearOut
                            } else {
                                DragOutsideMode::Inside
                            };
                            if drag_outside_mode(cx) != mode {
                                set_drag_outside(mode, cx);
                                window.refresh();
                            }
                        }
                    });
                    let ws_up = ws_weak.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble
                            && let Some(dragged) = crate::tab_strip::active_dragged_tab(cx)
                        {
                            crate::tab_strip::clear_tab_drag(cx);
                            if is_outside_viewport(
                                e.position,
                                window.viewport_size(),
                                TEAR_OUT_MARGIN,
                            ) && let Some(ws) = ws_up.upgrade()
                            {
                                let screen_pt = window.bounds().origin + e.position;
                                crate::popout_tab::open_at(
                                    dragged.key,
                                    &ws,
                                    window.window_handle(),
                                    Some(screen_pt),
                                    cx,
                                );
                            }
                            window.refresh();
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });
        let primary = div()
            .id("center")
            .debug_selector(|| "center".into())
            .key_context(CODE_AREA_CONTEXT)
            .track_focus(&focus)
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(t.code(t.background))
            .children(tab_drag_watcher)
            .when(has_tabs, |d| {
                d.child(tab_strip(&self.workspace, &mut self.strip, window, cx))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(content)
                    // 4-edge drop zones appear only while dragging when >1 tab is open so a lone
                    // tab never splits against an empty primary pane.
                    .when(dragging_tab && !has_secondary && visible.len() > 1, |d| {
                        let accent = t.primary;
                        d.child(
                            div()
                                .id("split-drop-left")
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(px(140.))
                                .drag_over::<DraggedTab>(move |s, _, _, _| {
                                    s.bg(accent.opacity(0.16)).border_r_2().border_color(accent)
                                })
                                .on_drop(move |dragged: &DraggedTab, window, cx| {
                                    crate::tab_strip::clear_tab_drag(cx);
                                    ws_drop_l.update(cx, |ws, cx| {
                                        ws.split_tab_to_side(
                                            &dragged.key,
                                            SplitAxis::Right,
                                            true,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            div()
                                .id("split-drop-right")
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(px(140.))
                                .drag_over::<DraggedTab>(move |s, _, _, _| {
                                    s.bg(accent.opacity(0.16)).border_l_2().border_color(accent)
                                })
                                .on_drop(move |dragged: &DraggedTab, window, cx| {
                                    crate::tab_strip::clear_tab_drag(cx);
                                    ws_drop_r.update(cx, |ws, cx| {
                                        ws.move_tab_to_secondary(
                                            &dragged.key,
                                            Some(SplitAxis::Right),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            div()
                                .id("split-drop-top")
                                .absolute()
                                .left(px(140.))
                                .right(px(140.))
                                .top_0()
                                .h(px(110.))
                                .drag_over::<DraggedTab>(move |s, _, _, _| {
                                    s.bg(accent.opacity(0.16)).border_b_2().border_color(accent)
                                })
                                .on_drop(move |dragged: &DraggedTab, window, cx| {
                                    crate::tab_strip::clear_tab_drag(cx);
                                    ws_drop_t.update(cx, |ws, cx| {
                                        ws.split_tab_to_side(
                                            &dragged.key,
                                            SplitAxis::Bottom,
                                            true,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            div()
                                .id("split-drop-bottom")
                                .absolute()
                                .left(px(140.))
                                .right(px(140.))
                                .bottom_0()
                                .h(px(110.))
                                .drag_over::<DraggedTab>(move |s, _, _, _| {
                                    s.bg(accent.opacity(0.16)).border_t_2().border_color(accent)
                                })
                                .on_drop(move |dragged: &DraggedTab, window, cx| {
                                    crate::tab_strip::clear_tab_drag(cx);
                                    ws_drop_b.update(cx, |ws, cx| {
                                        ws.move_tab_to_secondary(
                                            &dragged.key,
                                            Some(SplitAxis::Bottom),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                    })
                    // Full-body drop overlay when dragging a tab back from Secondary into Primary.
                    .when(has_secondary && dragging_from_secondary, |d| {
                        let accent = t.primary;
                        d.child(
                            div()
                                .id("primary-body-drop")
                                .absolute()
                                .inset_0()
                                .drag_over::<DraggedTab>(move |s, _, _, _| {
                                    s.bg(accent.opacity(0.14)).border_2().border_color(accent)
                                })
                                .on_drop(move |dragged: &DraggedTab, window, cx| {
                                    crate::tab_strip::clear_tab_drag(cx);
                                    ws_drop_primary_body.update(cx, |ws, cx| {
                                        ws.move_tab_to_primary(&dragged.key, window, cx);
                                    });
                                }),
                        )
                    }),
            )
            .children(line);

        if !has_secondary {
            return primary.into_any_element();
        }

        let sec_view = self
            .workspace
            .update(cx, |ws, cx| ws.secondary_active_view(window, cx));
        let ws = self.workspace.read(cx);
        reachable(
            ws.secondary_tabs()
                .active()
                .and_then(|t| t.item.focus_handle(cx)),
        );
        let sec_focus = ws.secondary_focus().clone();
        let sec_cacheable = ws
            .secondary_tabs()
            .active()
            .is_none_or(|t| t.item.cacheable(cx));
        let sec_content = match sec_view {
            Some(view) if sec_cacheable => cached(view).into_any_element(),
            Some(view) => view.into_any_element(),
            None => div().into_any_element(),
        };
        let sec_line = focus_line(&sec_focus, window, cx);
        let ws_drop_sec_body = self.workspace.clone();
        let secondary = div()
            .id("center-secondary")
            .debug_selector(|| "center-secondary".into())
            .key_context(CODE_AREA_CONTEXT)
            .track_focus(&sec_focus)
            .relative()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .bg(t.code(t.background))
            .child(secondary_tab_strip(
                &self.workspace,
                &self.strip.sec_scroll,
                &self.strip.sec_open,
                window,
                cx,
            ))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(sec_content)
                    // Full-body drop overlay when dragging a Primary tab into the Secondary split.
                    .when(dragging_tab && !dragging_from_secondary, |d| {
                        let accent = t.primary;
                        d.child(
                            div()
                                .id("secondary-body-drop")
                                .absolute()
                                .inset_0()
                                .drag_over::<DraggedTab>(move |s, _, _, _| {
                                    s.bg(accent.opacity(0.14)).border_2().border_color(accent)
                                })
                                .on_drop(move |dragged: &DraggedTab, window, cx| {
                                    crate::tab_strip::clear_tab_drag(cx);
                                    ws_drop_sec_body.update(cx, |ws, cx| {
                                        ws.move_tab_to_secondary(&dragged.key, None, window, cx);
                                    });
                                }),
                        )
                    }),
            )
            .children(sec_line);

        let side_by_side = split_axis == SplitAxis::Right;
        let ratio = layout::fit_split_ratio(Some(self.center_split_ratio));
        let view_weak = cx.entity().downgrade();
        let divider = div()
            .flex_none()
            .relative()
            .bg(t.border)
            .when(side_by_side, |d| d.w(px(1.)).h_full())
            .when(!side_by_side, |d| d.h(px(1.)).w_full())
            .child(
                resize_handle::<ResizeCenterSplit, ResizeCenterSplit>(
                    "resize-center-split",
                    if side_by_side {
                        Axis::Horizontal
                    } else {
                        Axis::Vertical
                    },
                )
                .inside(HandleEdge::Leading)
                .on_double_click(move |_, _, cx| {
                    let _ = view_weak.update(cx, |this, cx| {
                        this.center_split_ratio = 0.5;
                        this.save_sizes(cx);
                        cx.notify();
                    });
                })
                .on_drag(ResizeCenterSplit, |d, _, _, cx| cx.new(|_| d.clone())),
            );
        div()
            .id("center-split")
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(side_by_side, |d| d.flex_row())
            .when(!side_by_side, |d| d.flex_col())
            .on_drag_move(
                cx.listener(move |this, e: &DragMoveEvent<ResizeCenterSplit>, _, cx| {
                    let raw = if side_by_side {
                        let total = f32::from(e.bounds.size.width);
                        if total > 0. {
                            f32::from(e.event.position.x - e.bounds.left()) / total
                        } else {
                            0.5
                        }
                    } else {
                        let total = f32::from(e.bounds.size.height);
                        if total > 0. {
                            f32::from(e.event.position.y - e.bounds.top()) / total
                        } else {
                            0.5
                        }
                    };
                    this.center_split_ratio = layout::fit_split_ratio(Some(raw));
                    this.save_sizes(cx);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_grow(ratio)
                    .flex_shrink(1.)
                    .flex_basis(px(0.))
                    .min_w_0()
                    .min_h_0()
                    .child(primary),
            )
            .child(divider)
            .child(
                div()
                    .flex()
                    .flex_grow(1. - ratio)
                    .flex_shrink(1.)
                    .flex_basis(px(0.))
                    .min_w_0()
                    .min_h_0()
                    .child(secondary),
            )
            .into_any_element()
    }
}

/// A panel's or the open tab's view, drawn again only when it changed. Uncached, one caret blink
/// rendered every panel and the open tab again, twice a second.
fn cached(view: AnyView) -> impl IntoElement {
    view.cached(StyleRefinement::default().size_full())
}

/// A side of a repo git couldn't open (gone, unmounted, refused): what git said.
fn failed_state(name: &str, error: &str, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    div()
        .debug_selector(|| "failed-open".into())
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .p_4()
        .text_center()
        .child(
            gpui_kit::component::Icon::new(gpui_kit::assets::IconName::TriangleAlert)
                .large()
                .text_color(t.subtle),
        )
        .child(
            div()
                .font_weight(t.semibold())
                .text_size(gpui_kit::rems(0.8125))
                .child(format!("Couldn't open {name}")),
        )
        .child(
            div()
                .max_w(px(240.))
                .text_size(gpui_kit::rems(0.75))
                .text_color(t.muted_foreground)
                .child(error.to_string()),
        )
        .into_any_element()
}

/// Marks the part the keys go to: a thin accent along its top while focus is inside.
fn focus_line(focus: &FocusHandle, window: &Window, cx: &App) -> Option<AnyElement> {
    focus.contains_focused(window, cx).then(|| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(1.))
            .bg(cx.app_theme().primary)
            .into_any_element()
    })
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for toast in self.workspace.update(cx, |ws, _| ws.take_toasts()) {
            toast.show(window, cx);
        }
        // A closed tab's view took focus with it: the tab shown now gets it, else the window.
        // Before the workspace's focus-lost listener, which covers frames this doesn't render.
        if window.focused(cx).is_none()
            && !self
                .workspace
                .update(cx, |ws, cx| ws.refocus_lost(window, cx))
        {
            self.focus.focus(window, cx);
        }
        let ctx = self.context(cx);
        let repo = ctx.project.as_ref().and_then(|p| {
            gitviber_refs::RepoState::existing(p, cx).and_then(|s| s.read(cx).status.clone())
        });
        let title = ctx.project.as_ref().map_or_else(
            || window_title(None, None, None),
            |p| {
                let status = repo.as_deref();
                window_title(
                    Some(p.read(cx).root()),
                    status.and_then(|s| s.branch.as_deref()),
                    status.and_then(|s| s.head.as_deref()),
                )
            },
        );
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let t = cx.app_theme().clone();
        let news = self
            .terminal_news
            .filter(|_| !self.workspace.read(cx).is_open(Slot::Bottom));
        // A rail with its column shows Settings at its foot.
        let docked = Settings::get(cx).rail_docked() && ctx.project.is_some();
        let top = top_bar(&ctx, cx.weak_entity(), news, docked, window, cx);
        let status = status_bar(&ctx, &self.open_in, &self.voice, window, cx);
        let viewport = window.viewport_size();
        let (
            ws_has_project,
            ws_has_tabs,
            left_shown,
            right_shown,
            bottom_open,
            maximized,
            terminal_dock,
        ) = {
            let ws = self.workspace.read(cx);
            (
                ws.project().is_some(),
                !ws.tabs().is_empty() || !ws.secondary_tabs().is_empty(),
                ws.is_shown(Slot::Left),
                ws.is_shown(Slot::Right),
                ws.is_open(Slot::Bottom),
                ws.terminal_maximized(),
                ws.terminal_dock(),
            )
        };
        let column = f32::from(viewport.height)
            - f32::from(windows::TOP_BAR_HEIGHT)
            - f32::from(t.scaled(STATUS_BAR_HEIGHT));
        // Its first height, or the one a double click on its edge asked for: from the column
        // now, kept in points from then on.
        if (ws_has_project || ws_has_tabs)
            && bottom_open
            && terminal_dock == TerminalDock::Bottom
            && self.sizes.bottom.size.is_none()
        {
            self.sizes.bottom.size = Some(layout::bottom_base(column));
            self.save_sizes(cx);
        }
        self.drawn_sides = (None, None);
        let rail = ctx
            .project
            .as_ref()
            .filter(|_| Settings::get(cx).sidebar_projects)
            .map(|project| self.render_rail(project, window, cx));
        let available = f32::from(viewport.width)
            - if docked {
                f32::from(t.scaled(crate::projects::RAIL_WIDTH))
            } else {
                0.
            };
        let body: AnyElement = if !ws_has_project && !ws_has_tabs {
            match crate::dialogs::needs_git::missing(cx) {
                Some(info) => crate::dialogs::needs_git::screen(info, cx),
                // Not before the launch said whether a project opens: it would flash first.
                None if crate::opened::launching(cx) => div()
                    .size_full()
                    .bg(t.code(t.background))
                    .into_any_element(),
                None => welcome::no_project(window, cx),
            }
        } else if !ws_has_project {
            // Standalone external tabs open without a repository: show the center tab area (and
            // terminal if open) without repo sidebars.
            if bottom_open {
                let bottom_h = layout::fit_bottom(column, self.sizes.bottom.size.unwrap_or(0.));
                div()
                    .id("column")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.center(window, cx))
                    .child(self.bottom(TerminalDock::Bottom, Some(bottom_h), window, cx))
                    .into_any_element()
            } else {
                div()
                    .id("column")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.center(window, cx))
                    .into_any_element()
            }
        } else {
            let (left_w, right_w) = layout::fit_sides(
                available,
                Settings::get(cx).ui_scale,
                left_shown.then_some(self.sizes.left.size),
                right_shown.then_some(self.sizes.right.size),
            );
            self.drawn_sides = (left_w, right_w);
            let left = left_w.map(|w| self.side(Slot::Left, w, window, cx));
            let right = right_w.map(|w| self.side(Slot::Right, w, window, cx));
            let center_span = (available - left_w.unwrap_or(0.) - right_w.unwrap_or(0.)).max(0.);
            let center_col = if maximized {
                div()
                    .id("column")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.bottom(TerminalDock::Bottom, None, window, cx))
            } else if terminal_dock == TerminalDock::Bottom {
                let bottom_h = bottom_open
                    .then(|| layout::fit_bottom(column, self.sizes.bottom.size.unwrap_or(0.)));
                let center = self.center(window, cx);
                let bottom =
                    bottom_h.map(|h| self.bottom(TerminalDock::Bottom, Some(h), window, cx));
                div()
                    .id("column")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ResizeBottom>, _, cx| {
                        let total = f32::from(e.bounds.size.height);
                        let want = f32::from(e.bounds.bottom() - e.event.position.y);
                        this.sizes.bottom.size = Some(layout::fit_bottom(total, want.round()));
                        this.save_sizes(cx);
                        cx.notify();
                    }))
                    .child(center)
                    .children(bottom)
            } else {
                let term_w = bottom_open
                    .then(|| layout::fit_terminal_side(center_span, self.sizes.terminal_side.size));
                let center = self.center(window, cx);
                let term = term_w.map(|w| self.bottom(terminal_dock, Some(w), window, cx));
                let on_left = terminal_dock == TerminalDock::Left;
                div()
                    .id("column")
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .on_drag_move(cx.listener(
                        move |this, e: &DragMoveEvent<ResizeTerminalSide>, _, cx| {
                            let total = f32::from(e.bounds.size.width);
                            let want = if on_left {
                                f32::from(e.event.position.x - e.bounds.left())
                            } else {
                                f32::from(e.bounds.right() - e.event.position.x)
                            };
                            this.sizes.terminal_side.size =
                                Some(layout::fit_terminal_side(total, Some(want.round())));
                            this.save_sizes(cx);
                            cx.notify();
                        },
                    ))
                    .map(|d| {
                        if on_left {
                            d.children(term).child(center)
                        } else {
                            d.child(center).children(term)
                        }
                    })
            };
            div()
                .id("body")
                .flex()
                .flex_1()
                // Beside the rail it would else grow to what's in it, past the window's edge.
                .min_w_0()
                .min_h_0()
                .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ResizeLeft>, _, cx| {
                    let want = f32::from(e.event.position.x - e.bounds.left());
                    let from = e.drag(cx).from;
                    this.drag_side(Slot::Left, want, f32::from(e.bounds.size.width), from, cx);
                }))
                .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ResizeRight>, _, cx| {
                    let want = f32::from(e.bounds.right() - e.event.position.x);
                    let from = e.drag(cx).from;
                    this.drag_side(Slot::Right, want, f32::from(e.bounds.size.width), from, cx);
                }))
                .children(left)
                .child(center_col)
                .children(right)
                .into_any_element()
        };
        div()
            .id("workspace")
            .key_context(ROOT_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_color(t.foreground)
            .font_family(t.fonts.ui.clone())
            .font_weight(t.fonts.ui_weight)
            .text_size(t.ui_text())
            .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, window, cx| {
                this.voice
                    .update(cx, |v, cx| v.modifiers_changed(e, window, cx));
                let suppress_overlay = {
                    let v = this.voice.read(cx);
                    v.is_active() || v.claims_command_hold(cx)
                };
                if !suppress_overlay {
                    this.overlay
                        .update(cx, |o, cx| o.modifiers_changed(e, window, cx));
                }
            }))
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape"
                    && this.voice.read(cx).is_cancellable()
                    && this.voice.update(cx, |v, cx| v.handle_escape(cx))
                {
                    cx.stop_propagation();
                    return;
                }
                this.voice.update(cx, |v, _| v.note_other_input());
                if e.keystroke.key == "escape" && crate::tab_strip::is_dragging_tab(cx) {
                    cx.stop_active_drag(window);
                    crate::tab_strip::clear_tab_drag(cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if this.overlay.update(cx, |o, cx| o.key_down(e, cx)) {
                    cx.stop_propagation();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.voice.update(cx, |v, _| v.note_other_input());
                this.overlay.update(cx, |o, _| o.pointer());
            }))
            // Away from the terminal panes, which paste a drop's paths: a folder opens as a
            // project, a file in its repository, as `gitviber <path>` opens them.
            .on_drop(|paths: &ExternalPaths, _, cx| {
                let paths = paths.paths().iter();
                let paths = paths.map(|p| p.to_string_lossy().into_owned()).collect();
                if gitviber_ui::has_core(cx) {
                    gitviber_core::api::app::open_dropped(&gitviber_ui::core(cx), paths);
                }
            })
            .on_mouse_move(
                cx.listener(|this, _, _, cx| this.overlay.update(cx, |o, _| o.pointer())),
            )
            .on_action(cx.listener(|this, _: &workbench::ShortcutOverlay, _, cx| {
                this.overlay.update(cx, |o, cx| o.toggle(cx))
            }))
            .on_action(cx.listener(
                |this, _: &gitviber_ui::actions::voice::Toggle, window, cx| {
                    this.overlay.update(cx, |o, cx| o.hide(cx));
                    this.voice.update(cx, |v, cx| v.toggle(window, cx));
                },
            ))
            .on_action(
                cx.listener(|this, _: &gitviber_ui::actions::voice::Cancel, _, cx| {
                    this.voice.update(cx, |v, cx| v.cancel(cx));
                }),
            )
            .on_action(
                cx.listener(|this, _: &workbench::ShowCommands, window, cx| {
                    Palette::open(Mode::Commands, &this.workspace, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &workbench::QuickOpen, window, cx| {
                Palette::open(Mode::Files, &this.workspace, window, cx)
            }))
            .on_action({
                // Not a listener: sent on, it may come back here while this view is busy.
                let (ws, resent) = (self.workspace.downgrade(), self.find_resent.clone());
                move |_: &editor::Find, window, cx| find_in_code_view(&ws, &resent, window, cx)
            })
            .on_action(cx.listener(|this, _: &file::OpenIn, _, cx| {
                this.open_in.update(cx, |b, cx| b.run(cx))
            }))
            .on_action(cx.listener(|this, _: &terminal::NewInProject, window, cx| {
                Palette::open(Mode::Projects, &this.workspace, window, cx)
            }))
            .when(ws_has_project, |d| {
                d.on_action(cx.listener(|this, _: &workbench::OpenChange, window, cx| {
                    Palette::open(Mode::Changes, &this.workspace, window, cx)
                }))
            })
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::open_recent))
            .on_action(cx.listener(|_, _: &ClearRecent, window, cx| {
                if let Some(cleared) = clear_recent_projects(cx) {
                    cleared.show(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &repo::Refresh, _, cx| {
                if let Some(project) = this.workspace.read(cx).project().cloned() {
                    project.update(cx, |p, cx| p.repo_changed(cx));
                }
            }))
            .on_action(cx.listener(|_, _: &view::ZoomIn, _, cx| Settings::step_ui_scale(cx, 1)))
            .on_action(cx.listener(|_, _: &view::ZoomOut, _, cx| Settings::step_ui_scale(cx, -1)))
            .on_action(cx.listener(|_, _: &view::ZoomReset, _, cx| Settings::step_ui_scale(cx, 0)))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                let dir = this.pinch.step(e);
                if dir != 0 {
                    Settings::step_ui_scale(cx, dir);
                }
            }))
            .on_action(
                cx.listener(|_, _: &editor::FontZoomIn, _, cx| Settings::step_code_font(cx, 1)),
            )
            .on_action(
                cx.listener(|_, _: &editor::FontZoomOut, _, cx| Settings::step_code_font(cx, -1)),
            )
            .on_action(
                cx.listener(|_, _: &editor::FontZoomReset, _, cx| Settings::step_code_font(cx, 0)),
            )
            .on_action(cx.listener(|_, _: &diff::ToggleSplit, _, cx| {
                Self::toggle_setting(cx, |s| s.side_by_side = !s.side_by_side)
            }))
            .on_action(cx.listener(|_, _: &diff::ToggleCollapse, _, cx| {
                Self::toggle_setting(cx, |s| s.hide_unchanged = !s.hide_unchanged)
            }))
            .on_action(cx.listener(|_, _: &diff::ToggleWhitespace, _, cx| {
                Self::toggle_setting(cx, |s| s.ignore_whitespace = !s.ignore_whitespace)
            }))
            .on_action(cx.listener(|_, _: &editor::ToggleWrap, _, cx| {
                Self::toggle_setting(cx, |s| s.word_wrap = !s.word_wrap)
            }))
            .on_action(cx.listener(|_, _: &editor::ToggleBlame, _, cx| {
                Self::toggle_setting(cx, |s| s.blame = !s.blame)
            }))
            .when(ws_has_project, |d| {
                self.panel_actions(self.tab_actions(d, window, cx), cx)
            })
            .map(|d| {
                let op = repo.as_deref().and_then(|s| s.operation.as_ref());
                gitviber_changes::operation_actions(d, op)
            })
            .map(|d| gitviber_github::pull_actions(d, repo.as_deref()))
            .child(top)
            .child(if let Some(rail) = rail {
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(rail)
                    .child(body)
                    .into_any_element()
            } else {
                body
            })
            .child(status)
            .child(self.voice.clone())
            .child(self.overlay.clone())
    }
}

/// Where a window whose worktree is gone goes, best first: the project's main folder, a project
/// the worktree was inside, the others in the list's order.
fn fallback_order(projects: &[String], gone: &Path, main: Option<&Path>) -> Vec<PathBuf> {
    let others = projects.iter().map(PathBuf::from).filter(|p| p != gone);
    let inside = others.clone().filter(|p| gone.starts_with(p));
    let mut out: Vec<PathBuf> = main
        .filter(|m| *m != gone)
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    for p in inside.chain(others) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// A part's own focus (a panel's list, the tab's view) is a tab stop, as the old app's lists were:
/// Tab reaches it among the buttons. Set where it's drawn, as a part may change its handle.
fn reachable(focus: Option<FocusHandle>) {
    if let Some(f) = focus.filter(|f| !f.tab_stop) {
        let _ = f.tab_stop(true);
    }
}

/// The main window's title: the title bar hides it, but Mission Control, the Window menu and
/// VoiceOver tell windows apart by it. A detached HEAD shows its commit.
fn window_title(root: Option<&Path>, branch: Option<&str>, head: Option<&str>) -> String {
    let Some(root) = root else {
        return "GitViber".into();
    };
    let root = root.to_string_lossy();
    let name = gitviber_ui::projects::project_name(&root);
    match branch.or_else(|| head.map(|h| h.get(..7).unwrap_or(h))) {
        Some(at) => format!("{name} — {at}"),
        None => name.to_string(),
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Resent {
    #[default]
    No,
    Sent,
    /// It came back: the tab has no find either.
    Back,
}

/// ⌘F that nothing under focus took searches the code view, as with focus in no panel: sent on
/// from the active tab, focus going back where it was when that tab has no find either.
fn find_in_code_view(
    ws: &WeakEntity<Workspace>,
    resent: &Cell<Resent>,
    window: &mut Window,
    cx: &mut App,
) {
    if resent.get() == Resent::Sent {
        resent.set(Resent::Back);
        return;
    }
    let Some(tab) = ws.upgrade().and_then(|ws| {
        let ws = ws.read(cx);
        // Maximized, the terminal hides the code view.
        if ws.terminal_maximized() {
            return None;
        }
        if ws.secondary_focus().contains_focused(window, cx) {
            ws.secondary_tabs()
                .active()
                .and_then(|t| t.item.focus_handle(cx))
        } else {
            ws.tabs().active().and_then(|t| t.item.focus_handle(cx))
        }
    }) else {
        return;
    };
    if tab.contains_focused(window, cx) {
        return;
    }
    let before = window.focused(cx);
    tab.focus(window, cx);
    resent.set(Resent::Sent);
    tab.dispatch_action(&editor::Find, window, cx);
    if resent.replace(Resent::No) == Resent::Back
        && let Some(before) = before
    {
        before.focus(window, cx);
    }
}

impl WorkspaceView {
    /// Showing, hiding and focusing the panels, while a project is open and they show.
    fn panel_actions(
        &self,
        d: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        d.on_action(cx.listener(|this, _: &view::Changes, w, cx| this.show_left("changes", w, cx)))
            .on_action(
                cx.listener(|this, _: &view::History, w, cx| this.show_left("history", w, cx)),
            )
            .on_action(cx.listener(|this, _: &view::Pulls, w, cx| this.show_left("pulls", w, cx)))
            .on_action(cx.listener(|this, _: &view::Issues, w, cx| this.show_left("issues", w, cx)))
            .on_action(cx.listener(|this, _: &view::Sessions, w, cx| this.show_sessions(w, cx)))
            .on_action(cx.listener(|this, _: &view::ToggleGitPanel, w, cx| {
                this.toggle_panel(Slot::Left, w, cx)
            }))
            .on_action(cx.listener(|this, _: &view::ToggleExplorer, w, cx| {
                this.toggle_panel(Slot::Right, w, cx)
            }))
            .on_action(cx.listener(|this, _: &terminal::Toggle, w, cx| {
                this.toggle_panel(Slot::Bottom, w, cx)
            }))
            .on_action(cx.listener(|this, _: &terminal::DockBottom, _, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.set_terminal_dock(TerminalDock::Bottom, cx))
            }))
            .on_action(cx.listener(|this, _: &terminal::DockRight, _, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.set_terminal_dock(TerminalDock::Right, cx))
            }))
            .on_action(cx.listener(|this, _: &terminal::DockLeft, _, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.set_terminal_dock(TerminalDock::Left, cx))
            }))
            .on_action(cx.listener(|_, _: &terminal::PopOut, w, cx| {
                if let Some(panel) = gitviber_terminal::window_panel(w, cx, false) {
                    panel.update(cx, |p, cx| p.pop_out_active(w, cx));
                }
            }))
            .on_action(cx.listener(|_, _: &terminal::PopOutPane, w, cx| {
                if let Some(panel) = gitviber_terminal::window_panel(w, cx, false) {
                    panel.update(cx, |p, cx| p.pop_out_focused_pane(w, cx));
                }
            }))
            .on_action(cx.listener(|_, _: &terminal::MovePaneToNewTab, w, cx| {
                if let Some(panel) = gitviber_terminal::window_panel(w, cx, false) {
                    panel.update(cx, |p, cx| p.move_focused_pane_to_new_tab(w, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &view::FocusGitPanel, w, cx| {
                if this.effective_left_mode(cx) == gitviber_ui::state::LeftSidebarMode::Sessions {
                    this.focus_sessions(w, cx);
                } else {
                    this.workspace.update(cx, |ws, cx| {
                        ws.focus_panel(Slot::Left, None, w, cx);
                    })
                }
            }))
            .on_action(cx.listener(|this, _: &view::ShowExplorer, w, cx| {
                this.workspace.update(cx, |ws, cx| {
                    ws.focus_panel(Slot::Right, Some("explorer"), w, cx);
                })
            }))
            .on_action(cx.listener(|this, _: &terminal::Focus, w, cx| {
                this.workspace.update(cx, |ws, cx| {
                    ws.focus_panel(Slot::Bottom, None, w, cx);
                })
            }))
            .on_action(cx.listener(|this, _: &view::FocusCode, w, cx| {
                this.workspace.update(cx, |ws, cx| ws.focus_center(w, cx))
            }))
            .on_action(cx.listener(|this, _: &view::FocusNextPanel, w, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.focus_next_part(1, w, cx))
            }))
            .on_action(cx.listener(|this, _: &view::FocusPrevPanel, w, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.focus_next_part(-1, w, cx))
            }))
    }

    /// ⌘1–⌘8 by the tabs the strip shows; None: the last of them. Acts on Secondary when focused.
    fn go_to_shown(&mut self, nth: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.workspace.read(cx);
        if ws.has_secondary() && ws.secondary_focus().contains_focused(window, cx) {
            let shown = crate::tab_strip::visible_secondary_tabs(ws, cx);
            let target = match nth {
                Some(n) => shown.get(n).copied(),
                None => shown.last().copied(),
            };
            if let Some(key) =
                target.and_then(|i| ws.secondary_tabs().tabs().get(i).map(|t| t.key.clone()))
            {
                self.workspace
                    .update(cx, |ws, cx| ws.activate_secondary_tab(&key, window, cx));
            }
            return;
        }
        let shown = crate::tab_strip::visible_tabs(ws, cx);
        let target = match nth {
            Some(n) => shown.get(n).copied(),
            None => shown.last().copied(),
        };
        if let Some(i) = target {
            self.workspace
                .update(cx, |ws, cx| ws.go_to_tab(i, window, cx));
        }
    }

    fn step_shown(&mut self, dir: isize, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.workspace.read(cx);
        if ws.has_secondary() && ws.secondary_focus().contains_focused(window, cx) {
            let shown = crate::tab_strip::visible_secondary_tabs(ws, cx);
            if let Some(i) =
                crate::tab_strip::stepped(&shown, ws.secondary_tabs().active_index(), dir)
                && let Some(key) = ws.secondary_tabs().tabs().get(i).map(|t| t.key.clone())
            {
                self.workspace
                    .update(cx, |ws, cx| ws.activate_secondary_tab(&key, window, cx));
            }
            return;
        }
        let shown = crate::tab_strip::visible_tabs(ws, cx);
        if let Some(i) = crate::tab_strip::stepped(&shown, ws.tabs().active_index(), dir) {
            self.workspace
                .update(cx, |ws, cx| ws.go_to_tab(i, window, cx));
        }
    }

    fn open_all(&mut self, all: Selection, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |ws, cx| {
            ws.open(all, false, window, cx);
            ws.focus_center(window, cx);
        });
    }

    /// The tab commands, while there are tabs to act on.
    fn tab_actions(
        &self,
        d: gpui_kit::Stateful<gpui_kit::Div>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let (has_tabs, can_reopen, shown) = {
            let ws = self.workspace.read(cx);
            let shown = if ws.has_secondary() && ws.secondary_focus().contains_focused(window, cx) {
                ws.secondary_tabs()
                    .active()
                    .and_then(|t| t.item.selection().cloned())
            } else {
                ws.tabs().active().and_then(|t| t.item.selection().cloned())
            };
            (
                !ws.tabs().is_empty() || ws.has_secondary(),
                ws.can_reopen_tab(),
                shown,
            )
        };
        // From a commit's file or a comparison's: every file of it in one scroll.
        let (of_commit, of_range) = match shown {
            Some(Selection::Commit { commit, url, .. }) => (
                Some(Selection::Changes {
                    of: ChangesOf::Commit { commit, url },
                }),
                None,
            ),
            Some(Selection::PrFile { range, .. }) => (
                None,
                Some(Selection::Changes {
                    of: ChangesOf::Range { range },
                }),
            ),
            _ => (None, None),
        };
        let goto = |d: gpui_kit::Stateful<gpui_kit::Div>, cx: &mut Context<Self>| {
            macro_rules! go {
                ($d:expr, $($a:ident => $i:expr),*) => {
                    $d$(.on_action(cx.listener(|this, _: &tab::$a, w, cx| this.go_to_shown(Some($i), w, cx))))*
                };
            }
            go!(d, Goto1 => 0, Goto2 => 1, Goto3 => 2, Goto4 => 3, Goto5 => 4, Goto6 => 5, Goto7 => 6, Goto8 => 7)
        };
        d.when(can_reopen, |d| {
            d.on_action(cx.listener(|this, _: &tab::ReopenClosed, w, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.reopen_closed_tab(w, cx))
            }))
        })
        .when_some(of_commit, |d, all| {
            d.on_action(cx.listener(move |this, _: &review::OpenAllCommit, w, cx| {
                this.open_all(all.clone(), w, cx)
            }))
        })
        .when_some(of_range, |d, all| {
            d.on_action(
                cx.listener(move |this, _: &review::OpenAllComparison, w, cx| {
                    this.open_all(all.clone(), w, cx)
                }),
            )
        })
        .when(has_tabs, |d| {
            goto(d, cx)
                .on_action(cx.listener(|this, _: &tab::Close, w, cx| {
                    let sec_key = {
                        let ws = this.workspace.read(cx);
                        ws.secondary_focus()
                            .contains_focused(w, cx)
                            .then(|| ws.secondary_tabs().active_key().cloned())
                            .flatten()
                    };
                    if let Some(key) = sec_key {
                        this.workspace
                            .update(cx, |ws, cx| ws.close_secondary_tab(&key, cx));
                    } else {
                        this.workspace.update(cx, |ws, cx| ws.close_active_tab(cx));
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::CloseOthers, _, cx| {
                    this.workspace
                        .update(cx, |ws, cx| ws.close_group(TabGroup::Others, cx))
                }))
                .on_action(cx.listener(|this, _: &tab::CloseLeft, _, cx| {
                    this.workspace
                        .update(cx, |ws, cx| ws.close_group(TabGroup::Left, cx))
                }))
                .on_action(cx.listener(|this, _: &tab::CloseRight, _, cx| {
                    this.workspace
                        .update(cx, |ws, cx| ws.close_group(TabGroup::Right, cx))
                }))
                .on_action(cx.listener(|this, _: &tab::CloseAll, w, cx| {
                    let sec_keys: Option<Vec<gpui_kit::SharedString>> = {
                        let ws = this.workspace.read(cx);
                        (ws.has_secondary() && ws.secondary_focus().contains_focused(w, cx)).then(
                            || {
                                ws.secondary_tabs()
                                    .tabs()
                                    .iter()
                                    .filter(|t| !t.item.hidden(cx) && t.item.closable(cx))
                                    .map(|t| t.key.clone())
                                    .collect()
                            },
                        )
                    };
                    if let Some(keys) = sec_keys {
                        this.workspace.update(cx, |ws, cx| ws.close_tabs(&keys, cx));
                    } else {
                        this.workspace
                            .update(cx, |ws, cx| ws.close_group(TabGroup::All, cx));
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::Last, w, cx| this.go_to_shown(None, w, cx)))
                .on_action(cx.listener(|this, _: &tab::Next, w, cx| this.step_shown(1, w, cx)))
                .on_action(cx.listener(|this, _: &tab::Prev, w, cx| this.step_shown(-1, w, cx)))
                .on_action(cx.listener(|this, _: &tab::MoveLeft, w, cx| {
                    let (sec_focused, sec_move) = {
                        let ws = this.workspace.read(cx);
                        let focused =
                            ws.has_secondary() && ws.secondary_focus().contains_focused(w, cx);
                        let mv = focused
                            .then(|| {
                                ws.secondary_tabs()
                                    .active_index()
                                    .filter(|&at| at > 0)
                                    .map(|at| (at, at - 1))
                            })
                            .flatten();
                        (focused, mv)
                    };
                    if sec_focused {
                        if let Some((from, to)) = sec_move {
                            this.workspace
                                .update(cx, |ws, cx| ws.move_secondary_tab(from, to, cx));
                        }
                    } else {
                        this.workspace
                            .update(cx, |ws, cx| ws.move_active_tab(-1, cx));
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::MoveRight, w, cx| {
                    let (sec_focused, sec_move) = {
                        let ws = this.workspace.read(cx);
                        let focused =
                            ws.has_secondary() && ws.secondary_focus().contains_focused(w, cx);
                        let mv = focused
                            .then(|| {
                                let len = ws.secondary_tabs().tabs().len();
                                ws.secondary_tabs()
                                    .active_index()
                                    .filter(|&at| at + 1 < len)
                                    .map(|at| (at, at + 1))
                            })
                            .flatten();
                        (focused, mv)
                    };
                    if sec_focused {
                        if let Some((from, to)) = sec_move {
                            this.workspace
                                .update(cx, |ws, cx| ws.move_secondary_tab(from, to, cx));
                        }
                    } else {
                        this.workspace
                            .update(cx, |ws, cx| ws.move_active_tab(1, cx));
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::SplitRight, w, cx| {
                    let (sec_focused, key) = {
                        let ws = this.workspace.read(cx);
                        (
                            ws.secondary_focus().contains_focused(w, cx),
                            ws.tabs().active_key().cloned(),
                        )
                    };
                    if sec_focused {
                        this.workspace
                            .update(cx, |ws, cx| ws.set_split_axis(SplitAxis::Right, cx));
                    } else if let Some(key) = key {
                        this.workspace.update(cx, |ws, cx| {
                            ws.move_tab_to_secondary(&key, Some(SplitAxis::Right), w, cx);
                        });
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::SplitDown, w, cx| {
                    let (sec_focused, key) = {
                        let ws = this.workspace.read(cx);
                        (
                            ws.secondary_focus().contains_focused(w, cx),
                            ws.tabs().active_key().cloned(),
                        )
                    };
                    if sec_focused {
                        this.workspace
                            .update(cx, |ws, cx| ws.set_split_axis(SplitAxis::Bottom, cx));
                    } else if let Some(key) = key {
                        this.workspace.update(cx, |ws, cx| {
                            ws.move_tab_to_secondary(&key, Some(SplitAxis::Bottom), w, cx);
                        });
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::MoveToPrimary, w, cx| {
                    let key = this
                        .workspace
                        .read(cx)
                        .secondary_tabs()
                        .active_key()
                        .cloned();
                    if let Some(key) = key {
                        this.workspace.update(cx, |ws, cx| {
                            ws.move_tab_to_primary(&key, w, cx);
                        });
                    }
                }))
                .on_action(cx.listener(|this, _: &tab::SwapSplits, w, cx| {
                    this.workspace
                        .update(cx, |ws, cx| ws.swap_center_panes(w, cx));
                }))
                .on_action(cx.listener(|this, _: &tab::PopOut, w, cx| {
                    let ws = this.workspace.read(cx);
                    let sec_focused = ws.secondary_focus().contains_focused(w, cx);
                    let key = if sec_focused {
                        ws.secondary_tabs()
                            .active_key()
                            .cloned()
                            .or_else(|| ws.tabs().active_key().cloned())
                    } else {
                        ws.tabs()
                            .active_key()
                            .cloned()
                            .or_else(|| ws.secondary_tabs().active_key().cloned())
                    };
                    if let Some(key) = key {
                        crate::popout_tab::open(key, &this.workspace, w.window_handle(), cx);
                    }
                }))
        })
    }
}

/// What the center draws: the active tab, nothing (tabs in the strip, none of them active), or
/// the empty state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CenterShows {
    Active,
    Blank,
    Empty,
}

/// A tab out of the strip (an agent's page while Show agents' tabs is off) keeps running but
/// counts as neither open nor active: alone, it left the center blank with no tab to click.
fn center_shows(visible: &[usize], active: Option<usize>) -> CenterShows {
    if visible.is_empty() {
        CenterShows::Empty
    } else if active.is_some_and(|a| visible.contains(&a)) {
        CenterShows::Active
    } else {
        CenterShows::Blank
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gitviber_ui::workspace::TabItem;
    use gpui_kit::{SharedString, TestAppContext};

    #[test]
    fn a_gone_worktree_falls_back_to_its_main_folder_then_a_project_around_it() {
        let projects: Vec<String> = ["/r/other", "/r/app", "/r/agents"].map(String::from).into();
        let gone = Path::new("/r/agents/fix-1");
        assert_eq!(
            fallback_order(&projects, gone, Some(Path::new("/r/app"))),
            ["/r/app", "/r/agents", "/r/other"].map(PathBuf::from)
        );
        assert_eq!(
            fallback_order(&projects, gone, None),
            ["/r/agents", "/r/other", "/r/app"].map(PathBuf::from)
        );
        // The main folder itself gone: the others.
        let main = Path::new("/r/app");
        assert_eq!(
            fallback_order(&projects, main, Some(main)),
            ["/r/other", "/r/agents"].map(PathBuf::from)
        );
    }

    #[test]
    fn the_title_names_the_folder_and_the_branch_or_its_commit() {
        assert_eq!(window_title(None, None, None), "GitViber");
        let root = Path::new("/Users/ada/code/demo-app");
        let head = Some("0123456789abcdef");
        assert_eq!(
            window_title(Some(root), Some("main"), head),
            "demo-app — main"
        );
        assert_eq!(window_title(Some(root), None, head), "demo-app — 0123456");
        assert_eq!(window_title(Some(root), None, None), "demo-app");
        let slash = Path::new("/Users/ada/code/demo-app/");
        assert_eq!(
            window_title(Some(slash), Some("feature/login"), None),
            "demo-app — feature/login"
        );
    }

    #[test]
    fn a_title_keeps_names_as_they_are_whatever_their_letters_or_length() {
        assert_eq!(
            window_title(
                Some(Path::new("/Users/ada/Projeler/çalışma 😀")),
                Some("özellik/giriş"),
                None
            ),
            "çalışma 😀 — özellik/giriş"
        );
        let long = "x".repeat(300);
        let root = PathBuf::from(format!("/w/{long}"));
        assert_eq!(
            window_title(Some(&root), Some(&long), None),
            format!("{long} — {long}")
        );
        // The branch wins over the commit; an unborn branch has a name and no commit yet.
        let demo = Path::new("/w/demo");
        assert_eq!(
            window_title(Some(demo), Some("main"), Some("abcdef0")),
            "demo — main"
        );
        assert_eq!(
            window_title(Some(Path::new("/w/new")), Some("main"), None),
            "new — main"
        );
        assert_eq!(window_title(Some(demo), None, Some("abc")), "demo — abc");
    }

    /// A tab whose view has a find of its own, or none.
    struct Tab {
        focus: FocusHandle,
        finds: bool,
        found: Rc<Cell<usize>>,
    }
    impl Render for Tab {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.focus).when(self.finds, |d| {
                d.on_action(
                    cx.listener(|this, _: &editor::Find, _, _| {
                        this.found.set(this.found.get() + 1)
                    }),
                )
            })
        }
    }
    impl TabItem for Tab {
        fn tab_title(&self, _: &App) -> SharedString {
            "tab".into()
        }
        fn tab_focus(&self, _: &App) -> Option<FocusHandle> {
            Some(self.focus.clone())
        }
    }

    /// The root as the app's: the fallback, focused itself, the active tab under it.
    struct Host {
        ws: Entity<Workspace>,
        focus: FocusHandle,
        resent: Rc<Cell<Resent>>,
    }
    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = self.ws.update(cx, |ws, cx| ws.active_view(window, cx));
            let (ws, resent) = (self.ws.downgrade(), self.resent.clone());
            div()
                .track_focus(&self.focus)
                .on_action(move |_: &editor::Find, window, cx| {
                    find_in_code_view(&ws, &resent, window, cx)
                })
                .children(view)
        }
    }

    /// ⌘F with focus outside the tab: how many times the tab found, and whether focus is in it.
    fn find_with_focus_outside(finds: bool, cx: &mut TestAppContext) -> (usize, bool) {
        gitviber_ui::test_support::config_dir("app-find");
        cx.update(gitviber_ui::init);
        let found = Rc::new(Cell::new(0));
        let mut host = None;
        let window: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let ws = cx.new(Workspace::new);
                Workspace::register_window(&ws, window, cx);
                let h = cx.new(|cx| Host {
                    ws,
                    focus: cx.focus_handle(),
                    resent: Rc::default(),
                });
                host = Some(h.clone());
                gpui_kit::base::Root::new(h, window, cx)
            })
            .into();
        let host = host.unwrap();
        let f = found.clone();
        let _ = window.update(cx, |_, window, cx| {
            let ws = host.read(cx).ws.clone();
            ws.update(cx, |ws, cx| {
                ws.open_tab(
                    "tab",
                    false,
                    move |_, cx| {
                        cx.new(|cx| Tab {
                            focus: cx.focus_handle(),
                            finds,
                            found: f,
                        })
                    },
                    window,
                    cx,
                )
            });
            let focus = host.read(cx).focus.clone();
            focus.focus(window, cx);
        });
        cx.run_until_parked();
        let _ = cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx));
        let _ = window.update(cx, |_, window, cx| {
            window.dispatch_action(Box::new(editor::Find), cx)
        });
        cx.run_until_parked();
        let in_tab = window
            .update(cx, |_, window, cx| {
                let ws = host.read(cx).ws.read(cx);
                let tab = ws.tabs().active().and_then(|t| t.item.focus_handle(cx));
                tab.is_some_and(|t| t.is_focused(window))
            })
            .unwrap();
        (found.get(), in_tab)
    }

    /// The strip and the active tab's view, as the center draws them.
    struct StripHost {
        ws: Entity<Workspace>,
        focus: FocusHandle,
        strip: StripKeys,
    }
    impl Render for StripHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = self.ws.update(cx, |ws, cx| ws.active_view(window, cx));
            reachable(
                self.ws
                    .read(cx)
                    .tabs()
                    .active()
                    .and_then(|t| t.item.focus_handle(cx)),
            );
            div()
                .track_focus(&self.focus)
                .child(tab_strip(&self.ws, &mut self.strip, window, cx))
                .children(view)
        }
    }

    /// A wheel turned up or down over a strip that overflows scrolls it sideways.
    fn wheel(over: &ScrollHandle, dy: f32, cx: &mut gpui_kit::VisualTestContext) -> f32 {
        let before = f32::from(over.offset().x);
        cx.simulate_event(gpui_kit::ScrollWheelEvent {
            position: over.bounds().center(),
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        f32::from(over.offset().x) - before
    }

    #[gpui_kit::test]
    fn a_vertical_wheel_scrolls_the_tab_strip_sideways(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-strip-wheel");
        cx.update(gitviber_ui::init);
        let mut host = None;
        let window: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let ws = cx.new(Workspace::new);
                Workspace::register_window(&ws, window, cx);
                let h = cx.new(|cx| StripHost {
                    ws,
                    focus: cx.focus_handle(),
                    strip: StripKeys::new(cx),
                });
                host = Some(h.clone());
                gpui_kit::base::Root::new(h, window, cx)
            })
            .into();
        let host = host.unwrap();
        let ws = host.read_with(cx, |h, _| h.ws.clone());
        let _ = window.update(cx, |_, window, cx| {
            for i in 0..40 {
                ws.update(cx, |ws, cx| {
                    ws.open_tab(
                        format!("tab-{i}"),
                        false,
                        |_, cx| {
                            cx.new(|cx| Tab {
                                focus: cx.focus_handle(),
                                finds: false,
                                found: Rc::default(),
                            })
                        },
                        window,
                        cx,
                    )
                });
            }
        });
        let cx = &mut gpui_kit::VisualTestContext::from_window(window, cx);
        cx.simulate_resize(gpui_kit::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let scroll = host.read_with(cx, |h, _| h.strip.scroll.clone());
        // The last tab opened is active and scrolled into view: at the end.
        assert!(f32::from(scroll.offset().x) < 0.);
        assert!(
            wheel(&scroll, 60., cx) > 0.,
            "up scrolls back toward the first tab"
        );
        assert!(wheel(&scroll, -60., cx) < 0., "down toward the last");
        // A narrower window keeps the open tab, the last one, whole.
        cx.simulate_resize(gpui_kit::size(px(500.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let mut last = scroll.bounds_for_item(39).expect("the open tab");
        last.origin += scroll.offset();
        assert!(
            last.left() >= scroll.bounds().left() && last.right() <= scroll.bounds().right(),
            "cut: {last:?} in {:?}",
            scroll.bounds()
        );
    }

    #[gpui_kit::test]
    fn tab_reaches_the_strip_whose_keys_step_keep_and_close(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-strip");
        cx.update(gitviber_ui::init);
        let mut host = None;
        let window: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let ws = cx.new(Workspace::new);
                Workspace::register_window(&ws, window, cx);
                let h = cx.new(|cx| StripHost {
                    ws,
                    focus: cx.focus_handle(),
                    strip: StripKeys::new(cx),
                });
                host = Some(h.clone());
                gpui_kit::base::Root::new(h, window, cx)
            })
            .into();
        let host = host.unwrap();
        let ws = host.read_with(cx, |h, _| h.ws.clone());
        let _ = window.update(cx, |_, window, cx| {
            for key in ["a", "b"] {
                ws.update(cx, |ws, cx| {
                    ws.open_tab(
                        key,
                        false,
                        |_, cx| {
                            cx.new(|cx| Tab {
                                focus: cx.focus_handle(),
                                finds: false,
                                found: Rc::default(),
                            })
                        },
                        window,
                        cx,
                    )
                });
            }
            host.read(cx).focus.clone().focus(window, cx);
        });
        let cx = &mut gpui_kit::VisualTestContext::from_window(window, cx);
        cx.run_until_parked();
        let strip_focused = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| host.read(cx).strip.focus.is_focused(window))
        };
        let active = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| ws.read(cx).tabs().active_key().map(|k| k.to_string()))
        };
        let in_tab = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                let tab = ws
                    .read(cx)
                    .tabs()
                    .active()
                    .and_then(|t| t.item.focus_handle(cx));
                tab.is_some_and(|t| t.is_focused(window))
            })
        };
        cx.simulate_keystrokes("tab");
        assert!(strip_focused(cx));
        cx.simulate_keystrokes("left");
        assert_eq!(active(cx).as_deref(), Some("a"));
        assert!(strip_focused(cx), "the arrows keep focus in the strip");
        cx.simulate_keystrokes("tab");
        assert!(in_tab(cx), "the next stop is the tab's view");
        cx.simulate_keystrokes("shift-tab");
        assert!(strip_focused(cx));
        cx.simulate_keystrokes("end backspace");
        assert_eq!(active(cx).as_deref(), Some("a"));
        assert_eq!(cx.update(|_, cx| ws.read(cx).tabs().len()), 1);
        assert!(strip_focused(cx));
    }

    #[gpui_kit::test]
    fn find_nothing_took_goes_to_the_active_tab(cx: &mut TestAppContext) {
        assert_eq!(find_with_focus_outside(true, cx), (1, true));
    }

    #[gpui_kit::test]
    fn find_a_tab_has_none_of_comes_back_once_and_focus_stays(cx: &mut TestAppContext) {
        assert_eq!(find_with_focus_outside(false, cx), (0, false));
    }

    /// An agent's page out of the strip.
    struct AgentPage(FocusHandle);
    impl Render for AgentPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.0)
        }
    }
    impl TabItem for AgentPage {
        fn tab_title(&self, _: &App) -> SharedString {
            "agent".into()
        }
        fn tab_focus(&self, _: &App) -> Option<FocusHandle> {
            Some(self.0.clone())
        }
        fn hidden(&self, _: &App) -> bool {
            true
        }
    }

    struct AgentPageHost(Entity<Workspace>);
    impl Render for AgentPageHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui_kit::test]
    fn a_hidden_agent_tab_is_neither_open_nor_active_in_the_center(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-hidden");
        cx.update(gitviber_ui::init);
        let (host, cx) = cx.add_window_view(|_, cx| AgentPageHost(cx.new(Workspace::new)));
        let ws = cx.update(|_, cx| host.read(cx).0.clone());
        let shows = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| {
                let ws = ws.read(cx);
                center_shows(&tab_strip::visible_tabs(ws, cx), ws.tabs().active_index())
            })
        };
        // As the browser adds an agent's page: in the background.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let page = cx.new(|cx| AgentPage(cx.focus_handle()));
                ws.add_tab("agent", page, None, cx)
            })
        });
        assert_eq!(shows(cx), CenterShows::Empty, "the only tab is the agent's");
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let tab = |_: &mut Window, cx: &mut Context<Workspace>| {
                    cx.new(|cx| Tab {
                        focus: cx.focus_handle(),
                        finds: false,
                        found: Rc::default(),
                    })
                };
                ws.open_tab("mine", false, tab, window, cx)
            })
        });
        assert_eq!(shows(cx), CenterShows::Active);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.activate_tab("agent", window, cx)));
        assert_eq!(
            shows(cx),
            CenterShows::Blank,
            "the agent's page isn't drawn"
        );
    }

    /// The main window as the app lays it out: panels shown, hidden and sized only by the user.
    mod layout {
        use gitviber_ui::state::{self, UiState};
        use gpui_kit::{
            Bounds, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, TestAppContext,
            VisualTestContext, point,
        };

        use super::super::*;
        use super::Tab;
        use crate::layout::{LEFT, RIGHT};
        use gitviber_ui::workspace::{Part, TabItem};
        use gpui_kit::SharedString;

        const START: (f32, f32) = DEFAULT_SIZE;
        const L: usize = 0;
        const R: usize = 1;
        const B: usize = 2;

        /// A project folder (without core it's taken as open where it's asked) and a config dir
        /// of the test's own.
        fn setup(tag: &str, cx: &mut TestAppContext) -> PathBuf {
            let dir = gitviber_ui::test_support::temp_dir(&format!("app-layout-{tag}"));
            let project = dir.join("project");
            std::fs::create_dir_all(&project).unwrap();
            // SAFETY: the tests that read the config dir all point it at a temporary folder.
            unsafe { std::env::set_var("GITVIBER_CONFIG_DIR", dir.join("config")) };
            cx.update(|cx| {
                gitviber_ui::init(cx);
                crate::placeholders::register(cx);
            });
            project
        }

        /// The main window as a launch opens it, `size` big.
        fn launch(
            project: Option<PathBuf>,
            size: (f32, f32),
            cx: &mut TestAppContext,
        ) -> VisualTestContext {
            let window: AnyWindowHandle = cx
                .add_window(|window, cx| {
                    let view = main_view(project, window, cx);
                    gpui_kit::base::Root::new(view, window, cx)
                })
                .into();
            let mut vcx = VisualTestContext::from_window(window, cx);
            resize(&mut vcx, size);
            vcx
        }

        /// A quit (what's saved is written out), then the next launch, which reads it back.
        fn relaunch(
            project: Option<PathBuf>,
            size: (f32, f32),
            cx: &mut VisualTestContext,
        ) -> VisualTestContext {
            cx.update(|window, cx| {
                state::flush(cx);
                window.remove_window();
            });
            cx.run_until_parked();
            let text = std::fs::read_to_string(state::state_path()).unwrap();
            let saved: UiState = serde_json::from_str(&text).unwrap();
            let app: &mut TestAppContext = cx;
            app.update(|cx| cx.set_global(saved));
            launch(project, size, app)
        }

        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }

        fn resize(cx: &mut VisualTestContext, (w, h): (f32, f32)) {
            cx.simulate_resize(size(px(w), px(h)));
            draw(cx);
        }

        fn keys(cx: &mut VisualTestContext, keys: &str) {
            cx.simulate_keystrokes(keys);
            draw(cx);
        }

        fn bounds(cx: &mut VisualTestContext, slot: usize) -> Option<Bounds<Pixels>> {
            cx.debug_bounds(["Left-panel", "Right-panel", "Bottom-panel"][slot])
        }

        /// The sidebars' widths and the terminal's height as drawn; None: not drawn.
        fn drawn(cx: &mut VisualTestContext) -> [Option<f32>; 3] {
            let w = |b: Option<Bounds<Pixels>>| b.map(|b| f32::from(b.size.width));
            [
                w(bounds(cx, L)),
                w(bounds(cx, R)),
                bounds(cx, B).map(|b| f32::from(b.size.height)),
            ]
        }

        fn workspace(cx: &mut VisualTestContext) -> Entity<Workspace> {
            cx.update(|window, cx| Workspace::for_window(window, cx).unwrap())
        }

        fn open(cx: &mut VisualTestContext) -> [bool; 3] {
            let ws = workspace(cx);
            ws.read_with(cx, |ws, _| {
                [Slot::Left, Slot::Right, Slot::Bottom].map(|s| ws.is_open(s))
            })
        }

        /// The terminal's column in a window `h` tall.
        fn column(h: f32) -> f32 {
            h - f32::from(windows::TOP_BAR_HEIGHT) - STATUS_BAR_HEIGHT
        }

        /// What a window can go through: bigger, full screen on a big display, the smallest
        /// window, a display of another scale, back.
        const RESIZES: [(f32, f32); 6] = [
            (1800., 1100.),
            (2560., 1440.),
            (3008., 1692.),
            MIN_SIZE,
            (1200., 700.),
            START,
        ];

        /// Draws only what the app would: a frame of its own here would hide a button left
        /// disabled until something else redraws it.
        fn click_button(cx: &mut VisualTestContext, id: &'static str) {
            let button = cx.debug_bounds(id).expect(id);
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
        }

        /// Every panel built once, then closed, and focus on the window: nothing in a panel or
        /// tab has it, as at a launch or after a click on an empty place.
        fn closed_with_nothing_focused(cx: &mut VisualTestContext) {
            let ws = workspace(cx);
            for slot in [Slot::Left, Slot::Right, Slot::Bottom] {
                ws.update(cx, |ws, cx| ws.set_open(slot, true, cx));
                draw(cx);
            }
            for slot in [Slot::Left, Slot::Right, Slot::Bottom] {
                ws.update(cx, |ws, cx| ws.set_open(slot, false, cx));
                draw(cx);
            }
            cx.update(|window, cx| window.blur(cx));
            draw(cx);
        }

        const BUTTONS: [(&str, usize); 3] = [
            ("toggle-git", L),
            ("toggle-explorer", R),
            ("toggle-terminal", B),
        ];

        /// After a click on one of the three, the other two still work with no other input, and
        /// each closes what it opened.
        fn every_button_works(cx: &mut VisualTestContext, after: &str) {
            for first in 0..3 {
                closed_with_nothing_focused(cx);
                for step in 0..3 {
                    let (id, slot) = BUTTONS[(first + step) % 3];
                    click_button(cx, id);
                    assert!(open(cx)[slot], "{after}: {id} opens, {first} clicked first");
                }
                for step in 0..3 {
                    let (id, slot) = BUTTONS[(first + step) % 3];
                    click_button(cx, id);
                    assert!(
                        !open(cx)[slot],
                        "{after}: {id} closes, {first} clicked first"
                    );
                }
            }
        }

        #[gpui_kit::test]
        fn a_panel_button_never_leaves_the_others_dead(cx: &mut TestAppContext) {
            let project = setup("buttons", cx);
            let cx = &mut launch(Some(project), START, cx);
            every_button_works(cx, "as launched");
            // Leaving full screen.
            resize(cx, (2560., 1440.));
            resize(cx, (1100., 700.));
            every_button_works(cx, "after a smaller window");
        }

        /// A git panel that takes focus, as the real one does (a placeholder has none).
        struct Focused(FocusHandle);

        impl Render for Focused {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().track_focus(&self.0)
            }
        }

        impl gitviber_ui::workspace::Panel for Focused {
            fn panel_focus(&self, _: &App) -> Option<FocusHandle> {
                Some(self.0.clone())
            }
        }

        /// One divider follows the last recent project, one the free space; each inside the bar.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        #[gpui_kit::test]
        fn the_status_bars_groups_are_divided(cx: &mut TestAppContext) {
            let project = setup("dividers", cx);
            cx.update(|cx| {
                UiState::update(cx, |s| s.add_recent_project("/w/other"));
            });
            let cx = &mut launch(Some(project), START, cx);
            for (size, scale) in [
                (START, 1.),
                (MIN_SIZE, 1.),
                (MIN_SIZE, 1.5),
                ((700., 560.), 1.),
            ] {
                cx.update(|_, cx| Settings::update(cx, |s| s.ui_scale = scale));
                resize(cx, size);
                cx.update(|_, cx| crate::status_bar::take_for_test(50., cx));
                draw(cx);
                let at = |cx: &mut VisualTestContext, id| cx.debug_bounds(id).expect(id);
                let tile = at(cx, "recent-project-0");
                let line = at(cx, "status-divider-projects");
                assert!(
                    line.left() >= tile.right() && line.left() - tile.right() < px(12.),
                    "{size:?} {scale}: {line:?} after {tile:?}"
                );
                let disk = at(cx, "status-disk");
                let line = at(cx, "status-divider-tail");
                assert!(
                    line.left() >= disk.right() && line.left() - disk.right() < px(12.),
                    "{size:?} {scale}: {line:?} after {disk:?}"
                );
                assert!(cx.debug_bounds("status-divider-usage").is_none());
                assert!(
                    at(cx, "status-end").right() <= px(size.0),
                    "{size:?} {scale}"
                );
            }
        }

        /// How often each counting panel was rendered.
        static RENDERED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

        struct Counting;

        impl Render for Counting {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                RENDERED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                div()
            }
        }

        impl gitviber_ui::workspace::Panel for Counting {}

        /// The numbers come every other second: the panels, cached, stay as they are.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        #[gpui_kit::test]
        fn a_new_reading_renders_no_panel(cx: &mut TestAppContext) {
            let project = setup("readings", cx);
            cx.update(|cx| {
                for (id, slot) in [
                    ("changes", Slot::Left),
                    ("explorer", Slot::Right),
                    ("terminal", Slot::Bottom),
                ] {
                    gitviber_ui::workspace::register_panel(
                        cx,
                        gitviber_ui::workspace::PanelSpec::new(id, slot, id, |_, _, cx| {
                            cx.new(|_| Counting)
                        }),
                    );
                }
            });
            let cx = &mut launch(Some(project), START, cx);
            let ws = workspace(cx);
            for slot in [Slot::Left, Slot::Right, Slot::Bottom] {
                ws.update(cx, |ws, cx| ws.set_open(slot, true, cx));
                draw(cx);
            }
            let rendered = || RENDERED.load(std::sync::atomic::Ordering::Relaxed);
            let take = |cpu: f32, cx: &mut VisualTestContext| {
                cx.update(|_, cx| crate::status_bar::take_for_test(cpu, cx));
                cx.run_until_parked();
            };
            take(10., cx);
            let before = rendered();
            assert!(before >= 3, "each was drawn");
            let width = |cx: &mut VisualTestContext| cx.debug_bounds("status-usage").unwrap();
            assert!(width(cx).size.width > px(0.), "the numbers show");
            take(55., cx);
            take(97., cx);
            assert_eq!(rendered(), before);
        }

        /// The Sessions side draws no git panel, so focus can't be left on that panel.
        #[gpui_kit::test]
        fn the_sessions_side_opens_with_focus_on_what_it_draws(cx: &mut TestAppContext) {
            let project = setup("buttons-sessions", cx);
            cx.update(|cx| {
                gitviber_ui::workspace::register_panel(
                    cx,
                    gitviber_ui::workspace::PanelSpec::new(
                        "changes",
                        Slot::Left,
                        "Changes",
                        |_, _, cx| cx.new(|cx| Focused(cx.focus_handle())),
                    ),
                );
            });
            let cx = &mut launch(Some(project), START, cx);
            let ws = workspace(cx);
            closed_with_nothing_focused(cx);
            cx.update(|_, cx| {
                UiState::update_later(cx, |s| {
                    s.left_mode = state::LeftSidebarMode::Sessions;
                })
            });
            draw(cx);
            click_button(cx, "toggle-git");
            assert!(cx.debug_bounds("sessions-side").is_some());
            cx.update(|window, cx| {
                assert_eq!(
                    ws.read(cx).focused_part(window, cx),
                    Some(Part::Slot(Slot::Left)),
                    "focus is in the side that was opened"
                );
                assert!(
                    window.is_action_available(&view::ToggleExplorer, cx),
                    "the menus and the palette still offer it"
                );
            });
            click_button(cx, "toggle-explorer");
            assert!(open(cx)[R]);
            // F6 onto the side goes the same way.
            for _ in 0..4 {
                cx.dispatch_action(view::FocusNextPanel);
                cx.run_until_parked();
                cx.update(|window, cx| {
                    assert!(window.is_action_available(&view::ToggleExplorer, cx));
                });
            }
        }

        /// A drag of a panel's edge to each of `to`, released at the last.
        fn drag(cx: &mut VisualTestContext, slot: usize, to: &[(f32, f32)]) {
            let from = edge(cx, slot);
            let at = |(x, y): (f32, f32)| point(px(x), px(y));
            cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::default());
            draw(cx);
            for p in to {
                cx.simulate_mouse_move(at(*p), MouseButton::Left, Modifiers::default());
                draw(cx);
            }
            let end = *to.last().unwrap_or(&from);
            cx.simulate_mouse_up(at(end), MouseButton::Left, Modifiers::default());
            draw(cx);
        }

        fn double_click(cx: &mut VisualTestContext, slot: usize) {
            let (x, y) = edge(cx, slot);
            for click_count in [1, 2] {
                cx.simulate_event(MouseDownEvent {
                    position: point(px(x), px(y)),
                    modifiers: Modifiers::default(),
                    button: MouseButton::Left,
                    click_count,
                    first_mouse: false,
                });
                cx.simulate_event(MouseUpEvent {
                    position: point(px(x), px(y)),
                    modifiers: Modifiers::default(),
                    button: MouseButton::Left,
                    click_count,
                });
                draw(cx);
            }
        }

        /// A point on a panel's edge: the sidebars' inner edges, the terminal's top.
        fn edge(cx: &mut VisualTestContext, slot: usize) -> (f32, f32) {
            let b = bounds(cx, slot).expect("drawn");
            let mid_y = f32::from(b.center().y);
            match slot {
                L => (f32::from(b.right()) - 2., mid_y),
                R => (f32::from(b.left()) + 2., mid_y),
                _ => (f32::from(b.center().x), f32::from(b.top()) + 2.),
            }
        }

        #[gpui_kit::test]
        fn the_git_panel_hidden_with_cmd_b_stays_hidden_as_the_window_grows(
            cx: &mut TestAppContext,
        ) {
            let project = setup("report", cx);
            let cx = &mut launch(Some(project), (1200., 800.), cx);
            assert_eq!(drawn(cx), [Some(LEFT.base), Some(260.), None]);
            keys(cx, "secondary-b");
            for size in [(1600., 1000.), (2400., 1350.), (3008., 1692.)] {
                resize(cx, size);
                assert_eq!(drawn(cx)[L], None, "shown again at {size:?}");
                assert!(!open(cx)[L]);
            }
            keys(cx, "secondary-b");
            assert_eq!(
                drawn(cx),
                [Some(LEFT.base), Some(260.), None],
                "back at its width"
            );
        }

        #[gpui_kit::test]
        fn a_hidden_panel_stays_hidden_through_any_resize_and_comes_back_at_its_size(
            cx: &mut TestAppContext,
        ) {
            let project = setup("resizes", cx);
            let cx = &mut launch(Some(project), START, cx);
            keys(cx, "secondary-j");
            let shown = drawn(cx);
            let bottom = layout::bottom_base(column(START.1));
            assert_eq!(shown, [Some(LEFT.base), Some(260.), Some(bottom)]);
            let toggles: [(&str, Box<dyn gpui_kit::Action>); 3] = [
                ("secondary-b", Box::new(view::ToggleGitPanel)),
                ("alt-secondary-b", Box::new(view::ToggleExplorer)),
                ("secondary-j", Box::new(terminal::Toggle)),
            ];
            for (slot, (key, menu)) in toggles.into_iter().enumerate() {
                // Hidden by its key, shown by its menu item.
                keys(cx, key);
                for size in RESIZES {
                    resize(cx, size);
                    assert_eq!(drawn(cx)[slot], None, "slot {slot} at {size:?}");
                    if size == (1200., 700.) {
                        cx.simulate_scale_factor_change(1.);
                        draw(cx);
                        assert_eq!(drawn(cx)[slot], None, "slot {slot} on a 1x display");
                        cx.simulate_scale_factor_change(2.);
                    }
                }
                cx.update(|window, cx| window.dispatch_action(menu, cx));
                draw(cx);
                assert_eq!(drawn(cx), shown, "slot {slot} came back as it was");
            }
        }

        #[gpui_kit::test]
        fn panels_keep_their_points_and_a_small_window_squeezes_the_code_view_first(
            cx: &mut TestAppContext,
        ) {
            let project = setup("points", cx);
            let cx = &mut launch(Some(project), START, cx);
            keys(cx, "secondary-j");
            // Sized by the user: 400, 300 and 500 tall.
            drag(cx, L, &[(390., 400.), (400., 400.)]);
            drag(cx, R, &[(1190., 400.), (1180., 400.)]);
            let top = 920. - STATUS_BAR_HEIGHT - 500.;
            drag(cx, B, &[(700., top + 10.), (700., top)]);
            let set = [Some(400.), Some(300.), Some(500.)];
            assert_eq!(drawn(cx), set);
            // Bigger: as set, the code view takes the room.
            for size in [(1800., 1100.), (3008., 1692.)] {
                resize(cx, size);
                assert_eq!(drawn(cx), set, "at {size:?}");
            }
            // Smaller: the code view gives way first...
            resize(cx, (1200., 920.));
            assert_eq!(drawn(cx), set);
            // ...then the right side, then the left, each down to its min; the terminal leaves
            // the code view its min.
            resize(cx, MIN_SIZE);
            let squeezed = [Some(340.), Some(200.), Some(column(MIN_SIZE.1) - 120.)];
            assert_eq!(drawn(cx), squeezed);
            let center = cx.debug_bounds("center").unwrap();
            assert_eq!(f32::from(center.size.width), 360.);
            // The room back, the sizes back.
            resize(cx, START);
            assert_eq!(drawn(cx), set);
            assert_eq!(open(cx), [true; 3]);
        }

        #[gpui_kit::test]
        fn drags_clamp_close_under_half_the_min_and_open_again_dragged_back(
            cx: &mut TestAppContext,
        ) {
            let project = setup("drags", cx);
            let cx = &mut launch(Some(project), START, cx);
            let y = 400.;
            drag(cx, L, &[(330., y), (500., y)]);
            assert_eq!(drawn(cx)[L], Some(500.));
            // A double click fits it to its header's tabs, from its base up.
            double_click(cx, L);
            let fit = drawn(cx)[L].unwrap();
            assert!((LEFT.base..500.).contains(&fit), "{fit}");
            drag(cx, L, &[(330., y), (500., y)]);
            // Never past its share of the window, nor into the right side's room.
            drag(cx, L, &[(900., y), (1400., y)]);
            assert_eq!(drawn(cx)[L], Some(666.));
            assert_eq!(drawn(cx)[R], Some(260.));
            drag(cx, R, &[(1000., y), (100., y)]);
            assert_eq!(drawn(cx)[R], Some(START.0 - 360. - 666.));
            assert_eq!(drawn(cx)[L], Some(666.));
            // Under half its min it closes; back out in the same drag, it opens there.
            drag(cx, L, &[(400., y), (100., y), (300., y)]);
            assert_eq!(drawn(cx)[L], Some(300.));
            let (x, _) = edge(cx, L);
            cx.simulate_mouse_down(point(px(x), px(y)), MouseButton::Left, Modifiers::default());
            for to in [250., 100., 60.] {
                cx.simulate_mouse_move(
                    point(px(to), px(y)),
                    MouseButton::Left,
                    Modifiers::default(),
                );
                draw(cx);
            }
            assert_eq!(drawn(cx)[L], None, "closed mid-drag");
            cx.simulate_mouse_up(
                point(px(60.), px(y)),
                MouseButton::Left,
                Modifiers::default(),
            );
            draw(cx);
            assert!(!open(cx)[L]);
            // It opens again at the width the drag began with.
            keys(cx, "secondary-b");
            assert_eq!(drawn(cx)[L], Some(300.));
            // The terminal stops where the code view keeps its min, and a double click on its
            // edge puts it back to its share of the column.
            keys(cx, "secondary-j");
            drag(cx, B, &[(700., 300.), (700., 0.)]);
            assert_eq!(drawn(cx)[B], Some(column(START.1) - 120.));
            double_click(cx, B);
            assert_eq!(drawn(cx)[B], Some(layout::bottom_base(column(START.1))));
        }

        #[gpui_kit::test]
        fn a_relaunch_brings_back_the_panels_as_they_were_left(cx: &mut TestAppContext) {
            let project = setup("relaunch", cx);
            let cx = &mut launch(Some(project.clone()), START, cx);
            // The terminal shown and never sized: it comes back, at the height it had.
            keys(cx, "secondary-j");
            let first = drawn(cx);
            let cx = &mut relaunch(Some(project.clone()), START, cx);
            assert_eq!(drawn(cx), first);
            // Sized, one side hidden, the terminal hidden.
            drag(cx, L, &[(390., 400.), (410., 400.)]);
            drag(cx, R, &[(1190., 400.), (1170., 400.)]);
            keys(cx, "secondary-b secondary-j");
            assert_eq!(drawn(cx), [None, Some(310.), None]);
            let cx = &mut relaunch(Some(project.clone()), (1600., 1000.), cx);
            assert_eq!(drawn(cx), [None, Some(310.), None]);
            assert_eq!(open(cx), [false, true, false]);
            keys(cx, "secondary-b secondary-j");
            assert_eq!(drawn(cx), [Some(410.), Some(310.), first[B]]);
            // Relaunched in a window too small for them: squeezed, and saved as they were.
            let cx = &mut relaunch(Some(project), MIN_SIZE, cx);
            assert_eq!(drawn(cx), [Some(340.), Some(200.), first[B]]);
            resize(cx, START);
            assert_eq!(drawn(cx), [Some(410.), Some(310.), first[B]]);
        }

        /// A narrow sidebar's header scrolls the active panel's tab into view, as the tab strip
        /// does, and a vertical wheel over it scrolls it sideways.
        #[gpui_kit::test]
        fn a_narrow_sidebars_header_shows_its_active_tab(cx: &mut TestAppContext) {
            let project = setup("header", cx);
            let cx = &mut launch(Some(project), START, cx);
            drag(cx, L, &[(300., 400.), (LEFT.min, 400.)]);
            assert_eq!(drawn(cx)[L], Some(LEFT.min));
            let view = cx.update(|window, cx| {
                let root = window.root::<gpui_kit::base::Root>().flatten().unwrap();
                root.read(cx)
                    .view()
                    .clone()
                    .downcast::<WorkspaceView>()
                    .unwrap()
            });
            let tabs = view.read_with(cx, |v, _| v.header_tabs[0].clone());
            let shown = |i: usize| {
                let tab = tabs.bounds_for_item(i).unwrap();
                let (from, to) = (tab.left() + tabs.offset().x, tab.right() + tabs.offset().x);
                from >= tabs.bounds().left() - px(0.5) && to <= tabs.bounds().right() + px(0.5)
            };
            let ids: Vec<&str> = cx.update(|_, cx| {
                Registry::get(cx)
                    .panels(Slot::Left)
                    .iter()
                    .map(|p| p.id)
                    .collect()
            });
            let last = ids.len() - 1;
            assert!(
                shown(0) && shown(last),
                "all four fit the narrowest sidebar"
            );
            // Larger text in the smallest window, where the sidebar can't grow with it in full,
            // and they don't.
            resize(cx, MIN_SIZE);
            cx.update(|window, cx| {
                Settings::update(cx, |s| s.ui_scale = 1.5);
                gitviber_ui::theme::refresh(cx);
                window.set_rem_size(px(16. * 1.5));
                window.refresh();
            });
            draw(cx);
            assert_eq!(
                drawn(cx)[L],
                Some(crate::layout::sides(1.5, MIN_SIZE.0).0.min)
            );
            assert!(shown(0) && !shown(last), "the last tab is cut off");
            let ws = workspace(cx);
            for at in [last, 0, last] {
                cx.update(|_, cx| ws.update(cx, |ws, cx| ws.show_panel(ids[at], cx)));
                draw(cx);
                assert!(shown(at), "{} scrolled into view", ids[at]);
            }
            assert!(super::wheel(&tabs, 600., cx) > 0.);
            assert!(shown(0));
        }

        /// A tab whose content can't get narrower, drawn every frame as an edited file is.
        struct Wide(FocusHandle);

        impl Render for Wide {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .track_focus(&self.0)
                    .child(div().flex_none().w(px(700.)).h(px(10.)))
            }
        }

        impl TabItem for Wide {
            fn tab_title(&self, _: &App) -> SharedString {
                "wide".into()
            }
            fn cacheable(&self, _: &App) -> bool {
                false
            }
        }

        /// Beside the rail, what's in the center squeezes there: it never pushes the Explorer
        /// past the window's edge.
        #[gpui_kit::test]
        fn a_wide_tab_never_pushes_the_explorer_past_the_window(cx: &mut TestAppContext) {
            let project = setup("wide-tab", cx);
            cx.update(|cx| Settings::update(cx, |s| s.sidebar_projects = true));
            let cx = &mut launch(Some(project), MIN_SIZE, cx);
            let ws = workspace(cx);
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.open_tab(
                        "wide",
                        false,
                        |_, cx| cx.new(|cx| Wide(cx.focus_handle())),
                        window,
                        cx,
                    )
                });
            });
            draw(cx);
            let right = bounds(cx, R).expect("shown").right();
            assert!(right <= px(MIN_SIZE.0), "ends at {right}");
        }

        /// The Explorer's header keeps every button whole and clear of its tabs at any width it's
        /// drawn at; Collapse folders is there only while a folder is open.
        #[gpui_kit::test]
        fn the_explorer_header_keeps_its_buttons_whole(cx: &mut TestAppContext) {
            let project = setup("explorer-header", cx);
            std::fs::create_dir_all(project.join("src")).unwrap();
            std::fs::write(project.join("src/a.rs"), "a\n").unwrap();
            // With an identity of its own: without one a dialog asks for it over the panels.
            for args in [
                &["init", "-q"][..],
                &["config", "user.name", "t"],
                &["config", "user.email", "t@example.com"],
            ] {
                let git = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&project)
                    .output()
                    .unwrap();
                assert!(git.status.success());
            }
            cx.update(|cx| {
                gitviber_ui::install_core(cx);
                gitviber_files::init(cx);
                Settings::update(cx, |s| s.sidebar_projects = true);
            });
            let cx = &mut launch(Some(project), START, cx);
            draw(cx);
            assert!(cx.debug_bounds("explorer-filter").is_some());
            assert!(cx.debug_bounds("explorer-collapse").is_none(), "all closed");
            let ws = workspace(cx);
            let explorer = ws
                .read_with(cx, |ws, _| {
                    ws.built_panel(gitviber_files::explorer::PANEL_ID).cloned()
                })
                .unwrap()
                .view()
                .downcast::<gitviber_files::explorer::ExplorerPanel>()
                .unwrap();
            cx.update(|window, cx| {
                explorer.update(cx, |e, cx| e.reveal("src/a.rs", false, window, cx))
            });
            draw(cx);
            // The tabs' own widths, at scale 1: what they're drawn at wherever nothing cuts them.
            let mut whole = None;
            for (size, scale, narrowest) in [
                (START, 1., false),
                (START, 1.5, false),
                (START, 1., true),
                (MIN_SIZE, 1., true),
                (START, 1.5, true),
                (MIN_SIZE, 1.5, true),
            ] {
                resize(cx, size);
                cx.update(|window, cx| {
                    Settings::update(cx, |s| s.ui_scale = scale);
                    gitviber_ui::theme::refresh(cx);
                    window.set_rem_size(px(16. * scale));
                    window.refresh();
                });
                draw(cx);
                if narrowest {
                    // Past its narrowest, short of closing it.
                    let x = size.0 - RIGHT.min * scale * 0.7;
                    drag(cx, R, &[(x - 1., 300.), (x, 300.)]);
                }
                let at = format!("{size:?} {scale}: {:?}", drawn(cx)[R]);
                let panel = bounds(cx, R).expect("shown");
                assert!(panel.right() <= px(size.0), "{at}");
                let collapses = !narrowest;
                assert_eq!(
                    cx.debug_bounds("explorer-collapse").is_some(),
                    collapses,
                    "{at}"
                );
                let mut ids = vec!["header-tab-explorer", "header-tab-search"];
                ids.extend(collapses.then_some("explorer-collapse"));
                ids.extend(["explorer-filter", "hide-slot"]);
                let mut from = panel.left();
                for id in ids {
                    let b = cx.debug_bounds(id).expect(id);
                    assert!(b.left() >= from, "{id} over the one before, {at}");
                    assert!(b.size.width >= px(16.), "{id}, {at}");
                    from = b.right();
                }
                assert!(from <= panel.right(), "{at}");
                let tabs = ["header-tab-explorer", "header-tab-search"]
                    .map(|id| cx.debug_bounds(id).expect(id).size.width);
                if scale == 1. {
                    assert_eq!(tabs, *whole.get_or_insert(tabs), "cut short, {at}");
                }
            }
            cx.update(|_, cx| explorer.update(cx, |e, cx| e.collapse_all(cx)));
            resize(cx, START);
            draw(cx);
            assert!(cx.debug_bounds("explorer-collapse").is_none());
        }

        /// A restored tab that wasn't opened yet shows its dot: typing is kept for it.
        #[gpui_kit::test]
        fn a_restored_tab_shows_that_typing_is_kept_for_it(cx: &mut TestAppContext) {
            let project = setup("kept-dot", cx);
            let root = project.to_string_lossy().into_owned();
            let edits =
                serde_json::json!({ root.as_str(): { "a.txt": { "text": "mine", "base": 1 } } });
            let config = gitviber_ui::store::config_dir();
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("file-edits.json"), edits.to_string()).unwrap();
            let tab = |key: &str, sel: serde_json::Value| {
                serde_json::from_value(
                    serde_json::json!({ "key": key, "sel": sel, "preview": false }),
                )
                .unwrap()
            };
            // The note's tab is the one in front: nothing here builds it, nor the file's.
            let file = serde_json::json!({ "kind": "file", "path": "a.txt" });
            let note = serde_json::json!({ "kind": "vault", "vault": "/v", "path": "n.md" });
            cx.update(|cx| {
                gitviber_files::init(cx);
                UiState::update(cx, |s| {
                    let snapshot = gitviber_ui::state::WorkspaceSnapshot {
                        tabs: vec![tab("file", file), tab("note", note)],
                        active: Some("note".into()),
                        ..Default::default()
                    };
                    s.save_workspace(&root, snapshot);
                });
            });
            let cx = &mut launch(Some(project), START, cx);
            draw(cx);
            assert!(
                cx.debug_bounds("tab-unsaved-dot").is_some(),
                "the dot of the tab not opened yet"
            );
        }

        /// A notice ends above the status bar, at any interface scale.
        #[gpui_kit::test]
        fn notices_end_above_the_status_bar(cx: &mut TestAppContext) {
            let project = setup("notice-margin", cx);
            let cx = &mut launch(Some(project), START, cx);
            for scale in [1., 1.5] {
                cx.update(|_, cx| {
                    Settings::update(cx, |s| s.ui_scale = scale);
                    gitviber_ui::theme::refresh(cx);
                });
                let (bottom, bar) = cx.update(|_, cx| {
                    let bar = cx.app_theme().scaled(crate::status_bar::STATUS_BAR_HEIGHT);
                    let margins = &gpui_kit::component::Theme::global(cx).notification.margins;
                    (margins.bottom, bar)
                });
                assert_eq!(bottom, bar + px(8.), "at {scale}");
            }
        }

        /// `"left":{"size":-50}` from a corrupt state.json: the base width, not the min.
        #[gpui_kit::test]
        fn a_saved_size_that_cant_be_drawn_opens_at_the_base(cx: &mut TestAppContext) {
            let project = setup("corrupt", cx);
            cx.update(|cx| {
                UiState::update(cx, |s| {
                    s.panels.left.size = Some(-50.);
                    s.panels.right.size = Some(0.);
                })
            });
            let cx = &mut launch(Some(project), START, cx);
            assert_eq!(drawn(cx), [Some(LEFT.base), Some(RIGHT.base), None]);
        }

        /// Shown in a window too narrow for it: squeezed as drawn, its width kept for the room.
        #[gpui_kit::test]
        fn a_sidebar_opened_in_a_narrow_window_keeps_its_width(cx: &mut TestAppContext) {
            let project = setup("narrow", cx);
            let cx = &mut launch(Some(project), START, cx);
            drag(cx, L, &[(390., 400.), (410., 400.)]);
            assert_eq!(drawn(cx)[L], Some(410.));
            keys(cx, "secondary-b");
            resize(cx, MIN_SIZE);
            keys(cx, "secondary-b");
            let squeezed = drawn(cx)[L].expect("shown");
            assert!((LEFT.min..410.).contains(&squeezed), "{squeezed}");
            let saved = cx.update(|_, cx| UiState::get(cx).panels.left.size);
            assert_eq!(saved, Some(410.));
            resize(cx, START);
            assert_eq!(drawn(cx)[L], Some(410.));
        }

        #[gpui_kit::test]
        fn projects_tabs_and_the_welcome_screen_leave_the_panels_alone(cx: &mut TestAppContext) {
            let project = setup("projects", cx);
            let other = project.with_file_name("other");
            std::fs::create_dir_all(&other).unwrap();
            let cx = &mut launch(None, START, cx);
            assert_eq!(drawn(cx), [None, None, None], "the welcome screen");
            let ws = workspace(cx);
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(project, window, cx)));
            draw(cx);
            assert_eq!(drawn(cx), [Some(LEFT.base), Some(260.), None]);
            keys(cx, "alt-secondary-b");
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.open_tab(
                        "tab",
                        false,
                        |_, cx| {
                            cx.new(|cx| Tab {
                                focus: cx.focus_handle(),
                                finds: false,
                                found: Rc::default(),
                            })
                        },
                        window,
                        cx,
                    );
                    ws.open_project(other, window, cx);
                })
            });
            draw(cx);
            assert_eq!(drawn(cx), [Some(LEFT.base), None, None]);
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.close_project(cx)));
            resize(cx, (2400., 1350.));
            assert_eq!(drawn(cx), [None, None, None]);
            assert_eq!(open(cx), [true, false, false]);
        }

        /// A tab that counts its renders.
        struct Counted(FocusHandle, Rc<Cell<usize>>);
        impl Render for Counted {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.1.set(self.1.get() + 1);
                div().size_full().track_focus(&self.0)
            }
        }
        impl gitviber_ui::workspace::TabItem for Counted {
            fn tab_title(&self, _: &App) -> gpui_kit::SharedString {
                "counted".into()
            }
        }

        /// A caret blinking in a panel, twice a second for ten seconds, leaves the open tab as
        /// drawn; a change in the tab still draws it.
        #[gpui_kit::test]
        fn a_blink_in_a_panel_does_not_draw_the_open_tab_again(cx: &mut TestAppContext) {
            let project = setup("blink", cx);
            let cx = &mut launch(Some(project), START, cx);
            let ws = workspace(cx);
            let renders = Rc::new(Cell::new(0));
            let r = renders.clone();
            let tab = cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.open_tab(
                        "counted",
                        false,
                        move |_, cx| cx.new(|cx| Counted(cx.focus_handle(), r)),
                        window,
                        cx,
                    );
                });
                ws.update(cx, |ws, cx| ws.active_view(window, cx)).unwrap()
            });
            draw(cx);
            let panel = cx.update(|window, cx| {
                let id = ws.read(cx).active_panel(Slot::Left, cx).unwrap();
                Workspace::ensure_panel(&ws, id, window, cx).unwrap().view()
            });
            draw(cx);
            let settled = renders.get();
            for _ in 0..20 {
                cx.update(|_, cx| cx.notify(panel.entity_id()));
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(500));
                draw(cx);
            }
            assert_eq!(
                renders.get(),
                settled,
                "the tab was drawn again for a panel's blink"
            );
            cx.update(|_, cx| cx.notify(tab.entity_id()));
            draw(cx);
            assert_eq!(renders.get(), settled + 1, "the tab's own change draws it");
        }

        /// A plain folder made a repository, by Initialize Repository or by `git init` in a
        /// terminal: its left side stays, the git panel's now.
        #[gpui_kit::test]
        fn a_folder_made_a_repository_keeps_its_left_side_with_the_changes(
            cx: &mut TestAppContext,
        ) {
            let plain = setup("init", cx).canonicalize().unwrap();
            let other = plain.with_file_name("other");
            for d in [&plain, &other] {
                std::fs::create_dir_all(d).unwrap();
                std::fs::write(d.join("notes.md"), "# notes\n").unwrap();
            }
            if gitviber_core::git::toplevel(&plain).is_ok() {
                return;
            }
            cx.update(|cx| {
                gitviber_ui::install_core(cx);
                gitviber_changes::init(cx);
            });
            let cx = &mut launch(Some(plain.clone()), START, cx);
            let ws = workspace(cx);
            let project = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| ws.read(cx).project().unwrap().clone())
            };
            let changes_shown = |cx: &mut VisualTestContext| {
                let active = ws.read_with(cx, |ws, cx| ws.active_panel(Slot::Left, cx));
                assert_eq!(active, Some("changes"));
                assert!(ws.read_with(cx, |ws, _| ws.built_panel("changes").is_some()));
                assert!(open(cx)[L]);
                assert_eq!(drawn(cx)[L], Some(LEFT.base), "the left side stays");
            };

            let p = project(cx);
            assert!(cx.update(|_, cx| p.read(cx).is_folder()));
            // A folder opens in Sessions; the Git command brings its git init side.
            assert!(cx.debug_bounds("sessions-side").is_some());
            cx.dispatch_action(view::Changes);
            draw(cx);
            assert!(cx.debug_bounds("sessions-side").is_none());
            assert_eq!(drawn(cx)[L], Some(LEFT.base), "the folder's git init side");
            // Initialize Repository: the empty state's last line, under the side's middle.
            let side = bounds(cx, L).expect("drawn");
            let mut y = side.center().y;
            while !cx.update(|_, cx| p.read(cx).is_repo()) && y < side.bottom() {
                cx.simulate_click(point(side.center().x, y), Modifiers::none());
                draw(cx);
                y += px(4.);
            }
            assert!(cx.update(|_, cx| p.read(cx).is_repo()));
            changes_shown(cx);

            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| ws.open_project(other.clone(), window, cx))
            });
            draw(cx);
            let p = project(cx);
            assert!(cx.update(|_, cx| p.read(cx).is_folder()));
            let made = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&other)
                .status()
                .is_ok_and(|s| s.success());
            assert!(made);
            // What the watcher's news of the new `.git` does.
            cx.update(|_, cx| p.update(cx, |p, cx| p.repo_changed(cx)));
            draw(cx);
            assert!(cx.update(|_, cx| p.read(cx).is_repo()));
            changes_shown(cx);
        }

        /// With the sidebar on Sessions, asking for a Git panel showed nothing and left focus on
        /// a field that wasn't drawn.
        #[gpui_kit::test]
        fn asking_for_a_git_panel_brings_the_sidebar_back_from_sessions(cx: &mut TestAppContext) {
            use gitviber_ui::actions::{changes, history};
            use gitviber_ui::state::LeftSidebarMode;

            let project = setup("sessions-side", cx);
            let made = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&project)
                .status()
                .is_ok_and(|s| s.success());
            assert!(made);
            cx.update(|cx| {
                gitviber_ui::install_core(cx);
                gitviber_changes::init(cx);
                gitviber_history::init(cx);
            });
            let cx = &mut launch(Some(project), START, cx);
            // The commands act on the window in front.
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();
            let ws = workspace(cx);
            let sessions = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    UiState::update(cx, |s| s.left_mode = LeftSidebarMode::Sessions);
                    window.refresh();
                });
                draw(cx);
            };
            let mode = |cx: &mut VisualTestContext| cx.update(|_, cx| UiState::get(cx).left_mode);
            let brought = |cx: &mut VisualTestContext, panel: &str| {
                draw(cx);
                assert_eq!(mode(cx), LeftSidebarMode::Git, "{panel}");
                let active = ws.read_with(cx, |ws, cx| ws.active_panel(Slot::Left, cx));
                assert_eq!(active, Some(panel));
                assert!(open(cx)[L], "{panel}");
                let inside = cx.update(|window, cx| {
                    ws.read(cx)
                        .slot_focus(Slot::Left)
                        .contains_focused(window, cx)
                });
                assert!(inside, "focus reached the {panel} panel");
            };

            sessions(cx);
            cx.dispatch_action(changes::FocusMessage);
            brought(cx, "changes");

            sessions(cx);
            cx.dispatch_action(history::Search);
            brought(cx, "history");

            // A commit's link in a terminal, with the sidebar hidden too.
            sessions(cx);
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| ws.hide(Slot::Left, window, cx));
                gitviber_refs::hooks::show_commit("0123456".into(), window, cx);
            });
            draw(cx);
            assert_eq!(mode(cx), LeftSidebarMode::Git);
            assert!(open(cx)[L]);

            // What "Sign in…" on a GitHub error does, the panel built already.
            cx.update(|window, cx| Workspace::ensure_panel(&ws, "pulls", window, cx));
            sessions(cx);
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.show_panel("pulls", cx);
                    ws.focus_slot(Slot::Left, window, cx);
                });
            });
            brought(cx, "pulls");

            // A panel built or read in the background leaves Sessions up.
            sessions(cx);
            cx.update(|window, cx| Workspace::ensure_panel(&ws, "issues", window, cx));
            draw(cx);
            assert_eq!(mode(cx), LeftSidebarMode::Sessions);
        }

        /// Pointed at, the rail names its projects over the content and nothing under it moves;
        /// passing over it opens nothing. Hidden until pointed at, it takes no room.
        #[gpui_kit::test]
        fn the_rail_names_its_projects_over_the_content_when_pointed_at(cx: &mut TestAppContext) {
            let project = setup("rail", cx);
            // With an identity of its own: without one a dialog asks for it over the rail.
            for args in [
                &["init", "-q"][..],
                &["config", "user.name", "Test"],
                &["config", "user.email", "test@example.com"],
            ] {
                let done = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&project)
                    .status()
                    .is_ok_and(|s| s.success());
                assert!(done, "git {args:?}");
            }
            cx.update(|cx| {
                gitviber_ui::install_core(cx);
                Settings::update(cx, |s| s.sidebar_projects = true);
            });
            let cx = &mut launch(Some(project), START, cx);
            let point_at = |x: f32, cx: &mut VisualTestContext| {
                cx.simulate_mouse_move(point(px(x), px(130.)), None, Modifiers::none());
                cx.run_until_parked();
            };
            // Time passes, then the frame it asked for, if it asked for one.
            let wait = |ms: u64, cx: &mut VisualTestContext| {
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(ms));
                draw(cx);
                let asked = cx.update(|window, cx| window.simulate_next_frame(cx));
                draw(cx);
                asked
            };
            let open =
                |cx: &mut VisualTestContext| cx.debug_bounds("project-rail-overlay").is_some();
            let panel_at = |cx: &mut VisualTestContext| {
                let b = cx.debug_bounds("project-rail-overlay").expect("on screen");
                (f32::from(b.origin.x), f32::from(b.size.width))
            };
            draw(cx);
            let tile = cx.debug_bounds("rail-current").expect("the open project");
            let panel = bounds(cx, L).expect("drawn");

            point_at(20., cx);
            wait(60, cx);
            assert!(!open(cx), "not at once");
            wait(80, cx);
            assert!(open(cx));
            assert!(panel_at(cx).1 < 240., "on its way out of the column");
            assert_eq!(
                cx.debug_bounds("rail-current"),
                Some(tile),
                "tiles stay put"
            );
            wait(200, cx);
            assert_eq!(panel_at(cx), (0., 240.));
            assert_eq!(
                cx.debug_bounds("rail-current"),
                Some(tile),
                "tiles stay put"
            );
            assert_eq!(bounds(cx, L), Some(panel), "nothing is laid out again");
            assert_eq!(wait(50, cx), 0, "settled open: no more frames");

            // Leaving goes back through the widths it came by.
            point_at(600., cx);
            wait(100, cx);
            assert_eq!(panel_at(cx).1, 240., "a moment to come back");
            wait(100, cx);
            wait(40, cx);
            let leaving = panel_at(cx).1;
            assert!(leaving > 52. && leaving < 240., "{leaving}");
            assert_eq!(
                cx.debug_bounds("rail-current"),
                Some(tile),
                "tiles stay put"
            );

            // Back on what is left of it: it turns round at once, from where it was.
            point_at(20., cx);
            assert_eq!(panel_at(cx).1, leaving, "no jump");
            wait(30, cx);
            let turned = panel_at(cx).1;
            assert!(turned > leaving && turned < 240., "{leaving} {turned}");

            point_at(600., cx);
            wait(200, cx);
            wait(200, cx);
            assert!(!open(cx));
            assert_eq!(
                cx.debug_bounds("rail-current"),
                Some(tile),
                "tiles stay put"
            );
            assert_eq!(wait(50, cx), 0, "settled shut: no more frames");

            point_at(20., cx);
            wait(60, cx);
            point_at(600., cx);
            wait(300, cx);
            assert!(!open(cx), "passing over");

            cx.update(|window, cx| {
                Settings::update(cx, |s| s.project_rail_on_hover = true);
                window.refresh();
            });
            draw(cx);
            assert!(cx.debug_bounds("rail-current").is_none(), "no column");
            let wider = bounds(cx, L).expect("drawn");
            assert!(wider.origin.x < panel.origin.x);
            point_at(20., cx);
            wait(300, cx);
            assert!(!open(cx), "only the edge opens it");
            point_at(1., cx);
            wait(150, cx);
            let (x, width) = panel_at(cx);
            assert!(
                x < 0. && width == 240.,
                "slides in from the edge: {x} {width}"
            );
            wait(200, cx);
            assert_eq!(panel_at(cx), (0., 240.));

            point_at(600., cx);
            wait(200, cx);
            wait(40, cx);
            let (x, width) = panel_at(cx);
            assert!(
                x < 0. && x > -240. && width == 240.,
                "slides out: {x} {width}"
            );
            wait(200, cx);
            assert!(!open(cx));

            // A dialog coming up, as a shortcut brings one, sends the window's list away too.
            point_at(20., cx);
            point_at(1., cx);
            wait(150, cx);
            wait(200, cx);
            assert_eq!(panel_at(cx), (0., 240.));
            cx.update(|window, cx| {
                gpui_kit::component::WindowExt::open_dialog(window, cx, |dialog, _, _| dialog)
            });
            wait(0, cx);
            wait(200, cx);
            assert!(!open(cx), "under a dialog");
        }

        /// A repo git can't open shows what git said on both sides, not a skeleton for ever.
        #[gpui_kit::test]
        fn a_failed_open_says_why_rather_than_waiting(cx: &mut TestAppContext) {
            let gone = setup("failed-open", cx).join("gone");
            cx.update(|cx| {
                gitviber_ui::install_core(cx);
                gitviber_changes::init(cx);
            });
            let cx = &mut launch(None, START, cx);
            let ws = workspace(cx);
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(gone, window, cx)));
            draw(cx);
            let failed = cx.update(|_, cx| {
                let state = ws.read(cx).project().unwrap().read(cx).state().clone();
                matches!(state, gitviber_ui::workspace::RepoState::Failed(_))
            });
            assert!(failed);
            assert!(cx.debug_bounds("failed-open").is_some());
            assert!(cx.debug_bounds("panel-skeleton").is_none());
            assert!(ws.read_with(cx, |ws, _| ws.built_panel("changes").is_none()));
        }

        #[gpui_kit::test]
        fn a_maximized_terminal_stays_maximized_through_resizes(cx: &mut TestAppContext) {
            let project = setup("maximized", cx);
            let cx = &mut launch(Some(project), START, cx);
            keys(cx, "secondary-j");
            let height = drawn(cx)[B];
            let ws = workspace(cx);
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_terminal_maximized(true, cx)));
            for size in RESIZES {
                resize(cx, size);
                assert_eq!(drawn(cx), [None, None, Some(column(size.1))], "at {size:?}");
            }
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_terminal_maximized(false, cx)));
            draw(cx);
            assert_eq!(drawn(cx), [Some(LEFT.base), Some(260.), height]);
        }

        #[gpui_kit::test]
        fn toggling_sidebars_keeps_maximized_terminal_full_height_while_code_view_leaves_it(
            cx: &mut TestAppContext,
        ) {
            let project = setup("maximized-sidebar", cx);
            let cx = &mut launch(Some(project), START, cx);
            keys(cx, "secondary-j");
            let normal_height = drawn(cx)[B];
            let full_height = Some(column(START.1));
            let ws = workspace(cx);

            // Maximize terminal with focus inside it.
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.set_terminal_maximized(true, cx);
                    ws.focus_slot(Slot::Bottom, window, cx);
                })
            });
            draw(cx);
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [None, None, full_height]);
            assert!(cx.debug_bounds("center").is_none());

            // ⌘B opens the left sidebar beside the full-height maximized terminal.
            keys(cx, "secondary-b");
            assert!(
                cx.update(|_, cx| ws.read(cx).terminal_maximized()),
                "Cmd+B must not exit maximized terminal"
            );
            assert_eq!(drawn(cx), [Some(LEFT.base), None, full_height]);
            assert!(cx.debug_bounds("center").is_none());
            let left_b = bounds(cx, L).expect("left sidebar drawn");
            let term_b = bounds(cx, B).expect("terminal drawn");
            assert_eq!(f32::from(term_b.size.width), START.0 - LEFT.base);
            assert_eq!(term_b.left(), left_b.right());
            assert_eq!(
                cx.update(|window, cx| ws.read(cx).focused_part(window, cx)),
                Some(Part::Slot(Slot::Bottom)),
                "focus stays in the maximized terminal"
            );

            // Switching tabs inside the left sidebar while maximized keeps terminal full-height.
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.show_panel("history", cx)));
            draw(cx);
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [Some(LEFT.base), None, full_height]);

            // ⌘B again closes the left sidebar while keeping the terminal maximized.
            keys(cx, "secondary-b");
            assert!(
                cx.update(|_, cx| ws.read(cx).terminal_maximized()),
                "closing left sidebar with Cmd+B must keep terminal maximized"
            );
            assert_eq!(drawn(cx), [None, None, full_height]);
            assert_eq!(f32::from(bounds(cx, B).unwrap().size.width), START.0);

            // ⌥⌘B opens and closes the right sidebar beside the full-height maximized terminal.
            keys(cx, "alt-secondary-b");
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [None, Some(260.), full_height]);
            keys(cx, "alt-secondary-b");
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [None, None, full_height]);

            // Focusing the left sidebar and hiding it with ⌘B returns focus to the maximized
            // terminal instead of unmaximizing into the code view.
            keys(cx, "secondary-b");
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.focus_slot(Slot::Left, window, cx)));
            draw(cx);
            assert_eq!(
                cx.update(|window, cx| ws.read(cx).focused_part(window, cx)),
                Some(Part::Slot(Slot::Left))
            );
            keys(cx, "secondary-b");
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [None, None, full_height]);
            assert_eq!(
                cx.update(|window, cx| ws.read(cx).focused_part(window, cx)),
                Some(Part::Slot(Slot::Bottom))
            );

            // Asking for the code view (⌘1) leaves maximized mode and restores the normal layout.
            keys(cx, "secondary-1");
            assert!(!cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [Some(LEFT.base), Some(260.), normal_height]);
            assert_eq!(open(cx), [true, true, true]);
        }

        #[gpui_kit::test]
        fn opening_a_tab_from_a_sidebar_leaves_maximized_terminal_and_keeps_the_sidebar(
            cx: &mut TestAppContext,
        ) {
            let project = setup("maximized-open-file", cx);
            cx.update(|cx| {
                gitviber_ui::workspace::register_opener(cx, "file", |_, _, cx| {
                    Some(gitviber_ui::workspace::TabHandle::new(cx.new(|cx| Tab {
                        focus: cx.focus_handle(),
                        finds: false,
                        found: Rc::default(),
                    })))
                });
            });
            let cx = &mut launch(Some(project), START, cx);
            // Start with left sidebar closed and terminal open.
            keys(cx, "secondary-b secondary-j");
            assert_eq!(drawn(cx)[L], None);
            let ws = workspace(cx);

            // Maximize terminal, then open left sidebar beside it via ⌘B.
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.set_terminal_maximized(true, cx);
                    ws.focus_slot(Slot::Bottom, window, cx);
                })
            });
            draw(cx);
            keys(cx, "secondary-b");
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [Some(LEFT.base), None, Some(column(START.1))]);

            // Resizing while maximized with left sidebar open keeps terminal full-height.
            resize(cx, (1200., 760.));
            assert!(cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert_eq!(drawn(cx), [Some(LEFT.base), None, Some(column(760.))]);

            // Opening a file selection (as clicking in the sidebar does) exits maximized mode so
            // the file tab is visible, while keeping the left sidebar open.
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    assert!(ws.open(
                        Selection::File {
                            path: "README.md".into(),
                        },
                        true,
                        window,
                        cx,
                    ));
                })
            });
            draw(cx);
            assert!(!cx.update(|_, cx| ws.read(cx).terminal_maximized()));
            assert!(cx.debug_bounds("center").is_some());
            assert_eq!(drawn(cx)[L], Some(LEFT.base));
        }

        /// ⌘B ⌘J show a panel leaving focus where it is, unless nothing has it, and hide it
        /// giving focus in it back; ⌃` takes focus there.
        #[gpui_kit::test]
        fn a_toggle_shows_a_panel_leaving_focus_and_hides_it_giving_focus_back(
            cx: &mut TestAppContext,
        ) {
            let project = setup("focus", cx);
            let cx = &mut launch(Some(project), START, cx);
            let ws = workspace(cx);
            let focused = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| ws.read(cx).focused_part(window, cx))
            };
            // The terminal's view built, as a panel shown before is.
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx)));
            draw(cx);
            keys(cx, "secondary-j");
            assert_eq!(drawn(cx)[B], None);
            // Nothing has focus: the panel shown takes it.
            keys(cx, "secondary-b");
            keys(cx, "secondary-b");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Left)));
            keys(cx, "secondary-b");
            assert_eq!(focused(cx), Some(Part::Center));
            keys(cx, "secondary-j");
            assert!(drawn(cx)[B].is_some());
            assert_eq!(focused(cx), Some(Part::Center));
            keys(cx, "secondary-j");
            keys(cx, "ctrl-`");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Bottom)));
            keys(cx, "secondary-j");
            assert_eq!(focused(cx), Some(Part::Center));
        }

        /// A focus shortcut pressed again gives focus back where it was; a hidden panel or one
        /// that hid meanwhile gives it to the code view.
        #[gpui_kit::test]
        fn a_focus_shortcut_again_goes_back_where_focus_was(cx: &mut TestAppContext) {
            let project = setup("focus-back", cx);
            let cx = &mut launch(Some(project), START, cx);
            let ws = workspace(cx);
            let focused = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| ws.read(cx).focused_part(window, cx))
            };
            let changes = if cfg!(target_os = "macos") {
                "ctrl-shift-g"
            } else {
                "shift-secondary-g"
            };
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx)));
            draw(cx);
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.focus_slot(Slot::Bottom, window, cx)));
            draw(cx);
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Bottom)));
            keys(cx, "shift-secondary-e");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Right)));
            keys(cx, "shift-secondary-e");
            assert_eq!(
                focused(cx),
                Some(Part::Slot(Slot::Bottom)),
                "back to the terminal"
            );
            keys(cx, "secondary-0");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Left)));
            keys(cx, "secondary-0");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Bottom)));
            // Changes, the git panel's tab, and back.
            keys(cx, changes);
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Left)));
            keys(cx, changes);
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Bottom)));
            // ⌘J hiding the terminal hands focus back to the explorer it came from.
            keys(cx, "shift-secondary-e");
            keys(cx, "secondary-j");
            keys(cx, "ctrl-`");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Bottom)));
            keys(cx, "secondary-j");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Right)));
            // Where focus was hid meanwhile: the code view.
            keys(cx, "ctrl-`");
            keys(cx, "shift-secondary-e");
            assert_eq!(focused(cx), Some(Part::Slot(Slot::Right)));
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, false, cx)));
            draw(cx);
            keys(cx, "shift-secondary-e");
            assert_eq!(focused(cx), Some(Part::Center));
        }

        /// ⌘W on the focused tab hands focus to the tab shown next, so the keys still reach it;
        /// with none left, the center keeps it.
        #[gpui_kit::test]
        fn closing_the_focused_tab_leaves_focus_in_the_next(cx: &mut TestAppContext) {
            let project = setup("close-focus", cx);
            let cx = &mut launch(Some(project), START, cx);
            // Focus events come only to the window in front.
            cx.update(|window, _| window.activate_window());
            let ws = workspace(cx);
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    for key in ["a", "b"] {
                        ws.open_tab(
                            key,
                            false,
                            |_, cx| {
                                cx.new(|cx| Tab {
                                    focus: cx.focus_handle(),
                                    finds: false,
                                    found: Rc::default(),
                                })
                            },
                            window,
                            cx,
                        );
                    }
                    ws.focus_center(window, cx);
                })
            });
            draw(cx);
            let in_tab = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    let tab = ws.read(cx).tabs().active();
                    let focus = tab.and_then(|t| t.item.focus_handle(cx));
                    focus.is_some_and(|f| f.is_focused(window))
                })
            };
            assert!(in_tab(cx));
            keys(cx, "secondary-w");
            assert_eq!(cx.update(|_, cx| ws.read(cx).tabs().len()), 1);
            assert!(in_tab(cx), "the next tab has the keys");
            keys(cx, "secondary-w");
            let part = cx.update(|window, cx| ws.read(cx).focused_part(window, cx));
            assert_eq!(part, Some(Part::Center));
        }

        /// Find in Files leaves Search as the right panel's tab; ⇧⌘E still goes to the explorer.
        #[gpui_kit::test]
        fn focus_explorer_switches_to_the_explorer_tab(cx: &mut TestAppContext) {
            let project = setup("focus-explorer", cx);
            let cx = &mut launch(Some(project), START, cx);
            let ws = workspace(cx);
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.show_panel("search", cx)));
            draw(cx);
            keys(cx, "shift-secondary-e");
            let (part, tab) = cx.update(|window, cx| {
                let ws = ws.read(cx);
                (
                    ws.focused_part(window, cx),
                    ws.active_panel(Slot::Right, cx),
                )
            });
            assert_eq!(part, Some(Part::Slot(Slot::Right)));
            assert_eq!(tab, Some("explorer"));
        }

        fn git(dir: &Path, args: &[&str]) {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "a")
                .env("GIT_AUTHOR_EMAIL", "a@b.c")
                .env("GIT_COMMITTER_NAME", "a")
                .env("GIT_COMMITTER_EMAIL", "a@b.c")
                .output()
                .is_ok_and(|o| o.status.success());
            assert!(ok, "git {args:?}");
        }

        /// The fullest bar a repository gives (long project and branch names, unpublished with a
        /// remote, a second worktree, the agents' and browser's buttons) still ends inside the
        /// window: at its smallest, and at interface scale 1.5.
        #[gpui_kit::test]
        fn the_top_bar_ends_inside_a_narrow_window(cx: &mut TestAppContext) {
            let dir = gitviber_ui::test_support::temp_dir("app-top-bar-fits");
            let project = dir.join("a-project-with-a-long-name-of-its-own");
            std::fs::create_dir_all(&project).unwrap();
            git(&dir, &["init", "--bare", "-q", "remote.git"]);
            let branch = "feature/a-rather-long-branch-name";
            git(&project, &["init", "-q", "-b", branch]);
            git(&project, &["commit", "-q", "--allow-empty", "-m", "first"]);
            git(&project, &["remote", "add", "origin", "../remote.git"]);
            git(
                &project,
                &["worktree", "add", "-q", "-b", "side", "../side"],
            );
            // SAFETY: the tests that read the config dir all point it at a temporary folder.
            unsafe { std::env::set_var("GITVIBER_CONFIG_DIR", dir.join("config")) };
            cx.update(|cx| {
                gitviber_ui::init(cx);
                let core = gitviber_ui::install_core(cx);
                gitviber_diff::set_core(core, cx);
                crate::placeholders::register(cx);
                gitviber_refs::init(cx);
                for id in ["agents", "browser"] {
                    gitviber_ui::workspace::register_bar_item(
                        cx,
                        gitviber_ui::workspace::BarItem::new(
                            id,
                            gitviber_ui::workspace::BarSlot::TopActions,
                            move |_, _, _| {
                                Some(
                                    gpui_kit::component::button::Button::new(id)
                                        .small()
                                        .icon(gpui_kit::assets::IconName::Globe)
                                        .into_any_element(),
                                )
                            },
                        )
                        .order(5),
                    );
                }
                Settings::update(cx, |s| s.sidebar_projects = false);
            });
            let cx = &mut launch(Some(project), MIN_SIZE, cx);
            for (size, scale) in [
                (MIN_SIZE, 1.),
                ((1400., 900.), 1.5),
                ((1000., 700.), 1.5),
                (MIN_SIZE, 1.5),
            ] {
                cx.update(|window, cx| {
                    Settings::update(cx, |s| s.ui_scale = scale);
                    gitviber_ui::theme::refresh(cx);
                    window.set_rem_size(px(16. * scale));
                    window.refresh();
                });
                resize(cx, size);
                draw(cx);
                let end = cx.debug_bounds("top-bar-end").expect("the right end");
                assert!(
                    end.right() <= px(size.0),
                    "{size:?} at {scale}: the last button ends at {:?}",
                    end.right()
                );
                let start = cx.debug_bounds("top-bar-start").expect("the left half");
                assert!(
                    start.right() <= end.left(),
                    "{size:?} at {scale}: the halves overlap"
                );
                // The branch and worktree chips are whole too, not cut off by the right end.
                for chip in ["top-bar-branch", "top-bar-worktrees"] {
                    let chip_end = cx.debug_bounds(chip).expect(chip).right();
                    assert!(
                        chip_end <= start.right(),
                        "{size:?} at {scale}: {chip} ends at {chip_end:?}, past {:?}",
                        start.right()
                    );
                }
            }
        }
    }

    /// The shortcut overlay on the real window: held up by ⌘ alone, gone with whatever ends
    /// the hold.
    mod overlay {
        use std::time::Duration;

        use gpui_kit::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

        use super::old_bugs::launch;
        use crate::overlay::HOLD;

        /// ⌘, or Ctrl off macOS.
        fn cmd() -> Modifiers {
            Modifiers::secondary_key()
        }

        fn shown(cx: &mut VisualTestContext) -> bool {
            cx.debug_bounds("shortcut-overlay").is_some()
        }

        fn press(m: Modifiers, then: Duration, cx: &mut VisualTestContext) {
            cx.simulate_modifiers_change(m);
            cx.run_until_parked();
            cx.executor().advance_clock(then);
            cx.run_until_parked();
        }

        /// `m` with ⌘.
        fn with(m: Modifiers) -> Modifiers {
            let c = cmd();
            Modifiers {
                platform: c.platform,
                control: c.control,
                ..m
            }
        }

        #[gpui_kit::test]
        fn each_hold_waits_again_after_a_release(cx: &mut TestAppContext) {
            let cx = &mut launch("overlay-wait", None, cx);
            let short = HOLD - Duration::from_millis(50);
            press(cmd(), short, cx);
            assert!(!shown(cx), "not before the hold");
            press(Modifiers::none(), Duration::ZERO, cx);
            press(cmd(), short, cx);
            assert!(!shown(cx), "a new hold starts over");
            press(cmd(), Duration::from_millis(50), cx);
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            assert!(shown(cx));
            press(Modifiers::none(), Duration::ZERO, cx);
            assert!(!shown(cx), "⌘ up hides it");
            press(cmd(), Duration::from_millis(100), cx);
            assert!(!shown(cx), "and the next hold waits");
            press(cmd(), HOLD, cx);
            assert!(shown(cx));
        }

        #[gpui_kit::test]
        fn a_key_a_click_or_leaving_the_window_hides_it(cx: &mut TestAppContext) {
            let cx = &mut launch("overlay-ends", None, cx);
            press(cmd(), HOLD, cx);
            assert!(shown(cx));
            cx.simulate_keystrokes("escape");
            assert!(!shown(cx), "a key");
            press(Modifiers::none(), Duration::ZERO, cx);
            press(cmd(), HOLD, cx);
            assert!(shown(cx));
            let at = point(px(400.), px(300.));
            cx.simulate_mouse_down(at, MouseButton::Left, cmd());
            cx.simulate_mouse_up(at, MouseButton::Left, cmd());
            cx.run_until_parked();
            assert!(!shown(cx), "a click");
            press(Modifiers::none(), Duration::ZERO, cx);
            cx.update(|window, _| window.activate_window());
            press(cmd(), HOLD, cx);
            assert!(shown(cx));
            cx.deactivate_window();
            cx.run_until_parked();
            assert!(!shown(cx), "⌘Tab away: no keyup comes");
        }

        #[gpui_kit::test]
        fn a_dialog_opened_with_cmd_held_keeps_it_down(cx: &mut TestAppContext) {
            let cx = &mut launch("overlay-dialog", None, cx);
            press(cmd(), Duration::ZERO, cx);
            cx.simulate_keystrokes("secondary-shift-p");
            press(cmd(), HOLD * 2, cx);
            assert!(!shown(cx), "behind the palette");
            cx.update(gpui_kit::component::WindowExt::close_dialog);
            press(Modifiers::none(), Duration::ZERO, cx);
            press(cmd(), HOLD, cx);
            assert!(shown(cx), "and back after it");
        }

        #[gpui_kit::test]
        fn shift_or_option_keep_it_up_but_with_cmd_start_no_hold(cx: &mut TestAppContext) {
            let cx = &mut launch("overlay-chords", None, cx);
            press(with(Modifiers::shift()), HOLD * 2, cx);
            assert!(!shown(cx), "⇧⌘ is a chord on its way");
            press(Modifiers::none(), Duration::ZERO, cx);
            press(cmd(), HOLD, cx);
            assert!(shown(cx));
            press(with(Modifiers::shift()), Duration::ZERO, cx);
            assert!(shown(cx), "⌘ still held");
            press(with(Modifiers::alt()), Duration::ZERO, cx);
            assert!(shown(cx));
            press(Modifiers::shift(), Duration::ZERO, cx);
            assert!(!shown(cx), "⌘ let go, ⇧ still down");
        }
    }

    /// Bugs the old app fixed, checked on the real window.
    mod old_bugs {
        use gpui_kit::{FileDropEvent, Modifiers, TestAppContext, VisualTestContext, point};

        use super::super::*;

        /// The main window on `project`, drawn, with a config dir of the test's own.
        pub(super) fn launch(
            tag: &str,
            project: Option<PathBuf>,
            cx: &mut TestAppContext,
        ) -> VisualTestContext {
            let dir = gitviber_ui::test_support::temp_dir(&format!("app-old-{tag}"));
            // SAFETY: the tests that read the config dir all point it at a temporary folder.
            unsafe { std::env::set_var("GITVIBER_CONFIG_DIR", dir.join("config")) };
            cx.update(|cx| {
                gitviber_ui::init(cx);
                crate::placeholders::register(cx);
            });
            let window: AnyWindowHandle = cx
                .add_window(|window, cx| {
                    let view = main_view(project, window, cx);
                    gpui_kit::base::Root::new(view, window, cx)
                })
                .into();
            let vcx = VisualTestContext::from_window(window, cx);
            vcx.simulate_resize(size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)));
            vcx.run_until_parked();
            vcx
        }

        /// #31: ⌘ let go in Mission Control (no keyup reaches the window, which stays key): the
        /// first move that says ⌘ is up closes the held overlay.
        #[gpui_kit::test]
        fn the_held_overlay_closes_once_an_event_says_cmd_is_up(cx: &mut TestAppContext) {
            let cx = &mut launch("overlay", None, cx);
            let shown = |cx: &mut VisualTestContext| cx.debug_bounds("shortcut-overlay").is_some();
            cx.simulate_modifiers_change(Modifiers::secondary_key());
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(2));
            cx.run_until_parked();
            assert!(shown(cx), "held ⌘ shows it");
            let at = point(px(400.), px(300.));
            cx.simulate_mouse_move(at, None, Modifiers::secondary_key());
            cx.run_until_parked();
            assert!(shown(cx), "still held");
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
            assert!(!shown(cx), "the move says ⌘ is up");
        }

        /// A folder dropped on the window away from the terminal goes where `gitviber <path>`
        /// goes, which opens it (opened.rs, open_repo.rs).
        #[gpui_kit::test]
        fn a_folder_dropped_on_the_window_is_opened_as_gitviber_path_is(cx: &mut TestAppContext) {
            let dir = gitviber_ui::test_support::temp_dir("app-drop");
            let dir = dir.canonicalize().unwrap();
            let core = cx.update(gitviber_ui::install_core);
            let cx = &mut launch("drop", None, cx);
            let at = point(px(700.), px(400.));
            cx.simulate_event(FileDropEvent::Entered {
                position: at,
                paths: ExternalPaths(vec![dir.clone()].into()),
            });
            cx.simulate_event(FileDropEvent::Submit { position: at });
            cx.run_until_parked();
            let taken = gitviber_core::api::app::take_opened(&core).unwrap();
            let folders: Vec<&str> = taken.open.iter().map(|t| t.folder.as_str()).collect();
            assert_eq!(folders, [dir.to_string_lossy()]);
        }

        /// A click on a project in the status bar's recent ones opens it in this window.
        #[gpui_kit::test]
        fn a_recent_project_in_the_status_bar_opens_it(cx: &mut TestAppContext) {
            let project = gitviber_ui::test_support::temp_dir("app-status");
            let other = gitviber_ui::test_support::temp_dir("app-status-other")
                .canonicalize()
                .unwrap();
            cx.update(gitviber_ui::install_core);
            let cx = &mut launch("status", Some(project), cx);
            cx.run_until_parked();
            let recent = vec![other.to_string_lossy().into_owned()];
            cx.update(|window, cx| {
                gitviber_ui::UiState::update(cx, |s| s.recent_projects = recent);
                window.refresh();
            });
            cx.run_until_parked();
            let item = cx.debug_bounds("recent-project-0").expect("drawn");
            cx.simulate_click(item.center(), Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| {
                let ws = Workspace::for_window(window, cx).unwrap();
                let shown = ws.read(cx).project().expect("a project").read(cx);
                assert_eq!(shown.root(), other.as_path());
            });
        }

        /// Trackpad pinch over the workspace steps app zoom past the deadzone without reacting
        /// to accidental micro-pinches.
        #[gpui_kit::test]
        fn trackpad_pinch_on_workspace_steps_app_zoom(cx: &mut TestAppContext) {
            let cx = &mut launch("pinch", None, cx);
            let scale = |cx: &mut VisualTestContext| cx.update(|_, cx| Settings::get(cx).ui_scale);
            let pinch = |delta: f32, cx: &mut VisualTestContext| {
                cx.simulate_event(PinchEvent {
                    position: point(px(700.), px(400.)),
                    delta,
                    ..Default::default()
                });
                cx.run_until_parked();
            };
            assert_eq!(scale(cx), 1.0);
            pinch(0.05, cx);
            assert_eq!(scale(cx), 1.0, "micro-pinch ignored");
            pinch(0.05, cx);
            assert_eq!(scale(cx), 1.1, "stepped up");
            pinch(-0.1, cx);
            assert_eq!(scale(cx), 1.0, "stepped back down");
            cx.update(|_, cx| Settings::step_ui_scale(cx, 0));
        }

        /// When the Secondary split has focus, tab navigation (Next/Prev/Goto/Last) and CloseAll
        /// act on Secondary rather than Primary.
        #[gpui_kit::test]
        fn secondary_focused_tab_actions_target_secondary_pane(cx: &mut TestAppContext) {
            let project = gitviber_ui::test_support::temp_dir("app-sec-actions");
            let cx = &mut launch("sec-actions", Some(project), cx);
            let ws = cx.update(|window, cx| Workspace::for_window(window, cx).unwrap());
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    for k in ["p1", "p2", "s1", "s2", "s3"] {
                        let tab = cx.new(|cx| super::Tab {
                            focus: cx.focus_handle(),
                            finds: false,
                            found: Rc::default(),
                        });
                        ws.open_tab(k, false, move |_, _| tab, window, cx);
                    }
                    ws.move_tab_to_secondary("s1", Some(SplitAxis::Right), window, cx);
                    ws.move_tab_to_secondary("s2", None, window, cx);
                    ws.move_tab_to_secondary("s3", None, window, cx);
                    ws.focus_secondary(window, cx);
                });
            });
            cx.run_until_parked();

            // Active in Secondary is "s3". Goto1 -> "s1", Next -> "s2", Last -> "s3", Prev -> "s2".
            cx.dispatch_action(tab::Goto1);
            assert_eq!(
                cx.update(|_, cx| ws.read(cx).secondary_tabs().active_key().cloned()),
                Some(gpui_kit::SharedString::from("s1"))
            );
            assert_eq!(
                cx.update(|_, cx| ws.read(cx).tabs().active_key().cloned()),
                Some(gpui_kit::SharedString::from("p2")),
                "Primary active tab must stay untouched"
            );

            // MoveLeft at the left edge of Secondary must be a no-op (never move Primary tabs).
            cx.dispatch_action(tab::MoveLeft);
            let primary_keys: Vec<_> = cx.update(|_, cx| {
                ws.read(cx)
                    .tabs()
                    .tabs()
                    .iter()
                    .map(|t| t.key.clone())
                    .collect()
            });
            assert_eq!(
                primary_keys,
                vec![
                    gpui_kit::SharedString::from("p1"),
                    gpui_kit::SharedString::from("p2")
                ],
                "MoveLeft at Secondary edge must not reorder Primary"
            );

            cx.dispatch_action(tab::Next);
            assert_eq!(
                cx.update(|_, cx| ws.read(cx).secondary_tabs().active_key().cloned()),
                Some(gpui_kit::SharedString::from("s2"))
            );

            cx.dispatch_action(tab::Last);
            assert_eq!(
                cx.update(|_, cx| ws.read(cx).secondary_tabs().active_key().cloned()),
                Some(gpui_kit::SharedString::from("s3"))
            );

            cx.dispatch_action(tab::Prev);
            assert_eq!(
                cx.update(|_, cx| ws.read(cx).secondary_tabs().active_key().cloned()),
                Some(gpui_kit::SharedString::from("s2"))
            );

            // CloseAll while Secondary is focused closes all Secondary tabs, keeping Primary.
            cx.dispatch_action(tab::CloseAll);
            cx.run_until_parked();
            assert!(!cx.update(|_, cx| ws.read(cx).has_secondary()));
            assert_eq!(cx.update(|_, cx| ws.read(cx).tabs().len()), 2);
        }
    }
}
