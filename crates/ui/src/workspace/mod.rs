//! The contract feature crates plug into. A window's `Workspace` holds the open project, the
//! center's tabs and which panels show; the app draws it. A feature:
//!
//! - registers its panels and bar items once at startup (`register_panel`, `register_bar_item`,
//!   `register_quick_open`), built per project the first time they show;
//! - registers an opener per `Selection` kind it shows (`register_opener`), and opens tabs with
//!   `Workspace::open(selection, preview, ..)`: an open one is shown rather than built again,
//!   a preview open reuses the preview tab, and each worktree's tabs are saved as selections;
//! - toasts with `Workspace::toast`, shows or focuses panels by id, toggles the terminal;
//! - follows the project's `ProjectEvent::RepoChanged` to refresh.
//!
//! Get the window's workspace with `Workspace::for_window(window, cx)`, or keep the
//! `PanelContext::workspace` a panel was built with.

mod item;
mod project;
mod registry;
mod selection;
pub mod tabs;
mod toast;
mod viewed;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::{
    AnyView, AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    Global, SharedString, Subscription, WeakEntity, WeakFocusHandle, Window,
};

pub use item::{Panel, PanelHandle, SaveDone, Tab, TabHandle, TabIcon, TabItem, save_signal};
pub use project::{
    Project, ProjectEvent, RepoState, SavedProjectHooks, clear_recent_projects, forget_project,
    not_found, open_saved_project, set_saved_project_hooks,
};
pub use registry::{
    BarItem, BarSlot, PanelContext, PanelSpec, QuickOpen, QuickOpenSource, Registry, RenderBarItem,
    Slot, register_bar_item, register_bar_item_default, register_panel, register_panel_default,
    register_quick_open,
};
pub use selection::{
    ChangeList, ChangesOf, ComparePoint, GuideOf, Opener, PullRange, Selection, opener, page_host,
    page_label, register_opener, selection_key, selection_path,
};
pub use tabs::{ClosedTab, Opened, TabEntry, TabGroup, Tabs};
pub use toast::{
    Toast, ToastAction, ToastClosed, ToastKind, ToastRun, UNDO_FOR, bound_to_project, escape_html,
    selectable_text,
};
pub use viewed::ViewedMarks;

use crate::memory::Live;
use crate::state::{SplitAxis, TabSnapshot, TerminalDock, UiState, WorkspaceSnapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceEvent {
    /// Another project (or none) is open; tabs and per-project panels started over.
    ProjectChanged,
    TabsChanged,
    /// A panel showed, hid or switched.
    LayoutChanged,
}

/// How many places `focus_back` remembers: one per part and a few more.
const FOCUS_TRAIL: usize = 8;

#[derive(Default)]
struct Windows(HashMap<AnyWindowHandle, WeakEntity<Workspace>>);
impl Global for Windows {}

/// Asked about tabs with unsaved edits before they close: the keys, and the workspace to call
/// `force_close_tabs` on once the user chose. Runs after the close call returns.
pub type CloseGuard = Rc<dyn Fn(Vec<SharedString>, WeakEntity<Workspace>, &mut App)>;

#[derive(Default)]
struct CloseGuardGlobal(Option<CloseGuard>);
impl Global for CloseGuardGlobal {}

/// Sets what asks before tabs with unsaved edits close (the editor's save / discard / keep).
pub fn set_close_guard(cx: &mut App, guard: CloseGuard) {
    cx.set_global(CloseGuardGlobal(Some(guard)));
}

/// Asked about tabs' unsaved edits before something would drop them (a switch, a quit): the
/// keys, the workspace, and what to run once they're settled: true when they were saved or
/// dropped, false when the user kept them (Cancel) and nothing goes ahead. The app's dialog sets it.
pub type SettleEdits =
    Rc<dyn Fn(Vec<SharedString>, WeakEntity<Workspace>, Box<dyn FnOnce(bool, &mut App)>, &mut App)>;

#[derive(Default)]
struct SettleEditsGlobal(Option<SettleEdits>);
impl Global for SettleEditsGlobal {}

pub fn set_settle_edits(cx: &mut App, settle: SettleEdits) {
    cx.set_global(SettleEditsGlobal(Some(settle)));
}

/// What `set_settle_edits` set, for the app's quit.
pub fn settle_edits(cx: &App) -> Option<SettleEdits> {
    cx.try_global::<SettleEditsGlobal>()
        .and_then(|g| g.0.clone())
}

/// The tabs popped out into windows of their own, which the app keeps: how a workspace asks after
/// them. A tab is known by its key and the root of the project it was popped out of.
#[derive(Clone)]
pub struct Popouts {
    /// Whether one popped out of the project at this root has edits that closing it would lose;
    /// `SettleEdits` asks about them with the tabs.
    pub edits: PopoutEdits,
    pub find: PopoutFind,
    /// The one under this key stands for another selection now (a page moved on, a file was
    /// renamed), as `Workspace::set_selection` and `rename_tab` do for a tab.
    pub select: PopoutSelect,
    /// The workspace and the project's root a pop-out window came from; None for any other window.
    pub origin: PopoutOrigin,
}

pub type PopoutEdits = Rc<dyn Fn(&Path, &App) -> bool>;
pub type PopoutSelect = Rc<dyn Fn(&str, Option<&Path>, Selection, &mut App)>;
pub type PoppedOut = (AnyWindowHandle, TabHandle);
pub type PopoutFind = Rc<dyn Fn(&str, Option<&Path>, &App) -> Option<PoppedOut>>;
pub type PoppedFrom = (WeakEntity<Workspace>, Option<PathBuf>);
pub type PopoutOrigin = Rc<dyn Fn(AnyWindowHandle, &App) -> Option<PoppedFrom>>;

#[derive(Default)]
struct PopoutsGlobal(Option<Popouts>);
impl Global for PopoutsGlobal {}

pub fn set_popouts(cx: &mut App, popouts: Popouts) {
    cx.set_global(PopoutsGlobal(Some(popouts)));
}

fn popouts(cx: &App) -> Option<Popouts> {
    cx.try_global::<PopoutsGlobal>().and_then(|g| g.0.clone())
}

/// Asked before the window's repo changes (another project, another worktree of it): a reason
/// keeps it where it is, said in a toast. The git actions' feature sets it, so an action still
/// running isn't carried on in the other repo, core having one repo open at a time.
pub type SwitchGuard = Rc<dyn Fn(&Entity<Project>, &App) -> Option<SharedString>>;

#[derive(Default)]
struct SwitchGuardGlobal(Option<SwitchGuard>);
impl Global for SwitchGuardGlobal {}

pub fn set_switch_guard(cx: &mut App, guard: SwitchGuard) {
    cx.set_global(SwitchGuardGlobal(Some(guard)));
}

/// A key's work on a per-project panel, held until the repo loading now is open.
type AfterLoad = Box<dyn FnOnce(&mut Window, &mut App)>;

struct SideState {
    open: bool,
    active: Option<&'static str>,
    focus: FocusHandle,
}

/// Tab views kept while out of sight; older ones go and are built again from their selection
/// when shown. A tab with unsaved edits, or none to build from, keeps its view.
const LIVE_TABS: usize = 8;
/// Closed tabs' selections kept for Reopen Closed Tab, as `Tabs` keeps their places.
const CLOSED_KEPT: usize = 20;

pub struct Workspace {
    project: Option<Entity<Project>>,
    /// The worktree the tabs belong to and are saved under: set once its repo is open, so a
    /// switch still on its way or one that failed never saves them under another root.
    tabs_root: Option<String>,
    tabs: Tabs<Tab>,
    /// Optional secondary center tab group (side-by-side or stacked split in the center area).
    secondary_tabs: Tabs<Tab>,
    secondary_focus: FocusHandle,
    split_axis: SplitAxis,
    terminal_dock: TerminalDock,
    /// Tab keys, the latest shown first: which views stay built.
    shown: Vec<SharedString>,
    /// What closed tabs showed, for Reopen Closed Tab; never their views.
    closed: Vec<(SharedString, Selection)>,
    viewed: ViewedMarks,
    /// A save of the tabs is on its way, at the end of this effect cycle.
    snapshot_due: bool,
    /// The full ref the branch is reviewed against, while Changes shows that review.
    review: Option<String>,
    left: SideState,
    right: SideState,
    bottom: SideState,
    /// The terminal over the whole workspace (⌘↵ in it).
    bottom_maximized: bool,
    /// Side panels explicitly opened beside a maximized terminal (e.g. ⌘B): kept separate from
    /// `left.open` / `right.open` so exiting maximize restores the pre-maximize layout.
    maximized_left: bool,
    maximized_right: bool,
    center_focus: FocusHandle,
    /// Where focus was and the part it was in, the latest first: noted as it leaves a part
    /// (`watch_focus`), by a click too, and as a focus key takes it. Pressed again, the key gives
    /// it back (`focus_back`). Weak, so a closed tab's view isn't kept for it.
    focus_trail: Vec<(WeakFocusHandle, Option<Part>)>,
    /// Focus is in the center, as of the last frame: where it goes on when the view it was in
    /// closes (`refocus_lost`).
    center_had_focus: bool,
    secondary_had_focus: bool,
    _focus_watch: Vec<Subscription>,
    panels: HashMap<&'static str, PanelHandle>,
    toasts: Vec<Toast>,
    /// The project's `is_loading` as last seen: the end of a load runs `after_load`.
    loading_seen: bool,
    /// What keys asked of a per-project panel while the repo loaded, run once it's open.
    after_load: Vec<AfterLoad>,
    _project_events: Vec<Subscription>,
    _live: Live,
}

impl EventEmitter<WorkspaceEvent> for Workspace {}

/// A left (Git) panel was asked for by a command, a link or a button: the view brings its
/// sidebar to the Git side. A panel that only reads again doesn't say this.
pub struct LeftPanelAsked;
impl EventEmitter<LeftPanelAsked> for Workspace {}

impl Workspace {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = UiState::get(cx);
        let sizes = state.panels.clone();
        let terminal_dock = state.terminal_dock;
        let split_axis = state.center_split_axis;
        let side = |open: bool, cx: &mut Context<Self>| SideState {
            open,
            active: None,
            focus: cx.focus_handle(),
        };
        Self {
            project: None,
            tabs_root: None,
            tabs: Tabs::default(),
            secondary_tabs: Tabs::default(),
            secondary_focus: cx.focus_handle(),
            split_axis,
            terminal_dock,
            shown: Vec::new(),
            closed: Vec::new(),
            viewed: ViewedMarks::new(),
            snapshot_due: false,
            review: None,
            left: side(!sizes.left.collapsed, cx),
            right: side(!sizes.right.collapsed, cx),
            // The terminal starts as it was left; hidden the first time, which is when it has no
            // height yet (the app gives it one when it's first drawn).
            bottom: side(sizes.bottom.size.is_some() && !sizes.bottom.collapsed, cx),
            bottom_maximized: false,
            maximized_left: false,
            maximized_right: false,
            center_focus: cx.focus_handle(),
            focus_trail: Vec::new(),
            center_had_focus: false,
            secondary_had_focus: false,
            _focus_watch: Vec::new(),
            panels: HashMap::new(),
            toasts: Vec::new(),
            loading_seen: false,
            after_load: Vec::new(),
            _project_events: Vec::new(),
            _live: Live::new("Workspace"),
        }
    }

    /// Makes `workspace` the one `for_window` finds for `window`, until it's released.
    pub fn register_window(workspace: &Entity<Workspace>, window: &Window, cx: &mut App) {
        let handle = window.window_handle();
        cx.default_global::<Windows>()
            .0
            .insert(handle, workspace.downgrade());
        cx.observe_release(workspace, move |_, cx| {
            cx.default_global::<Windows>().0.remove(&handle);
        })
        .detach();
    }

    pub fn for_window(window: &Window, cx: &App) -> Option<Entity<Workspace>> {
        cx.try_global::<Windows>()?
            .0
            .get(&window.window_handle())?
            .upgrade()
    }

    pub fn context(&self, cx: &Context<Self>) -> PanelContext {
        PanelContext {
            workspace: cx.weak_entity(),
            project: self.project.clone(),
        }
    }

    // MARK: Project

    pub fn project(&self) -> Option<&Entity<Project>> {
        self.project.as_ref()
    }

    /// Opens `root` in this window: the old project's tabs are saved and closed, its per-project
    /// panels dropped, the new one's saved workspace restored.
    pub fn open_project(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .project
            .as_ref()
            .is_some_and(|p| p.read(cx).root() == root)
        {
            return;
        }
        if self.switch_refused(cx) {
            return;
        }
        // Its tabs go: unsaved edits that wouldn't come back are asked about first.
        let handle = window.window_handle();
        let again = root.clone();
        if self.settle_first(cx, move |ws, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| ws.open_project_settled(again, window, cx))
            });
        }) {
            return;
        }
        self.open_project_settled(root, window, cx);
    }

    fn open_project_settled(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .project
            .as_ref()
            .is_some_and(|p| p.read(cx).root() == root)
        {
            return;
        }
        self.drop_project(cx);
        toast::drop_project_notices(window, cx);
        let project = cx.new(|cx| Project::new(root, cx));
        self.loading_seen = project.read(cx).is_loading();
        self._project_events = vec![
            cx.subscribe_in(&project, window, Self::on_project_event),
            cx.observe_in(&project, window, Self::follow_loading),
        ];
        self.project = Some(project);
        // Without core (a test) nothing opens it: it's taken as open where it was asked.
        if !crate::has_core(cx) {
            self.opened(cx);
        }
        cx.emit(WorkspaceEvent::ProjectChanged);
        cx.notify();
    }

    /// The repo is open: it goes first in the recent projects by its main worktree (agent
    /// worktrees don't pile up there), and its worktree's tabs come back, by git's top level
    /// rather than the folder asked for (`gitviber .` from a subfolder).
    fn opened(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let project = project.read(cx);
        let root = project.root().to_string_lossy().into_owned();
        let main = project
            .main_worktree()
            .map(|m| m.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.clone());
        UiState::update(cx, |s| s.add_recent_project(&main));
        // Tabs opened while it was opening stay; a saved set comes back only into none.
        if self.tabs.is_empty() && self.secondary_tabs.is_empty() {
            let snapshot = UiState::get(cx)
                .workspace(&root)
                .cloned()
                .unwrap_or_default();
            self.restore(snapshot, cx);
        }
        self.tabs_root = Some(root);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    fn on_project_event(
        &mut self,
        _: &Entity<Project>,
        event: &ProjectEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // Another worktree's workspace: this one's tabs are saved under its root, the other's come back.
            ProjectEvent::Switched { from, to } => {
                let from = self
                    .tabs_root
                    .clone()
                    .unwrap_or_else(|| from.to_string_lossy().into_owned());
                self.save_snapshot_as(&from, cx);
                self.clear_tabs();
                toast::drop_project_notices(window, cx);
                let to = to.to_string_lossy().into_owned();
                let snapshot = UiState::get(cx).workspace(&to).cloned().unwrap_or_default();
                self.restore(snapshot, cx);
                self.tabs_root = Some(to);
                self.changed(WorkspaceEvent::TabsChanged, cx);
            }
            ProjectEvent::Failed(err) => self.toast(
                Toast::error(err.clone()).title("Couldn't open the repository"),
                cx,
            ),
            ProjectEvent::Opened => self.opened(cx),
            ProjectEvent::Switching | ProjectEvent::RepoChanged(_) => {}
        }
    }

    /// A load ending (open, failed or overtaken) builds the panels it held back, and runs what
    /// keys asked of them meanwhile: after this update, as building one reads the workspace.
    fn follow_loading(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let loading = project.read(cx).is_loading();
        if loading == self.loading_seen {
            return;
        }
        self.loading_seen = loading;
        if !loading {
            for f in std::mem::take(&mut self.after_load) {
                window.defer(cx, f);
            }
        }
        cx.notify();
    }

    /// Whether the project's repo is on its way: core may still read the last one.
    pub fn project_loading(&self, cx: &App) -> bool {
        self.project
            .as_ref()
            .is_some_and(|p| p.read(cx).is_loading())
    }

    /// Per-project panels are built once the repo is open: one built while it loads would read
    /// whatever core still has, and one git couldn't open has nothing to read.
    fn builds_project_panels(&self, cx: &App) -> bool {
        self.project.as_ref().is_some_and(|p| {
            let p = p.read(cx);
            !p.is_loading() && !matches!(p.state(), RepoState::Failed(_))
        })
    }

    /// Opens another worktree of the open repo in this window (the worktree picker).
    pub fn switch_worktree(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.switch_refused(cx) {
            return;
        }
        if settle_edits(cx).is_none() {
            return self.switch_worktree_settled(root, cx);
        }
        // Asking looks at every tab, and a tab's own button may be what asked: after this update.
        cx.defer_weak(move |ws, cx| {
            let again = root.clone();
            if !ws.settle_first(cx, move |ws, cx| {
                ws.update(cx, |ws, cx| ws.switch_worktree_settled(again, cx))
            }) {
                ws.switch_worktree_settled(root, cx);
            }
        });
    }

    fn switch_worktree_settled(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if let Some(project) = &self.project {
            project.update(cx, |p, cx| p.switch_worktree(root, cx));
        }
    }

    /// The tabs whose unsaved edits would be lost with them: dirty, and not kept by the tab.
    pub fn unkept_dirty_tabs(&self, cx: &App) -> Vec<SharedString> {
        self.tabs
            .tabs()
            .iter()
            .chain(self.secondary_tabs.tabs().iter())
            .filter(|t| t.item.is_dirty(cx))
            .filter(|t| !t.item.handle.as_ref().is_some_and(|h| h.keeps_edits(cx)))
            .map(|t| t.key.clone())
            .collect()
    }

    /// Leaving the project would lose unsaved edits, in a tab here or in one popped out of it.
    pub fn has_edits_to_settle(&self, cx: &App) -> bool {
        if !self.unkept_dirty_tabs(cx).is_empty() {
            return true;
        }
        // The same file here and popped out, typed into in both: only one of the two is kept.
        let twin = |t: &TabEntry<Tab>| {
            t.item.is_dirty(cx)
                && self
                    .popped_out(&t.key, cx)
                    .is_some_and(|(_, popped)| popped.is_dirty(cx))
        };
        if self.all_tabs().any(twin) {
            return true;
        }
        let root = self.project_root(cx);
        popouts(cx)
            .zip(root)
            .is_some_and(|(p, root)| (p.edits)(root, cx))
    }

    fn project_root<'a>(&self, cx: &'a App) -> Option<&'a Path> {
        self.project.as_ref().map(|p| p.read(cx).root())
    }

    /// The open project's tab under `key` that was popped out, with its window.
    pub fn popped_out(&self, key: &str, cx: &App) -> Option<(AnyWindowHandle, TabHandle)> {
        (popouts(cx)?.find)(key, self.project_root(cx), cx)
    }

    /// The workspace behind `window`: its own, or the one its popped-out tab came from.
    pub fn behind(window: &Window, cx: &App) -> Option<Entity<Workspace>> {
        Self::for_window(window, cx).or_else(|| {
            let (ws, _) = (popouts(cx)?.origin)(window.window_handle(), cx)?;
            ws.upgrade()
        })
    }

    /// `toast` where the user is looking: a popped-out tab's in its own window.
    pub fn toast_in(ws: &WeakEntity<Workspace>, toast: Toast, window: &mut Window, cx: &mut App) {
        let popped = popouts(cx).is_some_and(|p| (p.origin)(window.window_handle(), cx).is_some());
        if popped {
            return toast.show(window, cx);
        }
        _ = ws.update(cx, |ws, cx| ws.toast(toast, cx));
    }

    /// For something `selection` opened from a popped-out tab (a link, a definition): `f` runs in
    /// the workspace's own window, which comes forward, and this is true. False in that window.
    /// A path of a project the window has left is another file there: said, not opened.
    pub fn sent_to_own_window(
        ws: &Entity<Workspace>,
        selection: &Selection,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut Window, &mut App) + 'static,
    ) -> bool {
        let this = window.window_handle();
        let Some((_, root)) = popouts(cx).and_then(|p| (p.origin)(this, cx)) else {
            return false;
        };
        let own = cx.try_global::<Windows>().and_then(|w| {
            let found = w.0.iter().find(|(_, w)| w.upgrade().as_ref() == Some(ws));
            found.map(|(handle, _)| *handle)
        });
        let Some(own) = own.filter(|own| *own != this) else {
            return false;
        };
        // Asked for in the middle of the workspace's own update too.
        window.defer(cx, {
            let (ws, in_repo) = (ws.clone(), selection.is_in_repo());
            move |window, cx| {
                if in_repo && ws.read(cx).project_root(cx) != root.as_deref() {
                    let name = root
                        .as_deref()
                        .and_then(Path::file_name)
                        .unwrap_or_default();
                    let name = name.to_string_lossy();
                    Toast::info(format!("It's a file of {name}: open that project first."))
                        .show(window, cx);
                    return;
                }
                cx.defer(move |cx| {
                    _ = own.update(cx, |_, window, cx| {
                        window.activate_window();
                        f(window, cx);
                    });
                });
            }
        });
        true
    }

    /// True when `then` waits for the unsaved edits to be settled (the app asks); false when
    /// there are none, or nothing to ask with, and the caller goes on now.
    fn settle_first(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(Entity<Workspace>, &mut App) + 'static,
    ) -> bool {
        let Some(settle) = settle_edits(cx).filter(|_| self.has_edits_to_settle(cx)) else {
            return false;
        };
        let dirty = self.unkept_dirty_tabs(cx);
        let weak = cx.weak_entity();
        let after = weak.clone();
        cx.defer(move |cx| {
            settle(
                dirty,
                weak,
                // After the update that settled them (a dialog's button, in this window).
                Box::new(move |go, cx| {
                    if go {
                        cx.defer(move |cx| {
                            if let Some(ws) = after.upgrade() {
                                then(ws, cx);
                            }
                        })
                    }
                }),
                cx,
            )
        });
        true
    }

    /// The switch guard's reason to stay, toasted; false when the repo may change.
    fn switch_refused(&mut self, cx: &mut Context<Self>) -> bool {
        let guard = cx
            .try_global::<SwitchGuardGlobal>()
            .and_then(|g| g.0.clone());
        let why = match (&self.project, guard) {
            (Some(project), Some(guard)) => guard(project, cx),
            _ => None,
        };
        let Some(why) = why else { return false };
        self.toast(Toast::warning(why).title("Not switched"), cx);
        true
    }

    /// Closes the project: its tabs and per-project panels go, with all they held.
    pub fn close_project(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none() {
            return;
        }
        self.drop_project(cx);
        // Queued ones; those already up refuse their button.
        self.toasts.retain(|t| !t.of_project);
        cx.emit(WorkspaceEvent::ProjectChanged);
        cx.notify();
    }

    fn drop_project(&mut self, cx: &mut Context<Self>) {
        self.save_snapshot(cx);
        let per_project: Vec<&'static str> = Registry::get(cx)
            .all_panels()
            .iter()
            .filter(|p| p.per_project)
            .map(|p| p.id)
            .collect();
        self.panels.retain(|id, _| !per_project.contains(id));
        self.clear_tabs();
        self.tabs_root = None;
        self.loading_seen = false;
        self.after_load.clear();
        self._project_events.clear();
        if self.project.take().is_some() && crate::has_core(cx) {
            // Its watcher stops; a project opened next overtakes this in core's queue.
            crate::backend::close_repo(cx);
        }
    }

    fn clear_tabs(&mut self) {
        self.tabs = Tabs::default();
        self.secondary_tabs = Tabs::default();
        self.shown.clear();
        self.closed.clear();
        self.viewed.clear();
        self.review = None;
    }

    /// Puts a saved workspace back: its tabs as selections only, built as they're shown. A tab
    /// this build can't read is left out.
    fn restore(&mut self, snapshot: WorkspaceSnapshot, cx: &mut Context<Self>) {
        let pick = |id: Option<String>, slot: Slot, cx: &App| {
            let panels = Registry::get(cx).panels(slot);
            id.and_then(|id| panels.iter().find(|p| p.id == id).map(|p| p.id))
                .or_else(|| panels.first().map(|p| p.id))
        };
        self.left.active = pick(snapshot.list_tab, Slot::Left, cx);
        self.right.active = pick(snapshot.right_panel, Slot::Right, cx);
        self.bottom.active = pick(None, Slot::Bottom, cx);
        let mut active = None;
        for tab in snapshot.tabs {
            let Ok(selection) = serde_json::from_value::<Selection>(tab.sel) else {
                continue;
            };
            // Keys are derived again: their format can change, and a stale one would stop a
            // list row from finding its tab. The saved active key follows its tab's new one.
            let key: SharedString = selection_key(&selection).into();
            if self.popped_out(&key, cx).is_some() {
                continue;
            }
            if snapshot.active.as_deref() == Some(tab.key.as_str()) {
                active = Some(key.clone());
            }
            self.tabs.open(key, tab.preview, || Tab {
                handle: None,
                selection: Some(selection),
            });
        }
        match active {
            Some(active) if self.tabs.activate(&active) => {}
            _ => self.tabs.go_to(0),
        }
        let mut sec_active = None;
        for tab in snapshot.secondary_tabs {
            let Ok(selection) = serde_json::from_value::<Selection>(tab.sel) else {
                continue;
            };
            let key: SharedString = selection_key(&selection).into();
            if self.tabs.get(&key).is_some() || self.popped_out(&key, cx).is_some() {
                continue;
            }
            if snapshot.secondary_active.as_deref() == Some(tab.key.as_str()) {
                sec_active = Some(key.clone());
            }
            self.secondary_tabs.open(key, false, || Tab {
                handle: None,
                selection: Some(selection),
            });
        }
        match sec_active {
            Some(active) if self.secondary_tabs.activate(&active) => {}
            _ => self.secondary_tabs.go_to(0),
        }
        self.viewed = snapshot.viewed.into_iter().collect();
        self.review = snapshot.review;
    }

    /// This workspace as it would be restored: the tabs that have a selection.
    pub fn snapshot(&self) -> WorkspaceSnapshot {
        let snap = |tabs: &Tabs<Tab>| -> Vec<TabSnapshot> {
            tabs.tabs()
                .iter()
                .filter_map(|t| {
                    let sel = serde_json::to_value(t.item.selection.as_ref()?).ok()?;
                    Some(TabSnapshot {
                        key: t.key.to_string(),
                        sel,
                        preview: t.preview,
                    })
                })
                .collect()
        };
        WorkspaceSnapshot {
            tabs: snap(&self.tabs),
            active: self.tabs.active_key().map(|k| k.to_string()),
            list_tab: self.left.active.map(str::to_string),
            right_panel: self.right.active.map(str::to_string),
            viewed: self
                .viewed
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            review: self.review.clone(),
            secondary_tabs: snap(&self.secondary_tabs),
            secondary_active: self.secondary_tabs.active_key().map(|k| k.to_string()),
        }
    }

    fn save_snapshot(&self, cx: &mut App) {
        if let Some(root) = &self.tabs_root {
            self.save_snapshot_as(root, cx);
        }
    }

    fn save_snapshot_as(&self, root: &str, cx: &mut App) {
        let snapshot = self.snapshot();
        let root = root.to_string();
        UiState::update_later(cx, move |s| s.save_workspace(&root, snapshot));
    }

    /// Which panels are closed, for every project and the next launch: saved on each change,
    /// not with the tabs, which wait for a repo to be open.
    fn save_layout(&self, cx: &mut App) {
        let closed = (!self.left.open, !self.right.open, !self.bottom.open);
        let dock = self.terminal_dock;
        let axis = self.split_axis;
        UiState::update_later(cx, move |s| {
            (
                s.panels.left.collapsed,
                s.panels.right.collapsed,
                s.panels.bottom.collapsed,
            ) = closed;
            s.terminal_dock = dock;
            s.center_split_axis = axis;
        });
    }

    fn changed(&mut self, event: WorkspaceEvent, cx: &mut Context<Self>) {
        if event == WorkspaceEvent::LayoutChanged {
            self.save_layout(cx);
        }
        // Once per effect cycle: Mark All Viewed sets hundreds of marks in one, and each save
        // copies every tab and mark.
        if !self.snapshot_due {
            self.snapshot_due = true;
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = this.update(cx, |ws, cx| {
                    ws.snapshot_due = false;
                    ws.save_snapshot(cx);
                });
            });
        }
        cx.emit(event);
        cx.notify();
    }

    // MARK: Viewed marks

    /// The signature a file had when it was marked viewed, under `key` (`kind:path`).
    pub fn viewed(&self, key: &str) -> Option<&str> {
        self.viewed.get(key)
    }

    pub fn viewed_marks(&self) -> &ViewedMarks {
        &self.viewed
    }

    /// Marks a file viewed at its `signature`, or not (None). Saved with the worktree.
    pub fn set_viewed(
        &mut self,
        key: impl Into<String>,
        signature: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        match signature {
            Some(sig) => self.viewed.set(key, sig),
            None => {
                self.viewed.remove(&key);
            }
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn review_base(&self) -> Option<&str> {
        self.review.as_deref()
    }

    pub fn set_review_base(&mut self, base: Option<String>, cx: &mut Context<Self>) {
        self.review = base;
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    // MARK: Tabs

    pub fn tabs(&self) -> &Tabs<Tab> {
        &self.tabs
    }

    pub fn secondary_tabs(&self) -> &Tabs<Tab> {
        &self.secondary_tabs
    }

    /// Finds a tab in either Primary or Secondary.
    pub fn find_tab(&self, key: &str) -> Option<&TabEntry<Tab>> {
        self.tabs.get(key).or_else(|| self.secondary_tabs.get(key))
    }

    /// True if `key` is open in either Primary or Secondary.
    pub fn has_tab(&self, key: &str) -> bool {
        self.find_tab(key).is_some()
    }

    /// Every open tab across Primary and Secondary.
    pub fn all_tabs(&self) -> impl Iterator<Item = &TabEntry<Tab>> {
        self.tabs
            .tabs()
            .iter()
            .chain(self.secondary_tabs.tabs().iter())
    }

    pub fn has_secondary(&self) -> bool {
        !self.secondary_tabs.is_empty()
    }

    pub fn secondary_focus(&self) -> &FocusHandle {
        &self.secondary_focus
    }

    pub fn split_axis(&self) -> SplitAxis {
        self.split_axis
    }

    pub fn set_split_axis(&mut self, axis: SplitAxis, cx: &mut Context<Self>) {
        if self.split_axis != axis {
            self.split_axis = axis;
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
    }

    pub fn terminal_dock(&self) -> TerminalDock {
        self.terminal_dock
    }

    pub fn set_terminal_dock(&mut self, dock: TerminalDock, cx: &mut Context<Self>) {
        let was_open = self.bottom.open;
        let was_dock = self.terminal_dock;
        self.terminal_dock = dock;
        self.bottom.open = true;
        if was_dock != dock || !was_open {
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
    }

    /// Opens what `selection` shows, by its key: an open tab is shown (and kept when `preview`
    /// is false) and takes the fresher selection; else the opener registered for its kind builds
    /// the view. False when no opener knows the kind or it couldn't build one.
    pub fn open(
        &mut self,
        selection: Selection,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_at(selection, preview, None, window, cx)
    }

    /// Opens a popup's `selection` kept, right after its opener's tab `beside` and the popups
    /// that one opened before; closed while active, it hands back to `beside`.
    pub fn open_beside(
        &mut self,
        selection: Selection,
        beside: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_at(selection, false, Some(beside), window, cx)
    }

    fn open_at(
        &mut self,
        selection: Selection,
        preview: bool,
        beside: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key: SharedString = selection_key(&selection).into();
        if self.secondary_tabs.get(&key).is_some() {
            self.secondary_tabs
                .open(key.clone(), false, || unreachable!());
            self.secondary_tabs
                .set(&key, |tab| tab.selection = Some(selection));
            if self.leave_maximized() {
                self.changed(WorkspaceEvent::LayoutChanged, cx);
            }
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_secondary_active(window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return true;
        }
        if self.tabs.get(&key).is_some() {
            self.tabs.open(key.clone(), preview, || unreachable!());
            self.tabs.set(&key, |tab| tab.selection = Some(selection));
            if self.leave_maximized() {
                self.changed(WorkspaceEvent::LayoutChanged, cx);
            }
            self.shown_now(&key, window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return true;
        }
        // Popped out: that one comes forward, rather than a second editor of the same file.
        if let Some((popped, _)) = self.popped_out(&key, cx) {
            _ = popped.update(cx, |_, window, _| window.activate_window());
            return true;
        }
        let (ws, again, beside_again) = (cx.entity(), selection.clone(), beside.clone());
        if Self::sent_to_own_window(&ws.clone(), &selection, window, cx, move |window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_at(again, preview, beside_again, window, cx)
            });
        }) {
            return true;
        }
        let Some(open) = opener(selection.opener_kind(), cx) else {
            return false;
        };
        let Some(handle) = open(&selection, window, cx) else {
            return false;
        };
        let tab = || Tab {
            handle: Some(handle),
            selection: Some(selection),
        };
        match beside {
            Some(beside) => {
                self.keep_worked_in_preview(&key, cx);
                self.tabs.open_beside(key.clone(), beside, tab);
            }
            None => self.place(key.clone(), preview, tab, cx),
        }
        if self.leave_maximized() {
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
        self.shown_now(&key, window, cx);
        self.changed(WorkspaceEvent::TabsChanged, cx);
        true
    }

    /// `Tabs::open` for a key no tab has, except that the preview tab it would replace stays
    /// until `settle_preview` has looked at it.
    fn place(
        &mut self,
        key: SharedString,
        preview: bool,
        tab: impl FnOnce() -> Tab,
        cx: &mut Context<Self>,
    ) {
        self.keep_worked_in_preview(&key, cx);
        self.tabs.open_keeping(key, preview, tab);
    }

    /// Looks at the preview tab once this update is over, before anything is drawn. Not now: the
    /// preview may be the very tab asking for `new`, and gpui can't read a view being updated.
    fn keep_worked_in_preview(&mut self, new: &SharedString, cx: &mut Context<Self>) {
        let Some(old) = self.tabs.tabs().iter().rfind(|t| t.preview) else {
            return;
        };
        let (old, new) = (old.key.clone(), new.clone());
        cx.defer_weak(move |ws, cx| ws.settle_preview(&old, &new, cx));
    }

    /// A preview worked in stays, its typing kept on disk or not: replaced, it would go with
    /// its dot, and nothing else says the file is unsaved. Else `new`, when it's a preview too,
    /// takes its place.
    fn settle_preview(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(old).filter(|t| t.preview) else {
            return;
        };
        if tab.item.is_dirty(cx) {
            self.tabs.pin(old);
        } else if self.tabs.get(new).is_some_and(|t| t.preview)
            && self.tabs.active_key().is_none_or(|k| k.as_ref() != old)
        {
            self.tabs.take_place(new, old);
            self.shown.retain(|k| k.as_ref() != old);
        } else {
            return;
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    /// The tab showing `selection`, when one is open (in Primary or Secondary).
    pub fn tab_for(&self, selection: &Selection) -> Option<&TabEntry<Tab>> {
        self.find_tab(&selection_key(selection))
    }

    /// Changes what a tab under `key` saves as its selection (a page that moved to another address)
    /// without showing it or opening anything; its key stays.
    pub fn set_selection(
        &mut self,
        key: &SharedString,
        selection: Selection,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.get(key).is_some() {
            self.tabs.set(key, |tab| tab.selection = Some(selection));
        } else if self.secondary_tabs.get(key).is_some() {
            self.secondary_tabs
                .set(key, |tab| tab.selection = Some(selection));
        } else {
            self.select_popped_out(key, selection, cx);
            return;
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    fn select_popped_out(&self, key: &str, selection: Selection, cx: &mut Context<Self>) {
        let Some(popouts) = popouts(cx) else { return };
        let root = self.project_root(cx).map(Path::to_path_buf);
        let key = key.to_string();
        // After the update that asked: the tab's own, mostly.
        cx.defer(move |cx| (popouts.select)(&key, root.as_deref(), selection, cx));
    }

    /// Opens a center tab under `key` that no selection describes (it isn't saved or reopened),
    /// or shows it when it's open already, without building it again. `preview`: a single
    /// click's tab, which the next preview open replaces; false keeps it.
    pub fn open_tab<V: TabItem>(
        &mut self,
        key: impl Into<SharedString>,
        preview: bool,
        build: impl FnOnce(&mut Window, &mut Context<Self>) -> Entity<V>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        if self.secondary_tabs.get(&key).is_some() {
            self.secondary_tabs
                .open(key.clone(), false, || unreachable!());
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_secondary_active(window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return;
        }
        if self.tabs.get(&key).is_some() {
            self.tabs.open(key.clone(), preview, || unreachable!());
        } else {
            let handle = TabHandle::new(build(window, cx));
            let tab = || Tab {
                handle: Some(handle),
                selection: None,
            };
            self.place(key.clone(), preview, tab, cx);
        }
        self.shown_now(&key, window, cx);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    /// Opens a tab already built; an open `key` is shown and `item` dropped.
    pub fn open_item(
        &mut self,
        key: impl Into<SharedString>,
        preview: bool,
        item: impl Into<TabHandle>,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        let item = item.into();
        if self.secondary_tabs.get(&key).is_some() {
            self.secondary_tabs.open(key, false, || unreachable!());
            drop(item);
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return;
        }
        let tab = || Tab {
            handle: Some(item),
            selection: None,
        };
        if self.tabs.get(&key).is_some() {
            self.tabs.open(key, preview, tab);
        } else {
            self.place(key, preview, tab, cx);
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    /// A tab at the end, the active one left as it is (one an agent opened).
    pub fn add_tab(
        &mut self,
        key: impl Into<SharedString>,
        item: impl Into<TabHandle>,
        selection: Option<Selection>,
        cx: &mut Context<Self>,
    ) {
        let key = key.into();
        if self.has_tab(&key) {
            return;
        }
        let item = item.into();
        self.tabs.add(key, || Tab {
            handle: Some(item),
            selection,
        });
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn activate_tab(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.activate(key) {
            let key = SharedString::from(key.to_string());
            self.shown_now(&key, window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
        } else if self.secondary_tabs.activate(key) {
            let key = SharedString::from(key.to_string());
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_secondary_active(window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
        }
    }

    /// Shows the tab under `key`, focus staying where it is: the tab strip's arrow keys.
    pub fn show_tab(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.activate(key) {
            let key = SharedString::from(key.to_string());
            self.ensure_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
        }
    }

    /// The tab under `key` shows `selection` now, where it stands (a staged file's diff tab moves
    /// to the staged list): nothing goes to Reopen Closed Tab, a tab already open on `selection`
    /// takes this one in, and the view is built again when it's shown. False when `key` isn't
    /// open or has unsaved edits, which a new view would lose.
    pub fn retarget_tab(
        &mut self,
        key: &str,
        selection: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let in_secondary = self.tabs.get(key).is_none();
        let Some(tab) = self.find_tab(key) else {
            return false;
        };
        if tab.item.is_dirty(cx) {
            return false;
        }
        let new_key: SharedString = selection_key(&selection).into();
        if new_key.as_ref() == key {
            if in_secondary {
                self.secondary_tabs
                    .set(key, |tab| tab.selection = Some(selection));
            } else {
                self.tabs.set(key, |tab| tab.selection = Some(selection));
            }
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return true;
        }
        let had_focus = tab
            .item
            .focus_handle(cx)
            .is_some_and(|f| f.contains_focused(window, cx));
        // Target already open in the opposite pane: fold this tab into it so keys stay unique.
        if in_secondary && self.tabs.get(&new_key).is_some() {
            let was_active =
                self.secondary_tabs.active_key().map(SharedString::as_ref) == Some(key);
            let app: &App = cx;
            let _old = self.secondary_tabs.take(key, |t| t.hidden(app));
            self.shown.retain(|k| k.as_ref() != key);
            self.tabs
                .set(&new_key, |tab| tab.selection = Some(selection));
            if was_active {
                self.tabs.activate(&new_key);
                self.ensure_built(&new_key, window, cx);
                self.note_shown(&new_key, cx);
                if had_focus
                    && let Some(f) = self.tabs.active().and_then(|t| t.item.focus_handle(cx))
                {
                    f.focus(window, cx);
                }
            }
            if !self.has_secondary() {
                self.changed(WorkspaceEvent::LayoutChanged, cx);
            }
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return true;
        }
        if !in_secondary && self.secondary_tabs.get(&new_key).is_some() {
            let was_active = self.tabs.active_key().map(SharedString::as_ref) == Some(key);
            let app: &App = cx;
            let _old = self.tabs.take(key, |t| t.hidden(app));
            self.shown.retain(|k| k.as_ref() != key);
            self.secondary_tabs
                .set(&new_key, |tab| tab.selection = Some(selection));
            if was_active {
                self.secondary_tabs.activate(&new_key);
                self.ensure_secondary_built(&new_key, window, cx);
                self.note_shown(&new_key, cx);
                if had_focus
                    && let Some(f) = self
                        .secondary_tabs
                        .active()
                        .and_then(|t| t.item.focus_handle(cx))
                {
                    f.focus(window, cx);
                }
            }
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return true;
        }
        // Dropped once the new view is focused, so focus has somewhere to go.
        let _old = if in_secondary {
            self.secondary_tabs.replace(key, new_key.clone(), || Tab {
                handle: None,
                selection: Some(selection),
            })
        } else {
            self.tabs.replace(key, new_key.clone(), || Tab {
                handle: None,
                selection: Some(selection),
            })
        };
        self.shown.retain(|k| k.as_ref() != key);
        if in_secondary {
            if self.secondary_tabs.active_key() == Some(&new_key) {
                self.ensure_secondary_built(&new_key, window, cx);
                self.note_shown(&new_key, cx);
                if had_focus
                    && let Some(f) = self
                        .secondary_tabs
                        .active()
                        .and_then(|t| t.item.focus_handle(cx))
                {
                    f.focus(window, cx);
                }
            }
        } else if self.tabs.active_key() == Some(&new_key) {
            self.ensure_built(&new_key, window, cx);
            self.note_shown(&new_key, cx);
            if had_focus && let Some(f) = self.tabs.active().and_then(|t| t.item.focus_handle(cx)) {
                f.focus(window, cx);
            }
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
        true
    }

    /// The tab under `key` stands for `selection` now and keeps its view, typing and all (its
    /// file was renamed). False when `key` isn't open or another tab is open on `selection`.
    /// Not `retarget_tab`: that one builds a new view, and unsaved typing must survive here.
    pub fn rename_tab(&mut self, key: &str, selection: Selection, cx: &mut Context<Self>) -> bool {
        let new_key: SharedString = selection_key(&selection).into();
        let in_secondary = self.tabs.get(key).is_none();
        let Some(tab) = self.find_tab(key) else {
            if self.popped_out(key, cx).is_none() || self.has_tab(&new_key) {
                return false;
            }
            self.select_popped_out(key, selection, cx);
            return true;
        };
        if new_key.as_ref() != key && self.has_tab(&new_key) {
            return false;
        }
        let handle = tab.item.handle.clone();
        if in_secondary {
            self.secondary_tabs.replace(key, new_key.clone(), || Tab {
                handle,
                selection: Some(selection),
            });
        } else {
            self.tabs.replace(key, new_key.clone(), || Tab {
                handle,
                selection: Some(selection),
            });
        }
        for k in self.shown.iter_mut().filter(|k| k.as_ref() == key) {
            *k = new_key.clone();
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
        true
    }

    /// Keeps a preview tab (it was typed into, or double-clicked).
    pub fn pin_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        self.tabs.pin(key);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    /// The active tab is shown: its view is built if it has none, it goes first among the
    /// shown, and views past LIVE_TABS that can be built again are let go.
    fn shown_now(&mut self, key: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_built(key, window, cx);
        self.note_shown(key, cx);
        self.focus_active_tab(window, cx);
    }

    /// Puts `key` first among the shown and lets go of views past LIVE_TABS that can be built
    /// again, across both Primary and Secondary (never evicting either pane's active tab).
    fn note_shown(&mut self, key: &SharedString, cx: &mut Context<Self>) {
        if self.shown.first() == Some(key) {
            return;
        }
        self.shown.retain(|k| k != key);
        self.shown.insert(0, key.clone());
        // After this update: the tab to let go may be the one that asked for this.
        if self.shown.len() > LIVE_TABS {
            cx.defer_weak(Self::release_views);
        }
    }

    fn release_views(&mut self, cx: &mut Context<Self>) {
        let primary_active = self.tabs.active_key().cloned();
        let secondary_active = self.secondary_tabs.active_key().cloned();
        let app: &App = cx;
        let release: Vec<SharedString> = self
            .shown
            .iter()
            .skip(LIVE_TABS)
            .filter(|k| {
                primary_active.as_ref() != Some(*k)
                    && secondary_active.as_ref() != Some(*k)
                    && self
                        .find_tab(k)
                        .is_some_and(|t| t.item.selection.is_some() && !t.item.is_dirty(app))
            })
            .cloned()
            .collect();
        for k in &release {
            if self.tabs.get(k).is_some() {
                self.tabs.set(k, |tab| tab.handle = None);
            } else {
                self.secondary_tabs.set(k, |tab| tab.handle = None);
            }
        }
        self.shown.retain(|k| {
            !release.contains(k)
                && (self.tabs.get(k).is_some() || self.secondary_tabs.get(k).is_some())
        });
    }

    /// Builds the view of the tab under `key` from its selection, when it has none.
    pub fn ensure_built(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(key) else {
            return;
        };
        if tab.item.handle.is_some() {
            return;
        }
        let Some(selection) = tab.item.selection.clone() else {
            return;
        };
        let Some(open) = opener(selection.opener_kind(), cx) else {
            return;
        };
        if let Some(handle) = open(&selection, window, cx) {
            self.tabs.set(key, |tab| tab.handle = Some(handle));
        }
    }

    /// The active tab's view, built now if it was let go or restored.
    pub fn active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyView> {
        let key = self.tabs.active_key()?.clone();
        self.ensure_built(&key, window, cx);
        // Shown now, however it became active (a close handing over, a restore).
        self.note_shown(&key, cx);
        self.tabs.get(&key)?.item.view()
    }

    fn ensure_secondary_built(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.secondary_tabs.get(key) else {
            return;
        };
        if tab.item.handle.is_some() {
            return;
        }
        let Some(selection) = tab.item.selection.clone() else {
            return;
        };
        let Some(open) = opener(selection.opener_kind(), cx) else {
            return;
        };
        if let Some(handle) = open(&selection, window, cx) {
            self.secondary_tabs
                .set(key, |tab| tab.handle = Some(handle));
        }
    }

    /// The secondary split pane's active view, built lazily if restored.
    pub fn secondary_active_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyView> {
        let key = self.secondary_tabs.active_key()?.clone();
        self.ensure_secondary_built(&key, window, cx);
        self.note_shown(&key, cx);
        self.secondary_tabs.get(&key)?.item.view()
    }

    fn focus_primary_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_tab_soon(false, window, cx);
    }

    fn focus_secondary_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_tab_soon(true, window, cx);
    }

    /// Focus goes into a pane's active tab once this update is over: that view may be the one
    /// being updated, which gpui can't read. Until then the pane itself holds focus, so a caller
    /// that focuses something else meanwhile keeps it.
    fn focus_tab_soon(&self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pane = if secondary {
            self.secondary_focus.clone()
        } else {
            self.center_focus.clone()
        };
        pane.focus(window, cx);
        cx.defer_in(window, move |ws, window, cx| {
            if !pane.is_focused(window) {
                return;
            }
            let tabs = if secondary {
                &ws.secondary_tabs
            } else {
                &ws.tabs
            };
            if let Some(handle) = tabs.active().and_then(|t| t.item.focus_handle(cx)) {
                handle.focus(window, cx);
            }
        });
    }

    /// Extracts a live tab from either Primary or Secondary without dropping its view (used for
    /// moving between split panes and popping out to a separate window).
    pub fn take_tab(&mut self, key: &str, cx: &mut Context<Self>) -> Option<(SharedString, Tab)> {
        let app: &App = cx;
        let hidden = |t: &Tab| t.hidden(app);
        let had_secondary = self.has_secondary();
        let entry = self
            .tabs
            .take(key, hidden)
            .or_else(|| self.secondary_tabs.take(key, hidden))?;
        self.shown.retain(|k| k != &entry.key);
        if had_secondary != self.has_secondary() {
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
        Some((entry.key, entry.item))
    }

    /// Docks a live tab (from a pop-out window or another split) into Primary or Secondary
    /// without reloading or rebuilding its view.
    pub fn dock_tab(
        &mut self,
        key: SharedString,
        tab: Tab,
        to_secondary: Option<SplitAxis>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock_tab_at(key, tab, to_secondary, None, window, cx);
    }

    /// Docks a live tab back into Primary or Secondary at an optional `index` (appends if `None`).
    pub fn dock_tab_at(
        &mut self,
        key: SharedString,
        tab: Tab,
        to_secondary: Option<SplitAxis>,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = TabEntry {
            key: key.clone(),
            preview: false,
            opener: None,
            item: tab,
        };
        if self.leave_maximized() {
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
        if let Some(axis) = to_secondary {
            if self.tabs.get(&key).is_some() {
                let app: &App = cx;
                drop(self.tabs.take(&key, |t| t.hidden(app)));
            }
            self.split_axis = axis;
            match index {
                Some(at) => self.secondary_tabs.insert_entry(at, entry),
                None => self.secondary_tabs.push_entry(entry),
            }
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_secondary_active(window, cx);
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        } else {
            let had_secondary = self.has_secondary();
            if self.secondary_tabs.get(&key).is_some() {
                let app: &App = cx;
                drop(self.secondary_tabs.take(&key, |t| t.hidden(app)));
            }
            match index {
                Some(at) => self.tabs.insert_entry(at, entry),
                None => self.tabs.push_entry(entry),
            }
            self.ensure_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_primary_active(window, cx);
            if had_secondary != self.has_secondary() {
                self.changed(WorkspaceEvent::LayoutChanged, cx);
            }
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    /// Moves the live tab under `key` into the secondary split pane (preserving its view & state).
    pub fn move_tab_to_secondary(
        &mut self,
        key: &str,
        axis: Option<SplitAxis>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.move_tab_to_secondary_at(key, axis, None, window, cx)
    }

    /// Moves the live tab under `key` into Secondary at `index` (or appends when `None`).
    pub fn move_tab_to_secondary_at(
        &mut self,
        key: &str,
        axis: Option<SplitAxis>,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(axis) = axis {
            self.split_axis = axis;
        }
        if self.secondary_tabs.get(key).is_some() {
            let key = SharedString::from(key.to_string());
            if let Some(to) = index
                && let Some(from) = self.secondary_tabs.position(&key)
            {
                let clamped = to.min(self.secondary_tabs.len().saturating_sub(1));
                self.secondary_tabs.move_tab(from, clamped);
            }
            self.secondary_tabs.activate(&key);
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_secondary_active(window, cx);
            self.changed(WorkspaceEvent::LayoutChanged, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return true;
        }
        let app: &App = cx;
        let Some(entry) = self.tabs.take(key, |t| t.hidden(app)) else {
            return false;
        };
        let moved_key = entry.key.clone();
        if self.leave_maximized() {
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
        match index {
            Some(at) => self.secondary_tabs.insert_entry(at, entry),
            None => self.secondary_tabs.push_entry(entry),
        }
        self.ensure_secondary_built(&moved_key, window, cx);
        self.note_shown(&moved_key, cx);
        self.focus_secondary_active(window, cx);
        self.changed(WorkspaceEvent::LayoutChanged, cx);
        self.changed(WorkspaceEvent::TabsChanged, cx);
        true
    }

    /// Splits `key` along `axis`. When `place_first` is true (dropped on the Left or Top edge),
    /// swaps Primary and Secondary so the dragged tab lands on the Left/Top side.
    pub fn split_tab_to_side(
        &mut self,
        key: &str,
        axis: SplitAxis,
        place_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.move_tab_to_secondary(key, Some(axis), window, cx) {
            return false;
        }
        if place_first && !self.tabs.is_empty() && self.has_secondary() {
            self.swap_center_panes(window, cx);
        }
        true
    }

    /// Moves the live tab under `key` from Secondary back into Primary (collapsing the split if
    /// Secondary becomes empty).
    pub fn move_tab_to_primary(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.move_tab_to_primary_at(key, None, window, cx)
    }

    /// Moves the live tab under `key` from Secondary into Primary at `index` (or appends when `None`).
    pub fn move_tab_to_primary_at(
        &mut self,
        key: &str,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.get(key).is_some() {
            let mut moved = false;
            if let Some(to) = index
                && let Some(from) = self.tabs.position(key)
            {
                let clamped = to.min(self.tabs.len().saturating_sub(1));
                if from != clamped {
                    self.tabs.move_tab(from, clamped);
                    moved = true;
                }
            }
            self.activate_tab(key, window, cx);
            if moved {
                self.changed(WorkspaceEvent::TabsChanged, cx);
            }
            return true;
        }
        let app: &App = cx;
        let Some(entry) = self.secondary_tabs.take(key, |t| t.hidden(app)) else {
            return false;
        };
        let moved_key = entry.key.clone();
        match index {
            Some(at) => self.tabs.insert_entry(at, entry),
            None => self.tabs.push_entry(entry),
        }
        self.ensure_built(&moved_key, window, cx);
        self.note_shown(&moved_key, cx);
        self.focus_primary_active(window, cx);
        self.changed(WorkspaceEvent::LayoutChanged, cx);
        self.changed(WorkspaceEvent::TabsChanged, cx);
        true
    }

    /// Swaps the Primary and Secondary tab sets (and active tabs) in place without reloading.
    /// Does nothing unless both panes hold at least one tab.
    pub fn swap_center_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() || !self.has_secondary() {
            return;
        }
        std::mem::swap(&mut self.tabs, &mut self.secondary_tabs);
        if let Some(key) = self.secondary_tabs.active_key().cloned() {
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
        }
        if let Some(key) = self.tabs.active_key().cloned() {
            self.ensure_built(&key, window, cx);
            self.note_shown(&key, cx);
        }
        self.focus_primary_active(window, cx);
        self.changed(WorkspaceEvent::LayoutChanged, cx);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    /// Moves every tab in Secondary back into Primary and collapses the split.
    pub fn move_all_secondary_to_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys: Vec<SharedString> = self
            .secondary_tabs
            .tabs()
            .iter()
            .map(|t| t.key.clone())
            .collect();
        let active = self.secondary_tabs.active_key().cloned();
        for key in keys {
            let app: &App = cx;
            if let Some(entry) = self.secondary_tabs.take(&key, |t| t.hidden(app)) {
                self.tabs.push_entry(entry);
            }
        }
        if let Some(active) = active {
            self.tabs.activate(&active);
            self.ensure_built(&active, window, cx);
            self.note_shown(&active, cx);
            self.focus_primary_active(window, cx);
        }
        self.changed(WorkspaceEvent::LayoutChanged, cx);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn activate_secondary_tab(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.secondary_tabs.activate(key) {
            let key = SharedString::from(key.to_string());
            self.ensure_secondary_built(&key, window, cx);
            self.note_shown(&key, cx);
            self.focus_secondary_active(window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
        }
    }

    pub fn move_secondary_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.secondary_tabs.move_tab(from, to);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn close_secondary_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        self.close_tabs(&[SharedString::from(key.to_string())], cx);
    }

    /// Closes `keys`. Non-closable tabs are skipped; tabs with unsaved edits stay open when a
    /// close guard is set: it's handed them to ask about, and closes them with `force_close_tabs`.
    /// Once this update is over, as every close: a tab may be closing itself, and gpui can't read
    /// a view while it's being updated.
    pub fn close_tabs(&mut self, keys: &[SharedString], cx: &mut Context<Self>) {
        let keys = keys.to_vec();
        cx.defer_weak(move |ws, cx| ws.close_tabs_now(&keys, cx));
    }

    fn close_tabs_now(&mut self, keys: &[SharedString], cx: &mut Context<Self>) {
        let app: &App = cx;
        let keys: Vec<SharedString> = keys
            .iter()
            .filter(|k| self.find_tab(k).is_some_and(|t| t.item.closable(app)))
            .cloned()
            .collect();
        if keys.is_empty() {
            return;
        }
        let guard = cx
            .try_global::<CloseGuardGlobal>()
            .and_then(|g| g.0.clone());
        if let Some(guard) = guard {
            let app: &App = cx;
            let dirty: Vec<SharedString> = keys
                .iter()
                .filter(|k| self.find_tab(k).is_some_and(|t| t.item.is_dirty(app)))
                .cloned()
                .collect();
            if !dirty.is_empty() {
                let clean: Vec<SharedString> = keys
                    .iter()
                    .filter(|k| !dirty.contains(k))
                    .cloned()
                    .collect();
                let weak = cx.weak_entity();
                cx.defer(move |cx| guard(dirty, weak, cx));
                if !clean.is_empty() {
                    self.force_close_tabs(&clean, cx);
                }
                return;
            }
        }
        self.force_close_tabs(&keys, cx);
    }

    /// The tabs under `keys` with unsaved edits, for a switch or a close that needs to ask first.
    pub fn dirty_tabs(&self, cx: &App) -> Vec<SharedString> {
        self.tabs
            .tabs()
            .iter()
            .chain(self.secondary_tabs.tabs().iter())
            .filter(|t| t.item.is_dirty(cx))
            .map(|t| t.key.clone())
            .collect()
    }

    /// Closes `keys` whatever they hold: for a close guard once it asked, or after saving.
    /// At once, unlike `close_tabs`: what asked saves or quits right after. Not for a tab's own
    /// handler.
    pub fn force_close_tabs(&mut self, keys: &[SharedString], cx: &mut Context<Self>) {
        let app: &App = cx;
        let mut again = Vec::new();
        let mut once = Vec::new();
        for t in self
            .tabs
            .tabs()
            .iter()
            .chain(self.secondary_tabs.tabs().iter())
            .filter(|t| keys.contains(&t.key))
        {
            let reopenable = t.item.selection.is_some()
                && t.item.handle.as_ref().is_none_or(|h| h.reopenable(app));
            if reopenable {
                again.push(t.key.clone())
            } else {
                once.push(t.key.clone())
            }
        }
        let kept: Vec<(SharedString, Selection)> = again
            .iter()
            .filter_map(|k| {
                let tab = self.tabs.get(k).or_else(|| self.secondary_tabs.get(k))?;
                Some((k.clone(), tab.item.selection.clone()?))
            })
            .collect();
        let sec_reopen: Vec<SharedString> = again
            .iter()
            .filter(|k| self.secondary_tabs.get(k).is_some())
            .cloned()
            .collect();
        // The views go here: nothing keeps a closed tab's entity.
        let hidden = |t: &Tab| t.hidden(app);
        drop(self.tabs.close(&again, true, hidden));
        drop(self.tabs.close(&once, false, hidden));
        drop(self.secondary_tabs.close(&again, false, hidden));
        drop(self.secondary_tabs.close(&once, false, hidden));
        for key in sec_reopen.into_iter().rev() {
            self.tabs.push_closed(key, usize::MAX);
        }
        self.closed.retain(|(k, _)| !keys.contains(k));
        self.closed.extend(kept);
        let overflow = self.closed.len().saturating_sub(CLOSED_KEPT);
        self.closed.drain(..overflow);
        self.shown.retain(|k| !keys.contains(k));
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn close_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        self.close_tabs(&[SharedString::from(key.to_string())], cx);
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.tabs.active_key().cloned() else {
            return;
        };
        cx.defer_weak(move |ws, cx| {
            let app: &App = cx;
            if ws.tabs.get(&key).is_some_and(|t| !t.item.hidden(app)) {
                ws.close_tabs_now(&[key], cx);
            }
        });
    }

    /// Close Others, to the Left, to the Right, All, around the active tab (visible, closable tabs
    /// only — hidden agent tabs stay untouched).
    pub fn close_group(&mut self, which: TabGroup, cx: &mut Context<Self>) {
        cx.defer_weak(move |ws, cx| ws.close_group_now(which, cx));
    }

    fn close_group_now(&mut self, which: TabGroup, cx: &mut Context<Self>) {
        let app: &App = cx;
        let keys = match which {
            TabGroup::All => self
                .tabs
                .tabs()
                .iter()
                .filter(|t| !t.item.hidden(app) && t.item.closable(app))
                .map(|t| t.key.clone())
                .collect(),
            _ => {
                let Some(at) = self.tabs.active_index() else {
                    return;
                };
                if self.tabs.tabs()[at].item.hidden(app) {
                    return;
                }
                self.tabs
                    .group_matching(at, which, |t| !t.hidden(app) && t.closable(app))
            }
        };
        self.close_tabs_now(&keys, cx);
    }

    pub fn can_reopen_tab(&self) -> bool {
        self.tabs.can_reopen() && !self.closed.is_empty()
    }

    /// Opens the last closed tab again where it was, from what it showed.
    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(closed) = self.tabs.take_reopen() {
            let Some(at) = self.closed.iter().rposition(|(k, _)| *k == closed.key) else {
                continue;
            };
            let (key, selection) = self.closed.remove(at);
            if self.has_tab(&key) {
                self.activate_tab(&key, window, cx);
                return;
            }
            let Some(open) = opener(selection.opener_kind(), cx) else {
                continue;
            };
            let Some(handle) = open(&selection, window, cx) else {
                continue;
            };
            self.tabs.insert(
                closed.index,
                key.clone(),
                Tab {
                    handle: Some(handle),
                    selection: Some(selection),
                },
            );
            self.shown_now(&key, window, cx);
            self.changed(WorkspaceEvent::TabsChanged, cx);
            return;
        }
    }

    pub fn step_tab(&mut self, dir: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.step(dir);
        self.after_switch(window, cx);
    }

    pub fn go_to_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.go_to(index);
        self.after_switch(window, cx);
    }

    pub fn go_to_last_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.go_to_last();
        self.after_switch(window, cx);
    }

    fn after_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.tabs.active_key().cloned() {
            self.shown_now(&key, window, cx);
        }
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.tabs.move_tab(from, to);
        self.changed(WorkspaceEvent::TabsChanged, cx);
    }

    pub fn move_active_tab(&mut self, dir: isize, cx: &mut Context<Self>) {
        let app: &App = cx;
        if self.tabs.move_active_visible(dir, |t| t.hidden(app)) {
            self.changed(WorkspaceEvent::TabsChanged, cx);
        }
    }

    fn focus_active_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.center_focus.contains_focused(window, cx) {
            self.focus_primary_active(window, cx);
        }
    }

    // MARK: Panels

    fn side(&self, slot: Slot) -> &SideState {
        match slot {
            Slot::Left => &self.left,
            Slot::Right => &self.right,
            Slot::Bottom => &self.bottom,
        }
    }

    fn side_mut(&mut self, slot: Slot) -> &mut SideState {
        match slot {
            Slot::Left => &mut self.left,
            Slot::Right => &mut self.right,
            Slot::Bottom => &mut self.bottom,
        }
    }

    pub fn is_open(&self, slot: Slot) -> bool {
        self.side(slot).open
    }

    /// The panel the slot shows, by id; the slot's first when none was picked.
    pub fn active_panel(&self, slot: Slot, cx: &App) -> Option<&'static str> {
        self.side(slot)
            .active
            .or_else(|| Registry::get(cx).panels(slot).first().map(|p| p.id))
    }

    /// The focus handle the app tracks on a slot's container, for F6 and focus commands.
    pub fn slot_focus(&self, slot: Slot) -> &FocusHandle {
        &self.side(slot).focus
    }

    pub fn center_focus(&self) -> &FocusHandle {
        &self.center_focus
    }

    pub fn set_open(&mut self, slot: Slot, open: bool, cx: &mut Context<Self>) {
        if slot != Slot::Bottom && self.terminal_maximized() {
            if self.set_maximized_side(slot, open) {
                self.changed(WorkspaceEvent::LayoutChanged, cx);
            }
            return;
        }
        if self.side(slot).open != open {
            self.side_mut(slot).open = open;
            if slot == Slot::Bottom && !open {
                self.bottom_maximized = false;
                self.maximized_left = false;
                self.maximized_right = false;
            }
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
    }

    pub fn toggle(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let open = !self.is_shown(slot);
        self.set_open(slot, open, cx);
    }

    /// Shows a panel by id: its slot opens and switches to it.
    pub fn show_panel(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(spec) = Registry::get(cx).panel(id).cloned() else {
            return;
        };
        if spec.slot != Slot::Bottom && self.terminal_maximized() {
            self.set_maximized_side(spec.slot, true);
            self.side_mut(spec.slot).active = Some(spec.id);
        } else {
            let side = self.side_mut(spec.slot);
            side.open = true;
            side.active = Some(spec.id);
        }
        if spec.slot == Slot::Left {
            cx.emit(LeftPanelAsked);
        }
        self.changed(WorkspaceEvent::LayoutChanged, cx);
    }

    /// A panel's view, built the first time it's asked for, outside the workspace's update: a
    /// panel's constructor may read the workspace, which panics during one. Views call this one.
    pub fn ensure_panel(
        workspace: &Entity<Self>,
        id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<PanelHandle> {
        let ws = workspace.read(cx);
        if let Some(panel) = ws.panels.get(id) {
            return Some(panel.clone());
        }
        let spec = Registry::get(cx).panel(id).cloned()?;
        if spec.per_project && !ws.builds_project_panels(cx) {
            return None;
        }
        // A per-window panel outlives projects: it reads the current one from the workspace, so
        // it never keeps one alive past a switch.
        let ctx = PanelContext {
            workspace: workspace.downgrade(),
            project: if spec.per_project {
                ws.project.clone()
            } else {
                None
            },
        };
        let panel = spec.build(&ctx, window, cx);
        workspace.update(cx, |ws, _| ws.panels.insert(spec.id, panel.clone()));
        Some(panel)
    }

    /// A panel's view, built inside the workspace's update. Test-only: a real panel's constructor
    /// reads the workspace, and building one here leased it twice (how ⌘T crashed). The app,
    /// examples and other crates' tests use `ensure_panel`.
    #[cfg(test)]
    pub fn panel(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PanelHandle> {
        if let Some(panel) = self.panels.get(id) {
            return Some(panel.clone());
        }
        let spec = Registry::get(cx).panel(id).cloned()?;
        if spec.per_project && !self.builds_project_panels(cx) {
            return None;
        }
        let ctx = PanelContext {
            workspace: cx.weak_entity(),
            project: if spec.per_project {
                self.project.clone()
            } else {
                None
            },
        };
        let panel = spec.build(&ctx, window, cx);
        self.panels.insert(spec.id, panel.clone());
        Some(panel)
    }

    /// Runs `f` on panel `id`, built if need be: now, or once the repo loading now is open, so a
    /// key pressed meanwhile still lands. Dropped when there's no panel to have.
    pub fn with_panel(
        workspace: &Entity<Self>,
        id: &'static str,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(PanelHandle, &mut Window, &mut App) + 'static,
    ) {
        if let Some(panel) = Self::ensure_panel(workspace, id, window, cx) {
            return f(panel, window, cx);
        }
        if !workspace.read(cx).project_loading(cx) {
            return;
        }
        let ws = workspace.downgrade();
        workspace.update(cx, |this, _| {
            this.after_load.push(Box::new(move |window, cx| {
                let panel = ws
                    .upgrade()
                    .and_then(|ws| Self::ensure_panel(&ws, id, window, cx));
                if let Some(panel) = panel {
                    f(panel, window, cx);
                }
            }))
        });
    }

    /// The panel's view if it was built; no building.
    pub fn built_panel(&self, id: &str) -> Option<&PanelHandle> {
        self.panels.get(id)
    }

    /// Opens a slot and moves focus into its panel.
    pub fn focus_slot(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        self.set_open(slot, true, cx);
        let id = self.active_panel(slot, cx);
        if let Some(id) = id.filter(|id| !self.panels.contains_key(id)) {
            // Built on the next frame, outside this update (ensure_panel), then focused. Till
            // then (a repo still loading) the slot holds focus, unless it went elsewhere since.
            let ws = cx.weak_entity();
            let slot_focus = self.side(slot).focus.clone();
            window.on_next_frame(move |window, cx| {
                let Some(ws) = ws.upgrade() else { return };
                slot_focus.focus(window, cx);
                Self::with_panel(&ws, id, window, cx, move |panel, window, cx| {
                    if let Some(f) = panel.focus_handle(cx)
                        && slot_focus.is_focused(window)
                    {
                        f.focus(window, cx);
                    }
                });
            });
            return;
        }
        let handle = id
            .and_then(|id| self.panels.get(id))
            .and_then(|p| p.focus_handle(cx))
            .unwrap_or_else(|| self.side(slot).focus.clone());
        handle.focus(window, cx);
    }

    /// Moves focus into the active tab (⌘E).
    pub fn focus_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_maximized() {
            self.changed(WorkspaceEvent::LayoutChanged, cx);
        }
        self.focus_primary_active(window, cx);
    }

    /// Focuses the active tab in the Secondary split (or the secondary region itself).
    pub fn focus_secondary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.secondary_tabs.active_key().cloned() {
            self.ensure_secondary_built(&key, window, cx);
        }
        self.focus_secondary_active(window, cx);
    }

    /// Which part holds focus now, in F6 order.
    pub fn focused_part(&self, window: &Window, cx: &App) -> Option<Part> {
        Part::ORDER.into_iter().find(|part| match part {
            Part::Center => self.center_focus.contains_focused(window, cx),
            Part::Secondary => self.secondary_focus.contains_focused(window, cx),
            Part::Slot(slot) => self.side(*slot).focus.contains_focused(window, cx),
        })
    }

    /// Notes where focus goes out of each part, for `focus_back`: a click away counts as much
    /// as a key. Once per window, by its view.
    pub fn watch_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parts = [
            self.center_focus.clone(),
            self.secondary_focus.clone(),
            self.left.focus.clone(),
            self.right.focus.clone(),
            self.bottom.focus.clone(),
        ];
        self._focus_watch = parts
            .into_iter()
            .zip([
                Part::Center,
                Part::Secondary,
                Part::Slot(Slot::Left),
                Part::Slot(Slot::Right),
                Part::Slot(Slot::Bottom),
            ])
            .map(|(handle, part)| {
                cx.on_focus_out(&handle, window, move |ws, e, _, _| {
                    if part == Part::Center {
                        ws.center_had_focus = false;
                    } else if part == Part::Secondary {
                        ws.secondary_had_focus = false;
                    }
                    ws.note_focus(e.blurred, Some(part))
                })
            })
            .collect();
        let center = self.center_focus.clone();
        let secondary = self.secondary_focus.clone();
        self._focus_watch.extend([
            cx.on_focus_in(&center, window, |ws, _, _| ws.center_had_focus = true),
            cx.on_focus_in(&secondary, window, |ws, _, _| ws.secondary_had_focus = true),
            // WorkspaceView's render calls it too and, running first, normally acts; this covers
            // a frame where that view doesn't render. Both are needed.
            cx.on_focus_lost(window, |ws, window, cx| {
                ws.refocus_lost(window, cx);
            }),
        ]);
    }

    /// Nothing has focus as the view that had it closed (⌘W on the focused tab): from the center
    /// or secondary split, it goes on to the tab shown now so keys still reach it. False when it
    /// was elsewhere.
    pub fn refocus_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.terminal_maximized() {
            return false;
        }
        if self.secondary_had_focus {
            if self.has_secondary() {
                self.focus_secondary(window, cx);
                return true;
            }
            self.secondary_had_focus = false;
            self.focus_center(window, cx);
            return true;
        }
        if !self.center_had_focus {
            return false;
        }
        if let Some(key) = self.tabs.active_key().cloned() {
            self.ensure_built(&key, window, cx);
        }
        let tab = self.tabs.active().and_then(|t| t.item.focus_handle(cx));
        tab.unwrap_or_else(|| self.center_focus.clone())
            .focus(window, cx);
        true
    }

    fn note_focus(&mut self, handle: WeakFocusHandle, part: Option<Part>) {
        self.focus_trail
            .retain(|(h, _)| *h != handle && h.upgrade().is_some());
        self.focus_trail.insert(0, (handle, part));
        self.focus_trail.truncate(FOCUS_TRAIL);
    }

    /// A focus key's way in: where focus is now, for `focus_back`.
    pub fn remember_focus(&mut self, window: &Window, cx: &App) {
        if let Some(focused) = window.focused(cx) {
            let part = self.focused_part(window, cx);
            self.note_focus(focused.downgrade(), part);
        }
    }

    /// A focus key pressed again: focus goes back where it came from, the latest place it was
    /// out of `leaving` and not where it is now. That place closed or hidden meanwhile: the code
    /// view, then the terminal.
    pub fn focus_back(
        &mut self,
        leaving: Option<Part>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let came_from = self.focus_trail.iter().find(|(h, part)| {
            leaving.is_none_or(|l| *part != Some(l))
                && !h.upgrade().is_some_and(|h| h.contains_focused(window, cx))
        });
        let back = came_from.and_then(|(h, _)| h.upgrade()).filter(|h| {
            self.drawn_part(h, window)
                .is_some_and(|p| Some(p) != leaving)
        });
        let tab = self.tabs.active().and_then(|t| t.item.focus_handle(cx));
        match back {
            Some(handle) => handle.focus(window, cx),
            None if (self.terminal_maximized() || tab.is_none())
                && leaving != Some(Part::Slot(Slot::Bottom))
                && self.is_shown(Slot::Bottom) =>
            {
                self.focus_slot(Slot::Bottom, window, cx)
            }
            None => self.focus_center(window, cx),
        }
    }

    /// The shown part `handle` was drawn in last frame; None outside every part or not drawn.
    /// A part's own handle counts as inside it whether drawn or not: hence the shown check.
    fn drawn_part(&self, handle: &FocusHandle, window: &Window) -> Option<Part> {
        Part::ORDER.into_iter().find(|part| match part {
            Part::Center => {
                !self.terminal_maximized() && self.center_focus.contains(handle, window)
            }
            Part::Secondary => {
                !self.terminal_maximized()
                    && self.has_secondary()
                    && self.secondary_focus.contains(handle, window)
            }
            Part::Slot(slot) => {
                self.is_shown(*slot) && self.side(*slot).focus.contains(handle, window)
            }
        })
    }

    /// A focus shortcut that toggles: pressed from `inside` its target, focus goes back
    /// (`focus_back`, past `leaving`) and false; else focus is remembered and true, for the
    /// caller to move it in.
    pub fn toggle_focus(
        &mut self,
        inside: bool,
        leaving: Option<Part>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if inside {
            self.focus_back(leaving, window, cx);
        } else {
            self.remember_focus(window, cx);
        }
        !inside
    }

    /// A panel's focus key (⌘0, ⇧⌘E, ⌃`, ⌃⇧G): into `slot`, showing it, on panel `id` when
    /// given; pressed with focus already there, back where it came from, the panel left open.
    /// From another of the slot's tabs it switches to `id` and stays. True when focus went in.
    pub fn focus_panel(
        &mut self,
        slot: Slot,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let part = Part::Slot(slot);
        let inside = self.focused_part(window, cx) == Some(part);
        let other_tab = inside && id.is_some_and(|id| self.active_panel(slot, cx) != Some(id));
        if !other_tab && !self.toggle_focus(inside, Some(part), window, cx) {
            return false;
        }
        if let Some(id) = id {
            self.show_panel(id, cx);
        }
        self.focus_slot(slot, window, cx);
        true
    }

    /// A panel's show/hide key (⌘B, ⌘E, ⌘J): hidden, it shows and focus stays where it is,
    /// unless nothing has it; shown, it hides, and focus in it goes back where it came from.
    pub fn toggle_shown(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_shown(slot) {
            return self.hide(slot, window, cx);
        }
        if self.focused_part(window, cx).is_none() {
            return self.focus_slot(slot, window, cx);
        }
        self.set_open(slot, true, cx);
    }

    /// Hides a panel; focus in it goes back where it came from rather than out of every part.
    pub fn hide(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        let had = self.side(slot).focus.contains_focused(window, cx);
        self.set_open(slot, false, cx);
        if had {
            self.focus_back(Some(Part::Slot(slot)), window, cx);
        }
    }

    /// F6 and ⇧F6: the next open part after the focused one, wrapping.
    pub fn focus_next_part(&mut self, dir: isize, window: &mut Window, cx: &mut Context<Self>) {
        let order = Part::ORDER;
        let at = self
            .focused_part(window, cx)
            .and_then(|p| order.iter().position(|o| *o == p))
            .unwrap_or(1);
        for step in 1..=order.len() as isize {
            let next = order[(at as isize + dir * step).rem_euclid(order.len() as isize) as usize];
            match next {
                Part::Center if !self.terminal_maximized() => return self.focus_center(window, cx),
                Part::Secondary if !self.terminal_maximized() && self.has_secondary() => {
                    return self.focus_secondary(window, cx);
                }
                Part::Slot(slot) if self.is_shown(slot) => {
                    return self.focus_slot(slot, window, cx);
                }
                _ => {}
            }
        }
    }

    pub fn terminal_maximized(&self) -> bool {
        self.bottom_maximized && self.bottom.open
    }

    fn maximized_side(&self, slot: Slot) -> bool {
        match slot {
            Slot::Left => self.maximized_left,
            Slot::Right => self.maximized_right,
            Slot::Bottom => false,
        }
    }

    fn set_maximized_side(&mut self, slot: Slot, open: bool) -> bool {
        let flag = match slot {
            Slot::Left => &mut self.maximized_left,
            Slot::Right => &mut self.maximized_right,
            Slot::Bottom => return false,
        };
        let changed = *flag != open;
        *flag = open;
        changed
    }

    /// Open and on screen: while maximized, only side panels explicitly toggled open alongside the
    /// full-height terminal are shown.
    pub fn is_shown(&self, slot: Slot) -> bool {
        match slot {
            Slot::Bottom => self.bottom.open,
            _ if self.terminal_maximized() => self.maximized_side(slot),
            _ => self.is_open(slot),
        }
    }

    /// Leaves maximized terminal mode so the center (code view) is visible again. Any side panel
    /// opened beside the maximized terminal stays open in the restored layout.
    fn leave_maximized(&mut self) -> bool {
        if !self.terminal_maximized() {
            return false;
        }
        self.bottom_maximized = false;
        if self.maximized_left {
            self.left.open = true;
            self.maximized_left = false;
        }
        if self.maximized_right {
            self.right.open = true;
            self.maximized_right = false;
        }
        true
    }

    pub fn set_terminal_maximized(&mut self, maximized: bool, cx: &mut Context<Self>) {
        self.bottom_maximized = maximized;
        self.maximized_left = false;
        self.maximized_right = false;
        if maximized {
            self.bottom.open = true;
        }
        self.changed(WorkspaceEvent::LayoutChanged, cx);
    }

    // MARK: Toasts

    /// Shows a toast in this workspace's window at its next frame; needs no window to call.
    pub fn toast(&mut self, toast: Toast, cx: &mut Context<Self>) {
        self.toasts.push(toast);
        cx.notify();
    }

    /// For the app's view, which shows them.
    pub fn take_toasts(&mut self) -> Vec<Toast> {
        std::mem::take(&mut self.toasts)
    }
}

/// A part of the workspace focus moves between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Center,
    Secondary,
    Slot(Slot),
}

impl Part {
    /// F6 order: git, primary center, secondary split (when open), explorer, terminal.
    pub const ORDER: [Part; 5] = [
        Part::Slot(Slot::Left),
        Part::Center,
        Part::Secondary,
        Part::Slot(Slot::Right),
        Part::Slot(Slot::Bottom),
    ];
}

trait DeferWeak {
    /// Runs `f` on the workspace once the current update is over, when no view is being updated.
    fn defer_weak(&mut self, f: impl FnOnce(&mut Workspace, &mut Context<Workspace>) + 'static);
}

impl DeferWeak for Context<'_, Workspace> {
    fn defer_weak(&mut self, f: impl FnOnce(&mut Workspace, &mut Context<Workspace>) + 'static) {
        let this = self.weak_entity();
        self.defer(move |cx| {
            _ = this.update(cx, f);
        });
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.default_global::<Registry>();
    cx.default_global::<Windows>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{IntoElement, Render, TestAppContext, VisualTestContext, div};

    struct Doc;
    impl Render for Doc {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for Doc {
        fn tab_title(&self, _: &App) -> SharedString {
            "doc".into()
        }
    }

    /// Keeps what it was built with, as a real panel does.
    struct Side(#[allow(dead_code)] PanelContext);
    impl Render for Side {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl Panel for Side {}

    struct Host(Entity<Workspace>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn setup(cx: &mut TestAppContext) {
        crate::test_support::config_dir("workspace-test");
        cx.update(|cx| {
            crate::settings::init(cx);
            crate::state::init(cx);
            init(cx);
            register_panel(
                cx,
                PanelSpec::new("side", Slot::Left, "Side", |ctx, _, cx| {
                    cx.new(|_| Side(ctx.clone()))
                }),
            );
            register_panel(
                cx,
                PanelSpec::new("term", Slot::Bottom, "Term", |ctx, _, cx| {
                    cx.new(|_| Side(ctx.clone()))
                })
                .per_window(),
            );
        });
    }

    #[gpui_kit::test]
    fn tabs_panels_and_projects_give_their_entities_back(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        // A per-window panel outlives projects; it must not keep one alive.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.panel("term", window, cx)));
        let snapshot = cx.update(|_, cx| cx.leak_detector_snapshot());
        for round in 0..6 {
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.open_project(
                        PathBuf::from(format!("/tmp/gitviber-project-{}", round % 2)),
                        window,
                        cx,
                    );
                    assert!(ws.panel("side", window, cx).is_some());
                    for i in 0..4 {
                        ws.open_tab(
                            format!("tab-{i}"),
                            i % 2 == 0,
                            |_, cx| cx.new(|_| Doc),
                            window,
                            cx,
                        );
                    }
                    ws.close_tab("tab-1", cx);
                    ws.close_group(TabGroup::All, cx);
                    ws.open_tab("kept", false, |_, cx| cx.new(|_| Doc), window, cx);
                })
            });
        }
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.close_project(cx)));
        cx.run_until_parked();
        cx.update(|_, cx| cx.assert_no_new_leaks(&snapshot));
    }

    #[gpui_kit::test]
    fn a_per_window_panel_lets_the_old_project_go(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let first = cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-a"), window, cx);
                ws.panel("term", window, cx);
                ws.panel("side", window, cx);
                let first = ws.project().unwrap().downgrade();
                ws.open_project(PathBuf::from("/tmp/gitviber-project-b"), window, cx);
                first
            })
        });
        cx.run_until_parked();
        first.assert_released();
    }

    #[gpui_kit::test]
    fn the_panels_come_back_as_left_through_projects_and_launches(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let open = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                [Slot::Left, Slot::Right, Slot::Bottom].map(|s| ws.is_open(s))
            })
        };
        // The terminal is hidden the first time.
        assert_eq!(open(&ws, cx), [true, true, false]);
        // Set before any repo is open, so with no tabs to be saved along.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_open(Slot::Left, false, cx);
                ws.set_open(Slot::Bottom, true, cx);
            });
            // The height the app gives it when it's first drawn.
            UiState::update_later(cx, |s| s.panels.bottom.size = Some(240.));
        });
        // Projects opened, a tab opened, a project closed: none of them shows or hides a panel.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-p"), window, cx);
                ws.open_tab("doc", false, |_, cx| cx.new(|_| Doc), window, cx);
                ws.open_project(PathBuf::from("/tmp/gitviber-project-q"), window, cx);
            })
        });
        assert_eq!(open(&ws, cx), [false, true, true]);
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.close_project(cx)));
        assert_eq!(open(&ws, cx), [false, true, true]);
        // The next launch's workspace.
        let next = cx.update(|_, cx| cx.new(Workspace::new));
        assert_eq!(open(&next, cx), [false, true, true]);
        cx.update(|_, cx| {
            next.update(cx, |ws, cx| {
                ws.set_open(Slot::Left, true, cx);
                ws.set_open(Slot::Right, false, cx);
                ws.set_open(Slot::Bottom, false, cx);
            })
        });
        let after = cx.update(|_, cx| cx.new(Workspace::new));
        assert_eq!(open(&after, cx), [true, false, false]);
    }

    #[gpui_kit::test]
    fn a_tab_opens_once_and_closed_ones_keep_only_keys(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let built = std::rc::Rc::new(std::cell::Cell::new(0));
        let weak = cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-x"), window, cx);
                let doc = cx.new(|_| Doc);
                let weak = doc.downgrade();
                ws.open_item("same", true, doc, cx);
                for _ in 0..3 {
                    let built = built.clone();
                    let build = move |_: &mut Window, cx: &mut Context<Workspace>| {
                        built.set(built.get() + 1);
                        cx.new(|_| Doc)
                    };
                    ws.open_tab("same", true, build, window, cx);
                }
                assert_eq!(ws.tabs().len(), 1);
                ws.close_tab("same", cx);
                weak
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                assert!(ws.tabs().is_empty());
                // It has no selection: nothing can build it again, so ⇧⌘T doesn't apply.
                assert!(!ws.can_reopen_tab());
            })
        });
        assert_eq!(built.get(), 0);
        cx.run_until_parked();
        weak.assert_released();
    }

    fn file_tab(path: &str) -> Selection {
        serde_json::from_value(serde_json::json!({ "kind": "file", "path": path })).unwrap()
    }

    fn register_file_opener(
        cx: &mut VisualTestContext,
        built: std::rc::Rc<std::cell::Cell<usize>>,
    ) {
        cx.update(|_, cx| {
            register_opener(cx, "file", move |_, _, cx| {
                built.set(built.get() + 1);
                Some(TabHandle::new(cx.new(|_| Doc)))
            })
        });
    }

    #[gpui_kit::test]
    fn selections_open_once_save_and_come_back_lazily(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let built = std::rc::Rc::new(std::cell::Cell::new(0));
        register_file_opener(cx, built.clone());
        let root = PathBuf::from("/tmp/gitviber-project-sel");
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(root.clone(), window, cx);
                assert!(ws.open(file_tab("src/a.rs"), false, window, cx));
                assert!(ws.open(file_tab("src/a.rs"), true, window, cx));
                assert!(ws.open(file_tab("src/b.rs"), true, window, cx));
                assert!(!ws.open(
                    Selection::Compare {
                        base: ComparePoint {
                            reference: "a".into(),
                            label: "a".into()
                        },
                        head: ComparePoint {
                            reference: "b".into(),
                            label: "b".into()
                        },
                        merge_base: true,
                    },
                    false,
                    window,
                    cx
                ));
                assert_eq!(ws.tabs().len(), 2);
                ws.close_tab("file::src/b.rs", cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(ws.can_reopen_tab());
                ws.reopen_closed_tab(window, cx);
                assert_eq!(ws.tabs().len(), 2);
                ws.activate_tab("file::src/a.rs", window, cx);
            })
        });
        assert_eq!(built.get(), 3);
        // Away and back: the tabs come back from the saved selections, built only when shown.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-other"), window, cx);
                assert!(ws.tabs().is_empty());
                ws.open_project(root.clone(), window, cx);
                assert_eq!(ws.tabs().len(), 2);
                assert_eq!(ws.tabs().active_key().unwrap(), "file::src/a.rs");
                assert!(ws.tabs().tabs().iter().all(|t| t.item.handle().is_none()));
                assert_eq!(
                    ws.tabs().get("file::src/b.rs").unwrap().item.title(cx),
                    "b.rs"
                );
                assert!(ws.active_view(window, cx).is_some());
            })
        });
        assert_eq!(built.get(), 4);
    }

    #[gpui_kit::test]
    fn a_retargeted_tab_moves_in_place_and_leaves_nothing_to_reopen(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let built = std::rc::Rc::new(std::cell::Cell::new(0));
        register_file_opener(cx, built.clone());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-move"), window, cx);
                for path in ["a", "b", "c"] {
                    ws.open(file_tab(path), false, window, cx);
                }
                // The inactive one waits to be shown; the active one is built now.
                assert!(ws.retarget_tab("file::a", file_tab("a2"), window, cx));
                assert!(ws.retarget_tab("file::c", file_tab("c2"), window, cx));
                let keys: Vec<_> = ws.tabs().tabs().iter().map(|t| t.key.to_string()).collect();
                assert_eq!(keys, ["file::a2", "file::b", "file::c2"]);
                assert_eq!(ws.tabs().active_key().unwrap(), "file::c2");
                assert!(ws.tabs().get("file::a2").unwrap().item.handle().is_none());
                // Onto an open one: they're one tab.
                assert!(ws.retarget_tab("file::c2", file_tab("b"), window, cx));
                assert_eq!(ws.tabs().len(), 2);
                assert_eq!(ws.tabs().active_key().unwrap(), "file::b");
                assert!(!ws.can_reopen_tab());
                assert!(!ws.retarget_tab("file::gone", file_tab("x"), window, cx));
            })
        });
        assert_eq!(built.get(), 4);
    }

    #[gpui_kit::test]
    fn a_renamed_tab_keeps_its_view_and_place(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let built = std::rc::Rc::new(std::cell::Cell::new(0));
        register_file_opener(cx, built.clone());
        let key = |path: &str| SharedString::from(selection_key(&file_tab(path)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-rename"), window, cx);
                ws.open(file_tab("a"), false, window, cx);
                ws.open_beside(file_tab("p"), key("a"), window, cx);
                ws.open(file_tab("b"), true, window, cx);
                let view = ws.tabs().active().unwrap().item.view().unwrap();
                assert!(ws.rename_tab(&key("b"), file_tab("b2"), cx));
                let b2 = ws.tabs().get(&key("b2")).unwrap();
                assert!(b2.preview);
                assert_eq!(b2.item.view().unwrap().entity_id(), view.entity_id());
                assert_eq!(ws.tabs().active_key(), Some(&key("b2")));
                assert_eq!(ws.shown.first(), Some(&key("b2")));
                assert!(!ws.shown.contains(&key("b")));
                assert!(ws.rename_tab(&key("p"), file_tab("p2"), cx));
                assert_eq!(ws.tabs().get(&key("p2")).unwrap().opener, Some(key("a")));
                let snap = ws.snapshot();
                assert_eq!(snap.active.as_deref(), Some(key("b2").as_ref()));
                let saved = snap
                    .tabs
                    .iter()
                    .find(|t| t.key == key("b2").as_ref())
                    .unwrap();
                assert_eq!(saved.sel["path"], "b2");
                assert!(saved.preview);
                // Onto an open tab, or from none: refused, nothing moves.
                assert!(!ws.rename_tab(&key("a"), file_tab("p2"), cx));
                assert!(!ws.rename_tab(&key("gone"), file_tab("x"), cx));
                let keys: Vec<_> = ws.tabs().tabs().iter().map(|t| t.key.clone()).collect();
                assert_eq!(keys, [key("a"), key("p2"), key("b2")]);
            })
        });
        assert_eq!(built.get(), 3);
    }

    #[gpui_kit::test]
    fn only_the_latest_shown_tabs_keep_their_views(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        register_file_opener(cx, std::rc::Rc::new(std::cell::Cell::new(0)));
        let first = cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-live"), window, cx);
                ws.open(file_tab("f0"), false, window, cx);
                let first = ws.tabs().active().unwrap().item.view().unwrap().downgrade();
                for i in 1..=LIVE_TABS {
                    ws.open(file_tab(&format!("f{i}")), false, window, cx);
                }
                first
            })
        });
        // Views are let go after the update that showed another.
        cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                let built = ws
                    .tabs()
                    .tabs()
                    .iter()
                    .filter(|t| t.item.handle().is_some())
                    .count();
                assert_eq!(built, LIVE_TABS);
                assert!(ws.tabs().get("file::f0").unwrap().item.handle().is_none());
            })
        });
        cx.run_until_parked();
        assert!(first.upgrade().is_none());
    }

    #[gpui_kit::test]
    fn tabs_made_active_by_a_close_count_as_shown(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        register_file_opener(cx, std::rc::Rc::new(std::cell::Cell::new(0)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-handover"), window, cx);
                for i in 0..(LIVE_TABS + 6) {
                    ws.open(file_tab(&format!("h{i}")), false, window, cx);
                }
                ws.go_to_tab(0, window, cx);
            })
        });
        // Each close hands over to a neighbour that the view then draws.
        for _ in 0..(LIVE_TABS + 4) {
            cx.update(|_, cx| ws.update(cx, |ws, cx| ws.close_active_tab(cx)));
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| assert!(ws.active_view(window, cx).is_some()))
            });
            let built = cx.update(|_, cx| {
                ws.read(cx)
                    .tabs()
                    .tabs()
                    .iter()
                    .filter(|t| t.item.handle().is_some())
                    .count()
            });
            assert!(built <= LIVE_TABS, "{built} views built");
        }
    }

    /// An agent's page out of the strip.
    struct AgentPage;
    impl Render for AgentPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for AgentPage {
        fn tab_title(&self, _: &App) -> SharedString {
            "agent".into()
        }
        fn hidden(&self, _: &App) -> bool {
            true
        }
    }

    #[gpui_kit::test]
    fn a_close_skips_hidden_tabs_and_a_popup_hands_back_to_its_opener(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        register_file_opener(cx, std::rc::Rc::new(std::cell::Cell::new(0)));
        let key = |path: &str| SharedString::from(selection_key(&file_tab(path)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-hidden"), window, cx);
                ws.open(file_tab("a"), false, window, cx);
                ws.open(file_tab("b"), false, window, cx);
                let page = cx.new(|_| AgentPage);
                ws.add_tab("agent", page, None, cx);
                ws.close_active_tab(cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(
                    ws.tabs().active_key(),
                    Some(&key("a")),
                    "past the agent's page"
                );
                ws.open(file_tab("c"), false, window, cx);
                ws.open_beside(file_tab("p"), key("a"), window, cx);
                let order: Vec<_> = ws.tabs().tabs().iter().map(|t| t.key.clone()).collect();
                assert_eq!(order, [key("a"), key("p"), "agent".into(), key("c")]);
                ws.close_active_tab(cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(
                    ws.tabs().active_key(),
                    Some(&key("a")),
                    "back to its opener"
                );
                ws.close_tabs(&[key("a"), key("c")], cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                assert!(
                    ws.tabs().active_key().is_none(),
                    "only the agent's page is left"
                );
            })
        });
    }

    struct PinnedPage;
    impl Render for PinnedPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for PinnedPage {
        fn tab_title(&self, _: &App) -> SharedString {
            "pinned".into()
        }
        fn closable(&self, _: &App) -> bool {
            false
        }
    }

    #[gpui_kit::test]
    fn bulk_close_and_move_skip_hidden_and_respect_closable(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        register_file_opener(cx, std::rc::Rc::new(std::cell::Cell::new(0)));
        let key = |path: &str| SharedString::from(selection_key(&file_tab(path)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-142"), window, cx);
                let pinned = cx.new(|_| PinnedPage);
                ws.add_tab("pinned", pinned, None, cx);
                ws.open(file_tab("a"), false, window, cx);
                let hidden = cx.new(|_| AgentPage);
                ws.add_tab("agent", hidden, None, cx);
                ws.open(file_tab("b"), false, window, cx);
                // Active is "b". MoveLeft jumps over the hidden "agent" tab past "a".
                ws.move_active_tab(-1, cx);
                let visible = |ws: &Workspace, cx: &App| -> Vec<SharedString> {
                    ws.tabs()
                        .tabs()
                        .iter()
                        .filter(|t| !t.item.hidden(cx))
                        .map(|t| t.key.clone())
                        .collect()
                };
                assert_eq!(visible(ws, cx), ["pinned".into(), key("b"), key("a")]);
                // Close Others keeps active ("b"), non-closable ("pinned"), and hidden ("agent").
                ws.close_group(TabGroup::Others, cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let all: Vec<_> = ws.tabs().tabs().iter().map(|t| t.key.clone()).collect();
                assert_eq!(all, ["pinned".into(), key("b"), "agent".into()]);
                // Close All closes visible closable ("b"), keeping "pinned" and hidden "agent".
                ws.close_group(TabGroup::All, cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let all: Vec<_> = ws.tabs().tabs().iter().map(|t| t.key.clone()).collect();
                assert_eq!(all, ["pinned", "agent"]);
                // Closing a non-closable active tab is ignored.
                ws.activate_tab("pinned", window, cx);
                ws.close_active_tab(cx);
                ws.close_tab("pinned", cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                assert!(ws.tabs().get("pinned").is_some());
            })
        });
    }

    #[gpui_kit::test]
    fn secondary_split_and_terminal_dock_preserve_live_tabs_and_snapshot(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let builds = std::rc::Rc::new(std::cell::Cell::new(0));
        register_file_opener(cx, builds.clone());
        let key = |path: &str| SharedString::from(selection_key(&file_tab(path)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-split"), window, cx);
                ws.open(file_tab("a"), false, window, cx);
                ws.open(file_tab("b"), false, window, cx);
                let built_before = builds.get();
                // Move "b" into right secondary split — zero rebuilds!
                assert!(ws.move_tab_to_secondary(&key("b"), Some(SplitAxis::Right), window, cx));
                assert_eq!(builds.get(), built_before);
                assert!(ws.has_secondary());
                assert_eq!(ws.split_axis(), SplitAxis::Right);
                assert_eq!(ws.tabs().tabs().len(), 1);
                assert_eq!(ws.secondary_tabs().tabs().len(), 1);
                assert!(ws.has_tab(&key("b")));

                // Opening "b" again activates it in Secondary instead of duplicating in Primary.
                assert!(ws.open(file_tab("b"), false, window, cx));
                assert_eq!(ws.tabs().tabs().len(), 1);
                assert_eq!(ws.secondary_tabs().tabs().len(), 1);

                // Snapshot captures both Primary and Secondary tabs.
                let snap = ws.snapshot();
                assert_eq!(snap.tabs.len(), 1);
                assert_eq!(snap.secondary_tabs.len(), 1);
                assert_eq!(snap.secondary_active.as_deref(), Some(key("b").as_ref()));

                // Terminal dock changes cleanly.
                ws.set_terminal_dock(TerminalDock::Right, cx);
                assert_eq!(ws.terminal_dock(), TerminalDock::Right);
                ws.set_terminal_dock(TerminalDock::Left, cx);
                assert_eq!(ws.terminal_dock(), TerminalDock::Left);

                // Take live tab out (for pop-out) and dock back into bottom split — zero rebuilds!
                let (taken_key, taken_tab) = ws.take_tab(&key("b"), cx).unwrap();
                assert!(!ws.has_secondary());
                ws.dock_tab(taken_key, taken_tab, Some(SplitAxis::Bottom), window, cx);
                assert_eq!(builds.get(), built_before);
                assert_eq!(ws.split_axis(), SplitAxis::Bottom);
                assert!(ws.has_secondary());

                // Swap Primary <-> Secondary without rebuilding entities.
                ws.swap_center_panes(window, cx);
                assert_eq!(builds.get(), built_before);
                assert_eq!(ws.tabs().active_key(), Some(&key("b")));
                assert_eq!(ws.secondary_tabs().active_key(), Some(&key("a")));
                // Swap back so "b" is in Secondary again.
                ws.swap_center_panes(window, cx);
                assert_eq!(ws.tabs().active_key(), Some(&key("a")));
                assert_eq!(ws.secondary_tabs().active_key(), Some(&key("b")));

                // Move back to Primary collapses the split.
                assert!(ws.move_tab_to_primary(&key("b"), window, cx));
                assert!(!ws.has_secondary());
                assert_eq!(ws.tabs().tabs().len(), 2);
                assert_eq!(builds.get(), built_before);
            })
        });
    }

    #[gpui_kit::test]
    fn secondary_tab_for_set_selection_activate_retarget_rename_and_dedupe(
        cx: &mut TestAppContext,
    ) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let builds = std::rc::Rc::new(std::cell::Cell::new(0));
        register_file_opener(cx, builds.clone());
        let key = |path: &str| SharedString::from(selection_key(&file_tab(path)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-sec-ops"), window, cx);
                ws.open(file_tab("a"), false, window, cx);
                ws.open(file_tab("b"), false, window, cx);
                ws.open(file_tab("c"), false, window, cx);
                assert!(ws.move_tab_to_secondary(&key("b"), Some(SplitAxis::Right), window, cx));
                assert!(ws.move_tab_to_secondary(&key("c"), None, window, cx));
                assert_eq!(ws.secondary_tabs().active_key(), Some(&key("c")));

                // tab_for finds tabs in Secondary.
                assert!(ws.tab_for(&file_tab("b")).is_some());
                assert!(ws.tab_for(&file_tab("c")).is_some());

                // activate_tab activates an inactive tab in Secondary.
                ws.activate_tab(&key("b"), window, cx);
                assert_eq!(ws.secondary_tabs().active_key(), Some(&key("b")));

                // set_selection updates a tab in Secondary (persisted in snapshot).
                ws.set_selection(&key("b"), file_tab("b-updated"), cx);
                let snap = ws.snapshot();
                let b_snap = snap
                    .secondary_tabs
                    .iter()
                    .find(|t| t.key == key("b").as_ref())
                    .unwrap();
                assert_eq!(b_snap.sel["path"], "b-updated");

                // rename_tab works in Secondary and rejects cross-pane collisions.
                assert!(!ws.rename_tab(&key("b"), file_tab("a"), cx));
                assert!(!ws.rename_tab(&key("a"), file_tab("b"), cx));
                assert!(ws.rename_tab(&key("b"), file_tab("b2"), cx));
                assert!(ws.secondary_tabs().get(&key("b2")).is_some());
                assert!(ws.secondary_tabs().get(&key("b")).is_none());

                // retarget_tab works in Secondary and folds cross-pane collisions without duplicates.
                assert!(ws.retarget_tab(&key("b2"), file_tab("b3"), window, cx));
                assert!(ws.secondary_tabs().get(&key("b3")).is_some());
                assert!(ws.retarget_tab(&key("b3"), file_tab("a"), window, cx));
                assert!(ws.secondary_tabs().get(&key("b3")).is_none());
                assert!(ws.secondary_tabs().get(&key("a")).is_none());
                assert!(ws.tabs().get(&key("a")).is_some());

                // open_tab / open_item / add_tab never duplicate a key already in Secondary.
                let built_before = builds.get();
                ws.open_tab(key("c"), false, |_, cx| cx.new(|_| Doc), window, cx);
                ws.open_item(key("c"), false, cx.new(|_| Doc), cx);
                ws.add_tab(key("c"), cx.new(|_| Doc), None, cx);
                assert_eq!(builds.get(), built_before);
                assert!(ws.tabs().get(&key("c")).is_none());
                assert_eq!(ws.secondary_tabs().tabs().len(), 1);

                // dock_tab dedupes against the opposite pane (file reopened while popped out).
                let (taken_k, taken_t) = ws.take_tab(&key("c"), cx).unwrap();
                assert!(ws.open(file_tab("c"), false, window, cx));
                assert!(ws.tabs().get(&key("c")).is_some());
                ws.dock_tab(taken_k, taken_t, Some(SplitAxis::Right), window, cx);
                assert!(ws.tabs().get(&key("c")).is_none());
                assert!(ws.secondary_tabs().get(&key("c")).is_some());
            })
        });
    }

    #[gpui_kit::test]
    fn reopen_closed_tab_from_secondary_eviction_and_swap_guard(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        register_file_opener(cx, std::rc::Rc::new(std::cell::Cell::new(0)));
        let key = |path: &str| SharedString::from(selection_key(&file_tab(path)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-sec-evict"), window, cx);
                ws.open(file_tab("p0"), false, window, cx);
                ws.move_tab_to_secondary(&key("p0"), Some(SplitAxis::Right), window, cx);
                // Primary is empty: swap_center_panes must be a no-op (not collapse the split).
                assert!(ws.tabs().is_empty());
                assert!(ws.has_secondary());
                ws.swap_center_panes(window, cx);
                assert!(ws.tabs().is_empty());
                assert!(ws.has_secondary());

                // Closing a tab in Secondary pushes it onto the reopen stack.
                ws.close_secondary_tab(&key("p0"), cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(!ws.has_secondary());
                assert!(ws.can_reopen_tab());
                ws.reopen_closed_tab(window, cx);
                assert!(ws.tabs().get(&key("p0")).is_some());

                // Eviction bounds live views across Primary + Secondary while keeping both actives.
                ws.open(file_tab("keep-primary"), false, window, cx);
                for i in 0..(LIVE_TABS + 4) {
                    let path = format!("s{i}");
                    ws.open(file_tab(&path), false, window, cx);
                    ws.move_tab_to_secondary(&key(&path), Some(SplitAxis::Right), window, cx);
                }
                // Show primary active again, then cycle through all secondary tabs: primary active
                // must never be evicted while older inactive secondary tabs are.
                assert!(ws.active_view(window, cx).is_some());
                for i in 0..(LIVE_TABS + 4) {
                    let path = format!("s{i}");
                    ws.activate_secondary_tab(&key(&path), window, cx);
                }
            })
        });
        // Views are let go after the update that showed another.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let built = ws.all_tabs().filter(|t| t.item.handle().is_some()).count();
                assert!(
                    built <= LIVE_TABS + 2,
                    "expected bounded live views across primary+secondary, got {built}"
                );
                assert!(
                    ws.tabs()
                        .active()
                        .is_some_and(|t| t.item.handle().is_some()),
                    "primary active tab must never be evicted"
                );
                assert!(
                    ws.secondary_tabs()
                        .active()
                        .is_some_and(|t| t.item.handle().is_some()),
                    "secondary active tab must never be evicted"
                );
                assert!(
                    ws.secondary_tabs()
                        .get(&key("s0"))
                        .unwrap()
                        .item
                        .handle()
                        .is_none(),
                    "oldest inactive secondary tab should be evicted"
                );

                // Swap with both panes non-empty preserves shown entries and active views.
                let prev_p = ws.tabs().active_key().cloned();
                let prev_s = ws.secondary_tabs().active_key().cloned();
                ws.swap_center_panes(window, cx);
                assert_eq!(ws.tabs().active_key(), prev_s.as_ref());
                assert_eq!(ws.secondary_tabs().active_key(), prev_p.as_ref());
                assert!(ws.shown.iter().all(|k| ws.has_tab(k)));
            })
        });
    }

    fn git_repo(name: &str) -> Option<PathBuf> {
        let dir = crate::test_support::temp_dir(&format!("ws-{name}"));
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&dir)
            .status()
            .ok()?
            .success();
        ok.then(|| dir.canonicalize().unwrap_or(dir))
    }

    #[gpui_kit::test]
    fn per_project_panels_wait_for_the_repo_and_stay_through_a_switch(cx: &mut TestAppContext) {
        let (Some(a), Some(b)) = (git_repo("load-a"), git_repo("load-b")) else {
            return;
        };
        setup(cx);
        cx.update(crate::install_core);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let side = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| Workspace::ensure_panel(ws, "side", window, cx))
        };
        let loading =
            |cx: &mut VisualTestContext| cx.update(|_, cx| ws.read(cx).project_loading(cx));
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(a.clone(), window, cx)));
        // Core still reads whatever it had open: nothing is built to read it.
        assert!(loading(cx));
        assert!(side(&ws, cx).is_none());
        // The per-window panel doesn't follow the repo.
        assert!(
            cx.update(|window, cx| Workspace::ensure_panel(&ws, "term", window, cx))
                .is_some()
        );
        // What a key asks of the panel meanwhile runs once it's built.
        let ran = Rc::new(std::cell::Cell::new(false));
        let r = ran.clone();
        cx.update(|window, cx| {
            Workspace::with_panel(&ws, "side", window, cx, move |_, _, _| r.set(true))
        });
        assert!(!ran.get());
        cx.run_until_parked();
        assert!(ran.get());
        let first = side(&ws, cx).expect("built once the repo is open");
        // A worktree switch keeps the panel, and what it holds: it follows the switch itself.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.switch_worktree(b.clone(), cx)));
        assert!(loading(cx));
        let during = side(&ws, cx).expect("kept while the switch loads");
        assert_eq!(first.view().entity_id(), during.view().entity_id());
        cx.run_until_parked();
        assert!(!loading(cx));
        let after = side(&ws, cx).unwrap();
        assert_eq!(first.view().entity_id(), after.view().entity_id());
    }

    /// A repo git can't open builds no panel to read it, and what a key asked meanwhile goes.
    #[gpui_kit::test]
    fn a_failed_open_builds_no_per_project_panel(cx: &mut TestAppContext) {
        setup(cx);
        cx.update(crate::install_core);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let ran = Rc::new(std::cell::Cell::new(false));
        let r = ran.clone();
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/nonexistent/gitviber-failed"), window, cx)
            });
            Workspace::with_panel(&ws, "side", window, cx, move |_, _, _| r.set(true));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let state = ws.read(cx).project().unwrap().read(cx).state().clone();
            assert!(matches!(state, RepoState::Failed(_)), "{state:?}");
            assert!(!ws.read(cx).project_loading(cx));
            assert!(Workspace::ensure_panel(&ws, "side", window, cx).is_none());
        });
        assert!(!ran.get());
    }

    #[gpui_kit::test]
    fn a_failed_switch_keeps_the_worktree_and_its_tabs(cx: &mut TestAppContext) {
        let (Some(a), Some(b)) = (git_repo("a"), git_repo("b")) else {
            return;
        };
        setup(cx);
        cx.update(crate::install_core);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        register_file_opener(cx, std::rc::Rc::new(std::cell::Cell::new(0)));
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(a.clone(), window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(ws.project().unwrap().read(cx).is_open());
                ws.open(file_tab("kept.rs"), false, window, cx);
                ws.switch_worktree(PathBuf::from("/nonexistent/gitviber-worktree"), cx);
            })
        });
        cx.run_until_parked();
        let a_key = a.to_string_lossy().into_owned();
        cx.update(|_, cx| {
            let project = ws.read(cx).project().unwrap().read(cx);
            assert_eq!(project.root(), a.as_path());
            assert!(project.is_open());
            assert_eq!(ws.read(cx).tabs().len(), 1);
        });
        // A switch that works saves the tabs under the worktree they were in.
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.switch_worktree(b.clone(), cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(ws.read(cx).project().unwrap().read(cx).root(), b.as_path());
            assert!(ws.read(cx).tabs().is_empty());
            let saved = UiState::get(cx).workspace(&a_key).unwrap();
            assert_eq!(saved.tabs.len(), 1);
            assert!(
                UiState::get(cx)
                    .workspace("/nonexistent/gitviber-worktree")
                    .is_none()
            );
        });
    }

    /// A saved project moved away says it wasn't found, with Locate… and Remove from List; the
    /// removal can be undone.
    #[gpui_kit::test]
    fn a_moved_project_offers_locate_and_a_removal_that_can_be_undone(cx: &mut TestAppContext) {
        crate::test_support::config_dir("workspace-test-moved");
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|cx| Host(cx.new(Workspace::new)));
            gpui_kit::base::Root::new(gpui_kit::AnyView::from(host), window, cx)
        });
        let moved_key = "/tmp/gitviber-ws-moved-away".to_string();
        cx.update(|_, cx| UiState::update(cx, |s| s.add_recent_project(&moved_key)));
        let toast = not_found(&moved_key);
        assert_eq!(toast.kind, ToastKind::Warning);
        assert_eq!(
            toast.title.as_deref(),
            Some("gitviber-ws-moved-away wasn't found")
        );
        assert!(!toast.autohides(), "its buttons are the way on");
        let labels: Vec<_> = toast
            .action
            .iter()
            .chain(&toast.more)
            .map(|a| a.label.clone())
            .collect();
        assert_eq!(labels, ["Locate…", "Remove from List"]);
        let listed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| UiState::get(cx).recent_projects.contains(&moved_key))
        };
        let undo = cx.update(|_, cx| forget_project(&moved_key, cx));
        assert!(!listed(cx));
        assert!(undo.autohides());
        cx.update(|window, cx| (undo.action.unwrap().run)(window, cx));
        assert!(listed(cx));
        let said = cx.update(|window, cx| {
            use gpui_kit::component::WindowExt as _;
            window.notifications(cx).len()
        });
        assert_eq!(said, 1, "Restored 1 project");
    }

    /// A folder outside any repository opens as a plain project and is listed; `git init` (here,
    /// or in a terminal, which a refresh stands in for) makes it a repository in place.
    #[gpui_kit::test]
    fn a_plain_folder_opens_and_becomes_a_repo_in_place(cx: &mut TestAppContext) {
        let dir = crate::test_support::temp_dir("ws-plain");
        let (plain, other) = (dir.join("plain"), dir.join("other"));
        for d in [&plain, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let (plain, other) = (plain.canonicalize().unwrap(), other.canonicalize().unwrap());
        if gitviber_core::git::toplevel(&plain).is_ok() {
            return;
        }
        setup(cx);
        cx.update(crate::install_core);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let opened = Rc::new(std::cell::Cell::new(0));
        let count = opened.clone();
        let open = |root: &std::path::Path, cx: &mut VisualTestContext| {
            let root = root.to_path_buf();
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(root, window, cx)));
            let project = cx.update(|_, cx| ws.read(cx).project().unwrap().clone());
            let count = count.clone();
            cx.update(|_, cx| {
                cx.subscribe(&project, move |_, e: &ProjectEvent, _| {
                    if matches!(e, ProjectEvent::Opened) {
                        count.set(count.get() + 1);
                    }
                })
                .detach()
            });
            cx.run_until_parked();
            project
        };
        let state = |p: &Entity<Project>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| p.read(cx).state().clone())
        };

        let project = open(&plain, cx);
        assert_eq!(state(&project, cx), RepoState::Folder);
        cx.update(|_, cx| {
            let p = project.read(cx);
            assert!(p.is_open() && p.is_folder() && !p.is_repo());
            assert_eq!(p.main_worktree(), Some(plain.as_path()));
            let key = plain.to_string_lossy().into_owned();
            assert_eq!(UiState::get(cx).recent_projects.first(), Some(&key));
        });
        // A refresh with nothing new leaves it a folder.
        cx.update(|_, cx| project.update(cx, |p, cx| p.repo_changed(cx)));
        cx.run_until_parked();
        assert_eq!(state(&project, cx), RepoState::Folder);
        // An empty `.git` is no repository to git: no reopen, and its files read as a folder's.
        std::fs::create_dir(plain.join(".git")).unwrap();
        cx.update(|_, cx| project.update(cx, |p, cx| p.repo_changed(cx)));
        cx.run_until_parked();
        assert_eq!(state(&project, cx), RepoState::Folder);
        assert_eq!(opened.get(), 1, "not opened again");
        assert!(gitviber_core::git::outside_repo(&plain));

        // Initialize Repository: the same project, a repository now, and Opened again.
        let made = cx.update(|_, cx| project.update(cx, |p, cx| p.init_repository(cx)));
        cx.run_until_parked();
        assert_eq!(futures::FutureExt::now_or_never(made), Some(Ok(())));
        assert_eq!(
            state(&project, cx),
            RepoState::Open {
                main: plain.clone()
            }
        );
        assert_eq!(opened.get(), 2, "opened as a folder, then as a repository");
        cx.update(|_, cx| {
            assert_eq!(ws.read(cx).project(), Some(&project));
            assert_eq!(project.read(cx).root(), plain.as_path());
        });

        // `git init` in a terminal: the next git change on disk finds it.
        let project = open(&other, cx);
        assert_eq!(state(&project, cx), RepoState::Folder);
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&other)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok);
        cx.update(|_, cx| project.update(cx, |p, cx| p.repo_changed(cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| project.read(cx).is_repo()));
        cx.update(|_, cx| {
            let list = &UiState::get(cx).recent_projects;
            assert!(list.contains(&plain.to_string_lossy().into_owned()));
            assert_eq!(list.first(), Some(&other.to_string_lossy().into_owned()));
        });
    }

    struct Edited;
    impl Render for Edited {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for Edited {
        fn tab_title(&self, _: &App) -> SharedString {
            "edited".into()
        }
        fn is_dirty(&self, _: &App) -> bool {
            true
        }
    }

    #[gpui_kit::test]
    fn a_switch_guard_keeps_the_repo_where_it_is(cx: &mut TestAppContext) {
        setup(cx);
        let busy = std::rc::Rc::new(std::cell::Cell::new(true));
        let held = busy.clone();
        cx.update(|cx| {
            set_switch_guard(
                cx,
                Rc::new(move |_, _| held.get().then(|| "Wait for Push to finish.".into())),
            )
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let a = PathBuf::from("/tmp/gitviber-project-guard-a");
        let b = PathBuf::from("/tmp/gitviber-project-guard-b");
        let root = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                ws.read(cx)
                    .project()
                    .map(|p| p.read(cx).root().to_path_buf())
            })
        };
        // Nothing open yet: nothing to keep.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(a.clone(), window, cx)));
        assert_eq!(root(&ws, cx), Some(a.clone()));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(b.clone(), window, cx);
                ws.switch_worktree(b.clone(), cx);
                assert_eq!(ws.take_toasts().len(), 2);
            })
        });
        assert_eq!(root(&ws, cx), Some(a.clone()));
        busy.set(false);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.switch_worktree(b.clone(), cx);
                ws.open_project(b.clone(), window, cx);
                assert!(ws.take_toasts().is_empty());
            })
        });
        assert_eq!(root(&ws, cx), Some(b));
    }

    #[gpui_kit::test]
    fn tabs_with_unsaved_edits_wait_for_the_guard(cx: &mut TestAppContext) {
        setup(cx);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::<SharedString>::new()));
        let seen = asked.clone();
        cx.update(|cx| {
            set_close_guard(
                cx,
                Rc::new(move |keys, _, _| seen.borrow_mut().extend(keys)),
            )
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from("/tmp/gitviber-project-dirty"), window, cx);
                ws.open_tab("edited", false, |_, cx| cx.new(|_| Edited), window, cx);
                ws.open_tab("plain", false, |_, cx| cx.new(|_| Doc), window, cx);
                ws.close_group(TabGroup::All, cx);
            })
        });
        // A close runs after the update that asked for it.
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(ws.tabs().len(), 1);
                assert_eq!(ws.dirty_tabs(cx), vec![SharedString::from("edited")]);
            })
        });
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), vec![SharedString::from("edited")]);
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.force_close_tabs(&["edited".into()], cx)));
        assert!(cx.update(|_, cx| ws.read(cx).tabs().is_empty()));
    }

    struct Kept;
    impl Render for Kept {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for Kept {
        fn tab_title(&self, _: &App) -> SharedString {
            "kept".into()
        }
        fn is_dirty(&self, _: &App) -> bool {
            true
        }
        fn keeps_edits(&self, _: &App) -> bool {
            true
        }
    }

    /// A preview with unsaved typing stays, kept on disk or not: replaced, its dot would go
    /// with it, and nothing else says the file is unsaved.
    #[gpui_kit::test]
    fn a_preview_with_typing_stays_when_the_next_one_opens(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let root = PathBuf::from("/tmp/gitviber-project-kept");
                ws.open_project(root, window, cx);
                ws.open_tab("kept", true, |_, cx| cx.new(|_| Kept), window, cx);
                ws.open_tab("next", true, |_, cx| cx.new(|_| Doc), window, cx);
            })
        });
        cx.update(|_, cx| {
            let tabs: Vec<(String, bool)> = ws
                .read(cx)
                .tabs()
                .tabs()
                .iter()
                .map(|t| (t.key.to_string(), t.preview))
                .collect();
            assert_eq!(tabs, [("kept".into(), false), ("next".into(), true)]);
        });
    }

    type Waiting =
        Rc<std::cell::RefCell<Vec<(Vec<SharedString>, Box<dyn FnOnce(bool, &mut App)>)>>>;

    /// A view that asks the workspace for things, holding focus and typing.
    struct Asking {
        dirty: bool,
        focus: FocusHandle,
    }
    impl Render for Asking {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for Asking {
        fn tab_title(&self, _: &App) -> SharedString {
            "asking".into()
        }
        fn is_dirty(&self, _: &App) -> bool {
            self.dirty
        }
        fn tab_focus(&self, _: &App) -> Option<FocusHandle> {
            Some(self.focus.clone())
        }
    }

    /// Everything a tab may ask of the workspace from inside its own update, when gpui can't
    /// read it: showing itself, moving, closing and a worktree switch, with a settle to ask.
    #[gpui_kit::test]
    fn a_tab_may_ask_about_itself_while_it_is_being_updated(cx: &mut TestAppContext) {
        setup(cx);
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        cx.update(|cx| {
            set_settle_edits(cx, Rc::new(move |_, _, _, _| count.set(count.get() + 1)));
            set_close_guard(cx, Rc::new(|_, _, _| panic!("nothing typed to ask about")));
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let root = PathBuf::from("/tmp/gitviber-project-asking");
                ws.open_project(root, window, cx);
            })
        });
        let asking = |dirty: bool, cx: &mut Context<Workspace>| {
            cx.new(|cx| Asking {
                dirty,
                focus: cx.focus_handle(),
            })
        };
        let tab = cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let tab = asking(false, cx);
                ws.open_item("asking", true, tab.clone(), cx);
                ws.focus_center(window, cx);
                tab
            })
        });
        type Ask = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let ask = |f: Ask, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                tab.update(cx, |_, cx| ws.update(cx, |ws, cx| f(ws, window, cx)));
            });
        };
        let keys = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let tabs = ws.read(cx).all_tabs();
                tabs.map(|t| t.key.to_string()).collect::<Vec<_>>()
            })
        };
        ask(|ws, window, cx| ws.activate_tab("asking", window, cx), cx);
        ask(|ws, window, cx| ws.focus_center(window, cx), cx);
        cx.update(|window, cx| assert!(tab.read(cx).focus.is_focused(window)));
        ask(
            |ws, window, cx| {
                let build = |_: &mut Window, cx: &mut Context<Workspace>| cx.new(|_| Doc);
                ws.open_tab("other", true, build, window, cx);
            },
            cx,
        );
        assert_eq!(keys(cx), ["other"], "it took the preview's place");
        ask(
            |ws, _, cx| {
                ws.close_tab("other", cx);
                assert_eq!(ws.tabs().len(), 1, "closed once this update is over");
            },
            cx,
        );
        assert_eq!(keys(cx), Vec::<String>::new());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_item("asking", false, tab.clone(), cx);
                ws.focus_center(window, cx);
            })
        });
        ask(
            |ws, window, cx| {
                ws.move_tab_to_secondary("asking", Some(SplitAxis::Right), window, cx);
                ws.move_tab_to_primary("asking", window, cx);
            },
            cx,
        );
        ask(|ws, _, cx| ws.close_active_tab(cx), cx);
        assert_eq!(keys(cx), Vec::<String>::new());
        cx.update(|_, cx| ws.update(cx, |ws, cx| ws.open_item("asking", false, tab.clone(), cx)));
        ask(|ws, _, cx| ws.close_group(TabGroup::All, cx), cx);
        assert_eq!(keys(cx), Vec::<String>::new());
        // Unsaved typing elsewhere: a switch asks about it, this tab being looked at too.
        cx.update(|_, cx| {
            tab.update(cx, |t, _| t.dirty = true);
            ws.update(cx, |ws, cx| ws.open_item("asking", false, tab.clone(), cx));
        });
        ask(
            |ws, _, cx| ws.switch_worktree(PathBuf::from("/tmp/gitviber-other"), cx),
            cx,
        );
        assert_eq!(asked.get(), 1);
    }

    #[gpui_kit::test]
    fn a_switch_waits_for_unsaved_edits_that_would_be_lost(cx: &mut TestAppContext) {
        setup(cx);
        let waiting: Waiting = Rc::default();
        let asks = waiting.clone();
        cx.update(|cx| {
            set_settle_edits(
                cx,
                Rc::new(move |keys, _, then, _| asks.borrow_mut().push((keys, then))),
            )
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let a = PathBuf::from("/tmp/gitviber-project-settle-a");
        let b = PathBuf::from("/tmp/gitviber-project-settle-b");
        let c = PathBuf::from("/tmp/gitviber-project-settle-c");
        let root = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                ws.read(cx)
                    .project()
                    .map(|p| p.read(cx).root().to_path_buf())
            })
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(a.clone(), window, cx);
                // Edits the tab keeps itself don't stop anything.
                ws.open_tab("kept", false, |_, cx| cx.new(|_| Kept), window, cx);
                ws.open_project(b.clone(), window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(root(&ws, cx), Some(b.clone()));
        assert!(waiting.borrow().is_empty());
        // Ones that would go with the tab wait for the ask; Cancel (never running it) stays.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_tab("edited", false, |_, cx| cx.new(|_| Edited), window, cx);
                assert_eq!(ws.unkept_dirty_tabs(cx), vec![SharedString::from("edited")]);
                ws.open_project(c.clone(), window, cx);
                ws.switch_worktree(c.clone(), cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(root(&ws, cx), Some(b.clone()));
        let asked: Vec<_> = waiting.borrow_mut().drain(..).collect();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].0, vec![SharedString::from("edited")]);
        // Kept (Cancel): it stays; settled (saved or dropped): the switch goes on.
        let mut asked = asked.into_iter();
        let (_, first) = asked.next().unwrap();
        let (_, second) = asked.next().unwrap();
        cx.update(|_, cx| second(false, cx));
        cx.run_until_parked();
        assert_eq!(root(&ws, cx), Some(b.clone()));
        cx.update(|_, cx| first(true, cx));
        cx.run_until_parked();
        assert_eq!(root(&ws, cx), Some(c));
    }

    /// A saved tab that doesn't read as a selection (a compare side stored otherwise) is left out;
    /// the others come back, the saved active one too.
    #[gpui_kit::test]
    fn a_tab_that_doesnt_read_is_left_out(cx: &mut TestAppContext) {
        setup(cx);
        let root = "/tmp/gitviber-project-misshapen";
        let tab = |sel: serde_json::Value| TabSnapshot {
            key: "old".into(),
            sel,
            preview: false,
        };
        cx.update(|cx| {
            UiState::update(cx, |s| {
                s.save_workspace(
                    root,
                    WorkspaceSnapshot {
                        tabs: vec![
                            tab(serde_json::json!({
                                "kind": "compare", "mergeBase": true,
                                "base": { "ref": 5, "label": "main" },
                                "head": { "ref": "refs/heads/x", "label": "x" }
                            })),
                            TabSnapshot {
                                key: "file::a.rs".into(),
                                ..tab(serde_json::json!({ "kind": "file", "path": "a.rs" }))
                            },
                        ],
                        active: Some("file::a.rs".into()),
                        ..WorkspaceSnapshot::default()
                    },
                )
            })
        });
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(PathBuf::from(root), window, cx);
                let keys: Vec<_> = ws.tabs().tabs().iter().map(|t| t.key.to_string()).collect();
                assert_eq!(keys, ["file::a.rs"]);
                assert_eq!(ws.tabs().active_key().unwrap(), "file::a.rs");
            })
        });
    }

    #[gpui_kit::test]
    fn viewed_marks_save_in_the_order_set_and_come_back(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let root = PathBuf::from("/tmp/gitviber-project-viewed");
        let marks = |ws: &Workspace| {
            ws.viewed_marks()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<Vec<_>>()
        };
        let want: Vec<(String, String)> = [
            ("unstaged:y", "2"),
            ("commit:a:x", "3"),
            ("commit:b:x", "4"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(root.clone(), window, cx);
                ws.set_viewed("commit:b:x", Some("1".into()), cx);
                ws.set_viewed("unstaged:y", Some("2".into()), cx);
                ws.set_viewed("commit:a:x", Some("3".into()), cx);
                // Marked again: the latest, so the last a long review gives up.
                ws.set_viewed("commit:b:x", Some("4".into()), cx);
                ws.set_viewed("unstaged:gone", Some("5".into()), cx);
                ws.set_viewed("unstaged:gone", None, cx);
            })
        });
        assert_eq!(ws.read_with(cx, |ws, _| ws.snapshot().viewed), want);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project(
                    PathBuf::from("/tmp/gitviber-project-viewed-other"),
                    window,
                    cx,
                );
                assert!(ws.viewed_marks().is_empty());
                ws.open_project(root.clone(), window, cx);
                assert_eq!(marks(ws), want);
            })
        });
    }

    #[gpui_kit::test]
    fn indexed_cross_strip_moves_and_left_side_split_preserve_order(cx: &mut TestAppContext) {
        setup(cx);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let ws = host.read_with(cx, |h, _| h.0.clone());
        let pkeys = |ws: &Workspace| -> Vec<String> {
            ws.tabs().tabs().iter().map(|t| t.key.to_string()).collect()
        };
        let skeys = |ws: &Workspace| -> Vec<String> {
            ws.secondary_tabs()
                .tabs()
                .iter()
                .map(|t| t.key.to_string())
                .collect()
        };
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                for k in ["a", "b", "c", "d"] {
                    ws.open_tab(k, false, |_, cx| cx.new(|_| Doc), window, cx);
                }
                // Split "d" onto the Left edge -> "d" lands in Primary (first), [a,b,c] in Secondary.
                assert!(ws.split_tab_to_side("d", SplitAxis::Right, true, window, cx));
                assert_eq!(pkeys(ws), ["d"]);
                assert_eq!(skeys(ws), ["a", "b", "c"]);

                // Move "c" from Secondary into Primary at index 0 -> ["c", "d"].
                assert!(ws.move_tab_to_primary_at("c", Some(0), window, cx));
                assert_eq!(pkeys(ws), ["c", "d"]);
                assert_eq!(skeys(ws), ["a", "b"]);

                // Move "d" from Primary into Secondary at index 1 -> ["a", "d", "b"].
                assert!(ws.move_tab_to_secondary_at("d", None, Some(1), window, cx));
                assert_eq!(pkeys(ws), ["c"]);
                assert_eq!(skeys(ws), ["a", "d", "b"]);
            });
        });
    }
}
