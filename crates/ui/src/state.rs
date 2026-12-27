//! What the app remembers rather than what the user set: the window's place, the panels' sizes,
//! recent projects, each worktree's open tabs. Kept as state.json beside settings.json; an
//! unreadable file starts fresh, and a field that doesn't read drops alone.

use std::cell::Cell;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{App, Global, Task};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::projects::{ProjectOrg, put_back};
use crate::store;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowGeometry {
    #[serde(deserialize_with = "lenient")]
    pub x: f32,
    #[serde(deserialize_with = "lenient")]
    pub y: f32,
    #[serde(deserialize_with = "lenient")]
    pub width: f32,
    #[serde(deserialize_with = "lenient")]
    pub height: f32,
    #[serde(deserialize_with = "lenient")]
    pub maximized: bool,
    #[serde(deserialize_with = "lenient")]
    pub fullscreen: bool,
}

/// A fixed panel as the user left it: its open size in pixels, and whether they closed it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PanelSize {
    #[serde(deserialize_with = "lenient")]
    pub size: Option<f32>,
    #[serde(deserialize_with = "lenient")]
    pub collapsed: bool,
}

/// Which side of the center area the terminal panel docks to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalDock {
    #[default]
    Bottom,
    Right,
    Left,
}

/// Which top-level mode the left sidebar shows: Git views or live terminal Sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeftSidebarMode {
    #[default]
    Git,
    Sessions,
}

/// How the center area splits when a secondary tab group is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitAxis {
    #[default]
    Right,
    Bottom,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PanelSizes {
    #[serde(deserialize_with = "lenient")]
    pub left: PanelSize,
    #[serde(deserialize_with = "lenient")]
    pub right: PanelSize,
    #[serde(deserialize_with = "lenient")]
    pub bottom: PanelSize,
    /// Width of the terminal panel when docked to the Left or Right.
    #[serde(deserialize_with = "lenient")]
    pub terminal_side: PanelSize,
}

/// A tab as saved: what it shows (a `Selection`, kept as JSON so one this build can't read
/// drops alone) and whether it was the preview tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TabSnapshot {
    #[serde(deserialize_with = "lenient")]
    pub key: String,
    pub sel: serde_json::Value,
    #[serde(deserialize_with = "lenient")]
    pub preview: bool,
}

/// One worktree's workspace as it was left.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceSnapshot {
    #[serde(deserialize_with = "lenient_list")]
    pub tabs: Vec<TabSnapshot>,
    #[serde(deserialize_with = "lenient")]
    pub active: Option<String>,
    /// The left panel shown, by id ("changes", "history"…), and the right one.
    #[serde(deserialize_with = "lenient")]
    pub list_tab: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub right_panel: Option<String>,
    /// Viewed marks: `kind:path` → the file's content signature when it was marked.
    #[serde(deserialize_with = "lenient_list")]
    pub viewed: Vec<(String, String)>,
    /// The full ref the branch is reviewed against, while Changes shows that review.
    #[serde(deserialize_with = "lenient")]
    pub review: Option<String>,
    /// Secondary center split tabs (e.g. a Browser tab beside code) and its active key.
    #[serde(deserialize_with = "lenient_list")]
    pub secondary_tabs: Vec<TabSnapshot>,
    #[serde(deserialize_with = "lenient")]
    pub secondary_active: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedWorkspace {
    pub root: String,
    #[serde(flatten)]
    pub snapshot: WorkspaceSnapshot,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UiState {
    #[serde(deserialize_with = "lenient")]
    pub window: Option<WindowGeometry>,
    #[serde(deserialize_with = "lenient")]
    pub panels: PanelSizes,
    #[serde(deserialize_with = "lenient")]
    pub terminal_dock: TerminalDock,
    #[serde(deserialize_with = "lenient")]
    pub left_mode: LeftSidebarMode,
    #[serde(deserialize_with = "lenient")]
    pub center_split_axis: SplitAxis,
    /// Share of the center area given to the primary pane when split (0.2..=0.8).
    #[serde(deserialize_with = "lenient")]
    pub center_split_ratio: Option<f32>,
    /// Project roots, the latest first.
    #[serde(deserialize_with = "lenient_list")]
    pub recent_projects: Vec<String>,
    /// Command ids, the latest first, for the palette's empty query.
    #[serde(deserialize_with = "lenient_list")]
    pub recent_commands: Vec<String>,
    /// By worktree root, the latest saved first.
    #[serde(deserialize_with = "lenient_list")]
    pub workspaces: Vec<SavedWorkspace>,
    #[serde(deserialize_with = "lenient")]
    pub settings_section: Option<String>,
    /// Pins, folders, the sort and the colors of `recent_projects`.
    #[serde(deserialize_with = "lenient")]
    pub project_org: ProjectOrg,
    /// The one-time word on the keys' move to presets was closed (or not needed).
    #[serde(deserialize_with = "lenient")]
    pub keymap_preset_told: bool,
}

/// `UiState::remove_projects`, for `restore_projects`.
#[derive(Clone, Debug)]
pub struct SavedProjects {
    recent: Vec<String>,
    org: ProjectOrg,
    /// What the removal took: an Undo brings back these, not others removed since.
    pub gone: Vec<String>,
}

/// How many projects the list keeps besides those the user arranged or gave a look to
/// (`ProjectOrg::kept`), which stay until removed.
const RECENT_PROJECTS: usize = 200;
pub(crate) const RECENT_COMMANDS: usize = 30;
/// Agent worktrees come and go; keep only the most recently used.
pub(crate) const SAVED_WORKSPACES: usize = 30;

/// `item` first in `list`, once, at most `cap` long.
pub fn bump(list: &mut Vec<String>, item: &str, cap: usize) {
    list.retain(|i| i != item);
    list.insert(0, item.to_string());
    list.truncate(cap);
}

impl UiState {
    pub fn add_recent_project(&mut self, root: &str) {
        self.recent_projects.retain(|p| p != root);
        self.recent_projects.insert(0, root.to_string());
        self.cap_recent_projects();
        self.project_org.assign_colors(&self.recent_projects);
        self.project_org.keep_places(&self.recent_projects);
    }

    /// The oldest ones past the cap fall off the end, never a kept one or the one just opened.
    fn cap_recent_projects(&mut self) {
        let mut over = self
            .recent_projects
            .iter()
            .filter(|p| !self.project_org.kept(p))
            .count()
            .saturating_sub(RECENT_PROJECTS);
        let mut at = self.recent_projects.len();
        while over > 0 && at > 1 {
            at -= 1;
            if !self.project_org.kept(&self.recent_projects[at]) {
                let gone = self.recent_projects.remove(at);
                self.project_org.forget(&gone);
                over -= 1;
            }
        }
    }

    /// Off the list, with its pin, folder and color.
    pub fn forget_project(&mut self, root: &str) {
        self.recent_projects.retain(|p| p != root);
        self.project_org.forget(root);
    }

    /// `old` was moved to `new`, which takes its place in the list and keeps its arrangement.
    pub fn relocate_project(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        self.recent_projects.retain(|p| p != new);
        if let Some(p) = self.recent_projects.iter_mut().find(|p| *p == old) {
            *p = new.to_string();
        }
        self.project_org.relocate(old, new);
    }

    /// Clear Recent: the projects the user pinned or put in a folder stay, and `open`, the open
    /// projects' main folders.
    pub fn clear_recent_projects(&mut self, open: &[String]) {
        let (keep, gone): (Vec<String>, Vec<String>) = std::mem::take(&mut self.recent_projects)
            .into_iter()
            .partition(|p| self.project_org.organized(p) || open.contains(p));
        for p in &gone {
            self.project_org.forget(p);
        }
        self.recent_projects = keep;
    }

    /// Runs `remove` and keeps what it took off the list, as it was, for an Undo.
    pub fn remove_projects(&mut self, remove: impl FnOnce(&mut Self)) -> SavedProjects {
        let (recent, org) = (self.recent_projects.clone(), self.project_org.clone());
        remove(self);
        let gone = recent
            .iter()
            .filter(|p| !self.recent_projects.contains(p))
            .cloned()
            .collect();
        SavedProjects { recent, org, gone }
    }

    /// Puts back what `saved` took that the list lacks now, each where it was, with its pin,
    /// folder and color; what changed meanwhile stays. How many came back.
    pub fn restore_projects(&mut self, saved: SavedProjects) -> usize {
        let gone: Vec<&String> = saved
            .recent
            .iter()
            .filter(|p| saved.gone.contains(p) && !self.recent_projects.contains(p))
            .collect();
        for p in &gone {
            put_back(&mut self.recent_projects, p, &saved.recent);
            self.project_org.restore(p, &saved.org);
        }
        self.cap_recent_projects();
        self.project_org.assign_colors(&self.recent_projects);
        gone.iter()
            .filter(|p| self.recent_projects.contains(p))
            .count()
    }

    pub fn add_recent_command(&mut self, id: &str) {
        bump(&mut self.recent_commands, id, RECENT_COMMANDS);
    }

    pub fn workspace(&self, root: &str) -> Option<&WorkspaceSnapshot> {
        self.workspaces
            .iter()
            .find(|w| w.root == root)
            .map(|w| &w.snapshot)
    }

    /// Saves `root`'s workspace first, keeping the latest SAVED_WORKSPACES roots.
    pub fn save_workspace(&mut self, root: &str, snapshot: WorkspaceSnapshot) {
        self.workspaces.retain(|w| w.root != root);
        self.workspaces.insert(
            0,
            SavedWorkspace {
                root: root.to_string(),
                snapshot,
            },
        );
        self.workspaces.truncate(SAVED_WORKSPACES);
    }
}

#[derive(Default)]
struct SaveLater(Option<Task<()>>);

impl Global for SaveLater {}
impl Global for UiState {}

impl UiState {
    pub fn get(cx: &App) -> &UiState {
        cx.global::<UiState>()
    }

    /// Changes the state and stores it now.
    pub fn update(cx: &mut App, f: impl FnOnce(&mut UiState)) {
        f(cx.global_mut::<UiState>());
        save(cx);
    }

    /// Changes the state and stores it a moment later, once: for what changes many times a
    /// second (a window being dragged, a panel being resized).
    pub fn update_later(cx: &mut App, f: impl FnOnce(&mut UiState)) {
        f(cx.global_mut::<UiState>());
        if cx.default_global::<SaveLater>().0.is_some() {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(500));
        let task = cx.spawn(async move |cx| {
            timer.await;
            cx.update(|cx| {
                cx.global_mut::<SaveLater>().0 = None;
                save(cx);
            });
        });
        cx.global_mut::<SaveLater>().0 = Some(task);
    }
}

pub fn state_path() -> PathBuf {
    store::config_dir().join("state.json")
}

/// Writes the keys that changed into the file as it is now: another process's other keys stay.
fn save(cx: &mut App) {
    if let Ok(serde_json::Value::Object(map)) = serde_json::to_value(UiState::get(cx)) {
        store::save_object(cx, state_path(), map);
    }
}

/// Stores what `update_later` hasn't yet, on this thread: for quitting.
pub fn flush(cx: &mut App) {
    if cx.default_global::<SaveLater>().0.take().is_some() {
        save(cx);
    }
    store::flush(cx);
}

thread_local! {
    /// Set while state.json is read when a field held what this build can't take.
    static DROPPED: Cell<bool> = const { Cell::new(false) };
}

/// A field that doesn't read is its default; the rest of the file still counts.
pub(crate) fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_else(|_| {
        DROPPED.set(true);
        T::default()
    }))
}

/// A list keeps the items that read.
pub(crate) fn lenient_list<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    let Value::Array(items) = Value::deserialize(d)? else {
        DROPPED.set(true);
        return Ok(Vec::new());
    };
    Ok(items
        .into_iter()
        .filter_map(|item| {
            serde_json::from_value(item)
                .inspect_err(|_| DROPPED.set(true))
                .ok()
        })
        .collect())
}

/// The state in `map`, and whether some of it didn't read.
fn read(map: Map<String, Value>) -> Option<(UiState, bool)> {
    DROPPED.set(false);
    let state = serde_json::from_value(Value::Object(map)).ok()?;
    Some((state, DROPPED.take()))
}

/// A file that can't be read is moved aside (`state.json.bad-<time>`) rather than overwritten.
/// One with a field this build can't take keeps the rest: the file as it was is copied aside,
/// then saved without that field, so the next launch reads it whole.
pub(crate) fn init(cx: &mut App) {
    let path = state_path();
    let (state, dropped) = match store::read_object(&path).map(read) {
        Some(Some(read)) => read,
        Some(None) => {
            store::quarantine(&path);
            store::read_object(&path);
            (UiState::default(), false)
        }
        None => (UiState::default(), false),
    };
    let mut state = state;
    // As read, so that only what changes is written: a key this build reads otherwise than the
    // file has it keeps the file's. Not one that dropped a field, saved below without it.
    if !dropped && let Ok(Value::Object(map)) = serde_json::to_value(&state) {
        store::take_as_read(&path, map);
    }
    // A file from before colors or places were kept: given now, saved with the next change.
    state.project_org.assign_colors(&state.recent_projects);
    state.project_org.keep_places(&state.recent_projects);
    cx.set_global(state);
    if dropped {
        store::keep_copy(&path);
        save(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bump_moves_to_front_and_caps() {
        let mut list = vec!["a".to_string(), "b".into(), "c".into()];
        bump(&mut list, "c", 3);
        assert_eq!(list, ["c", "a", "b"]);
        bump(&mut list, "d", 3);
        assert_eq!(list, ["d", "c", "a"]);
    }

    #[test]
    fn pinned_and_filed_projects_outlast_the_cap_and_clear_recent() {
        let mut s = UiState::default();
        s.add_recent_project("/p/pinned");
        s.add_recent_project("/p/filed");
        s.project_org.toggle_pin("/p/pinned");
        let f = s.project_org.new_folder("Work");
        s.project_org
            .move_to("/p/filed", crate::projects::Place::Folder(f));
        s.add_recent_project("/p/icon");
        s.project_org.icons.insert("/p/icon".into(), 7);
        s.add_recent_project("/p/red");
        s.project_org.set_color("/p/red", Some("red"));
        let total = RECENT_PROJECTS + 10;
        for i in 0..total {
            s.add_recent_project(&format!("/p/{i}"));
        }
        // The cap counts only the ones the user didn't arrange or give a look.
        assert_eq!(s.recent_projects.len(), RECENT_PROJECTS + 4);
        assert!(s.project_org.icons.contains_key("/p/icon"));
        assert_eq!(s.project_org.swatch_of("/p/red").key, "red");
        assert!(s.recent_projects.ends_with(&[
            "/p/red".into(),
            "/p/icon".into(),
            "/p/filed".into(),
            "/p/pinned".into()
        ]));
        // The ones that fell off took their colors with them.
        assert!(!s.project_org.colors.contains_key("/p/0"));
        assert!(
            s.project_org
                .colors
                .contains_key(&format!("/p/{}", total - 1))
        );
        s.relocate_project("/p/pinned", "/q/pinned");
        assert_eq!(s.project_org.pinned, ["/q/pinned"]);
        // Located where it already was: it stays in the list.
        s.relocate_project("/q/pinned", "/q/pinned");
        assert!(s.recent_projects.contains(&"/q/pinned".to_string()));
        s.clear_recent_projects(&[]);
        assert_eq!(s.recent_projects, ["/p/filed", "/q/pinned"]);
        assert!(s.project_org.colored.is_empty());
        s.forget_project("/q/pinned");
        assert_eq!(s.recent_projects, ["/p/filed"]);
        assert!(s.project_org.pinned.is_empty());
    }

    #[test]
    fn clear_recent_keeps_the_open_project_and_undo_puts_the_rest_back() {
        let mut s = UiState::default();
        for p in ["/p/c", "/p/b", "/p/a"] {
            s.add_recent_project(p);
        }
        s.project_org.set_color("/p/b", Some("red"));
        s.project_org.toggle_pin("/p/c");
        let before = s.clone();
        let cleared = s.remove_projects(|s| s.clear_recent_projects(&["/p/b".into()]));
        assert_eq!(s.recent_projects, ["/p/b", "/p/c"]);
        assert_eq!(cleared.gone, ["/p/a"]);
        let forgot = s.remove_projects(|s| s.forget_project("/p/b"));
        // Opened and pinned meanwhile: it stays, and so does the pin.
        s.add_recent_project("/p/new");
        s.project_org.toggle_pin("/p/new");
        // The clear's Undo brings back only what the clear took.
        assert_eq!(s.restore_projects(cleared.clone()), 1);
        assert_eq!(s.recent_projects, ["/p/new", "/p/a", "/p/c"]);
        assert_eq!(s.restore_projects(forgot), 1);
        assert_eq!(s.recent_projects, ["/p/new", "/p/a", "/p/b", "/p/c"]);
        assert_eq!(s.project_org.pinned, ["/p/c", "/p/new"]);
        assert_eq!(
            s.project_org.colors.get("/p/b"),
            before.project_org.colors.get("/p/b")
        );
        assert!(s.project_org.colors.contains_key("/p/new"));
        // A second Undo finds nothing to bring back.
        assert_eq!(s.restore_projects(cleared), 0);
    }

    #[test]
    fn saved_workspaces_keep_the_latest_thirty() {
        let mut s = UiState::default();
        for i in 0..40 {
            s.save_workspace(
                &format!("/w/{i}"),
                WorkspaceSnapshot {
                    active: Some(format!("t{i}")),
                    ..Default::default()
                },
            );
        }
        s.save_workspace("/w/35", WorkspaceSnapshot::default());
        assert_eq!(s.workspaces.len(), 30);
        assert_eq!(s.workspaces[0].root, "/w/35");
        assert!(s.workspace("/w/5").is_none());
        assert_eq!(s.workspace("/w/39").unwrap().active.as_deref(), Some("t39"));
        let back: UiState = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn a_wrong_typed_field_drops_alone() {
        let map = serde_json::json!({
            "window": {"x": 10, "y": 20, "width": "wide", "height": 700},
            "panels": {"left": {"size": "x", "collapsed": true}, "right": {"size": 280}},
            "recentProjects": ["/a", 5, "/b"],
            "recentCommands": "palette",
            "workspaces": [
                {"root": 1},
                {"root": "/w", "active": "k", "tabs": [{"key": "k", "preview": "yes"}]},
            ],
            "settingsSection": 5,
        });
        let Value::Object(map) = map else {
            unreachable!()
        };
        let (s, dropped) = read(map).unwrap();
        assert!(dropped);
        let window = s.window.clone().unwrap();
        assert_eq!(
            (window.x, window.y, window.width, window.height),
            (10., 20., 0., 700.)
        );
        assert_eq!(
            s.panels.left,
            PanelSize {
                size: None,
                collapsed: true
            }
        );
        assert_eq!(s.panels.right.size, Some(280.));
        assert_eq!(s.recent_projects, ["/a", "/b"]);
        assert!(s.recent_commands.is_empty());
        assert_eq!(s.workspaces.len(), 1);
        let w = s.workspace("/w").unwrap();
        assert_eq!(w.active.as_deref(), Some("k"));
        assert_eq!(w.tabs[0].key, "k");
        assert!(!w.tabs[0].preview);
        assert!(s.settings_section.is_none());
        // A whole file reads without a drop.
        let Value::Object(map) = serde_json::to_value(&s).unwrap() else {
            unreachable!()
        };
        assert_eq!(read(map), Some((s, false)));
    }

    /// The file as it was is copied aside once, and saved again without the field that didn't
    /// read: the next launch finds it whole and copies nothing.
    #[gpui_kit::test]
    fn a_partly_read_file_is_kept_once_and_saved(cx: &mut gpui_kit::TestAppContext) {
        let dir = crate::test_support::config_dir("state-partial");
        let original =
            r#"{"recentProjects": ["/a"], "panels": {"left": {"size": "x"}}, "theirs": 1}"#;
        std::fs::write(dir.join("state.json"), original).unwrap();
        let copies = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("state.json.bad-")
                })
                .map(|e| e.path())
                .collect::<Vec<_>>()
        };
        cx.update(init);
        cx.run_until_parked();
        cx.update(flush);
        assert_eq!(
            cx.update(|cx| UiState::get(cx).recent_projects.clone()),
            ["/a"]
        );
        let kept = copies();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), original);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap())
                .unwrap();
        assert_eq!(saved["panels"]["left"]["size"], Value::Null);
        assert_eq!(saved["recentProjects"], serde_json::json!(["/a"]));
        assert_eq!(saved["theirs"], 1);
        cx.update(init);
        cx.run_until_parked();
        assert_eq!(copies().len(), 1);
    }

    /// Fields of the project arrangement a newer build wrote stay through this one's saves, and
    /// an unrelated change leaves the arrangement as the file has it.
    #[gpui_kit::test]
    fn a_newer_builds_project_fields_survive(cx: &mut gpui_kit::TestAppContext) {
        let path = crate::test_support::config_dir("state-newer").join("state.json");
        let org = serde_json::json!({
            "sort": "manual",
            "pinned": ["/a"],
            "folders": [{"id": 1, "name": "Fun", "icon": "star", "projects": ["/b"]}],
            "groups": {"x": 1},
        });
        let file = serde_json::json!({"recentProjects": ["/a", "/b"], "projectOrg": org});
        std::fs::write(&path, file.to_string()).unwrap();
        let read =
            || -> Value { serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap() };
        cx.update(init);
        cx.update(|cx| UiState::update(cx, |s| s.settings_section = Some("git".into())));
        cx.run_until_parked();
        cx.update(flush);
        assert_eq!(read()["settingsSection"], "git");
        cx.update(|cx| UiState::update(cx, |s| s.project_org.rename_folder(1, "Play")));
        cx.run_until_parked();
        cx.update(flush);
        let saved = read();
        assert_eq!(saved["projectOrg"]["folders"][0]["name"], "Play");
        assert_eq!(saved["projectOrg"]["folders"][0]["icon"], "star");
        assert_eq!(saved["projectOrg"]["groups"], org["groups"]);
    }

    #[test]
    fn a_broken_or_partial_file_reads() {
        assert!(serde_json::from_str::<UiState>("{oops").is_err());
        let s: UiState = serde_json::from_str(
            r#"{"recentProjects": ["/x"], "panels": {"left": {"size": 300}}}"#,
        )
        .unwrap();
        assert_eq!(s.recent_projects, ["/x"]);
        assert_eq!(s.panels.left.size, Some(300.0));
        assert!(!s.panels.left.collapsed);
    }
}
