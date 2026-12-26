//! Grokbot-inspired left sidebar listing every live terminal pane (including individual split
//! panes and AI agents) across docked and popped-out windows.
//!
//! Synchronizes reactively via `LivePanels` + `cx.observe(&panel)` so splits, pop-outs, dock-backs,
//! reorders, merges, renames, and agent state changes always reflect immediately without manual
//! broadcast calls.

mod skills;
pub(super) use skills::DraggedSkill;
pub(super) use skills::runs::Jobs;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gitviber_ui::actions::terminal;
use gitviber_ui::avatars;
use gitviber_ui::memory::Live;
use gitviber_ui::widgets::{Ends, Pressable as _, single_line};
use gitviber_ui::{ActiveAppTheme as _, AppTheme};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};

use super::attention::{AgentNews, look_dot, now_secs};
use super::{LivePanels, PaneId, TerminalPanel};
use crate::agent::Look;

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
    pub subtitle: String,
    pub agent_name: Option<String>,
    pub avatar: Option<u8>,
    pub look: Option<Look>,
    pub since: f64,
    pub is_active: bool,
}

struct SidebarRename {
    panel: WeakEntity<TerminalPanel>,
    pane_id: PaneId,
    input: Entity<InputState>,
    _events: Subscription,
}

/// Calm, airy, Grokbot-inspired Sessions list mounted inside the left sidebar.
pub struct SessionsSidebar {
    folded: HashSet<u64>,
    studio: skills::Studio,
    search_open: bool,
    search: Entity<InputState>,
    rename: Option<SidebarRename>,
    /// Keyboard cursor inside the list (shown only while the sidebar itself has focus).
    selected: Option<PaneId>,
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
                        if let Some(row) = this.visible_sessions(cx).first() {
                            this.activate_entry(row, w, cx);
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
        let mut this = Self {
            folded: HashSet::new(),
            studio: Default::default(),
            search_open: false,
            search,
            rename: None,
            selected: None,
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
            ],
            _live: Live::new("SessionsSidebar"),
        };
        this.load_skills(cx);
        this.reconcile_panel_subs(cx);
        this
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
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut out = Vec::new();
        for (weak, panel) in panels {
            let rows = panel.read(cx).session_entries(&weak, cx);
            for row in rows {
                if !query.is_empty() {
                    let matches_title = row.title.to_lowercase().contains(&query);
                    let matches_sub = row.subtitle.to_lowercase().contains(&query);
                    let matches_agent = row
                        .agent_name
                        .as_deref()
                        .is_some_and(|a| a.to_lowercase().contains(&query));
                    if !(matches_title || matches_sub || matches_agent) {
                        continue;
                    }
                }
                out.push(row);
            }
        }
        out
    }

    fn visible_sessions(&self, cx: &App) -> Vec<SessionEntry> {
        let mut rows = self.all_sessions(cx);
        self.retain_visible(&mut rows, cx);
        rows
    }

    fn retain_visible(&self, rows: &mut Vec<SessionEntry>, cx: &App) {
        if self.search.read(cx).value().trim().is_empty() {
            rows.retain(|r| r.group_len < 2 || !self.folded.contains(&r.group_id));
        }
    }
    fn avatar_index(entry: &SessionEntry) -> usize {
        entry
            .avatar
            .map(|i| i as usize % avatars::ALL.len())
            .unwrap_or_else(|| avatars::index_for_agent(entry.agent_name.as_deref(), entry.pane_id))
    }

    fn start_rename(
        &mut self,
        panel: WeakEntity<TerminalPanel>,
        pane_id: PaneId,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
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
            panel,
            pane_id,
            input,
            _events: events,
        });
        cx.notify();
    }

    fn finish_rename(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        if let Some(name) = value
            && let Some(panel) = rename.panel.upgrade()
        {
            panel.update(cx, |p, cx| {
                p.rename_pane_from_sidebar(rename.pane_id, name, cx);
            });
        }
        cx.notify();
    }

    fn activate_entry(
        &mut self,
        entry: &SessionEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = None;
        let Some(panel) = entry.panel.upgrade() else {
            return;
        };
        let target_window = entry.window;
        let pane = entry.pane_id;
        if target_window == window.window_handle() {
            panel.update(cx, |p, cx| {
                p.activate_pane_from_sidebar(pane, window, cx);
            });
        } else {
            let _ = target_window.update(cx, |_, target_win, cx| {
                panel.update(cx, |p, cx| {
                    p.activate_pane_from_sidebar(pane, target_win, cx);
                });
            });
        }
        cx.notify();
    }

    fn close_entry(&mut self, entry: &SessionEntry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = entry.panel.upgrade() else {
            return;
        };
        let target_window = entry.window;
        let pane = entry.pane_id;
        if target_window == window.window_handle() {
            panel.update(cx, |p, cx| p.close_from_sidebar(pane, window, cx));
        } else {
            let _ = target_window.update(cx, |_, target_win, cx| {
                target_win.activate_window();
                panel.update(cx, |p, cx| p.close_from_sidebar(pane, target_win, cx));
            });
        }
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
        let mut entries = self.all_sessions(cx);
        // The scroll container has one child per group, including folded groups.
        let mut groups = entries.iter().map(|row| row.group_id).collect::<Vec<_>>();
        groups.dedup();
        self.retain_visible(&mut entries, cx);
        if entries.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|pid| entries.iter().position(|r| r.pane_id == pid))
            .or_else(|| entries.iter().position(|r| r.is_active));
        if let Some(to) =
            gitviber_ui::widgets::list_step(&e.keystroke, at, entries.len(), Ends::Stop, false)
        {
            self.selected = Some(entries[to].pane_id);
            if let Some(index) = groups.iter().position(|id| *id == entries[to].group_id) {
                self.scroll.scroll_to_item(index);
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if e.keystroke.key == "enter" {
            let idx = at.unwrap_or(0);
            if let Some(row) = entries.get(idx).cloned() {
                self.activate_entry(&row, window, cx);
                cx.stop_propagation();
            }
        }
    }

    fn render_row(
        &self,
        index: usize,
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
            .filter(|r| r.pane_id == pane_id)
            .map(|r| r.input.clone());

        let avatar_idx = Self::avatar_index(&entry);
        let avatar_path = avatars::path(avatar_idx);
        let time_label = format_age(now, entry.since);
        let row_group: SharedString = format!("session-row-{index}-{pane_id}").into();
        let unread_attention = entry.look.is_some_and(Look::is_news) && !entry.is_active;

        let entry_click = entry.clone();
        let entry_rename = entry.clone();
        let entry_close = entry.clone();
        let title_for_rename = entry.title.clone();
        let panel_for_rename = entry.panel.clone();
        let panel_for_avatar = entry.panel.clone();

        let dot_halo = if highlighted {
            t.active
        } else {
            t.chrome(t.panel)
        };

        let plain = entry.avatar.is_none() && entry.agent_name.is_none() && entry.look.is_none();
        let avatar = div()
            .id(("session-avatar", pane_id))
            .pressable(cx)
            .relative()
            .flex_none()
            .size(t.scaled(if plain { 17. } else { 26. }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(panel) = panel_for_avatar.upgrade() {
                    panel.update(cx, |p, cx| p.cycle_pane_avatar(pane_id, avatar_idx, cx));
                }
            })
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("Click to switch avatar")
                    .build(window, cx)
            })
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
                        .text_size(t.ui_text())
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

        // Vertically centered at the far right edge; fades out on hover when action buttons appear.
        let right_time = (!is_renaming).then(|| {
            h_flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .min_w(px(46.))
                .justify_end()
                .group_hover(row_group.clone(), |s| s.invisible())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.muted_foreground.opacity(0.75))
                        .child(time_label),
                )
                .when(unread_attention, |d| {
                    d.child(div().w(px(6.5)).h(px(6.5)).rounded_full().bg(t.primary))
                })
        });

        // Overlaid at the far right on hover so hidden buttons take zero width and never push
        // the timestamp away from the right edge.
        let hover_actions = (!is_renaming).then(|| {
            h_flex()
                .absolute()
                .right_1p5()
                .top_0()
                .bottom_0()
                .items_center()
                .gap(px(1.))
                .invisible()
                .group_hover(row_group.clone(), |s| s.visible())
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new(("session-rename-btn", pane_id))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Pencil)
                                .tooltip("Rename session")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.start_rename(
                                        entry_rename.panel.clone(),
                                        entry_rename.pane_id,
                                        entry_rename.title.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new(("session-close-btn", pane_id))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip(if entry_close.group_len > 1 {
                                    "Close split pane"
                                } else {
                                    "Close session"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_entry(&entry_close, window, cx);
                                })),
                        ),
                )
        });

        let is_popout = entry.is_popout;
        div()
            .id(("session-row", pane_id))
            .debug_selector(move || format!("session-row-{pane_id}"))
            .group(row_group)
            .pressable(cx)
            .relative()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(t.scaled(if plain { 32. } else { 44. }))
            .flex_none()
            .when(!in_split_rail, |d| d.mx_1p5())
            .rounded(px(5.))
            .when(highlighted, |d| d.bg(t.active))
            .when(!highlighted, |d| d.hover(|s| s.bg(t.hover)))
            .when(is_kb_selected, |d| d.border_1().border_color(t.ring))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                if e.click_count() >= 2 && !is_popout {
                    this.start_rename(
                        panel_for_rename.clone(),
                        pane_id,
                        title_for_rename.clone(),
                        window,
                        cx,
                    );
                } else {
                    this.activate_entry(&entry_click, window, cx);
                }
            }))
            .child(avatar)
            .child(
                div()
                    .flex()
                    .when(!plain, |d| d.flex_col())
                    .when(plain, |d| d.items_center().gap_2())
                    .flex_1()
                    .min_w_0()
                    .when(!plain, |d| d.gap(px(1.)))
                    .overflow_hidden()
                    .child(title_el)
                    .when(show_subtitle, |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(t.scaled(11.5))
                                .text_color(if entry.look == Some(Look::Needs) {
                                    t.conflict
                                } else if unread_attention {
                                    t.primary
                                } else {
                                    t.muted_foreground
                                })
                                .child(single_line(&entry.subtitle)),
                        )
                    }),
            )
            .children(right_time)
            .children(hover_actions)
            .into_any_element()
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
        let entries = self.all_sessions(cx);
        let now = now_secs();
        let has_query = !self.search.read(cx).value().trim().is_empty();
        if !has_query {
            self.folded
                .retain(|id| entries.iter().any(|r| r.group_id == *id && r.group_len > 1));
        }
        let sidebar_focused = self.focus.is_focused(window);

        let body: AnyElement = if entries.is_empty() {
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
                                .text_color(t.muted_foreground.opacity(0.8))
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
            let mut items: Vec<AnyElement> = Vec::with_capacity(entries.len());
            let mut i = 0;
            while i < entries.len() {
                let key = (entries[i].panel.entity_id(), entries[i].group_id);
                let mut end = i + 1;
                while end < entries.len()
                    && (entries[end].panel.entity_id(), entries[end].group_id) == key
                {
                    end += 1;
                }
                if end - i >= 2 {
                    let group = entries[i].group_id;
                    let folded = !has_query && self.folded.contains(&group);
                    let rail_rows: Vec<AnyElement> = entries[i..if folded { i } else { end }]
                        .iter()
                        .enumerate()
                        .map(|(offset, entry)| {
                            self.render_row(
                                i + offset,
                                entry.clone(),
                                true,
                                sidebar_focused,
                                now,
                                cx,
                            )
                        })
                        .collect();
                    let needs = entries[i..end].iter().any(|e| e.look == Some(Look::Needs));
                    let unread = entries[i..end].iter().any(|e| e.look == Some(Look::Unread));
                    let toggle = div()
                        .id(("split-section", group))
                        .pressable(cx)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .w(px(19.))
                        .flex_none()
                        .rounded(px(5.))
                        .text_color(if needs {
                            t.conflict
                        } else if unread {
                            t.primary
                        } else {
                            t.muted_foreground
                        })
                        .when(!has_query, |d| {
                            d.hover(|s| s.bg(t.hover))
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
                        })
                        .child(
                            Icon::new(if folded {
                                IconName::ChevronRight
                            } else {
                                IconName::Columns2
                            })
                            .size(px(13.)),
                        );
                    items.push(
                        div()
                            .flex()
                            .flex_none()
                            .mx_1p5()
                            .my_1()
                            .p(px(3.))
                            .gap(px(3.))
                            .rounded(px(9.))
                            .border_1()
                            .border_color(t.border_strong.opacity(0.65))
                            .bg(t.foreground.opacity(0.018))
                            .child(toggle)
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .children(rail_rows)
                                    .when(folded, |d| {
                                        d.child(
                                            h_flex()
                                                .h(t.scaled(32.))
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .truncate()
                                                        .child(entries[i].title.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(t.muted_foreground)
                                                        .child(format!("{} panes", end - i)),
                                                ),
                                        )
                                    }),
                            )
                            .into_any_element(),
                    );
                } else {
                    items.push(self.render_row(
                        i,
                        entries[i].clone(),
                        false,
                        sidebar_focused,
                        now,
                        cx,
                    ));
                }
                i = end;
            }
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

        v_flex()
            .id("sessions-sidebar")
            .debug_selector(|| "sessions-sidebar".into())
            .key_context("SessionsSidebar")
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &terminal::RenamePane, window, cx| {
                if this.rename.is_some() || this.search.read(cx).focus_handle(cx).is_focused(window)
                {
                    return;
                }
                let entries = this.visible_sessions(cx);
                let target = this
                    .selected
                    .and_then(|pid| entries.iter().find(|r| r.pane_id == pid))
                    .or_else(|| entries.iter().find(|r| r.is_active))
                    .or_else(|| entries.first());
                if let Some(row) = target.cloned() {
                    this.start_rename(row.panel, row.pane_id, row.title, window, cx);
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
                            .text_size(t.scaled(12.))
                            .font_weight(t.medium())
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
                    ),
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
            sidebar.update_in(cx, |s, window, cx| s.close_entry(&row, window, cx));
            cx.run_until_parked();
        };
        // The first never drew: nothing runs there, so it just closes.
        close(&rows[0], cx);
        assert!(!cx.has_pending_prompt());
        assert_eq!(entries(&panel, cx).len(), 1);

        close(&rows[1], cx);
        assert!(cx.has_pending_prompt(), "a running command asks first");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(entries(&panel, cx).len(), 1);

        close(&rows[1], cx);
        cx.simulate_prompt_answer("Kill");
        cx.run_until_parked();
        assert!(entries(&panel, cx).is_empty());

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
