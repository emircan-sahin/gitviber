//! The command palette (⇧⌘P) and quick open (⌘P), one box: a query starting with ">" lists the
//! commands that apply where focus was, anything else the mode's rows: files (recently opened
//! first), the changed files (Open Changed File) or the other projects to start a terminal in (New
//! Terminal in Project…). Built when it opens and dropped when it closes. What was picked runs once
//! the dialog is gone, from where focus was, so it lands where the user was working.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gitviber_core::git::{FileChange, GitInfo};
use gitviber_core::{Core, api};
use gitviber_files::quick_open::{self, QuickOpenFiles, QuickOpenStatus};
use gitviber_ui::fuzzy::{self, Candidate, Candidates, Match, prepare_query};
use gitviber_ui::keymap::{self, Category, ROOT_CONTEXT};
use gitviber_ui::memory::Live;
use gitviber_ui::projects::{home_dir, home_relative, project_name};
use gitviber_ui::state::bump;
use gitviber_ui::widgets::{
    ChangeKind, FileIcon, Keycaps, PAGE, StatusLetter, key_hint, key_hints,
};
use gitviber_ui::workspace::{PanelContext, QuickOpen, Registry, Selection, Slot, Workspace};
use gitviber_ui::{ActiveAppTheme, UiState, actions::workbench, store};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::dialog::{Cancel, DialogEntrance};
use gpui_kit::component::{Icon, IndexPath, Sizable as _};
use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, FocusHandle, FontWeight, Global, HighlightStyle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    Styled as _, StyledText, Subscription, Task, WeakEntity, Window, div, prelude::*, px,
};
use serde_json::Value;

use crate::command_icon::command_icon;

/// Rows shown at most; the best matches are at the top, and a repo can have 100k files.
const LIMIT: usize = 200;
/// Files matched on the UI thread at most; past it a query is matched in the background, the
/// rows shown staying until its answer comes, and the next key cancels it.
const MATCH_ON_UI_THREAD: usize = 2_000;
/// Files remembered per repository.
const RECENT_FILES: usize = 20;
/// The panels' show/hide and focus keys, which work from the palette too: it closes and the
/// key runs where focus was before it.
const PANEL_KEYS: [&str; 12] = [
    "view.toggleGitPanel",
    "view.focusGitPanel",
    "view.changes",
    "view.history",
    "view.pulls",
    "view.issues",
    "view.toggleExplorer",
    "view.showExplorer",
    "search.findInFiles",
    "terminal.toggle",
    "terminal.focus",
    "view.focusCode",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Commands,
    Files,
    Changes,
    Projects,
}

enum Run {
    Command {
        id: &'static str,
        action: Box<dyn Action>,
    },
    /// A file of quick open's: remembered as recently opened.
    File {
        path: SharedString,
    },
    Change(Selection),
    Terminal {
        cwd: PathBuf,
    },
}

struct Row {
    label: SharedString,
    hits: Vec<usize>,
    hint: Option<SharedString>,
    /// A command's chord, drawn as keycaps.
    keys: Option<SharedString>,
    icon: Option<IconName>,
    /// The section it's listed under; None when the list has no sections.
    group: Option<&'static str>,
    path: bool,
    /// A change's status letter.
    status: Option<SharedString>,
    run: Run,
}

/// The palette's own file: files recently opened from it, per worktree, as the old palette kept
/// them (gitviber.palette.files).
#[derive(Default)]
struct RecentFiles(BTreeMap<String, Vec<String>>);
impl Global for RecentFiles {}

fn recent_path() -> PathBuf {
    store::config_dir().join("palette.json")
}

fn recent_files(cx: &mut App) -> &mut RecentFiles {
    if !cx.has_global::<RecentFiles>() {
        let read = store::read_object(&recent_path())
            .and_then(|m| m.get("files").cloned())
            .and_then(|v| serde_json::from_value::<BTreeMap<String, Vec<String>>>(v).ok())
            .unwrap_or_default();
        cx.set_global(RecentFiles(read));
    }
    cx.global_mut::<RecentFiles>()
}

/// The old app's recent files (gitviber.palette.files: root → paths, the latest first), into
/// palette.json on the first launch, while the file isn't there yet.
pub fn import_legacy() {
    let path = recent_path();
    if path.exists() {
        return;
    }
    if let Some(files) = legacy_files(gitviber_ui::legacy::value("gitviber.palette.files")) {
        let text = serde_json::json!({ "files": files }).to_string();
        if let Err(err) = store::write_atomic(&path, &text) {
            eprintln!("gitviber: couldn't write {}: {err}", path.display());
        }
    }
}

/// Roots with their paths kept, other values dropped, each list capped as the palette keeps it.
fn legacy_files(value: Option<Value>) -> Option<BTreeMap<String, Vec<String>>> {
    let map = value?.as_object()?.clone();
    let files: BTreeMap<String, Vec<String>> = map
        .into_iter()
        .filter_map(|(root, list)| {
            let paths: Vec<String> = list
                .as_array()?
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .take(RECENT_FILES)
                .collect();
            (!paths.is_empty()).then_some((root, paths))
        })
        .collect();
    (!files.is_empty()).then_some(files)
}

fn remember_file(root: &str, path: &str, cx: &mut App) {
    let files = recent_files(cx);
    bump(
        files.0.entry(root.to_string()).or_default(),
        path,
        RECENT_FILES,
    );
    let mut map = serde_json::Map::new();
    map.insert(
        "files".into(),
        serde_json::to_value(&files.0).unwrap_or(Value::Null),
    );
    store::save_object(cx, recent_path(), map);
}

pub struct Palette {
    state: Entity<CommandState>,
    mode: Mode,
    query: SharedString,
    workspace: WeakEntity<Workspace>,
    /// The worktree it opened on, for recent files.
    root: Option<PathBuf>,
    /// The commands that applied where focus was.
    commands: Vec<Listed>,
    /// The others, to name one a query only finds there.
    unavailable: Vec<Listed>,
    /// The best of `unavailable` for a query no command here matches.
    unavailable_hit: Option<SharedString>,
    quick: Option<QuickOpen>,
    /// Where quick open's list stood when `quick` was asked for.
    listing: Option<QuickOpenStatus>,
    recent: Vec<String>,
    changes: Option<Vec<(Selection, Arc<FileChange>, &'static str)>>,
    projects: Vec<ListedProject>,
    error: Option<SharedString>,
    rows: Vec<Row>,
    /// Where each section of `rows` starts, when the list has sections.
    sections: Vec<usize>,
    /// The row lit, as the list last said: drawn by the row itself, in the primary color.
    current: Rc<Cell<usize>>,
    focus_return: Option<FocusHandle>,
    _load: Option<Task<()>>,
    /// Set to stop the files' matching in flight.
    matching: Arc<AtomicBool>,
    _matching: Option<Task<()>>,
    /// `rows` are an earlier query's: the files' matching for this one is still running.
    stale: bool,
    /// Quick open's lists and the project, observed once files were asked for: a listing
    /// landing, or the repo opening when nothing else lists it, shows up.
    _listed: Vec<Subscription>,
    _live: Live,
}

/// A command as the palette lists it: its title alone, as the menus and shortcut lists name it
/// (the titles are unique and say their area: "Toggle Terminal", "Reload Page"). `search` puts
/// the category first ("Git Push"), so typing an area still finds its commands; a theme's also
/// the name of its Settings page.
struct Listed {
    command: &'static keymap::Command,
    label: SharedString,
    search: String,
}

impl Listed {
    fn new(command: &'static keymap::Command, workspace: Option<&Workspace>) -> Self {
        let label = command_label(command, workspace);
        let mut search = if command.category == Category::General {
            label.to_string()
        } else {
            format!("{} {label}", command.category.label())
        };
        if command.id.starts_with("view.theme") {
            search = format!("Appearance {search}");
        }
        Self {
            command,
            label,
            search,
        }
    }

    /// `search`'s matched chars as the label's: those in the category aren't drawn.
    fn label_hits(&self, hits: Vec<usize>) -> Vec<usize> {
        let skip = self.search.chars().count() - self.label.chars().count();
        hits.into_iter()
            .filter_map(|h| h.checked_sub(skip))
            .collect()
    }
}

/// A project as the palette lists it: its folder's name, its place under it. Both are matched.
struct ListedProject {
    path: String,
    name: SharedString,
    place: SharedString,
    search: String,
}

impl ListedProject {
    fn new(path: String, home: Option<&str>) -> Self {
        let name = project_name(&path).to_string();
        let place = home_relative(&path, home);
        Self {
            search: format!("{name} {place}"),
            name: name.into(),
            place: place.into(),
            path,
        }
    }
}

fn command_label(c: &keymap::Command, workspace: Option<&Workspace>) -> SharedString {
    let title = match (c.id, workspace) {
        ("terminal.toggle", Some(ws)) if ws.is_open(Slot::Bottom) => "Hide Terminal",
        ("terminal.toggle", Some(_)) => "Show Terminal",
        ("terminal.toggleMaximize", Some(ws)) if ws.terminal_maximized() => {
            "Exit Maximized Terminal"
        }
        _ => c.title,
    };
    title.into()
}

/// Best matches first; with an empty query, recent ones first, then the list's own order.
fn rank<T>(
    query: &str,
    list: &[T],
    text: impl Fn(&T) -> &str,
    path: bool,
    recency: impl Fn(&T) -> Option<usize>,
) -> Vec<(usize, Match)> {
    let candidates = list.iter().map(|item| Candidate {
        text: text(item),
        bag: None,
        recency: recency(item),
    });
    fuzzy::rank(
        &prepare_query(query),
        candidates,
        path,
        LIMIT,
        &AtomicBool::new(false),
    )
    .unwrap_or_default()
}

/// `rank` for quick open's files; None when cancelled.
fn rank_files(
    query: &[char],
    files: &Candidates,
    recent: &HashMap<String, usize>,
    cancel: &AtomicBool,
) -> Option<Vec<(usize, Match)>> {
    let candidates = files
        .texts()
        .iter()
        .zip(files.bags())
        .map(|(text, bag)| Candidate {
            text,
            bag: Some(*bag),
            recency: recent.get(text.as_ref()).copied(),
        });
    fuzzy::rank(query, candidates, true, LIMIT, cancel)
}

/// Where each run of rows under one heading starts. A list under one heading or none has no
/// sections: its headers would say nothing.
fn sections(rows: &[Row]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut last = None;
    for (i, row) in rows.iter().enumerate() {
        if i == 0 || row.group != last {
            out.push(i);
            last = row.group;
        }
    }
    if out.len() < 2 {
        out.clear();
    }
    out
}

/// A row's place in `rows` from the list's path to it (section, row in it).
fn flat(sections: &[usize], at: IndexPath) -> usize {
    sections.get(at.section).copied().unwrap_or(0) + at.row
}

/// `flat` undone.
fn path(sections: &[usize], flat: usize) -> IndexPath {
    let section = sections.iter().rposition(|s| *s <= flat).unwrap_or(0);
    IndexPath::new(flat - sections.get(section).copied().unwrap_or(0)).section(section)
}

/// A worktree's changed files as the changes panel opens them, with their kind's label.
fn changes_of(
    status: gitviber_core::git::RepoStatus,
) -> Vec<(Selection, Arc<FileChange>, &'static str)> {
    let conflicts = status.conflicted.into_iter().map(|f| {
        let f = Arc::new(f);
        (Selection::Conflict { file: f.clone() }, f, "Conflict")
    });
    let staged = status.staged.into_iter().map(|f| {
        let f = Arc::new(f);
        (Selection::Staged { file: f.clone() }, f, "Staged")
    });
    let unstaged = status.unstaged.into_iter().map(|f| {
        let f = Arc::new(f);
        (Selection::Unstaged { file: f.clone() }, f, "")
    });
    conflicts.chain(unstaged).chain(staged).collect()
}

impl Palette {
    /// Opens the palette over `window` in `mode`, listing what applies where focus is now.
    pub fn open(mode: Mode, workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
        Self::show(mode, workspace, window, cx);
    }

    /// `open`, giving the palette back; None while another dialog is up.
    fn show(
        mode: Mode,
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        if window.has_active_dialog(cx) {
            return None;
        }
        let ws = workspace.read(cx);
        let available = window.available_actions(cx);
        let (commands, unavailable): (Vec<Listed>, Vec<Listed>) = keymap::all_commands()
            .filter(|c| c.id != "workbench.showCommands")
            .map(|c| Listed::new(c, Some(ws)))
            .partition(|l| {
                let name = l.command.action().name();
                available.iter().any(|a| a.name() == name)
            });
        let project = ws.project().cloned();
        let root = project.as_ref().map(|p| p.read(cx).root().to_path_buf());
        let main = project.as_ref().and_then(|p| {
            p.read(cx)
                .main_worktree()
                .map(|m| m.to_string_lossy().into_owned())
        });
        let home = home_dir();
        let projects: Vec<ListedProject> = UiState::get(cx)
            .recent_projects
            .iter()
            .filter(|p| main.as_deref() != Some(p.as_str()))
            .map(|p| ListedProject::new(p.clone(), home.as_deref()))
            .collect();
        let recent = root
            .as_ref()
            .and_then(|r| recent_files(cx).0.get(&*r.to_string_lossy()).cloned())
            .unwrap_or_default();
        let focus_return = window.focused(cx);
        let initial: SharedString = if mode == Mode::Commands {
            ">".into()
        } else {
            "".into()
        };
        let weak_ws = workspace.downgrade();
        let core = gitviber_ui::has_core(cx).then(|| gitviber_ui::core(cx));
        let palette = cx.new(|cx| {
            let state = cx.new(|cx| CommandState::new(window, cx));
            state.update(cx, |s, cx| s.set_query(initial.clone(), window, cx));
            let mut palette = Palette {
                state,
                mode,
                query: initial,
                workspace: weak_ws,
                root,
                commands,
                unavailable,
                unavailable_hit: None,
                quick: None,
                listing: None,
                recent,
                changes: None,
                projects,
                error: None,
                rows: Vec::new(),
                sections: Vec::new(),
                current: Rc::default(),
                focus_return,
                _load: None,
                matching: Arc::default(),
                _matching: None,
                stale: false,
                _listed: Vec::new(),
                _live: Live::new("Palette"),
            };
            if mode == Mode::Files {
                palette.list_files(cx);
            }
            if let Some(core) = core {
                palette.load(core, cx);
            }
            palette.rank(cx);
            palette
        });
        let shown = palette.clone();
        // No entrance animation: the palette is there, whole, on the frame after the key.
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(576.))
                .margin_top(px(90.))
                .close_button(false)
                .entrance(DialogEntrance::None)
                .p_0()
                .child(shown.clone())
        });
        // Focused here: focusing while the dialog draws asks for one more frame.
        let state = palette.read(cx).state.clone();
        state.update(cx, |s, cx| s.focus(window, cx));
        Some(palette)
    }

    fn panel_context(&self, cx: &App) -> PanelContext {
        PanelContext {
            workspace: self.workspace.clone(),
            project: self
                .workspace
                .upgrade()
                .and_then(|w| w.read(cx).project().cloned()),
        }
    }

    /// Quick open's files as it has them now, never waiting on git; a listing that lands while
    /// the palette is open comes in through `listed`.
    fn list_files(&mut self, cx: &mut Context<Self>) {
        let ctx = self.panel_context(cx);
        self.quick = Registry::get(cx)
            .quick_open()
            .map(|source| source(&ctx, cx));
        self.listing = Some(quick_open::status(&ctx, cx));
        if self._listed.is_empty() {
            self._listed
                .push(cx.observe_global::<QuickOpenFiles>(|p, cx| p.listed(cx)));
            if let Some(project) = &ctx.project {
                self._listed
                    .push(cx.observe(project, |p, _, cx| p.listed(cx)));
            }
        }
    }

    /// Quick open's lists or the project changed. Asking its source writes that global again, so
    /// it's asked only when this project's status moved (the repo opened, a listing landed or
    /// failed), or this would loop.
    fn listed(&mut self, cx: &mut Context<Self>) {
        let ctx = self.panel_context(cx);
        if self.listing.as_ref() == Some(&quick_open::status(&ctx, cx)) {
            return;
        }
        self.list_files(cx);
        self.rank(cx);
        cx.notify();
    }

    /// Open Changed File's list, read off the UI thread each time it's asked for.
    fn load(&mut self, core: Arc<Core>, cx: &mut Context<Self>) {
        if self.mode != Mode::Changes {
            return;
        }
        let read = cx.background_spawn(async move { api::changes::status(&core) });
        self._load = Some(cx.spawn(async move |this, cx| {
            let status = read.await;
            let _ = this.update(cx, |p, cx| {
                match status {
                    Ok(s) => p.changes = Some(changes_of(s)),
                    Err(e) => p.error = Some(e.into()),
                }
                p.rank(cx);
                cx.notify();
            });
        }));
    }

    fn rank(&mut self, cx: &mut Context<Self>) {
        self.matching.store(true, Ordering::Relaxed);
        self._matching = None;
        self.stale = false;
        self.rank_rows(cx);
        self.sections = sections(&self.rows);
    }

    fn rank_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.query.to_string();
        self.unavailable_hit = None;
        if let Some(q) = query.strip_prefix('>') {
            let recent = &UiState::get(cx).recent_commands;
            self.rows = rank(
                q,
                &self.commands,
                |l| l.search.as_str(),
                false,
                |l| recent.iter().position(|r| r == l.command.id),
            )
            .into_iter()
            .map(|(at, m)| {
                let listed = &self.commands[at];
                let (c, label) = (listed.command, &listed.label);
                let recent_tag = q.trim().is_empty() && recent.iter().any(|r| r == c.id);
                Row {
                    label: label.clone(),
                    hits: listed.label_hits(m.hits),
                    hint: None,
                    keys: keymap::current_bindings(c, cx)
                        .into_iter()
                        .next()
                        .map(Into::into),
                    icon: Some(command_icon(c)),
                    group: Some(if recent_tag {
                        "Recently used"
                    } else {
                        "Commands"
                    }),
                    path: false,
                    status: None,
                    run: Run::Command {
                        id: c.id,
                        action: c.action(),
                    },
                }
            })
            .collect();
            if self.rows.is_empty() && !q.trim().is_empty() {
                let hit = rank(q, &self.unavailable, |l| l.search.as_str(), false, |_| None);
                self.unavailable_hit = hit
                    .first()
                    .map(|(at, _)| self.unavailable[*at].label.clone());
            }
            return;
        }
        self.rows = match self.mode {
            Mode::Commands | Mode::Files => {
                // Opened as commands, the ">" since taken out: quick open's list, as ⌘P asks
                // for it.
                if self.quick.is_none() {
                    self.list_files(cx);
                }
                self.set_file_rows(&query, false, cx);
                return;
            }
            Mode::Changes => {
                let list = self.changes.as_deref().unwrap_or_default();
                rank(&query, list, |(_, f, _)| f.path.as_str(), true, |_| None)
                    .into_iter()
                    .map(|(at, m)| {
                        let (sel, f, kind) = &list[at];
                        Row {
                            label: f.path.clone().into(),
                            hits: m.hits,
                            hint: (!kind.is_empty()).then(|| SharedString::from(*kind)),
                            keys: None,
                            icon: None,
                            group: None,
                            path: true,
                            status: Some(f.status.clone().into()),
                            run: Run::Change(sel.clone()),
                        }
                    })
                    .collect()
            }
            Mode::Projects => rank(
                &query,
                &self.projects,
                |p| p.search.as_str(),
                true,
                |_| None,
            )
            .into_iter()
            .map(|(at, m)| {
                let p = &self.projects[at];
                let named = p.name.chars().count();
                Row {
                    label: p.name.clone(),
                    hits: m.hits.into_iter().filter(|h| *h < named).collect(),
                    hint: Some(p.place.clone()),
                    keys: None,
                    icon: Some(IconName::FolderGit2),
                    group: None,
                    path: false,
                    status: None,
                    run: Run::Terminal {
                        cwd: (&p.path).into(),
                    },
                }
            })
            .collect(),
        };
    }

    /// Sets the files' rows; a query over many files is matched in the background, unless `now`,
    /// the rows staying as they are until it's done.
    fn set_file_rows(&mut self, query: &str, now: bool, cx: &mut Context<Self>) {
        let Some(files) = self.quick.as_ref().map(|q| q.files.clone()) else {
            self.rows = Vec::new();
            return;
        };
        let query = prepare_query(query);
        let mut recent = HashMap::new();
        for (at, path) in self.recent.iter().enumerate() {
            recent.entry(path.clone()).or_insert(at);
        }
        if now || query.is_empty() || files.len() <= MATCH_ON_UI_THREAD {
            let found = rank_files(&query, &files, &recent, &AtomicBool::new(false));
            self.rows = self.file_rows(&files, found.unwrap_or_default(), query.is_empty());
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.matching = cancel.clone();
        self.stale = true;
        let matched = cx.background_spawn(async move {
            rank_files(&query, &files, &recent, &cancel).map(|found| (files, found))
        });
        self._matching = Some(cx.spawn(async move |this, cx| {
            let Some((files, found)) = matched.await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                p.stale = false;
                p.rows = p.file_rows(&files, found, false);
                p.sections = sections(&p.rows);
                cx.notify();
            });
        }));
    }

    fn file_rows(&self, files: &Candidates, found: Vec<(usize, Match)>, empty: bool) -> Vec<Row> {
        found
            .into_iter()
            .map(|(at, m)| {
                let label = files.texts()[at].clone();
                let recently = empty && self.recent.iter().any(|r| r.as_str() == label.as_ref());
                Row {
                    label: label.clone(),
                    hits: m.hits,
                    hint: None,
                    keys: None,
                    icon: None,
                    group: Some(if recently { "Recently opened" } else { "Files" }),
                    path: true,
                    status: None,
                    run: Run::File { path: label },
                }
            })
            .collect()
    }

    fn confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.stale {
            // Enter acts on what's typed, not on the rows the last query left.
            self.matching.store(true, Ordering::Relaxed);
            self._matching = None;
            self.stale = false;
            let query = self.query.to_string();
            self.set_file_rows(&query, true, cx);
            self.sections = sections(&self.rows);
        }
        let Some(row) = self.rows.get(row) else {
            return;
        };
        window.close_dialog(cx);
        match &row.run {
            Run::Command { id, action } => {
                let id = *id;
                UiState::update(cx, |s| s.add_recent_command(id));
                self.run_where_focus_was(action.as_ref(), window, cx);
            }
            Run::File { path } => {
                if let Some(root) = &self.root {
                    remember_file(&root.to_string_lossy(), path, cx);
                }
                let Some(open) = self.quick.as_ref().map(|q| q.open.clone()) else {
                    return;
                };
                let (path, ws) = (path.clone(), self.workspace.clone());
                window.defer(cx, move |window, cx| {
                    open(&path, window, cx);
                    if let Some(ws) = ws.upgrade() {
                        ws.update(cx, |ws, cx| ws.focus_center(window, cx));
                    }
                });
            }
            Run::Change(selection) => {
                let (selection, ws) = (selection.clone(), self.workspace.clone());
                window.defer(cx, move |window, cx| {
                    if let Some(ws) = ws.upgrade() {
                        ws.update(cx, |ws, cx| {
                            if ws.open(selection, false, window, cx) {
                                ws.focus_center(window, cx);
                            }
                        });
                    }
                });
            }
            Run::Terminal { cwd } => {
                let (cwd, ws) = (cwd.clone(), self.workspace.clone());
                window.defer(cx, move |window, cx| {
                    if let Some(ws) = ws.upgrade() {
                        open_terminal(&ws, cwd, window, cx);
                    }
                });
            }
        }
    }

    /// `action` with focus back where it was before the palette, which has closed.
    fn run_where_focus_was(&self, action: &dyn Action, window: &mut Window, cx: &mut App) {
        let (focus, action) = (self.focus_return.clone(), action.boxed_clone());
        window.defer(cx, move |window, cx| match focus {
            Some(focus) => {
                focus.focus(window, cx);
                focus.dispatch_action(action.as_ref(), window, cx);
            }
            None => window.dispatch_action(action, cx),
        });
    }

    /// A panel key pressed in the palette (`PANEL_KEYS`).
    fn pass_on(&mut self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        self.run_where_focus_was(action, window, cx);
    }

    /// PgUp / PgDn: a page of rows at a time, as every list steps, stopping at the ends.
    fn page(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let dir = match k.key.as_str() {
            "pageup" => -(PAGE as isize),
            "pagedown" => PAGE as isize,
            _ => return,
        };
        if k.modifiers.modified() {
            return;
        }
        cx.stop_propagation();
        let state = self.state.read(cx);
        let Some(last) = state.matched_count().checked_sub(1) else {
            return;
        };
        let at = state
            .selected_index()
            .map_or(0, |i| flat(&self.sections, i));
        let to = (at as isize + dir).clamp(0, last as isize) as usize;
        let to = path(&self.sections, to);
        self.state
            .update(cx, |s, cx| s.set_selected_index(Some(to), window, cx));
    }

    fn switch(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let query: SharedString = if mode == Mode::Commands {
            ">".into()
        } else {
            "".into()
        };
        if mode == Mode::Files && self.quick.is_none() {
            self.list_files(cx);
        }
        if mode != Mode::Commands && mode != self.mode {
            self.mode = mode;
            self.error = None;
            if gitviber_ui::has_core(cx) {
                self.load(gitviber_ui::core(cx), cx);
            }
        }
        self.query = query.clone();
        self.state
            .update(cx, |s, cx| s.set_query(query, window, cx));
        self.rank(cx);
        cx.notify();
    }

    fn empty_text(&self, cx: &App) -> SharedString {
        if self.query.starts_with('>') {
            // With no project open, no focus change brings a command in: a project does.
            let needs = if self.root.is_none() {
                "an open project"
            } else {
                "a file or panel in focus"
            };
            return match &self.unavailable_hit {
                Some(label) => format!("'{label}' isn't available here: it needs {needs}").into(),
                None => "No matching commands".into(),
            };
        }
        if let Some(e) = &self.error {
            return e.clone();
        }
        match self.mode {
            Mode::Changes => match &self.changes {
                None => "Reading the changes…".into(),
                Some(l) if l.is_empty() => "No changes".into(),
                Some(_) => "No matching changes".into(),
            },
            Mode::Projects => "No matching projects".into(),
            _ if self.root.is_none() => {
                "Open a repository to find its files · type > for commands".into()
            }
            _ => match &self.listing {
                None | Some(QuickOpenStatus::Opening | QuickOpenStatus::Listing) => {
                    "Listing files…".into()
                }
                Some(QuickOpenStatus::Failed(err)) => {
                    unlisted(err, crate::dialogs::needs_git::old(cx)).into()
                }
                Some(QuickOpenStatus::Listed) => "No matching files".into(),
            },
        }
    }

    fn placeholder(&self) -> &'static str {
        if self.query.starts_with('>') {
            return "Type a command";
        }
        match self.mode {
            Mode::Changes => "Open a changed file's diff · type > for commands",
            Mode::Projects => "Open a terminal in a project · type > for commands",
            _ => "Search files by name · type > for commands",
        }
    }
}

/// Why quick open has no files: the old git the launch check found, else git's first line.
fn unlisted(err: &str, old: Option<&GitInfo>) -> String {
    let why = match old {
        Some(git) => format!(
            "git {} is older than GitViber needs ({})",
            git.version.as_deref().unwrap_or_default(),
            git.minimum
        ),
        None => err.lines().next().unwrap_or(err).trim().to_string(),
    };
    format!("Could not list files: {why}")
}

/// A new terminal tab in `cwd`, the window staying where it is.
pub fn open_terminal(ws: &Entity<Workspace>, cwd: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(panel) = Workspace::ensure_panel(ws, "terminal", window, cx)
        .and_then(|p| p.view().downcast::<gitviber_terminal::TerminalPanel>().ok())
    else {
        return;
    };
    ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
    panel.update(cx, |p, cx| p.open_terminal(cwd, None, window, cx));
}

/// `text` with the matched characters (char indices) in `bold`.
fn highlighted(text: &SharedString, hits: &[usize], bold: FontWeight) -> StyledText {
    let bold = HighlightStyle {
        font_weight: Some(bold),
        ..Default::default()
    };
    let ranges: Vec<_> = text
        .char_indices()
        .enumerate()
        .filter(|(i, _)| hits.contains(i))
        .map(|(_, (b, c))| (b..b + c.len_utf8(), bold))
        .collect();
    StyledText::new(text.clone()).with_highlights(ranges)
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        // The list puts the highlight back on the first row when the one lit is gone.
        if self.current.get() >= self.rows.len() {
            self.current.set(0);
        }
        let items: Vec<CommandItem> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let (label, hits, hint, keys, icon, path, status) = (
                    row.label.clone(),
                    row.hits.clone(),
                    row.hint.clone(),
                    row.keys.clone(),
                    row.icon,
                    row.path,
                    row.status.clone(),
                );
                let (mono, current) = (t.fonts.code.clone(), self.current.clone());
                CommandItem::new().label(label.clone()).child(move |_, cx| {
                    #[cfg(test)]
                    tests::ROWS_BUILT.with(|n| n.set(n.get() + 1));
                    let t = cx.app_theme();
                    let lit = current.get() == i;
                    // Over the list's own row padding and its gray highlight: 28px at 12.5px,
                    // lit solid in the primary color. One height for every row, keycaps or
                    // not: the list measures one row for all (`uniform_rows`).
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .mx(px(-8.))
                        .my(px(-6.))
                        .px_2()
                        .py(px(6.))
                        .h(t.scaled(28.))
                        .overflow_hidden()
                        .rounded(px(4.))
                        .text_size(gpui_kit::rems(0.78125))
                        .line_height(t.scaled(16.))
                        .when(lit, |d| d.bg(t.primary).text_color(t.primary_foreground))
                        .when(path, |d| d.child(FileIcon::file(&label)))
                        .when_some(icon, |d, icon| {
                            d.child(Icon::new(icon).small().text_color(if lit {
                                t.primary_foreground
                            } else {
                                t.muted_foreground
                            }))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(highlighted(
                            &label,
                            &hits,
                            t.semibold(),
                        )))
                        .when_some(hint.clone(), |d, hint| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(mono.clone())
                                    .text_size(gpui_kit::rems(0.6875))
                                    .text_color(if lit {
                                        t.primary_foreground.opacity(0.75)
                                    } else {
                                        t.muted_foreground
                                    })
                                    .child(hint),
                            )
                        })
                        .when_some(keys.as_deref(), |d, k| {
                            d.child(Keycaps::chord(k).compact().lit(lit))
                        })
                        .when_some(status.clone(), |d, s| {
                            let letter = s.chars().next().unwrap_or('M');
                            d.child(StatusLetter(ChangeKind::from_letter(letter)))
                        })
                })
            })
            .collect();
        let (current, this) = (self.current.clone(), cx.entity().downgrade());
        let (selected, confirmed) = (self.sections.clone(), self.sections.clone());
        let this_confirm = this.clone();
        let empty = self.empty_text(cx);
        let run = if self.query.starts_with('>') {
            "run"
        } else {
            "open"
        };
        let mut command = Command::new(&self.state);
        if self.sections.is_empty() {
            command = command.items(items);
        } else {
            let mut items = items.into_iter();
            let ends = self
                .sections
                .iter()
                .skip(1)
                .copied()
                .chain([self.rows.len()]);
            for (&start, end) in self.sections.iter().zip(ends) {
                let group = CommandGroup::new()
                    .label(self.rows[start].group.unwrap_or_default())
                    .items(items.by_ref().take(end - start));
                command = command.group(group);
            }
        }
        div()
            // The palette's own keys switch it over, and the app's other keys stay out.
            .key_context(ROOT_CONTEXT)
            .on_key_down(cx.listener(Self::page))
            // One Escape closes it, whatever is typed: the list's own would first clear the
            // box, taking a command search's ">" with it.
            .capture_action(cx.listener(|_, _: &Cancel, window, cx| {
                cx.stop_propagation();
                window.close_dialog(cx);
            }))
            .map(|mut d| {
                for c in PANEL_KEYS.iter().filter_map(|id| keymap::command(id)) {
                    d = d.on_boxed_action(&*c.action(), cx.listener(Self::pass_on));
                }
                d
            })
            .on_action(
                cx.listener(|this, _: &workbench::ShowCommands, window, cx| {
                    this.switch(Mode::Commands, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &workbench::QuickOpen, window, cx| {
                if this.root.is_some() {
                    this.switch(Mode::Files, window, cx)
                }
            }))
            .child(
                command
                    .filterable(false)
                    .uniform_rows(true)
                    .bordered(false)
                    .max_h(px(420.))
                    .placeholder(self.placeholder())
                    .empty(move |_, _, cx| {
                        div()
                            .py_3()
                            .text_center()
                            .text_color(cx.app_theme().subtle)
                            .child(empty.clone())
                    })
                    .on_query(move |query, _, cx| {
                        let query = SharedString::from(query.to_string());
                        let _ = this.update(cx, |p, cx| {
                            p.query = query;
                            p.rank(cx);
                            cx.notify();
                        });
                    })
                    .footer(move |_, _, cx| {
                        let t = cx.app_theme();
                        div()
                            .border_t_1()
                            .border_color(t.border)
                            .px_3()
                            .py(px(6.))
                            .text_size(gpui_kit::rems(0.6875))
                            .text_color(t.muted_foreground)
                            .child(key_hints([
                                key_hint("enter", run),
                                (Keycaps::keys(["↑", "↓"]), "move".into()),
                                (Keycaps::keys(["PgUp", "PgDn"]), "page".into()),
                                key_hint("escape", "close"),
                            ]))
                    })
                    .on_select(move |index, _, _| current.set(flat(&selected, index)))
                    .on_confirm(move |index, window, cx| {
                        let row = flat(&confirmed, index);
                        let _ = this_confirm.update(cx, |p, cx| p.confirm(row, window, cx));
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;

    use gitviber_ui::workspace::{TabHandle, TabItem, register_opener, register_quick_open};
    use gpui_kit::{TestAppContext, VisualTestContext};

    thread_local! {
        /// Palette rows built into elements: measured or drawn.
        pub(super) static ROWS_BUILT: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn the_old_apps_recent_files_keep_their_roots_and_paths() {
        let old = serde_json::json!({
            "/r/a": ["src/x.rs", 3, "README.md"],
            "/r/b": [],
            "/r/c": "nope"
        });
        let files = legacy_files(Some(old)).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files["/r/a"], ["src/x.rs", "README.md"]);
        assert!(legacy_files(Some(serde_json::json!([1]))).is_none());
        assert!(legacy_files(None).is_none());
    }

    #[test]
    fn commands_read_without_a_prefix_and_are_found_by_their_area() {
        let by_id = |id| keymap::all_commands().find(|c| c.id == id).unwrap();
        let push = Listed::new(by_id("git.push"), None);
        assert_eq!(push.label.as_ref(), "Push");
        assert_eq!(push.search, "Git Push");
        let m = fuzzy::fuzzy_match(&prepare_query("git push"), &push.search).unwrap();
        assert_eq!(push.label_hits(m.hits), [0, 1, 2, 3]);
        let open = Listed::new(by_id("workbench.quickOpen"), None);
        assert_eq!(open.label.as_ref(), open.search);
        // Unique titles are what lets the palette drop the prefix.
        let mut titles: Vec<_> = keymap::all_commands().map(|c| c.title).collect();
        titles.sort_unstable();
        let n = titles.len();
        titles.dedup();
        assert_eq!(titles.len(), n);
    }

    #[test]
    fn recent_ones_come_first_with_an_empty_query() {
        let list = ["a.rs", "b.rs", "c.rs"];
        let recency = |s: &&str| match *s {
            "c.rs" => Some(0),
            "b.rs" => Some(1),
            _ => None,
        };
        let order: Vec<usize> = rank("", &list, |s| s, true, recency)
            .into_iter()
            .map(|(at, _)| at)
            .collect();
        assert_eq!(order, [2, 1, 0]);
        // A query ranks by score first.
        let order: Vec<usize> = rank("a", &list, |s| s, true, recency)
            .into_iter()
            .map(|(at, _)| at)
            .collect();
        assert_eq!(order[0], 0);
    }

    #[test]
    fn sections_head_only_a_mixed_list_and_map_back_to_rows() {
        let row = |group| Row {
            label: "x".into(),
            hits: Vec::new(),
            hint: None,
            keys: None,
            icon: None,
            group,
            path: false,
            status: None,
            run: Run::Terminal { cwd: "/r".into() },
        };
        let one = [row(Some("Commands")), row(Some("Commands"))];
        assert!(sections(&one).is_empty());
        assert!(sections(&[row(None), row(None)]).is_empty());
        let mixed = [
            row(Some("Recently used")),
            row(Some("Commands")),
            row(Some("Commands")),
            row(Some("Commands")),
        ];
        let s = sections(&mixed);
        assert_eq!(s, [0, 1]);
        for i in 0..mixed.len() {
            assert_eq!(flat(&s, path(&s, i)), i);
        }
        assert_eq!(path(&s, 2), IndexPath::new(1).section(1));
        // No sections: the list's rows are the palette's.
        assert_eq!(path(&[], 3), IndexPath::new(3));
        assert_eq!(flat(&[], IndexPath::new(3)), 3);
    }

    #[test]
    fn files_that_cant_be_listed_say_why() {
        let err = "error: unknown option `deduplicate'\nusage: git ls-files [<options>]";
        assert_eq!(
            unlisted(err, None),
            "Could not list files: error: unknown option `deduplicate'"
        );
        let old = GitInfo {
            state: "old",
            version: Some("2.15.0".into()),
            detail: None,
            minimum: "2.36".into(),
        };
        assert_eq!(
            unlisted(err, Some(&old)),
            "Could not list files: git 2.15.0 is older than GitViber needs (2.36)"
        );
    }

    struct Tab {
        focus: FocusHandle,
    }
    impl Render for Tab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.focus)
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

    /// The main window as the palette sees it: the active tab under a root that holds focus.
    struct Host {
        ws: Entity<Workspace>,
        focus: FocusHandle,
    }
    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = self.ws.update(cx, |ws, cx| ws.active_view(window, cx));
            div().size_full().track_focus(&self.focus).children(view)
        }
    }

    fn window<'a>(
        name: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Host>, &'a mut VisualTestContext) {
        gitviber_ui::test_support::config_dir(&format!("palette-{name}"));
        cx.update(gitviber_ui::init);
        let mut host = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let ws = cx.new(Workspace::new);
            Workspace::register_window(&ws, window, cx);
            let h = cx.new(|cx| Host {
                ws,
                focus: cx.focus_handle(),
            });
            host = Some(h.clone());
            gpui_kit::base::Root::new(h, window, cx)
        });
        let host = host.unwrap();
        cx.update(|window, cx| host.read(cx).focus.clone().focus(window, cx));
        cx.run_until_parked();
        (host, cx)
    }

    fn tab_focused(host: &Entity<Host>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let ws = host.read(cx).ws.read(cx);
            let tab = ws.tabs().active().and_then(|t| t.item.focus_handle(cx));
            tab.is_some_and(|f| f.is_focused(window))
        })
    }

    /// Return on a file (quick open's own open leaves focus where it was) or a change: the
    /// keyboard is in what opened, so PgDn scrolls it with no ⌘E first.
    #[gpui_kit::test]
    fn a_file_or_change_picked_takes_the_keyboard(cx: &mut TestAppContext) {
        let (host, cx) = window("focus", cx);
        cx.update(|_, cx| {
            for kind in ["file", "unstaged"] {
                register_opener(cx, kind, |_, _, cx| {
                    Some(TabHandle::new(cx.new(|cx| Tab {
                        focus: cx.focus_handle(),
                    })))
                });
            }
            register_quick_open(
                cx,
                Rc::new(|ctx: &PanelContext, _: &mut App| {
                    let ws = ctx.workspace.clone();
                    QuickOpen {
                        files: Arc::new(Candidates::new(vec!["src/a.rs".into()])),
                        open: Rc::new(move |path, window, cx| {
                            let file = Selection::File { path: path.into() };
                            if let Some(ws) = ws.upgrade() {
                                ws.update(cx, |ws, cx| ws.open(file, false, window, cx));
                            }
                        }),
                    }
                }),
            );
        });
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        cx.update(|window, cx| Palette::show(Mode::Files, &ws, window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(tab_focused(&host, cx), "the file's tab has the keyboard");

        // Back on the root, then a change picked from Open Changed File.
        cx.update(|window, cx| host.read(cx).focus.clone().focus(window, cx));
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Changes, &ws, window, cx))
            .unwrap();
        cx.update(|_, cx| {
            palette.update(cx, |p, cx| {
                let file = Arc::new(FileChange {
                    path: "src/b.rs".into(),
                    old_path: None,
                    status: "M".into(),
                    additions: None,
                    deletions: None,
                    oid: None,
                    index_oid: None,
                    conflict: None,
                    mode: None,
                    submodule: None,
                    nested: None,
                });
                p.changes = Some(vec![(Selection::Unstaged { file: file.clone() }, file, "")]);
                p.rank(cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| ws.read(cx).tabs().len()), 2);
        assert!(tab_focused(&host, cx), "the change's tab has the keyboard");
    }

    /// The main window with the top bar's project chip over the active tab.
    struct ChipHost {
        ws: Entity<Workspace>,
        focus: FocusHandle,
    }
    impl Render for ChipHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let ctx = self.ws.update(cx, |ws, cx| ws.context(cx));
            let chip = Registry::get(cx)
                .bar_items(gitviber_ui::workspace::BarSlot::TopChips)
                .into_iter()
                .find(|item| item.id == "project")
                .and_then(|item| (item.render)(&ctx, window, cx));
            div().size_full().track_focus(&self.focus).children(chip)
        }
    }

    /// Switch Project from the palette: the filter takes the keys on this window's project, the
    /// arrows, Home/End and the pages move through the rows, Esc gives focus back, ↵ opens the
    /// row's project.
    #[gpui_kit::test]
    fn switch_project_from_the_palette_takes_the_keys(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("palette-switch-project");
        let dir = gitviber_ui::test_support::temp_dir("palette-switch-project");
        let projects: Vec<PathBuf> = ["alpha", "beta", "gamma"]
            .iter()
            .map(|n| dir.join(n))
            .collect();
        for p in &projects {
            std::fs::create_dir_all(p).unwrap();
        }
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_refs::topbar::register(cx);
        });
        // The picker hands the project to the app's open (open_repo::open_saved, tested there).
        let opened = Rc::new(RefCell::new(Vec::new()));
        let record = opened.clone();
        cx.update(|cx| {
            gitviber_ui::workspace::set_saved_project_hooks(
                cx,
                gitviber_ui::workspace::SavedProjectHooks {
                    open: Rc::new(move |p, _| record.borrow_mut().push(PathBuf::from(p))),
                    locate: Rc::new(|_, _| {}),
                },
            )
        });
        let mut host = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let ws = cx.new(Workspace::new);
            Workspace::register_window(&ws, window, cx);
            let h = cx.new(|cx| ChipHost {
                ws,
                focus: cx.focus_handle(),
            });
            host = Some(h.clone());
            gpui_kit::base::Root::new(h, window, cx)
        });
        let host = host.unwrap();
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let alpha = projects[0].clone();
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.open_project(alpha, window, cx));
            host.read(cx).focus.clone().focus(window, cx);
            // Switch Project acts on the active window.
            window.activate_window();
            let recent = projects.iter().map(|p| p.to_string_lossy().into_owned());
            UiState::update(cx, |s| s.recent_projects = recent.collect());
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        };
        draw(cx);
        let switch = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| Palette::show(Mode::Commands, &ws, window, cx));
            cx.run_until_parked();
            cx.simulate_input("switch project");
            cx.simulate_keystrokes("enter");
            draw(cx);
            // Past any closing animation that could take focus back.
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            draw(cx);
        };
        let chip = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                gitviber_refs::project_picker::ProjectChip::of_window(window.window_handle(), cx)
                    .unwrap()
            })
        };
        let row = |cx: &mut VisualTestContext| {
            let chip = chip(cx);
            cx.update(|window, cx| chip.read(cx).key_row(window, cx))
        };
        let key = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            draw(cx);
            row(cx)
        };

        switch(cx);
        assert_eq!(row(cx), Some(0), "on this window's project");
        assert_eq!(key("down", cx), Some(1));
        assert_eq!(key("end", cx), Some(2));
        assert_eq!(key("down", cx), Some(0), "wraps");
        assert_eq!(key("up", cx), Some(2));
        assert_eq!(key("home", cx), Some(0));
        assert_eq!(key("pagedown", cx), Some(2));
        assert_eq!(key("pageup", cx), Some(0));
        // With text typed, Home and End are the caret's.
        cx.simulate_input("a");
        draw(cx);
        assert_eq!(key("down", cx), Some(1));
        assert_eq!(key("home", cx), Some(1));
        assert_eq!(key("end", cx), Some(1));
        cx.simulate_keystrokes("escape");
        draw(cx);
        let closed = chip(cx);
        assert!(!cx.update(|_, cx| closed.read(cx).is_open()));
        let back = cx.update(|window, cx| host.read(cx).focus.is_focused(window));
        assert!(back, "Esc gives focus back where it was");

        switch(cx);
        cx.simulate_keystrokes("down enter");
        draw(cx);
        assert_eq!(*opened.borrow(), [projects[1].clone()]);
        _ = std::fs::remove_dir_all(&dir);
    }

    /// A committed repository holding `a.rs` and `b.md`, opened in `host`'s workspace with the
    /// files crate's quick open; nothing has listed its files yet.
    fn open_repo(name: &str, host: &Entity<Host>, cx: &mut VisualTestContext) -> PathBuf {
        let repo = start_opening(name, host, cx);
        cx.run_until_parked();
        repo
    }

    /// `open_repo` with core still opening it.
    fn start_opening(name: &str, host: &Entity<Host>, cx: &mut VisualTestContext) -> PathBuf {
        let repo = gitviber_ui::test_support::temp_dir(&format!("palette-repo-{name}"));
        std::fs::write(repo.join("a.rs"), "fn main() {}\n").unwrap();
        std::fs::write(repo.join("b.md"), "# b\n").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "init",
        ]);
        cx.update(|_, cx| {
            gitviber_ui::install_core(cx);
            gitviber_files::init(cx);
        });
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(repo.clone(), window, cx)));
        repo
    }

    /// ⌘P before quick open's first listing: open at once and quiet, then the files show up,
    /// ranked by what was typed meanwhile.
    #[gpui_kit::test]
    fn files_listed_after_the_palette_opened_show_up(cx: &mut TestAppContext) {
        let (host, cx) = window("listing", cx);
        let repo = open_repo("listing", &host, cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Files, &ws, window, cx))
            .unwrap();
        let rows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let p = palette.read(cx);
                let rows: Vec<String> = p.rows.iter().map(|r| r.label.to_string()).collect();
                (rows, p.empty_text(cx))
            })
        };
        assert_eq!(rows(cx), (vec![], "Listing files…".into()));
        cx.update(|_, cx| {
            palette.update(cx, |p, cx| {
                p.query = "a".into();
                p.rank(cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(rows(cx).0, ["a.rs"]);
        _ = std::fs::remove_dir_all(&repo);
    }

    /// ⌘P while the repo still opens, with no explorer to list its files: they show up once
    /// it's open, not "Listing files…" for as long as the palette stays.
    #[gpui_kit::test]
    fn files_show_up_after_a_load_without_an_explorer(cx: &mut TestAppContext) {
        let (host, cx) = window("loading", cx);
        let repo = start_opening("loading", &host, cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Files, &ws, window, cx))
            .unwrap();
        let built = cx.update(|_, cx| {
            ws.read(cx)
                .built_panel(gitviber_files::explorer::PANEL_ID)
                .is_some()
        });
        assert!(!built, "nothing else lists the files");
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).empty_text(cx)),
            "Listing files…"
        );
        cx.update(|_, cx| {
            palette.update(cx, |p, cx| {
                p.query = "a".into();
                p.rank(cx);
            })
        });
        cx.run_until_parked();
        let rows = cx.update(|_, cx| {
            let p = palette.read(cx);
            p.rows
                .iter()
                .map(|r| r.label.to_string())
                .collect::<Vec<_>>()
        });
        assert_eq!(rows, ["a.rs"]);
        _ = std::fs::remove_dir_all(&repo);
    }

    /// Opened as commands and the ">" deleted by hand: the files come, as after ⌘P.
    #[gpui_kit::test]
    fn deleting_the_prefix_of_a_command_search_lists_the_files(cx: &mut TestAppContext) {
        let (host, cx) = window("unprefixed", cx);
        let repo = open_repo("unprefixed", &host, cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Commands, &ws, window, cx))
            .unwrap();
        settle(cx);
        cx.simulate_keystrokes("backspace");
        settle(cx);
        assert_eq!(labels(&palette, cx), ["a.rs", "b.md"]);
        _ = std::fs::remove_dir_all(&repo);
    }

    /// Quick open finding no files in an open repository says why, in git's words (an index
    /// git can't read here; an old git, the launch check's).
    #[gpui_kit::test]
    fn no_files_listed_shows_the_reason(cx: &mut TestAppContext) {
        let (host, cx) = window("unlisted", cx);
        let repo = open_repo("unlisted", &host, cx);
        std::fs::write(repo.join(".git/index"), "not an index").unwrap();
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Files, &ws, window, cx))
            .unwrap();
        cx.run_until_parked();
        let shown = cx.update(|_, cx| palette.read(cx).empty_text(cx));
        assert!(shown.starts_with("Could not list files: "), "{shown}");
        assert!(shown.contains("index"), "{shown}");
        _ = std::fs::remove_dir_all(&repo);
    }

    /// Found by what one would type for it, and picked, it sets what Settings → Appearance does.
    #[gpui_kit::test]
    fn the_theme_is_switched_from_the_palette(cx: &mut TestAppContext) {
        use gitviber_ui::Settings;
        use gitviber_ui::settings::Appearance;
        let (host, cx) = window("theme", cx);
        cx.update(|_, cx| crate::settings_window::install(cx));
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let all = ["System", "Light", "Dark"].map(|t| format!("Switch Theme: {t}"));
        for (query, found) in [
            ("theme", &all[..]),
            ("appearance", &all[..]),
            ("light", &all[1..2]),
            ("dark", &all[2..]),
        ] {
            let palette = cx
                .update(|window, cx| Palette::show(Mode::Commands, &ws, window, cx))
                .unwrap();
            settle(cx);
            cx.simulate_input(query);
            settle(cx);
            let labels = labels(&palette, cx);
            for label in found {
                assert!(labels.contains(label), "{query}: {labels:?}");
            }
            cx.simulate_keystrokes("escape");
            settle(cx);
        }
        for (query, set) in [
            ("theme dark", Appearance::Dark),
            ("theme light", Appearance::Light),
            ("theme system", Appearance::System),
        ] {
            cx.update(|window, cx| Palette::show(Mode::Commands, &ws, window, cx))
                .unwrap();
            settle(cx);
            cx.simulate_input(query);
            settle(cx);
            cx.simulate_keystrokes("enter");
            settle(cx);
            assert_eq!(cx.update(|_, cx| Settings::get(cx).appearance), set);
        }
    }

    /// The footer says "Esc close": one press, whatever is typed, in every mode.
    #[gpui_kit::test]
    fn one_escape_closes_it_whatever_is_typed(cx: &mut TestAppContext) {
        let (host, cx) = window("escape", cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        for mode in [Mode::Commands, Mode::Files, Mode::Changes, Mode::Projects] {
            for typed in ["", "set"] {
                cx.update(|window, cx| Palette::show(mode, &ws, window, cx))
                    .unwrap();
                settle(cx);
                cx.simulate_input(typed);
                settle(cx);
                cx.simulate_keystrokes("escape");
                settle(cx);
                let (open, back) = cx.update(|window, cx| {
                    let back = host.read(cx).focus.is_focused(window);
                    (window.has_active_dialog(cx), back)
                });
                assert!(!open, "{mode:?} with {typed:?}");
                assert!(back, "focus back where it was, {mode:?} with {typed:?}");
            }
        }
    }

    /// A query only commands that don't apply here match names one, and what it needs: an open
    /// project first, then focus.
    #[gpui_kit::test]
    fn a_command_that_needs_focus_elsewhere_is_named(cx: &mut TestAppContext) {
        let (host, cx) = window("unavailable", cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let shown = |query: &str, cx: &mut VisualTestContext| {
            let palette = cx
                .update(|window, cx| Palette::show(Mode::Commands, &ws, window, cx))
                .unwrap();
            cx.run_until_parked();
            cx.simulate_input(query);
            cx.run_until_parked();
            assert!(labels(&palette, cx).is_empty());
            let text = cx.update(|_, cx| palette.read(cx).empty_text(cx));
            cx.update(|window, cx| window.close_all_dialogs(cx));
            cx.run_until_parked();
            text
        };
        assert_eq!(
            shown("toggle blame", cx).as_ref(),
            "'Toggle Blame' isn't available here: it needs an open project"
        );
        let repo = open_repo("unavailable", &host, cx);
        assert_eq!(
            shown("toggle blame", cx).as_ref(),
            "'Toggle Blame' isn't available here: it needs a file or panel in focus"
        );
        assert_eq!(shown("qqqzzz", cx).as_ref(), "No matching commands");
        _ = std::fs::remove_dir_all(&repo);
    }

    /// New Terminal in Project lists each project by its folder's name over where it is, and
    /// finds it by either.
    #[gpui_kit::test]
    fn projects_are_named_and_found_by_their_place_too(cx: &mut TestAppContext) {
        let (host, cx) = window("projects", cx);
        cx.update(|_, cx| {
            let list = ["/w/code/app", "/w/site/web"].map(String::from).to_vec();
            UiState::update(cx, |s| s.recent_projects = list);
        });
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Projects, &ws, window, cx))
            .unwrap();
        cx.run_until_parked();
        let rows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let p = palette.read(cx);
                let hint = |r: &Row| r.hint.as_ref().map(|h| h.to_string());
                p.rows
                    .iter()
                    .map(|r| (r.label.to_string(), hint(r)))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            rows(cx),
            [
                ("app".into(), Some("/w/code/app".into())),
                ("web".into(), Some("/w/site/web".into()))
            ]
        );
        cx.simulate_input("site");
        cx.run_until_parked();
        assert_eq!(rows(cx), [("web".into(), Some("/w/site/web".into()))]);
    }

    /// Made-up repository paths, deterministic, `n` of them.
    fn fake_files(n: usize) -> Vec<String> {
        const DIRS: [&str; 8] = [
            "src",
            "crates/core",
            "crates/ui/src",
            "docs",
            "tests/fixtures",
            "vendor/lib",
            "assets/icons",
            "scripts",
        ];
        const WORDS: [&str; 10] = [
            "model", "view", "render", "state", "list", "commit", "branch", "panel", "terminal",
            "search",
        ];
        (0..n)
            .map(|i| {
                format!(
                    "{}/{}_{}/{}{}.rs",
                    DIRS[i % DIRS.len()],
                    WORDS[(i / 7) % WORDS.len()],
                    i % 53,
                    WORDS[(i / 3) % WORDS.len()],
                    i
                )
            })
            .collect()
    }

    /// Quick open over `files`, as the files crate registers it.
    fn register_files(files: &[String], cx: &mut VisualTestContext) {
        let files = Arc::new(Candidates::new(
            files.iter().map(|f| f.clone().into()).collect(),
        ));
        cx.update(|_, cx| {
            register_quick_open(
                cx,
                Rc::new(move |_: &PanelContext, _: &mut App| QuickOpen {
                    files: files.clone(),
                    open: Rc::new(|_, _, _| {}),
                }),
            )
        });
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| _ = window.draw(cx));
        }
    }

    fn labels(palette: &Entity<Palette>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let p = palette.read(cx);
            p.rows.iter().map(|r| r.label.to_string()).collect()
        })
    }

    /// The list sizes itself from one row: opening on a full page of files and typing build
    /// about the rows on screen, not every row listed.
    #[gpui_kit::test]
    fn only_the_rows_on_screen_are_built(cx: &mut TestAppContext) {
        let (host, cx) = window("uniform", cx);
        register_files(&fake_files(500), cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        ROWS_BUILT.with(|n| n.set(0));
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Files, &ws, window, cx))
            .unwrap();
        settle(cx);
        assert_eq!(labels(&palette, cx).len(), LIMIT);
        // `settle` draws 3 frames of the rows on screen (~30 in the test window, 90 measured);
        // measuring every row was 2 × 200 a frame, half of them still fails.
        const FEW: usize = 3 * 40;
        let built = ROWS_BUILT.with(|n| n.replace(0));
        assert!(built < FEW, "{built} rows built on open");
        cx.simulate_keystrokes("m");
        settle(cx);
        let built = ROWS_BUILT.with(|n| n.replace(0));
        assert!(built < FEW, "{built} rows built for a key");
    }

    /// Many files are matched off the UI thread: the rows stay until the answer comes, a newer
    /// query drops an older one's, and the ranking is the one matching on the UI thread gives.
    #[gpui_kit::test]
    fn many_files_are_matched_in_the_background(cx: &mut TestAppContext) {
        let (host, cx) = window("background", cx);
        let files = fake_files(MATCH_ON_UI_THREAD * 3);
        register_files(&files, cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Files, &ws, window, cx))
            .unwrap();
        settle(cx);
        let unfiltered = labels(&palette, cx);
        let query = |q: &str, cx: &mut VisualTestContext| {
            let q = SharedString::from(q.to_string());
            cx.update(|_, cx| {
                palette.update(cx, |p, cx| {
                    p.query = q;
                    p.rank(cx);
                })
            })
        };
        query("zzz", cx);
        query("listmod", cx);
        assert_eq!(
            labels(&palette, cx),
            unfiltered,
            "kept until the answer comes"
        );
        settle(cx);
        let expected: Vec<String> = rank("listmod", &files, |f| f.as_str(), true, |_| None)
            .into_iter()
            .map(|(at, _)| files[at].clone())
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(labels(&palette, cx), expected);
    }

    /// Enter while a background match runs opens the best row for what's typed, not one the
    /// previous query's rows held.
    #[gpui_kit::test]
    fn enter_during_a_background_match_opens_the_typed_querys_row(cx: &mut TestAppContext) {
        let (host, cx) = window("enter-pending", cx);
        let files = fake_files(MATCH_ON_UI_THREAD * 3);
        let candidates = Arc::new(Candidates::new(
            files.iter().map(|f| f.clone().into()).collect(),
        ));
        let opened: Rc<RefCell<Option<String>>> = Rc::default();
        let sink = opened.clone();
        cx.update(|_, cx| {
            register_quick_open(
                cx,
                Rc::new(move |_: &PanelContext, _: &mut App| {
                    let sink = sink.clone();
                    QuickOpen {
                        files: candidates.clone(),
                        open: Rc::new(move |path, _, _| {
                            *sink.borrow_mut() = Some(path.to_string())
                        }),
                    }
                }),
            )
        });
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let palette = cx
            .update(|window, cx| Palette::show(Mode::Files, &ws, window, cx))
            .unwrap();
        settle(cx);
        cx.update(|window, cx| {
            palette.update(cx, |p, cx| {
                p.query = "listmod".into();
                p.rank(cx);
                assert!(p.stale, "matched in the background");
                p.confirm(0, window, cx);
            })
        });
        settle(cx);
        let best = rank("listmod", &files, |f| f.as_str(), true, |_| None)[0].0;
        assert_eq!(opened.borrow().as_deref(), Some(files[best].as_str()));
    }

    /// Opening quick open over 20k files and typing into it, timed; run with --ignored
    /// --nocapture. Measures matching plus the list's layout, without a real window.
    #[gpui_kit::test]
    #[ignore]
    fn bench_quick_open_over_many_files(cx: &mut TestAppContext) {
        use std::time::Instant;
        let (host, cx) = window("bench", cx);
        let files = fake_files(20_000);
        register_files(&files, cx);
        let ws = cx.update(|_, cx| host.read(cx).ws.clone());
        let mut open = Vec::new();
        for _ in 0..3 {
            let t = Instant::now();
            let palette = cx.update(|window, cx| Palette::show(Mode::Files, &ws, window, cx));
            settle(cx);
            open.push(t.elapsed());
            assert!(palette.is_some());
            let mut keys = Vec::new();
            for key in ["s", "r", "c", "m", "o"] {
                let t = Instant::now();
                cx.simulate_keystrokes(key);
                settle(cx);
                keys.push(t.elapsed());
            }
            eprintln!("keys: {keys:?}");
            cx.simulate_keystrokes("escape");
            settle(cx);
        }
        eprintln!("open: {open:?}");
        let q = prepare_query("srcmo");
        let t = Instant::now();
        let n = files
            .iter()
            .filter_map(|f| fuzzy::match_path(&q, f))
            .count();
        eprintln!(
            "match_path over {}: {:?} ({n} hits)",
            files.len(),
            t.elapsed()
        );
        let candidates = Candidates::new(files.iter().map(|f| f.clone().into()).collect());
        let t = Instant::now();
        let top = rank_files(&q, &candidates, &HashMap::new(), &AtomicBool::new(false));
        eprintln!(
            "rank_files: {:?} ({} rows)",
            t.elapsed(),
            top.unwrap().len()
        );
    }
}
