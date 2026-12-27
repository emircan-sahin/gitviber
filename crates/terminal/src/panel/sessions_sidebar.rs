//! Grokbot-inspired left sidebar listing every live terminal pane (including individual split
//! panes and AI agents) across docked and popped-out windows, sectioned by project (`listing`).
//!
//! Synchronizes reactively via `LivePanels` + `cx.observe(&panel)` so splits, pop-outs, dock-backs,
//! reorders, merges, renames, and agent state changes always reflect immediately without manual
//! broadcast calls.

mod listing;
mod new_menu;
mod skills;
pub(super) use skills::DraggedSkill;
pub(super) use skills::runs::Jobs;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gitviber_ui::actions::terminal;
use gitviber_ui::avatars;
use gitviber_ui::memory::Live;
use gitviber_ui::projects::{home_dir, home_relative, project_name};
use gitviber_ui::widgets::{Ends, Pressable as _, project_tile, single_line};
use gitviber_ui::workspace::{ProjectEvent, Workspace, WorkspaceEvent};
use gitviber_ui::{ActiveAppTheme as _, AppTheme, UiState};
use gpui::{
    Anchor, AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, WeakEntity, Window, canvas, div, img,
    prelude::FluentBuilder as _, px, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};

use self::listing::{Homes, Item, Section};
use self::new_menu::{Picked, ProjectMenu};
use super::attention::{AgentNews, badge_look, look_dot, now_secs};
use super::reorder::DraggedPane;
use super::{Dir, LivePanels, PaneId, TerminalPanel, open_session_in};
use crate::agent::{Look, most_urgent};

/// Snapshot of one live terminal pane rendered in [`SessionsSidebar`].
#[derive(Clone)]
pub(super) struct SessionEntry {
    pub panel: WeakEntity<TerminalPanel>,
    pub window: AnyWindowHandle,
    pub group_id: u64,
    pub pane_id: PaneId,
    pub group_len: usize,
    pub is_popout: bool,
    pub title: String,
    /// The second line, written once the row's section is known (`listing::describe`).
    pub subtitle: String,
    /// Working, Needs you, Done or unread output.
    pub state: Option<&'static str>,
    /// The pane's folder's name, and its branch where one is known.
    pub folder: String,
    pub branch: Option<String>,
    pub agent_name: Option<String>,
    pub avatar: Option<u8>,
    pub look: Option<Look>,
    pub since: f64,
    pub is_active: bool,
    /// Its pane alone fills its tab.
    pub zoomed: bool,
    /// The folder of its tab's first pane, which says what project the tab is listed under.
    pub tab_dir: Arc<Path>,
}

impl SessionEntry {
    fn target(&self) -> Target {
        Target {
            panel: self.panel.clone(),
            window: self.window,
            pane: self.pane_id,
        }
    }
}

/// A row's pane, for what acts on it later: a click or a menu item.
#[derive(Clone)]
struct Target {
    panel: WeakEntity<TerminalPanel>,
    window: AnyWindowHandle,
    pane: PaneId,
}

impl Target {
    /// Runs `f` on the row's panel, in the window holding it.
    fn on_panel(
        &self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut TerminalPanel, &mut Window, &mut Context<TerminalPanel>),
    ) {
        let Some(panel) = self.panel.upgrade() else {
            return;
        };
        if self.window == window.window_handle() {
            panel.update(cx, |p, cx| f(p, window, cx));
        } else {
            let _ = self.window.update(cx, |_, window, cx| {
                panel.update(cx, |p, cx| f(p, window, cx));
            });
        }
    }
}

struct SidebarRename {
    target: Target,
    /// What the field started with: left like that, nothing is renamed.
    shown: String,
    input: Entity<InputState>,
    _events: Subscription,
}

/// Under this width, at scale 1, a row drops its age.
const NARROW: f32 = 250.;

/// Calm, airy, Grokbot-inspired Sessions list mounted inside the left sidebar.
pub struct SessionsSidebar {
    folded: HashSet<u64>,
    /// Project sections folded away.
    collapsed: HashSet<Option<String>>,
    /// The saved projects, in their arranged order.
    saved: Vec<String>,
    homes: Homes,
    /// The "New session in…" list while it's open.
    menu: Option<(Entity<ProjectMenu>, Subscription)>,
    /// The open project, to hear it opened.
    _project: Option<Subscription>,
    studio: skills::Studio,
    search_open: bool,
    search: Entity<InputState>,
    rename: Option<SidebarRename>,
    /// Keyboard cursor inside the list (shown only while the sidebar itself has focus).
    selected: Option<PaneId>,
    /// The list is too narrow for a row's age beside its words.
    narrow: bool,
    /// The sidebar's height as last drawn: the agents take their share of it.
    height: gpui::Pixels,
    /// Live `cx.observe` subscriptions keyed by `TerminalPanel` entity id.
    panel_subs: HashMap<EntityId, Subscription>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _tick: Task<()>,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl SessionsSidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.default_global::<LivePanels>();
        cx.default_global::<skills::SkillsChanged>();
        cx.default_global::<AgentNews>();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let search_sub =
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &InputEvent, w, cx| match event {
                    InputEvent::Change => {
                        this.selected = None;
                        this.scroll.set_offset(Default::default());
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        if let Some(row) = this.visible_sessions(w, cx).first() {
                            this.activate(&row.target(), w, cx);
                        }
                    }
                    _ => {}
                },
            );
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this
                    .update(cx, |s, cx| {
                        s.scheduled(cx);
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let workspace = Workspace::for_window(window, cx);
        let workspace_sub = workspace.as_ref().map(|ws| {
            cx.subscribe(ws, |this: &mut Self, ws, event: &WorkspaceEvent, cx| {
                if matches!(event, WorkspaceEvent::ProjectChanged) {
                    this.watch_project(&ws, cx);
                    cx.notify();
                }
            })
        });
        let mut this = Self {
            folded: HashSet::new(),
            collapsed: HashSet::new(),
            saved: saved_projects(cx),
            homes: Default::default(),
            menu: None,
            _project: None,
            studio: Default::default(),
            search_open: false,
            search,
            rename: None,
            selected: None,
            narrow: false,
            height: px(0.),
            panel_subs: HashMap::new(),
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _tick: tick,
            _subs: vec![
                search_sub,
                Self::watch_jobs(cx),
                cx.observe_global::<skills::SkillsChanged>(|s, cx| s.load_skills(cx)),
                cx.observe_global::<gitviber_ui::Settings>(|_, cx| cx.notify()),
                cx.observe_global::<LivePanels>(|this, cx| {
                    this.reconcile_panel_subs(cx);
                    cx.notify();
                }),
                cx.observe_global::<AgentNews>(|_, cx| cx.notify()),
                cx.observe_global::<AppTheme>(|_, cx| cx.notify()),
                // Projects added, arranged or recolored.
                cx.observe_global::<UiState>(|this, cx| {
                    this.saved = saved_projects(cx);
                    cx.notify();
                }),
            ],
            _live: Live::new("SessionsSidebar"),
        };
        this._subs.extend(workspace_sub);
        if let Some(ws) = workspace {
            this.watch_project(&ws, cx);
        }
        this.load_skills(cx);
        this.reconcile_panel_subs(cx);
        this
    }

    fn watch_project(&mut self, workspace: &Entity<Workspace>, cx: &mut Context<Self>) {
        let project = workspace.read(cx).project().cloned();
        self._project = project.map(|p| {
            cx.subscribe(&p, |_, _, event: &ProjectEvent, cx| {
                // Only now is its main worktree known.
                if matches!(event, ProjectEvent::Opened) {
                    cx.notify();
                }
            })
        });
    }

    fn reconcile_panel_subs(&mut self, cx: &mut Context<Self>) {
        let panels: Vec<Entity<TerminalPanel>> = cx
            .try_global::<LivePanels>()
            .map(|live| {
                live.0
                    .iter()
                    .filter_map(|e| e.panel.upgrade())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let live_ids: HashSet<EntityId> = panels.iter().map(Entity::entity_id).collect();
        self.panel_subs.retain(|id, _| live_ids.contains(id));
        for panel in panels {
            let id = panel.entity_id();
            self.panel_subs
                .entry(id)
                .or_insert_with(|| cx.observe(&panel, |_, _, cx| cx.notify()));
        }
    }

    /// Every live pane, panel by panel, a tab's panes together.
    fn all_sessions(&self, cx: &App) -> Vec<SessionEntry> {
        let panels: Vec<(WeakEntity<TerminalPanel>, Entity<TerminalPanel>)> = cx
            .try_global::<LivePanels>()
            .map(|live| {
                live.0
                    .iter()
                    .filter_map(|entry| Some((entry.panel.clone(), entry.panel.upgrade()?)))
                    .collect()
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        for (weak, panel) in panels {
            out.extend(panel.read(cx).session_entries(&weak, cx));
        }
        out
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    /// The saved projects with the window's own, which is sectioned first.
    fn projects(&self, window: &Window, cx: &App) -> (Vec<String>, Option<String>) {
        let mut projects = self.saved.clone();
        let open = open_project(window, &projects, cx);
        if let Some(open) = &open
            && !projects.contains(open)
        {
            projects.push(open.clone());
        }
        (projects, open)
    }

    /// The list as it shows: every pane, or what the search matches, sectioned by project.
    /// And whether there's one section alone, whose header stays quiet.
    fn sections(&mut self, window: &Window, cx: &mut Context<Self>) -> (Vec<Section>, bool) {
        let (projects, open) = self.projects(window, cx);
        let cards = listing::cards(self.all_sessions(cx));
        self.learn_homes(&cards, &projects, cx);
        let mut sections = listing::sections(cards, &projects, open.as_deref(), &self.homes);
        listing::describe(&mut sections);
        let quiet = sections.len() == 1;
        let query = self.query(cx);
        if !query.is_empty() {
            for section in &mut sections {
                let named = section
                    .project
                    .as_deref()
                    .is_some_and(|p| project_name(p).to_lowercase().contains(&query));
                if named {
                    continue;
                }
                for card in &mut section.cards {
                    card.retain(|row| {
                        row.title.to_lowercase().contains(&query)
                            || row.subtitle.to_lowercase().contains(&query)
                            || row
                                .agent_name
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains(&query))
                    });
                }
                section.cards.retain(|card| !card.is_empty());
            }
            sections.retain(|s| !s.cards.is_empty());
        }
        (sections, quiet)
    }

    /// The list's children; a search, and a single project, open every section.
    fn items(&self, sections: &[Section], quiet: bool, cx: &App) -> Vec<Item> {
        if quiet || !self.query(cx).is_empty() {
            listing::items(sections, &HashSet::new())
        } else {
            listing::items(sections, &self.collapsed)
        }
    }

    /// The rows in view, in the list's order, each with the child of the list holding it.
    fn rows<'a>(
        &self,
        sections: &'a [Section],
        items: &[Item],
        cx: &App,
    ) -> Vec<(usize, &'a SessionEntry)> {
        let searching = !self.query(cx).is_empty();
        let mut out = Vec::new();
        for (at, item) in items.iter().enumerate() {
            let Item::Card(s, c) = *item else { continue };
            let card = &sections[s].cards[c];
            if !searching && card.len() > 1 && self.folded.contains(&card[0].group_id) {
                continue;
            }
            out.extend(card.iter().map(|row| (at, row)));
        }
        out
    }

    /// The rows in view, for what starts from one: the search's ↵ and Rename.
    fn visible_sessions(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<SessionEntry> {
        let (sections, quiet) = self.sections(window, cx);
        let items = self.items(&sections, quiet, cx);
        self.rows(&sections, &items, cx)
            .into_iter()
            .map(|(_, row)| row.clone())
            .collect()
    }

    fn avatar_index(entry: &SessionEntry) -> usize {
        entry
            .avatar
            .map(|i| i as usize % avatars::ALL.len())
            .unwrap_or_else(|| avatars::index_for_agent(entry.agent_name.as_deref(), entry.pane_id))
    }

    fn start_rename(
        &mut self,
        target: Target,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current.clone()));
        let events = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                let enter = match event {
                    InputEvent::PressEnter { .. } => true,
                    InputEvent::Blur if window.is_window_active() => false,
                    _ => return,
                };
                let value = input.read(cx).value().trim().to_string();
                this.finish_rename(Some(value), cx);
                if enter {
                    window.focus(&this.focus, cx);
                }
            },
        );
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.rename = Some(SidebarRename {
            target,
            shown: current.trim().to_string(),
            input,
            _events: events,
        });
        cx.notify();
    }

    fn finish_rename(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        // Left as it was, the shown title isn't a name the user gave: it stays the program's.
        if let Some(name) = value.filter(|n| *n != rename.shown)
            && let Some(panel) = rename.target.panel.upgrade()
        {
            panel.update(cx, |p, cx| {
                p.rename_pane_from_sidebar(rename.target.pane, name, cx);
            });
        }
        cx.notify();
    }

    fn activate(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        let pane = target.pane;
        target.on_panel(window, cx, |p, window, cx| {
            p.activate_pane_from_sidebar(pane, window, cx)
        });
        cx.notify();
    }

    fn close(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let pane = target.pane;
        let elsewhere = target.window != window.window_handle();
        target.on_panel(window, cx, |p, window, cx| {
            // It may ask first: the window it asks in comes forward.
            if elsewhere {
                window.activate_window();
            }
            p.close_from_sidebar(pane, window, cx)
        });
    }

    fn set_menu(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !open {
            self.menu = None;
        } else if self.menu.is_none() {
            let open = open_project(window, &self.saved, cx);
            let menu = cx.new(|cx| ProjectMenu::new(open, window, cx));
            let picked = cx.subscribe_in(&menu, window, |this, _, picked: &Picked, window, cx| {
                this.menu = None;
                match picked {
                    Picked::Project(path) => open_session_in(path.into(), window, cx),
                    Picked::Close => window.focus(&this.focus, cx),
                }
                cx.notify();
            });
            self.menu = Some((menu, picked));
        }
        cx.notify();
    }

    /// Creates a new terminal session in the current window's terminal panel without double-spawning.
    pub fn spawn_new_session(&self, window: &mut Window, cx: &mut App) {
        super::open_new_session(window, cx);
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.selected = None;
        self.scroll.set_offset(Default::default());
        self.search.update(cx, |i, cx| i.set_value("", window, cx));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_open
            && self.search.read(cx).focus_handle(cx).is_focused(window)
            && e.keystroke.key == "escape"
            && !e.keystroke.modifiers.modified()
        {
            self.close_search(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.rename.is_some() {
            return;
        }
        if !self.focus.is_focused(window) || e.keystroke.modifiers.modified() {
            return;
        }
        let (sections, quiet) = self.sections(window, cx);
        let items = self.items(&sections, quiet, cx);
        let rows = self.rows(&sections, &items, cx);
        if rows.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|pid| rows.iter().position(|(_, r)| r.pane_id == pid))
            .or_else(|| rows.iter().position(|(_, r)| r.is_active));
        if let Some(to) =
            gitviber_ui::widgets::list_step(&e.keystroke, at, rows.len(), Ends::Stop, false)
        {
            let (item, row) = rows[to];
            self.selected = Some(row.pane_id);
            self.scroll.scroll_to_item(item);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if e.keystroke.key == "enter" {
            let target = rows.get(at.unwrap_or(0)).map(|(_, r)| r.target());
            if let Some(target) = target {
                self.activate(&target, window, cx);
                cx.stop_propagation();
            }
        }
    }

    fn render_header(
        &self,
        at: usize,
        section: &Section,
        quiet: bool,
        searching: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let key = section.project.clone();
        let collapsible = !quiet && !searching;
        let collapsed = collapsible && self.collapsed.contains(&key);
        let name: SharedString = match &key {
            Some(path) => project_name(path).to_string().into(),
            None => "Other".into(),
        };
        let rows = section.cards.iter().flatten();
        let count = rows.clone().count();
        // What a collapsed section would hide.
        let look = collapsed
            .then(|| badge_look(most_urgent(rows.map(|r| r.look))))
            .flatten();
        let open = section.open;
        let group: SharedString = format!("session-project-{at}").into();
        let id = key.clone().unwrap_or_default();
        let toggle = key.clone();
        let tip: Option<SharedString> = key
            .as_ref()
            .map(|p| home_relative(p, home_dir().as_deref()).into());
        h_flex()
            .id(SharedString::from(format!("session-project:{id}")))
            .debug_selector(move || format!("session-project-{at}"))
            .group(group.clone())
            .flex_none()
            .h(t.scaled(30.))
            .mx_1p5()
            .when(at > 0, |d| d.mt_1p5())
            .px_1()
            .gap_1p5()
            .rounded(px(5.))
            .when(collapsible, |d| {
                d.pressable(cx)
                    .hover(|s| s.bg(t.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&toggle) {
                            this.collapsed.insert(toggle.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(t.scaled(12.))
                        .text_color(t.muted_foreground),
                    )
            })
            .child(match &key {
                Some(path) => project_tile(path, t.scaled(16.).into(), cx),
                None => div().flex_none().child(
                    Icon::new(IconName::Folder)
                        .size(px(14.))
                        .text_color(t.muted_foreground),
                ),
            })
            .child(
                div()
                    .id(("session-project-name", at))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(0.78125))
                    .font_weight(if quiet { t.medium() } else { t.semibold() })
                    .text_color(if quiet {
                        t.muted_foreground
                    } else {
                        t.foreground.opacity(0.9)
                    })
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                .build(window, cx)
                        })
                    })
                    .child(single_line(&name)),
            )
            .when_some(look, |d, look| d.child(look_dot(look, cx)))
            .when(!quiet, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(rems(0.6875))
                        .text_color(t.muted_foreground)
                        .child(count.to_string()),
                )
            })
            .when_some(key, |d, path| {
                d.child(
                    div()
                        .flex_none()
                        .when(!open, |d| d.invisible().group_hover(group, |s| s.visible()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new(("session-project-new", at))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Plus)
                                .tooltip(format!("New session in {name}"))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    open_session_in(path.clone().into(), window, cx);
                                }),
                        ),
                )
            })
            .into_any_element()
    }

    /// A tab: its one row, or its split's rows beside the bar that folds them.
    fn render_card(
        &self,
        card: Vec<SessionEntry>,
        searching: bool,
        sidebar_focused: bool,
        now: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        if card.len() < 2 {
            return div()
                .flex()
                .flex_col()
                .flex_none()
                .children(
                    card.into_iter()
                        .map(|entry| self.render_row(entry, false, sidebar_focused, now, cx)),
                )
                .into_any_element();
        }
        let group = card[0].group_id;
        let folded = !searching && self.folded.contains(&group);
        let panes = card.len();
        // Folded: what's in it, and the most urgent of its states.
        let first_title = folded.then(|| card[0].title.clone());
        let look = folded
            .then(|| badge_look(most_urgent(card.iter().map(|e| e.look))))
            .flatten();
        let rows: Vec<AnyElement> = if folded {
            Vec::new()
        } else {
            card.into_iter()
                .map(|entry| self.render_row(entry, true, sidebar_focused, now, cx))
                .collect()
        };
        let header = h_flex()
            .id(("split-section", group))
            .debug_selector(move || format!("split-section-{group}"))
            .h(t.scaled(22.))
            .flex_none()
            .min_w_0()
            .gap_1()
            .px_1()
            .rounded(px(6.))
            .text_size(rems(0.6875))
            .text_color(t.muted_foreground)
            .when(!searching, |d| {
                d.pressable(cx)
                    .hover(|s| s.bg(t.hover))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.folded.remove(&group) {
                            s.folded.insert(group);
                        }
                        cx.notify();
                    }))
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(if folded {
                            "Expand panes"
                        } else {
                            "Collapse panes"
                        })
                        .build(w, cx)
                    })
                    .child(
                        Icon::new(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(t.scaled(12.)),
                    )
            })
            .child(div().flex_none().child(format!("Split · {panes}")))
            .when_some(first_title, |d, title| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.foreground.opacity(0.9))
                        .child(single_line(&title)),
                )
            })
            .when_some(look, |d, look| d.child(look_dot(look, cx)));
        v_flex()
            .flex_none()
            .mx_1p5()
            .my_1()
            .p(px(2.))
            .gap(px(1.))
            .rounded(px(9.))
            .border_1()
            .border_color(t.border_strong.opacity(0.65))
            .bg(t.foreground.opacity(0.018))
            .child(header)
            .children(rows)
            .into_any_element()
    }

    fn render_row(
        &self,
        entry: SessionEntry,
        in_split_rail: bool,
        sidebar_focused: bool,
        now: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let pane_id = entry.pane_id;
        let is_kb_selected = sidebar_focused && self.selected == Some(pane_id) && !entry.is_active;
        let highlighted = entry.is_active;
        let renaming_input = self
            .rename
            .as_ref()
            .filter(|r| r.target.pane == pane_id)
            .map(|r| r.input.clone());

        let avatar_idx = Self::avatar_index(&entry);
        let avatar_path = avatars::path(avatar_idx);
        let time_label = format_age(now, entry.since);
        let row_group: SharedString = format!("session-row-{pane_id}").into();
        let needs = entry.look == Some(Look::Needs);
        let unread_attention = entry.look.is_some_and(Look::is_news) && !entry.is_active;

        let target = entry.target();
        let title = entry.title.clone();

        let dot_halo = if highlighted {
            t.active
        } else {
            t.chrome(t.panel)
        };

        let plain = entry.avatar.is_none() && entry.agent_name.is_none() && entry.look.is_none();
        let avatar = div()
            .relative()
            .flex_none()
            .size(t.scaled(if plain { 17. } else { 26. }))
            .child(if entry.avatar.is_some() || entry.agent_name.is_some() {
                img(SharedString::new_static(avatar_path))
                    .size_full()
                    .into_any_element()
            } else {
                Icon::new(IconName::Terminal)
                    .size(t.scaled(17.))
                    .text_color(if highlighted {
                        t.primary
                    } else {
                        t.muted_foreground
                    })
                    .into_any_element()
            })
            .when_some(entry.look, |d, look| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(-1.))
                        .right(px(-1.))
                        .p(px(1.5))
                        .rounded_full()
                        .bg(dot_halo)
                        .child(look_dot(look, cx)),
                )
            });

        let is_renaming = renaming_input.is_some();
        let show_subtitle = !is_renaming
            && !entry.subtitle.trim().is_empty()
            && entry.subtitle.trim() != entry.title.trim();
        let two_lines = !plain && show_subtitle;

        let title_el = match renaming_input {
            Some(input) => div()
                .id(("session-rename", pane_id))
                .w_full()
                .cursor_text()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                        this.finish_rename(None, cx);
                        window.focus(&this.focus, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(Input::new(&input).xsmall())
                .into_any_element(),
            None => h_flex()
                .min_w_0()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(0.78125))
                        .when(highlighted || unread_attention, |d| {
                            d.font_weight(t.medium())
                        })
                        .text_color(if highlighted {
                            t.foreground
                        } else {
                            t.foreground.opacity(0.92)
                        })
                        .child(single_line(&entry.title)),
                )
                .when(entry.is_popout, |d| {
                    d.child(
                        Icon::new(IconName::SquareArrowOutUpRight)
                            .size(px(11.))
                            .text_color(t.muted_foreground.opacity(0.65)),
                    )
                })
                .into_any_element(),
        };

        // The age at the right edge; on hover, or under the keys' cursor, the actions float over
        // the row's end instead, so nothing moves and what they cover is plainly covered.
        // In a narrow list the age goes before the words about the state.
        let time = (!is_renaming).then(|| {
            h_flex()
                .flex_none()
                .justify_end()
                .gap(px(5.))
                .when(is_kb_selected, |d| d.invisible())
                .group_hover(row_group.clone(), |s| s.invisible())
                .when(!self.narrow, |d| {
                    d.child(
                        div()
                            .text_size(rems(0.6875))
                            .text_color(t.muted_foreground)
                            .child(time_label),
                    )
                })
                // "Needs you" says it already, and blue means unread.
                .when(unread_attention && !needs, |d| {
                    d.child(div().w(px(6.5)).h(px(6.5)).rounded_full().bg(t.info))
                })
        });
        let actions = (!is_renaming).then(|| {
            let split = target.clone();
            let close = target.clone();
            let chip = h_flex()
                .gap(px(1.))
                .p(px(1.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.border)
                .bg(t.elevated)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new(("session-split-btn", pane_id))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Columns2)
                        .tooltip("Split right")
                        .debug_selector(move || format!("session-split-{pane_id}"))
                        .on_click(cx.listener(move |_, _, window, cx| {
                            cx.stop_propagation();
                            split.on_panel(window, cx, |p, window, cx| {
                                p.split_from_sidebar(pane_id, Dir::Row, window, cx)
                            });
                        })),
                )
                .child(
                    Button::new(("session-close-btn", pane_id))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip(if entry.group_len > 1 {
                            "Close split pane"
                        } else {
                            "Close session"
                        })
                        .debug_selector(move || format!("session-close-{pane_id}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(&close, window, cx);
                        })),
                );
            h_flex()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(3.))
                .when(!is_kb_selected, |d| {
                    d.invisible()
                        .group_hover(row_group.clone(), |s| s.visible())
                })
                .child(chip)
        });

        let is_popout = entry.is_popout;
        let group_id = entry.group_id;
        let click = target.clone();
        let rename_title = title.clone();
        let dragged = title.clone();
        let onto = target.clone();
        let primary = t.primary;
        let menu = RowMenu {
            sidebar: cx.weak_entity(),
            target,
            title,
            avatar: avatar_idx,
            split: entry.group_len > 1,
            zoomed: entry.zoomed,
        };
        div()
            .id(("session-row", pane_id))
            .debug_selector(move || format!("session-row-{pane_id}"))
            .group(row_group)
            .pressable(cx)
            .named(match entry.state {
                Some(state) => format!("{}, {state}", entry.title),
                None => entry.title.clone(),
            })
            .relative()
            .flex()
            .items_center()
            .gap_2()
            .map(|d| if in_split_rail { d.px_1p5() } else { d.px_2() })
            .h(t.scaled(if two_lines { 44. } else { 32. }))
            .flex_none()
            .when(!in_split_rail, |d| d.mx_1p5())
            .rounded(px(6.))
            .when(highlighted, |d| {
                d.bg(t.active).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(5.))
                        .bottom(px(5.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(primary),
                )
            })
            .when(!highlighted, |d| d.hover(|s| s.bg(t.hover)))
            .when(is_kb_selected, |d| d.border_1().border_color(t.ring))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                if e.click_count() >= 2 && !is_popout {
                    this.start_rename(click.clone(), rename_title.clone(), window, cx);
                } else {
                    this.activate(&click, window, cx);
                }
            }))
            // Onto another row, or into the terminal: into that tab's split.
            .when(!is_renaming, |d| {
                d.on_drag(
                    DraggedPane::new(pane_id, group_id, dragged),
                    |pane, _, _, cx| cx.new(|_| pane.clone()),
                )
            })
            .drag_over::<DraggedPane>(move |s, pane, _, _| {
                if pane.pane == pane_id {
                    s
                } else {
                    s.bg(primary.opacity(0.16))
                }
            })
            .on_drop(cx.listener(move |_, dragged: &DraggedPane, window, cx| {
                let pane = dragged.pane;
                onto.on_panel(window, cx, |p, window, cx| {
                    p.drop_from_sidebar(pane, pane_id, window, cx)
                });
            }))
            .child(avatar)
            .child(
                div()
                    .flex()
                    .when(two_lines, |d| d.flex_col().gap(px(1.)))
                    .when(!two_lines, |d| d.items_center().gap_2())
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    // Beside the title, the second line gives way first.
                    .child(div().min_w_0().child(title_el))
                    .when(show_subtitle, |d| {
                        let mut line = div();
                        // Beside the title it gives way first.
                        line.style().flex_shrink = Some(1000.);
                        d.child(
                            line.min_w_0()
                                .truncate()
                                .text_size(rems(0.6875))
                                .text_color(if highlighted {
                                    t.foreground
                                } else if needs {
                                    t.destructive
                                } else if unread_attention {
                                    t.info
                                } else {
                                    t.muted_foreground
                                })
                                .child(single_line(&entry.subtitle)),
                        )
                    }),
            )
            .children(time)
            .children(actions)
            .context_menu(move |m, _, _| menu.build(m))
            .into_any_element()
    }
}

/// What a row's right click offers.
struct RowMenu {
    sidebar: WeakEntity<SessionsSidebar>,
    target: Target,
    title: String,
    avatar: usize,
    split: bool,
    zoomed: bool,
}

impl RowMenu {
    fn item(
        &self,
        label: &'static str,
        act: impl Fn(&mut SessionsSidebar, &Target, &mut Window, &mut Context<SessionsSidebar>)
        + 'static,
    ) -> PopupMenuItem {
        let (sidebar, target) = (self.sidebar.clone(), self.target.clone());
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let _ = sidebar.update(cx, |this, cx| act(this, &target, window, cx));
        })
    }

    /// An item that acts on the pane in its panel.
    fn pane_item(
        &self,
        label: &'static str,
        act: fn(&mut TerminalPanel, PaneId, &mut Window, &mut Context<TerminalPanel>),
    ) -> PopupMenuItem {
        self.item(label, move |_, target, window, cx| {
            let pane = target.pane;
            target.on_panel(window, cx, |p, window, cx| act(p, pane, window, cx));
        })
    }

    fn build(
        &self,
        menu: gpui_kit::component::menu::PopupMenu,
    ) -> gpui_kit::component::menu::PopupMenu {
        let avatar = self.avatar;
        let title = self.title.clone();
        menu.item(
            self.pane_item("Split Right", |p, id, window, cx| {
                p.split_from_sidebar(id, Dir::Row, window, cx)
            })
            .icon(IconName::Columns2),
        )
        .item(
            self.pane_item("Split Down", |p, id, window, cx| {
                p.split_from_sidebar(id, Dir::Col, window, cx)
            })
            .icon(IconName::Rows2),
        )
        .when(self.split, |m| {
            let zoom = if self.zoomed {
                self.pane_item("Show All Panes", TerminalPanel::zoom_from_sidebar)
                    .icon(IconName::ZoomOut)
            } else {
                self.pane_item("Zoom Pane", TerminalPanel::zoom_from_sidebar)
                    .icon(IconName::ZoomIn)
            };
            m.item(zoom).item(
                self.pane_item("Move to Own Tab", TerminalPanel::own_tab_from_sidebar)
                    .icon(IconName::SquareTerminal),
            )
        })
        .separator()
        .item(self.item("Rename…", move |this, target, window, cx| {
            this.start_rename(target.clone(), title.clone(), window, cx)
        }))
        .item(self.item("Change Portrait", move |_, target, window, cx| {
            let pane = target.pane;
            target.on_panel(window, cx, |p, _, cx| p.cycle_pane_avatar(pane, avatar, cx));
        }))
        .item(
            self.item(
                if self.split {
                    "Close Split Pane"
                } else {
                    "Close Session"
                },
                |this, target, window, cx| this.close(target, window, cx),
            )
            .icon(IconName::Close),
        )
    }
}

impl Focusable for SessionsSidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SessionsSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        if let Some(editor) = self.editor_view(cx) {
            return editor;
        }
        let (sections, quiet) = self.sections(window, cx);
        let now = now_secs();
        let has_query = !self.query(cx).is_empty();
        if !has_query {
            self.folded.retain(|id| {
                let cards = sections.iter().flat_map(|s| &s.cards);
                cards
                    .flatten()
                    .any(|r| r.group_id == *id && r.group_len > 1)
            });
        }
        let sidebar_focused = self.focus.is_focused(window);

        let body: AnyElement = if sections.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .px_5()
                .text_center()
                .child(
                    img(SharedString::new_static(avatars::COBALT))
                        .w(px(58.))
                        .h(px(58.)),
                )
                .child(
                    v_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_size(rems(0.84))
                                .font_weight(t.semibold())
                                .text_color(t.foreground.opacity(0.9))
                                .child(if has_query {
                                    "No matching sessions"
                                } else {
                                    "No sessions yet"
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.muted_foreground)
                                .child(if has_query {
                                    "Try another name or clear your search."
                                } else {
                                    "Start a terminal or AI agent session."
                                }),
                        ),
                )
                .when(!has_query, |d| {
                    d.child(
                        div()
                            .id("sessions-empty-new")
                            .pressable(cx)
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .h(px(30.))
                            .px_3p5()
                            .rounded_full()
                            .bg(t.hover)
                            .hover(|s| s.bg(t.active))
                            .text_size(rems(0.78))
                            .font_weight(t.medium())
                            .text_color(t.foreground)
                            .child(Icon::new(IconName::Plus).xsmall())
                            .child("New Session")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.spawn_new_session(window, cx);
                            })),
                    )
                })
                .into_any_element()
        } else {
            let order = self.items(&sections, quiet, cx);
            let mut cards: Vec<Vec<Option<listing::Card>>> = Vec::with_capacity(sections.len());
            let mut headers = Vec::with_capacity(sections.len());
            for (at, mut section) in sections.into_iter().enumerate() {
                headers.push(Some(self.render_header(at, &section, quiet, has_query, cx)));
                cards.push(section.cards.drain(..).map(Some).collect());
            }
            let items: Vec<AnyElement> = order
                .into_iter()
                .filter_map(|item| match item {
                    Item::Header(s) => headers[s].take(),
                    Item::Card(s, c) => cards[s][c]
                        .take()
                        .map(|card| self.render_card(card, has_query, sidebar_focused, now, cx)),
                })
                .collect();
            div()
                .id("sessions-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .pb_2()
                .flex()
                .flex_col()
                .gap(px(1.))
                .children(items)
                .into_any_element()
        };

        let menu = self.menu.as_ref().map(|(m, _)| m.clone());
        let menu_focus = menu.as_ref().map(|m| m.read(cx).focus_handle(cx));
        let mut new_in = Popover::new("sessions-new-in")
            .anchor(Anchor::TopRight)
            .p_0()
            .open(menu.is_some())
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                this.set_menu(*open, window, cx);
                if let Some((menu, _)) = &this.menu {
                    menu.read(cx).focus_handle(cx).focus(window, cx);
                }
            }))
            .trigger(
                Button::new("sessions-new-in-btn")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronDown)
                    .tooltip("New session in another project"),
            )
            .content(move |_, _, _| match &menu {
                Some(menu) => menu.clone().into_any_element(),
                None => div().into_any_element(),
            });
        if let Some(focus) = &menu_focus {
            new_in = new_in.track_focus(focus);
        }

        let sidebar = cx.weak_entity();
        let limit = t.scaled(NARROW);
        // The list's own size, known only once it's laid out.
        let measure = canvas(
            move |bounds, _, cx| {
                let narrow = bounds.size.width < limit;
                let height = bounds.size.height;
                let sidebar = sidebar.clone();
                cx.defer(move |cx| {
                    let _ = sidebar.update(cx, |this, cx| {
                        if this.narrow != narrow || this.height != height {
                            (this.narrow, this.height) = (narrow, height);
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        v_flex()
            .id("sessions-sidebar")
            .debug_selector(|| "sessions-sidebar".into())
            .key_context("SessionsSidebar")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .child(measure)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &terminal::RenamePane, window, cx| {
                if this.rename.is_some() || this.search.read(cx).focus_handle(cx).is_focused(window)
                {
                    return;
                }
                let entries = this.visible_sessions(window, cx);
                let target = this
                    .selected
                    .and_then(|pid| entries.iter().find(|r| r.pane_id == pid))
                    .or_else(|| entries.iter().find(|r| r.is_active))
                    .or_else(|| entries.first());
                if let Some(row) = target {
                    this.start_rename(row.target(), row.title.clone(), window, cx);
                }
            }))
            .child(self.agent_section(cx))
            .child(
                h_flex()
                    .flex_none()
                    .px_2()
                    .h(t.scaled(34.))
                    .gap_1()
                    .text_color(t.muted_foreground)
                    .child(
                        div()
                            .pl_1()
                            .flex_1()
                            .text_size(rems(0.8125))
                            .font_weight(t.semibold())
                            .child("Sessions"),
                    )
                    .child(
                        Button::new("sessions-search")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Search)
                            .tooltip("Search sessions")
                            .on_click(cx.listener(|s, _, w, cx| {
                                if s.search_open {
                                    s.close_search(w, cx);
                                } else {
                                    s.search_open = true;
                                    w.focus(&s.search.read(cx).focus_handle(cx), cx);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("sessions-new-btn")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("New session")
                            .on_click(cx.listener(|s, _, w, cx| s.spawn_new_session(w, cx))),
                    )
                    .when(!self.saved.is_empty(), |d| d.child(new_in)),
            )
            .when(self.search_open, |d| {
                d.child(
                    div()
                        .px_2()
                        .pb_1()
                        .child(Input::new(&self.search).small().cleanable(true)),
                )
            })
            .child(body)
            .into_any_element()
    }
}

/// The saved projects as the rail lists them, so no group moves when a project is opened.
fn saved_projects(cx: &App) -> Vec<String> {
    cx.try_global::<UiState>().map_or_else(Vec::new, |s| {
        let org = &s.project_org;
        org.flat(&org.in_place(&s.recent_projects))
    })
}

/// The window's project as the list has it: its main folder, or its open worktree when only
/// that one is saved.
fn open_project(window: &Window, saved: &[String], cx: &App) -> Option<String> {
    let project = Workspace::for_window(window, cx)?
        .read(cx)
        .project()?
        .read(cx);
    let main = project.main_worktree().unwrap_or(project.root());
    let as_saved = |dir: &Path| saved.iter().find(|s| Path::new(s) == dir).cloned();
    as_saved(main)
        .or_else(|| as_saved(project.root()))
        .or_else(|| Some(main.to_string_lossy().into_owned()))
}

fn format_age(now: f64, since: f64) -> String {
    if since <= 0.0 || now <= since {
        return "now".into();
    }
    let secs = (now - since) as u64;
    if secs < 60 {
        "now".into()
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{TerminalConfig, TerminalTheme};
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A window drawing a terminal panel (so its shells start), and a sidebar beside it.
    fn with_panel(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<TerminalPanel>,
        Entity<SessionsSidebar>,
        &mut gpui::VisualTestContext,
    ) {
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(gitviber_core::Core::new(Arc::new(|_| {})));
        let (panel, cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core,
                std::env::temp_dir(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        let sidebar = cx.update(|window, cx| cx.new(|cx| SessionsSidebar::new(window, cx)));
        (panel, sidebar, cx)
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn entries(
        panel: &Entity<TerminalPanel>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<SessionEntry> {
        let weak = panel.downgrade();
        panel.read_with(cx, |p, cx| p.session_entries(&weak, cx))
    }

    /// The row's × (and the menu's Close) asks before it stops a running command, as every other
    /// close does; a shell at its prompt goes at once.
    #[gpui::test]
    fn closing_a_session_asks_first_when_a_command_runs(cx: &mut gpui::TestAppContext) {
        let (panel, sidebar, cx) = with_panel(cx);
        panel.update_in(cx, |p, window, cx| p.new_terminal(window, cx));
        panel.update_in(cx, |p, window, cx| p.new_terminal(window, cx));
        // The second tab is drawn, so its shell starts and can run something.
        draw(cx);
        let busy = panel.read_with(cx, |p, _| p.active_pane().expect("a pane"));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while busy.read_with(cx, |p, _| p.pty_id().is_none()) {
            assert!(std::time::Instant::now() < deadline, "no shell");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The shell's startup files run jobs of their own: the command is in once its echo is,
        // which the typed line doesn't match.
        busy.update(cx, |p, _| p.session.write("echo re\"\"ady; sleep 60\r"));
        while !(busy.read_with(cx, |p, _| p.screen_text().contains("ready"))
            && busy.read_with(cx, |p, _| p.session.busy()))
        {
            assert!(std::time::Instant::now() < deadline, "sleep never ran");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }

        let rows = entries(&panel, cx);
        let close = |row: &SessionEntry, cx: &mut gpui::VisualTestContext| {
            let row = row.clone();
            sidebar.update_in(cx, |s, window, cx| s.close(&row.target(), window, cx));
            cx.run_until_parked();
        };
        // The first never drew: nothing runs there, so it just closes.
        close(&rows[0], cx);
        assert!(!cx.has_pending_prompt());
        assert_eq!(entries(&panel, cx).len(), 1);

        close(&rows[1], cx);
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Close this terminal?".to_string(),
                "1 command is still running in it and will stop.".to_string()
            )),
            "a running command asks first"
        );
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(entries(&panel, cx).len(), 1);

        close(&rows[1], cx);
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert!(entries(&panel, cx).is_empty());

        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A row's second line is its state and where it runs, never the project its header names;
    /// its split button splits that row's pane.
    #[gpui::test]
    fn a_row_says_where_it_runs_and_its_buttons_act(cx: &mut gpui::TestAppContext) {
        let base = gitviber_ui::test_support::config_dir("sidebar-rows");
        let project = base.canonicalize().unwrap().join("api");
        let docs = project.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
            cx.set_global(UiState {
                recent_projects: vec![project.to_string_lossy().into()],
                ..Default::default()
            });
        });
        let core = Arc::new(gitviber_core::Core::new(Arc::new(|_| {})));
        let (host, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| {
                TerminalPanel::new(
                    core,
                    project.clone(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                )
            });
            let sidebar = cx.new(|cx| SessionsSidebar::new(window, cx));
            Host {
                sidebar,
                _panel: panel,
                cached: true,
            }
        });
        let (panel, sidebar) = host.read_with(cx, |h, _| (h._panel.clone(), h.sidebar.clone()));
        panel.update_in(cx, |p, window, cx| {
            LivePanels::register(cx.weak_entity(), window.window_handle(), false, cx);
            p.open_terminal(project.clone(), None, window, cx);
            p.open_terminal(docs.clone(), None, window, cx);
        });
        cx.run_until_parked();
        let lines = |cx: &mut gpui::VisualTestContext| {
            sidebar.update_in(cx, |s, window, cx| {
                s.visible_sessions(window, cx)
                    .into_iter()
                    .map(|r| r.subtitle)
                    .collect::<Vec<_>>()
            })
        };
        // The second row's title is its folder already, so the line doesn't say it again.
        assert_eq!(lines(cx), ["Terminal 1", "Terminal 2"]);
        let ids: Vec<PaneId> = entries(&panel, cx).iter().map(|r| r.pane_id).collect();
        panel.update(cx, |p, cx| {
            p.panes.get_mut(&ids[1]).unwrap().agent = Some(crate::agent::PaneAgent {
                name: "Claude Code".into(),
                command: None,
                session: None,
                cwd: None,
                state: Some(crate::agent::AgentState::Waiting),
            });
            cx.notify();
        });
        assert_eq!(lines(cx), ["Terminal 1", "Needs you · docs"]);

        // Hover, then the buttons over the row's end.
        let press = |what: String, cx: &mut gpui::VisualTestContext| {
            let row: &'static str = format!("session-row-{}", ids[0]).leak();
            let row = cx.debug_bounds(row).expect("the row").center();
            cx.simulate_mouse_move(row, None, gpui::Modifiers::none());
            draw(cx);
            let button = cx.debug_bounds(what.leak()).expect("the button").center();
            cx.simulate_mouse_move(button, None, gpui::Modifiers::none());
            draw(cx);
            cx.simulate_click(button, gpui::Modifiers::none());
            draw(cx);
        };
        let panes = |cx: &mut gpui::VisualTestContext| entries(&panel, cx).len();
        draw(cx);
        press(format!("session-split-{}", ids[0]), cx);
        assert_eq!(panes(cx), 3, "split right");
        press(format!("session-close-{}", ids[0]), cx);
        cx.run_until_parked();
        assert_eq!(panes(cx), 2, "closed");

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// Which project each section is, with its tabs' first folders.
    fn shape(sections: &[Section]) -> Vec<(Option<String>, Vec<PathBuf>)> {
        sections
            .iter()
            .map(|s| {
                let dirs = s.cards.iter().map(|c| c[0].tab_dir.to_path_buf());
                (s.project.clone(), dirs.collect())
            })
            .collect()
    }

    /// Sections follow the open project, then the saved order; a folder belongs to the deepest
    /// project holding it, a linked worktree to its main one, and the rest are "Other". "+" opens
    /// a terminal in another project and the window stays on its own.
    #[gpui::test]
    fn sessions_are_sectioned_by_project(cx: &mut gpui::TestAppContext) {
        let base = gitviber_ui::test_support::config_dir("sidebar-projects");
        let base = base.canonicalize().unwrap();
        let [a, b, nested, sub, linked, stray] =
            ["a", "b", "b/nested", "b/sub", "b-worktree", "elsewhere"].map(|d| base.join(d));
        for dir in [&a, &nested, &sub, &linked, &stray] {
            std::fs::create_dir_all(dir).unwrap();
        }
        cx.executor().allow_parking();
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
            // Their places are the order they were added in, not the last opened.
            let saved = [&nested, &b, &a].map(|p| p.to_string_lossy().into_owned());
            UiState::update(cx, |s| saved.iter().for_each(|p| s.add_recent_project(p)));
        });
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        let ws = cx.update(|window, cx| {
            let ws = cx.new(Workspace::new);
            Workspace::register_window(&ws, window, cx);
            ws
        });
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(a.clone(), window, cx)));
        cx.run_until_parked();
        let panel = cx.update(|window, cx| {
            Workspace::ensure_panel(&ws, "terminal", window, cx)
                .and_then(|p| p.view().downcast::<TerminalPanel>().ok())
                .expect("the terminal panel")
        });
        panel.update_in(cx, |p, window, cx| {
            for dir in [&sub, &stray, &a, &nested, &linked] {
                p.open_terminal(dir.clone(), None, window, cx);
            }
        });
        let sidebar = cx.update(|window, cx| cx.new(|cx| SessionsSidebar::new(window, cx)));
        let name = |p: &PathBuf| Some(p.to_string_lossy().into_owned());
        sidebar.update_in(cx, |s, window, cx| {
            // As the background read would say of a worktree kept beside its project.
            s.homes.put(&linked, Some(b.clone()));
            let (sections, quiet) = s.sections(window, cx);
            assert!(!quiet);
            assert_eq!(
                shape(&sections),
                vec![
                    (name(&a), vec![a.clone()]),
                    (name(&nested), vec![nested.clone()]),
                    (name(&b), vec![sub.clone(), linked.clone()]),
                    (None, vec![stray.clone()]),
                ]
            );
        });

        cx.update(|window, cx| open_session_in(b.clone(), window, cx));
        cx.run_until_parked();
        assert_eq!(
            panel.read_with(cx, |p, cx| p
                .active_pane()
                .unwrap()
                .read(cx)
                .cwd()
                .to_path_buf()),
            b
        );
        assert_eq!(panel.read_with(cx, |p, _| p.worktree().to_path_buf()), a);

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// The keys walk the rows in view: a collapsed project's are skipped, and the list's children
    /// they scroll by count the headers.
    #[gpui::test]
    fn arrows_skip_collapsed_projects_and_count_headers(cx: &mut gpui::TestAppContext) {
        gitviber_ui::test_support::config_dir("sidebar-arrows");
        let (panel, sidebar, cx) = with_panel(cx);
        let dirs = ["/gv/a", "/gv/b", "/gv/c"].map(PathBuf::from);
        cx.update(|_, cx| {
            cx.set_global(UiState {
                recent_projects: dirs.iter().map(|d| d.to_string_lossy().into()).collect(),
                ..Default::default()
            })
        });
        panel.update_in(cx, |p, window, cx| {
            LivePanels::register(cx.weak_entity(), window.window_handle(), false, cx);
            for dir in &dirs {
                p.open_terminal(dir.clone(), None, window, cx);
                p.open_terminal(dir.clone(), None, window, cx);
            }
        });
        cx.run_until_parked();
        let ids: Vec<PaneId> = entries(&panel, cx).iter().map(|r| r.pane_id).collect();
        sidebar.update_in(cx, |s, window, cx| {
            s.collapsed.insert(Some("/gv/b".into()));
            let (sections, quiet) = s.sections(window, cx);
            let items = s.items(&sections, quiet, cx);
            use Item::{Card, Header};
            assert_eq!(
                items,
                vec![
                    Header(0),
                    Card(0, 0),
                    Card(0, 1),
                    Header(1),
                    Header(2),
                    Card(2, 0),
                    Card(2, 1)
                ]
            );
            let rows: Vec<(usize, PaneId)> = s
                .rows(&sections, &items, cx)
                .into_iter()
                .map(|(at, r)| (at, r.pane_id))
                .collect();
            assert_eq!(
                rows,
                vec![(1, ids[0]), (2, ids[1]), (5, ids[4]), (6, ids[5])]
            );
        });
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn renaming_without_changing_keeps_the_automatic_title(cx: &mut gpui::TestAppContext) {
        let (panel, sidebar, cx) = with_panel(cx);
        panel.update_in(cx, |p, window, cx| p.new_terminal(window, cx));
        let row = entries(&panel, cx).remove(0);
        let name = |cx: &mut gpui::VisualTestContext| {
            panel.read_with(cx, |p, _| p.panes[&row.pane_id].name.clone())
        };
        let rename = |to: &str, cx: &mut gpui::VisualTestContext| {
            sidebar.update_in(cx, |s, window, cx| {
                s.start_rename(row.target(), row.title.clone(), window, cx);
                s.finish_rename(Some(to.into()), cx);
            });
        };
        rename(&row.title, cx);
        assert_eq!(name(cx), None);
        rename("api", cx);
        assert_eq!(name(cx).as_deref(), Some("api"));

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// The row's menu and drops act on that row's pane, whichever tab is open.
    #[gpui::test]
    fn a_row_splits_zooms_and_moves_its_own_pane(cx: &mut gpui::TestAppContext) {
        let (panel, _, cx) = with_panel(cx);
        panel.update_in(cx, |p, window, cx| {
            p.new_terminal(window, cx);
            p.new_terminal(window, cx);
            p.split(Dir::Row, None, window, cx);
        });
        let ids: Vec<PaneId> = entries(&panel, cx).iter().map(|r| r.pane_id).collect();
        let (first, second, third) = (ids[0], ids[1], ids[2]);
        // Each tab's panes and whether it's zoomed.
        let tabs = |cx: &mut gpui::VisualTestContext| {
            panel.read_with(cx, |p, _| {
                p.tabs
                    .groups
                    .iter()
                    .map(|g| (g.panes.clone(), g.zoomed))
                    .collect::<Vec<_>>()
            })
        };
        panel.update_in(cx, |p, window, cx| {
            p.split_from_sidebar(first, Dir::Col, window, cx)
        });
        let new = panel.read_with(cx, |p, _| p.active_group().unwrap().focused);
        assert_eq!(
            tabs(cx),
            vec![(vec![first, new], false), (vec![second, third], false)]
        );

        panel.update_in(cx, |p, window, cx| p.zoom_from_sidebar(second, window, cx));
        assert!(
            entries(&panel, cx)
                .iter()
                .any(|r| r.pane_id == second && r.zoomed)
        );
        panel.update_in(cx, |p, window, cx| p.zoom_from_sidebar(second, window, cx));
        assert!(entries(&panel, cx).iter().all(|r| !r.zoomed));

        // From a zoomed pane on screen, taking one out of another tab leaves that tab as it was.
        panel.update_in(cx, |p, window, cx| {
            p.zoom_from_sidebar(first, window, cx);
            p.own_tab_from_sidebar(third, window, cx);
        });
        assert_eq!(
            tabs(cx),
            vec![
                (vec![first, new], true),
                (vec![second], false),
                (vec![third], false)
            ]
        );

        panel.update_in(cx, |p, window, cx| {
            p.drop_from_sidebar(third, second, window, cx)
        });
        assert_eq!(
            tabs(cx),
            vec![(vec![first, new], true), (vec![second, third], false)]
        );

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// The sidebar alone, cached or not, as the window draws it.
    struct Host {
        sidebar: Entity<SessionsSidebar>,
        _panel: Entity<TerminalPanel>,
        cached: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let sidebar = self.sidebar.clone();
            div().w(px(240.)).h_full().map(|d| {
                if self.cached {
                    d.child(
                        gpui::AnyView::from(sidebar)
                            .cached(gpui::StyleRefinement::default().size_full()),
                    )
                } else {
                    d.child(sidebar)
                }
            })
        }
    }

    /// Frame time with 60 sessions over 20 projects:
    /// `cargo nextest run -p gitviber-terminal probe_sidebar --run-ignored only --no-capture`.
    #[gpui::test]
    #[ignore = "a timing probe, not a check"]
    fn probe_sidebar_frame_time(cx: &mut gpui::TestAppContext) {
        gitviber_ui::test_support::config_dir("sidebar-probe");
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let dirs: Vec<PathBuf> = (0..20)
            .map(|i| std::env::temp_dir().join(format!("gv-probe/project-{i:02}")))
            .collect();
        let saved: Vec<String> = dirs.iter().map(|d| d.to_string_lossy().into()).collect();
        cx.update(|cx| {
            cx.set_global(gitviber_ui::UiState {
                recent_projects: saved,
                ..Default::default()
            })
        });
        let core = Arc::new(gitviber_core::Core::new(Arc::new(|_| {})));
        let (host, cx) = cx.add_window_view(|window, cx| {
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
            let sidebar = cx.new(|cx| SessionsSidebar::new(window, cx));
            Host {
                sidebar,
                _panel: panel,
                cached: false,
            }
        });
        let (panel, sidebar) = host.read_with(cx, |h, _| (h._panel.clone(), h.sidebar.clone()));
        panel.update_in(cx, |p, window, cx| {
            LivePanels::register(cx.weak_entity(), window.window_handle(), false, cx);
            for dir in &dirs {
                p.open_terminal(dir.clone(), None, window, cx);
                p.open_terminal(dir.clone(), None, window, cx);
                p.split(crate::layout::Dir::Row, None, window, cx);
            }
            for (i, slot) in p.panes.values_mut().enumerate() {
                if i % 2 == 0 {
                    slot.agent = Some(crate::agent::PaneAgent {
                        name: "Claude Code".into(),
                        command: Some("claude".into()),
                        session: None,
                        cwd: None,
                        state: Some(crate::agent::AgentState::Working),
                    });
                }
            }
        });
        cx.simulate_resize(gpui::size(px(240.), px(900.)));
        draw(cx);
        assert_eq!(entries(&panel, cx).len(), 60);

        // What a frame costs when the sidebar itself changed, and when only the rest of the
        // window did (a terminal printing).
        for cached in [false, true] {
            host.update(cx, |h, cx| {
                h.cached = cached;
                cx.notify();
            });
            draw(cx);
            for own in [true, false] {
                let mut times: Vec<Duration> = (0..40)
                    .map(|_| {
                        // A test app draws a dirty window as the update ends: one frame.
                        let start = std::time::Instant::now();
                        if own {
                            sidebar.update(cx, |_, cx| cx.notify());
                        } else {
                            host.update(cx, |_, cx| cx.notify());
                        }
                        start.elapsed()
                    })
                    .collect();
                times.sort();
                eprintln!(
                    "probe: cached={cached} sidebar_changed={own} median={:?} p90={:?}",
                    times[times.len() / 2],
                    times[times.len() * 9 / 10],
                );
            }
        }
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn session_search_resets_selection_and_escape_returns_to_the_list(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let (sidebar, cx) = cx.add_window_view(SessionsSidebar::new);
        sidebar.update_in(cx, |s, w, cx| {
            s.search_open = true;
            s.selected = Some(17);
            w.focus(&s.search.read(cx).focus_handle(cx), cx);
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_input("translator");
        sidebar.update(cx, |s, cx| {
            assert_eq!(s.search.read(cx).value().as_ref(), "translator");
            assert!(s.selected.is_none());
        });
        cx.simulate_keystrokes("escape");
        sidebar.update_in(cx, |s, w, cx| {
            assert!(!s.search_open);
            assert!(s.search.read(cx).value().is_empty());
            assert!(s.focus.is_focused(w));
        });
        cx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
}
