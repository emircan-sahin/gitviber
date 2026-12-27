//! The saved projects: the welcome screen lists them flat, in the top bar picker's arrangement
//! with its folders open (a click or ↵ opens one, a drag reorders, hover actions and a
//! right-click menu, also ⇧F10, do the rest, ⌫ removes one; a folder that was moved sinks
//! below the others and offers Locate…), and the rail at the window's left edge (`rail`,
//! Settings → Appearance → Project rail) keeps them a click away.

mod detect;
mod icons;
mod rail;
pub use rail::{ProjectRail, WIDTH as RAIL_WIDTH};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gitviber_core::api;
use gitviber_ui::actions::{project as project_cmds, terminal as term_cmds};
use gitviber_ui::projects::{DropOn, Place, ProjectOrg, home_dir, home_relative, project_name};
use gitviber_ui::widgets::{DraggedProject, Ends, list_step, own_scroll, project_tile};
use gitviber_ui::workspace::{
    SavedProjectHooks, Slot, Toast, forget_project, set_saved_project_hooks,
};
use gitviber_ui::{ActiveAppTheme, UiState, Workspace};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, FocusHandle,
    Global, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    PathPromptOptions, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Task, Window, div, prelude::FluentBuilder as _, px, rems,
};

use crate::help::{open_url, toast};

#[derive(Clone, Debug, Default, PartialEq)]
struct Info {
    exists: bool,
    github: Option<String>,
}

/// What each saved folder is now, asked when a list of them is drawn: the first time, after the
/// list changed, and after a window came forward, so a moved folder shows up soon. Never while
/// no list shows.
///
/// Whether a folder is there is a `stat`; where it lives on GitHub is a git call, so that answer
/// is kept and asked again only when old, however often the app comes forward.
#[derive(Default)]
struct Infos {
    by_path: HashMap<String, Info>,
    asked: Vec<String>,
    /// When each folder's remote was last read.
    remote_at: HashMap<String, Instant>,
    /// A window came forward since the last ask.
    stale: bool,
    _task: Option<Task<()>>,
}

impl Global for Infos {}

/// How many folders are looked at at once: a dead network mount holds up its own lane only.
const LANES: usize = 4;
const REMOTE_AGE: Duration = Duration::from_secs(30 * 60);

/// `paths` dealt into `LANES` lanes.
fn lanes(paths: &[String]) -> Vec<Vec<String>> {
    (0..LANES)
        .map(|i| paths.iter().skip(i).step_by(LANES).cloned().collect())
        .filter(|l: &Vec<String>| !l.is_empty())
        .collect()
}

/// The folders whose remote hasn't been read, or was read long ago.
fn remotes_due(paths: &[String], read: &HashMap<String, Instant>, now: Instant) -> Vec<String> {
    paths
        .iter()
        .filter(|p| {
            read.get(*p)
                .is_none_or(|at| now.duration_since(*at) >= REMOTE_AGE)
        })
        .cloned()
        .collect()
}

/// A window came forward: a folder moved meanwhile is asked about when a list is drawn next.
pub fn mark_stale(cx: &mut App) {
    cx.default_global::<Infos>().stale = true;
}

/// Asks again about the saved folders when what's known is old, or at once (`force`).
fn refresh(force: bool, cx: &mut App) {
    if !gitviber_ui::has_core(cx) {
        return;
    }
    // Compared before it's copied: this runs on every draw of a list.
    let infos = cx.try_global::<Infos>();
    let list = &UiState::get(cx).recent_projects;
    if !force && infos.is_some_and(|i| !i.stale && i.asked == *list) {
        return;
    }
    let list = list.clone();
    let now = Instant::now();
    let infos = cx.default_global::<Infos>();
    infos.stale = false;
    infos.asked = list.clone();
    let due = remotes_due(&list, &infos.remote_at, now);
    infos.remote_at.extend(due.iter().map(|p| (p.clone(), now)));
    let core = gitviber_ui::core(cx);
    let task = cx.spawn(async move |cx| {
        let cx: &AsyncApp = cx;
        let there = lanes(&list).into_iter().map(|lane| async move {
            let found = cx
                .background_spawn(async move {
                    lane.into_iter()
                        .map(|p| {
                            let exists = std::path::Path::new(&p).is_dir();
                            (p, exists)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            cx.update(|cx| {
                note(cx, found, |info, exists| {
                    info.exists = exists;
                    if !exists {
                        info.github = None;
                    }
                })
            });
        });
        futures::future::join_all(there).await;
        let remotes = lanes(&due).into_iter().map(|lane| {
            let core = core.clone();
            async move {
                for path in lane {
                    let (core, asked) = (core.clone(), path.clone());
                    let github = cx
                        .background_spawn(async move { api::repo::project_github(&core, asked) })
                        .await;
                    cx.update(|cx| note(cx, vec![(path, github)], |info, g| info.github = g));
                }
            }
        });
        futures::future::join_all(remotes).await;
    });
    cx.default_global::<Infos>()._task = Some(task);
}

/// Takes what was found into each folder's info, drawing again only if it changed.
fn note<T>(cx: &mut App, found: Vec<(String, T)>, set: impl Fn(&mut Info, T)) {
    let infos = cx.default_global::<Infos>();
    let mut changed = false;
    for (path, value) in found {
        let was = infos.by_path.get(&path).cloned();
        let mut info = was.clone().unwrap_or(Info {
            exists: true,
            github: None,
        });
        set(&mut info, value);
        changed |= was.as_ref() != Some(&info);
        infos.by_path.insert(path, info);
    }
    if changed {
        cx.refresh_windows();
    }
}

fn info(path: &str, cx: &App) -> Option<Info> {
    cx.try_global::<Infos>()?.by_path.get(path).cloned()
}

/// The order shown: folders that are gone sink below the rest, each group in the user's order.
pub fn shown_order(list: &[String], gone: impl Fn(&str) -> bool) -> Vec<String> {
    let (here, away): (Vec<&String>, Vec<&String>) = list.iter().partition(|p| !gone(p));
    here.into_iter().chain(away).cloned().collect()
}

fn forget(path: &str, cx: &mut App) {
    let removed = forget_project(path, cx);
    toast(removed, cx);
}

/// How the ui crate's views (the refs picker, the not-found warning) open and locate a project.
pub fn install(cx: &mut App) {
    // Each saved project's picture, now and as they're added.
    cx.observe_global::<UiState>(detect::look_for_new).detach();
    detect::look_for_new(cx);
    set_saved_project_hooks(
        cx,
        SavedProjectHooks {
            open: Rc::new(open_project),
            locate: Rc::new(locate),
        },
    );
}

/// Changes the arrangement and stores it.
fn arrange(cx: &mut App, f: impl FnOnce(&mut ProjectOrg, &[String])) {
    UiState::update(cx, |s| {
        let recent = s.recent_projects.clone();
        f(&mut s.project_org, &recent)
    });
}

/// Makes a folder holding the project, its name ready to type.
pub type NewFolder = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// A saved project's right-click menu, wherever one is listed. `main`: the window's project,
/// by its main folder; `away`: set while the window is in one of its worktrees. Without
/// `new_folder` the list shows no folders, so the menu has none.
pub fn project_menu(
    menu: PopupMenu,
    path: &str,
    main: Option<&str>,
    away: Option<&Away>,
    new_folder: Option<NewFolder>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let found = info(path, cx);
    let missing = found.as_ref().is_some_and(|i| !i.exists);
    let github = found.and_then(|i| i.github);
    let current = main == Some(path);
    let away = away.filter(|_| current);
    let p = path.to_string();
    let org = &UiState::get(cx).project_org;
    let place = org.place_of(path);
    let folders: Vec<(u64, String)> = org.folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let mut m = menu;
    if missing {
        let l = p.clone();
        m = m.item(
            PopupMenuItem::new("Locate…")
                .icon(IconName::FolderSearch)
                .on_click(move |_, _, cx| locate(&l, cx)),
        );
    } else {
        let terminal = terminal_dir(&p, away);
        let (o, r) = (p.clone(), p.clone());
        let open_label: SharedString =
            away.map_or_else(|| "Open".into(), |a| a.open_label().into());
        m = m
            .item(
                PopupMenuItem::new(open_label)
                    .icon(IconName::FolderOpen)
                    // Opening the open project does nothing, unless the window is away.
                    .disabled(current && away.is_none())
                    .on_click(move |_, _, cx| open_project(&o, cx)),
            )
            .item(
                PopupMenuItem::new("New Terminal")
                    .icon(IconName::SquareTerminal)
                    .on_click(move |_, window, cx| terminal_in(&terminal, window, cx)),
            )
            .item(
                PopupMenuItem::new(crate::menus::reveal_label())
                    .icon(IconName::FolderSearch)
                    .on_click(move |_, _, cx| reveal(&r, cx)),
            );
        if let Some(repo) = github {
            m = m.item(
                PopupMenuItem::new("Open on GitHub")
                    .icon(IconName::ExternalLink)
                    .on_click(move |_, _, cx| open_url(format!("https://github.com/{repo}"), cx)),
            );
        }
    }

    let pinned = place == Place::Pinned;
    let pin = p.clone();
    m = m.separator().item(
        PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" })
            .icon(if pinned {
                IconName::PinOff
            } else {
                IconName::Pin
            })
            .on_click(move |_, _, cx| arrange(cx, |o, _| o.toggle_pin(&pin))),
    );
    if let Some(new_folder) = new_folder {
        if !folders.is_empty() {
            let filed = p.clone();
            m = m.submenu_with_icon(
                Some(Icon::new(IconName::Folder)),
                "Move to Folder",
                window,
                cx,
                move |mut sub, _, _| {
                    for (id, name) in &folders {
                        let (id, p) = (*id, filed.clone());
                        sub = sub.item(
                            PopupMenuItem::new(name.clone())
                                .checked(place == Place::Folder(id))
                                .on_click(move |_, _, cx| {
                                    arrange(cx, |o, _| o.move_to(&p, Place::Folder(id)))
                                }),
                        );
                    }
                    if matches!(place, Place::Folder(_)) {
                        let p = filed.clone();
                        sub = sub.separator().item(
                            PopupMenuItem::new("Remove from Folder").on_click(move |_, _, cx| {
                                arrange(cx, |o, _| o.move_to(&p, Place::Loose))
                            }),
                        );
                    }
                    sub
                },
            );
        }
        let with = p.clone();
        m = m.item(
            PopupMenuItem::new("New Folder with This…")
                .icon(IconName::FolderPlus)
                .on_click(move |_, window, cx| new_folder(with.clone(), window, cx)),
        );
    }

    let pictured = p.clone();
    m = m.separator().submenu_with_icon(
        Some(Icon::new(IconName::Image)),
        "Icon",
        window,
        cx,
        move |sub, _, _| {
            let (auto, choose, site) = (pictured.clone(), pictured.clone(), pictured.clone());
            sub.item(
                PopupMenuItem::new("Automatic").on_click(move |_, _, cx| detect::again(&auto, cx)),
            )
            .item(
                PopupMenuItem::new("Choose Image…")
                    .on_click(move |_, _, cx| icons::choose(choose.clone(), cx)),
            )
            .item(
                PopupMenuItem::new("From Website…")
                    .on_click(move |_, window, cx| icons::website(site.clone(), window, cx)),
            )
        },
    );
    m = gitviber_refs::project_picker::color_submenu(m, path, window, cx);

    let (cp, cn, f) = (p.clone(), p.clone(), p);
    m.separator()
        .item(
            PopupMenuItem::new("Copy Path")
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| copy(&cp, "Path copied", cx)),
        )
        .item(
            PopupMenuItem::new("Copy Name")
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| copy(project_name(&cn), "Name copied", cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new("Remove from List")
                .icon(IconName::X)
                .disabled(current)
                .on_click(move |_, _, cx| forget(&f, cx)),
        )
}

/// In the main window, once git says what it is; a gone one says so (open_repo).
pub fn open_project(path: &str, cx: &mut App) {
    crate::open_repo::open_saved(PathBuf::from(path), cx);
}

/// A terminal in a project, the window staying where it is.
fn terminal_in(path: &str, window: &mut Window, cx: &mut App) {
    let Some(ws) = Workspace::for_window(window, cx) else {
        return;
    };
    let Some(panel) = Workspace::ensure_panel(&ws, "terminal", window, cx)
        .and_then(|p| p.view().downcast::<gitviber_terminal::TerminalPanel>().ok())
    else {
        return window.dispatch_action(Box::new(term_cmds::New), cx);
    };
    ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
    let dir = PathBuf::from(path);
    panel.update(cx, |p, cx| p.open_terminal(dir, None, window, cx));
}

fn reveal(path: &str, cx: &mut App) {
    let (core, path) = (gitviber_ui::core(cx), path.to_string());
    let revealed = cx.background_spawn(async move { api::repo::reveal_project(&core, path) });
    cx.spawn(async move |cx| {
        if let Err(err) = revealed.await {
            cx.update(|cx| toast(Toast::error(err).title("Couldn't show the folder"), cx));
        }
    })
    .detach();
}

fn copy(text: &str, what: &'static str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
    toast(Toast::success(text.to_string()).title(what), cx);
}

/// Pick the new place of a folder that was moved: it takes the old one's place in the list.
fn locate(path: &str, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Locate".into()),
    });
    let old = path.to_string();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = picked.await else {
            return;
        };
        let Some(new) = paths.into_iter().next() else {
            return;
        };
        // Keyed as opening it keys it, so a subfolder or a linked worktree doesn't leave the
        // old entry beside a new one for the real root.
        let new = cx
            .background_spawn(async move {
                api::repo::project_key(&new).unwrap_or_else(|| new.to_string_lossy().into_owned())
            })
            .await;
        cx.update(|cx| {
            let (old, put) = (old.clone(), new.clone());
            UiState::update(cx, move |s| s.relocate_project(&old, &put));
            refresh(true, cx);
            open_project(&new, cx);
        });
    })
    .detach();
}

/// The window is in a linked worktree of the open project: its row then opens the main folder,
/// as a row of another project would.
#[derive(Clone, Debug, PartialEq)]
pub struct Away {
    /// The worktree the window is in: the row's New Terminal starts there, as + does.
    root: String,
    folder: String,
    main_branch: Option<String>,
}

/// Set while the window is in `root` and not in the project's `main` folder.
pub fn away_of(root: &str, main: &str, worktrees: &[gitviber_core::git::Worktree]) -> Option<Away> {
    (root != main).then(|| Away {
        root: root.to_string(),
        folder: project_name(root).to_string(),
        main_branch: worktrees
            .iter()
            .find(|w| w.main)
            .and_then(|w| w.branch.clone()),
    })
}

/// Where a row's New Terminal starts: in the worktree the window is in, for the open project's
/// row (`away` is set only on that one), as the terminal's + does.
fn terminal_dir(path: &str, away: Option<&Away>) -> String {
    away.map_or_else(|| path.to_string(), |a| a.root.clone())
}

impl Away {
    fn open_label(&self) -> String {
        match &self.main_branch {
            Some(branch) => format!("Open the main folder, on {branch}"),
            None => "Open the main folder".into(),
        }
    }
}

/// A list's keyboard state, kept while it shows: one focus for the list, the row the keys act
/// on (by path, so a reorder keeps it), and the scroll that brings that row into view.
struct Keys {
    focus: FocusHandle,
    row: Option<String>,
    /// Moved there by a key: the row shows a ring, as a click's doesn't.
    by_key: bool,
    scroll: ScrollHandle,
}

/// The row the keys act on: the one moved to, else the open project's, else the first.
fn key_row(shown: &[String], row: Option<&str>, current: Option<&str>) -> usize {
    let at = |p: Option<&str>| p.and_then(|p| shown.iter().position(|s| s == p));
    at(row).or_else(|| at(current)).unwrap_or(0)
}

impl Keys {
    fn go(&mut self, row: Option<&String>, cx: &mut Context<Self>) {
        self.row = row.cloned();
        self.by_key = true;
        cx.notify();
    }
}

/// ↑/↓, ↵/Space and ⇧F10 on the row the keys act on.
fn key_down(
    keys: &Entity<Keys>,
    shown: &[String],
    current: Option<&str>,
    away: bool,
    e: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let k = &e.keystroke;
    let at = key_row(shown, keys.read(cx).row.as_deref(), current);
    let Some(path) = shown.get(at) else { return };
    if gitviber_refs::ui::is_menu_key(k) {
        let scroll = keys.read(cx).scroll.clone();
        if let Some(mut row) = scroll.bounds_for_item(at) {
            // Bounds as laid out; the list draws them scrolled.
            row.origin += scroll.offset();
            gitviber_refs::ui::open_row_menu(row, window, cx);
        }
        return cx.stop_propagation();
    }
    let m = k.modifiers;
    if m.platform || m.control || m.alt || m.shift {
        return;
    }
    if let Some(to) = list_step(k, Some(at), shown.len(), Ends::Stop, false) {
        keys.update(cx, |k, cx| k.go(shown.get(to), cx));
        keys.read(cx).scroll.scroll_to_item(to);
        return cx.stop_propagation();
    }
    match k.key.as_str() {
        "enter" | "space" => {
            if info(path, cx).is_some_and(|i| !i.exists) {
                locate(path, cx)
            } else if away || current != Some(path.as_str()) {
                open_project(path, cx)
            }
        }
        _ => return,
    }
    cx.stop_propagation();
}

/// ⌫: removes the keys' row (not the open project), the keys going on to its neighbour.
fn forget_key_row(keys: &Entity<Keys>, shown: &[String], current: Option<&str>, cx: &mut App) {
    let at = key_row(shown, keys.read(cx).row.as_deref(), current);
    let Some(path) = shown.get(at).filter(|p| current != Some(p.as_str())) else {
        return;
    };
    let next = shown
        .get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|i| shown.get(i)));
    keys.update(cx, |k, cx| k.go(next, cx));
    forget(path, cx);
}

/// The list. `current`: the open project's main folder, which can't be removed and doesn't open
/// again (unless the window is `away` in another worktree of it); `compact`: a line a row without
/// hover actions, for the narrow sidebar; `max_h`: taller than that, it scrolls.
pub fn list(
    id: &'static str,
    current: Option<String>,
    away: Option<Away>,
    compact: bool,
    max_h: Option<f32>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    refresh(false, cx);
    let keys = window.use_keyed_state(SharedString::from(format!("{id}-keys")), cx, |_, cx| Keys {
        focus: cx.focus_handle().tab_stop(true),
        row: None,
        by_key: false,
        scroll: ScrollHandle::new(),
    });
    let cx: &App = cx;
    let (focus, scroll) = {
        let k = keys.read(cx);
        (k.focus.clone(), k.scroll.clone())
    };
    let focused = focus.is_focused(window);
    let state = UiState::get(cx);
    let recent = state.recent_projects.clone();
    let org = state.project_org.clone();
    let gone = |p: &str| info(p, cx).is_some_and(|i| !i.exists);
    let shown = shown_order(&org.flat(&recent), gone);
    let key_at = focused.then(|| key_row(&shown, keys.read(cx).row.as_deref(), current.as_deref()));
    let ring = keys.read(cx).by_key;
    let home = home_dir();
    let t = cx.app_theme().clone();
    let rows = shown.clone().into_iter().enumerate().map(|(i, path)| {
        let keyed = key_at == Some(i);
        let name = project_name(&path).to_string();
        // Unknown until it's looked at: taken as there rather than flash every row dimmed.
        let missing = info(&path, cx).is_some_and(|i| !i.exists);
        let is_current = current.as_deref() == Some(path.as_str());
        let away = away.clone().filter(|_| is_current);
        // Opening the open project does nothing, unless the window is in one of its worktrees.
        let here = is_current && away.is_none();
        let detail = match &away {
            _ if missing => format!("Not found · {}", home_relative(&path, home.as_deref())),
            Some(a) => format!("In worktree {}", a.folder),
            None => home_relative(&path, home.as_deref()),
        };
        let (open, drop_to, clicked) = (path.clone(), path.clone(), path.clone());
        let keys_c = keys.downgrade();
        let (main, menu_away) = (current.clone(), away.clone());
        let actions = (!compact).then(|| {
            let mut buttons: Vec<AnyElement> = Vec::new();
            let action = |id: &str, icon: IconName, tip: &'static str| {
                Button::new(SharedString::from(format!("{id}-{i}")))
                    .ghost()
                    .xsmall()
                    .icon(icon)
                    .tooltip(tip)
            };
            if missing {
                let p = path.clone();
                buttons.push(
                    action("locate", IconName::FolderSearch, "Locate…")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            locate(&p, cx)
                        })
                        .into_any_element(),
                );
            } else {
                let (r, c) = (path.clone(), path.clone());
                buttons.push(
                    action(
                        "reveal",
                        IconName::FolderSearch,
                        crate::menus::reveal_label(),
                    )
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        reveal(&r, cx)
                    })
                    .into_any_element(),
                );
                buttons.push(
                    action("copy", IconName::Copy, "Copy path")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            copy(&c, "Path copied", cx)
                        })
                        .into_any_element(),
                );
            }
            if !is_current {
                let f = path.clone();
                buttons.push(
                    action("forget", IconName::X, "Remove from list")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            forget(&f, cx)
                        })
                        .into_any_element(),
                );
            }
            div()
                .flex()
                .flex_none()
                .items_center()
                .invisible()
                .group_hover("project-row", |s| s.visible())
                .children(buttons)
        });
        div()
            .id(SharedString::from(format!("{id}-{i}")))
            .group("project-row")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(if compact { 8. } else { 10. }))
            .h(t.scaled(if compact { 28. } else { 42. }))
            .overflow_hidden()
            .px_2()
            .rounded(px(3.))
            .border_1()
            .border_color(if keyed && ring {
                t.ring
            } else {
                gpui_kit::transparent_black()
            })
            .when(is_current, |d| d.bg(t.active))
            .when(!here, |d| d.cursor_pointer())
            .when(!is_current, |d| d.hover(|s| s.bg(t.hover)))
            .when(keyed && !here, |d| d.bg(t.hover))
            .child(div().when(missing, |d| d.opacity(0.45)).child(project_tile(
                &path,
                if compact { 16. } else { 24. },
                cx,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(rems(0.78125))
                            .font_weight(t.medium())
                            .when(missing, |d| d.text_color(t.muted_foreground))
                            .child(name.clone()),
                    )
                    .when(!compact, |d| {
                        // The middle goes: a path's start says where, its end which one.
                        d.child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .text_size(rems(0.65625))
                                .text_color(if missing { t.conflict } else { t.subtle })
                                .child(detail.clone()),
                        )
                    }),
            )
            .when(is_current, |d| {
                d.child(Icon::new(IconName::Check).small().text_color(t.primary))
            })
            .children(actions)
            .when(compact, |d| {
                let detail = detail.clone();
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                })
            })
            .on_click(move |_, _, cx| {
                let _ = keys_c.update(cx, |k, cx| {
                    k.row = Some(clicked.clone());
                    k.by_key = false;
                    cx.notify();
                });
                if missing {
                    locate(&open, cx)
                } else if !here {
                    open_project(&open, cx)
                }
            })
            .on_drag(DraggedProject { path: path.clone() }, |d, _, _, cx| {
                cx.new(|_| d.clone())
            })
            .drag_over::<DraggedProject>(move |s, _, _, cx| s.bg(cx.app_theme().active))
            .on_drop(move |dragged: &DraggedProject, _, cx| {
                let to = drop_to.clone();
                let from = dragged.path.clone();
                UiState::update(cx, move |s| {
                    let recent = s.recent_projects.clone();
                    s.project_org.drop_on(&from, DropOn::Before(to), &recent)
                });
            })
            .context_menu(move |menu, window, cx| {
                let (main, away) = (main.as_deref(), menu_away.as_ref());
                project_menu(menu, &path, main, away, None, window, cx)
            })
            .into_any_element()
    });
    let is_away = away.is_some();
    let (keys_k, keys_f) = (keys.downgrade(), keys.downgrade());
    let (shown_f, current_f, current_k) = (shown.clone(), current.clone(), current.clone());
    let own = scroll.clone();
    let rows = div()
        .id(id)
        .key_context("ProjectList")
        .track_focus(&focus)
        .track_scroll(&scroll)
        .overflow_y_scroll()
        .when_some(max_h, |d, h| d.max_h(px(h)))
        .flex()
        .flex_col()
        .gap_px()
        .w_full()
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            if let Some(keys) = keys_k.upgrade() {
                key_down(&keys, &shown, current_k.as_deref(), is_away, e, window, cx);
            }
        })
        .on_action(move |_: &project_cmds::Forget, _, cx| {
            if let Some(keys) = keys_f.upgrade() {
                forget_key_row(&keys, &shown_f, current_f.as_deref(), cx);
            }
        })
        .children(rows);
    // A list with a height of its own sits in a page that scrolls (the welcome page's).
    match max_h {
        Some(_) => {
            own_scroll(SharedString::from(format!("{id}-own")), &own, rows).into_any_element()
        }
        None => rows.into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::BorrowAppContext as _;

    use super::*;

    #[test]
    fn remotes_are_read_once_and_again_only_when_old() {
        let list: Vec<String> = ["/a", "/b", "/c"].map(String::from).into();
        let now = Instant::now();
        let mut read = HashMap::new();
        assert_eq!(remotes_due(&list, &read, now), list);
        read.insert("/a".to_string(), now);
        read.insert("/b".to_string(), now);
        // Coming back to the app a minute later asks only about the new one.
        let later = now + Duration::from_secs(60);
        assert_eq!(remotes_due(&list, &read, later), ["/c"]);
        assert_eq!(remotes_due(&list, &read, now + REMOTE_AGE), list);
    }

    #[test]
    fn folders_are_dealt_into_a_few_lanes() {
        let many: Vec<String> = (0..10).map(|i| format!("/p{i}")).collect();
        let dealt = lanes(&many);
        assert_eq!(dealt.len(), LANES);
        let mut all: Vec<String> = dealt.concat();
        all.sort();
        assert_eq!(all, many);
        assert_eq!(lanes(&many[..2]).len(), 2);
        assert!(lanes(&[]).is_empty());
    }

    #[test]
    fn gone_folders_sink() {
        let list: Vec<String> = ["/a", "/b", "/c"].map(String::from).into();
        assert_eq!(shown_order(&list, |p| p == "/a"), ["/b", "/c", "/a"]);
    }

    #[test]
    fn away_names_the_worktree_and_the_main_folders_branch() {
        let main = gitviber_core::git::Worktree {
            path: "/r/app".into(),
            head: None,
            branch: Some("main".into()),
            detached: false,
            bare: false,
            locked: false,
            lock_reason: None,
            in_use: false,
            prunable: false,
            current: false,
            main: true,
        };
        assert_eq!(
            away_of("/r/app", "/r/app", std::slice::from_ref(&main)),
            None
        );
        let away = away_of("/r/app-fix", "/r/app", &[main]).unwrap();
        assert_eq!(away.folder, "app-fix");
        assert_eq!(away.open_label(), "Open the main folder, on main");
        // #110: the open project's New Terminal starts in the linked worktree, others' in theirs.
        assert_eq!(terminal_dir("/r/app", Some(&away)), "/r/app-fix");
        assert_eq!(terminal_dir("/r/other", None), "/r/other");
        assert_eq!(
            away_of("/r/x", "/r/app", &[]).unwrap().open_label(),
            "Open the main folder"
        );
    }

    #[test]
    fn keys_act_on_the_row_moved_to_else_the_open_project() {
        let shown: Vec<String> = ["/a", "/b", "/c"].map(String::from).into();
        assert_eq!(key_row(&shown, Some("/c"), Some("/b")), 2);
        assert_eq!(key_row(&shown, None, Some("/b")), 1);
        // A row removed meanwhile: the open project's, else the first.
        assert_eq!(key_row(&shown, Some("/gone"), None), 0);
        assert_eq!(key_row(&[], None, None), 0);
    }

    #[gpui_kit::test]
    fn rows_keep_scaled_height_and_scroll_in_sidebar_and_welcome(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::Render;

        struct Host {
            id: &'static str,
            compact: bool,
            max_h: f32,
            scroll: Rc<std::cell::RefCell<Option<ScrollHandle>>>,
        }
        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let id = self.id;
                let el = list(id, None, None, self.compact, Some(self.max_h), window, cx);
                let keys = window.use_keyed_state(
                    SharedString::from(format!("{id}-keys")),
                    cx,
                    |_, cx| Keys {
                        focus: cx.focus_handle().tab_stop(true),
                        row: None,
                        by_key: false,
                        scroll: ScrollHandle::new(),
                    },
                );
                *self.scroll.borrow_mut() = Some(keys.read(cx).scroll.clone());
                div().w(px(320.)).child(el)
            }
        }

        gitviber_ui::test_support::config_dir("app-projects-layout");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| {
                for i in 0..18 {
                    s.add_recent_project(&format!("/w/proj-{i}"));
                }
            });
        });
        let captured: Rc<std::cell::RefCell<Option<ScrollHandle>>> = Rc::default();
        let slot = captured.clone();
        let (host, cx) = cx.add_window_view(|_, _| Host {
            id: "sidebar-projects",
            compact: true,
            max_h: 140.,
            scroll: slot,
        });
        for (id, compact, max_h, base_h) in [
            ("sidebar-projects", true, 140., 28.),
            ("welcome-projects", false, 200., 42.),
        ] {
            for scale in [1.0_f32, 1.5_f32] {
                cx.update(|window, cx| {
                    cx.update_global::<gitviber_ui::Settings, _>(|s, _| s.ui_scale = scale);
                    gitviber_ui::theme::refresh(cx);
                    window.set_rem_size(px(16. * scale));
                });
                host.update(cx, |h, cx| {
                    h.id = id;
                    h.compact = compact;
                    h.max_h = max_h;
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let expected = cx.update(|_, cx| cx.app_theme().scaled(base_h));
                let scroll = captured.borrow().clone().expect("scroll handle");
                assert!(
                    scroll.max_offset().y > px(0.),
                    "{id} scale={scale}: expected vertical overflow"
                );
                for i in 0..18 {
                    let b = scroll.bounds_for_item(i).expect("row bounds");
                    assert_eq!(b.size.height, expected, "{id} scale={scale} row={i}");
                }
            }
        }
        cx.update(|_, cx| gitviber_ui::Settings::step_ui_scale(cx, 0));
    }
}
