//! Grokbot-inspired left sidebar listing every live terminal session (both detected AI agents
//! and plain shell tabs) across windows, with live status dots, search, timestamps, and
//! bidirectional inline rename synced with `TerminalPanel`.

use std::time::Duration;

use gitviber_ui::actions::terminal;
use gitviber_ui::memory::Live;
use gitviber_ui::widgets::{Ends, Pressable as _, single_line};
use gitviber_ui::{ActiveAppTheme as _, AppTheme};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};

use super::attention::{AgentNews, look_dot, now_secs};
use super::{LivePanels, PaneId, TerminalPanel};
use crate::agent::Look;

/// Global signal emitted whenever any terminal session opens, closes, activates, renames, or
/// changes agent/title status. Observed by [`SessionsSidebar`].
#[derive(Default)]
pub(super) struct SessionNews {
    pending: bool,
}

impl gpui::Global for SessionNews {}

/// Debounced broadcast on session list changes (one notification per GPUI frame).
pub(super) fn sessions_changed(cx: &mut App) {
    let news = cx.default_global::<SessionNews>();
    if news.pending {
        return;
    }
    news.pending = true;
    cx.defer(|cx| {
        let news = cx.default_global::<SessionNews>();
        news.pending = false;
        gpui::BorrowAppContext::update_global::<SessionNews, _>(cx, |_, _| {});
    });
}

/// Snapshot of one live terminal tab group rendered in [`SessionsSidebar`].
#[derive(Clone)]
pub(super) struct SessionEntry {
    pub panel: WeakEntity<TerminalPanel>,
    pub window: AnyWindowHandle,
    pub group_id: u64,
    pub focused_pane: PaneId,
    pub title: String,
    pub subtitle: String,
    pub agent_name: Option<String>,
    pub look: Option<Look>,
    pub since: f64,
    pub is_active: bool,
    pub hue: Option<Hsla>,
}

struct SidebarRename {
    panel: WeakEntity<TerminalPanel>,
    group_id: u64,
    input: Entity<InputState>,
    _events: Subscription,
}

/// Calm, dark, Grokbot-inspired Sessions list mounted inside the left sidebar.
pub struct SessionsSidebar {
    search: Entity<InputState>,
    rename: Option<SidebarRename>,
    selected: Option<(gpui::EntityId, u64)>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _tick: Task<()>,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl SessionsSidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.default_global::<SessionNews>();
        cx.default_global::<AgentNews>();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search sessions..."));
        let search_sub = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            search,
            rename: None,
            selected: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _tick: tick,
            _subs: vec![
                search_sub,
                cx.observe_global::<SessionNews>(|_, cx| cx.notify()),
                cx.observe_global::<AgentNews>(|_, cx| cx.notify()),
                cx.observe_global::<AppTheme>(|_, cx| cx.notify()),
            ],
            _live: Live::new("SessionsSidebar"),
        }
    }

    fn all_sessions(&self, cx: &mut App) -> Vec<SessionEntry> {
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
            let rows = panel.update(cx, |p, cx| p.session_entries(&weak, cx));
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

    fn start_rename(
        &mut self,
        panel: WeakEntity<TerminalPanel>,
        group_id: u64,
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
            group_id,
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
                p.rename_group_from_sidebar(rename.group_id, name, cx);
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
        self.selected = Some((entry.panel.entity_id(), entry.group_id));
        let Some(panel) = entry.panel.upgrade() else {
            return;
        };
        let target_window = entry.window;
        let gid = entry.group_id;
        let pane = entry.focused_pane;
        if target_window == window.window_handle() {
            panel.update(cx, |p, cx| {
                p.activate_from_sidebar(gid, pane, window, cx);
            });
        } else {
            let _ = target_window.update(cx, |_, target_win, cx| {
                panel.update(cx, |p, cx| {
                    p.activate_from_sidebar(gid, pane, target_win, cx);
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
        let gid = entry.group_id;
        if target_window == window.window_handle() {
            panel.update(cx, |p, cx| p.close_group(gid, window, cx));
        } else {
            let _ = target_window.update(cx, |_, target_win, cx| {
                panel.update(cx, |p, cx| p.close_group(gid, target_win, cx));
            });
        }
    }

    /// Creates a new terminal session in the current window's terminal panel.
    pub fn spawn_new_session(&self, window: &mut Window, cx: &mut App) {
        if let Some(panel) = super::window_panel(window, cx, true) {
            panel.update(cx, |p, cx| p.open_session_from_sidebar(window, cx));
        } else if let Some(ws) = cx
            .try_global::<LivePanels>()
            .and_then(|l| l.0.iter().find_map(|e| e.panel.upgrade()))
        {
            ws.update(cx, |p, cx| p.open_session_from_sidebar(window, cx));
        }
    }

    fn on_key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.is_some() {
            return;
        }
        if !self.focus.is_focused(window) || e.keystroke.modifiers.modified() {
            return;
        }
        let entries = self.all_sessions(cx);
        if entries.is_empty() {
            return;
        }
        let at = self.selected.and_then(|(eid, gid)| {
            entries
                .iter()
                .position(|r| r.panel.entity_id() == eid && r.group_id == gid)
        });
        if let Some(to) =
            gitviber_ui::widgets::list_step(&e.keystroke, at, entries.len(), Ends::Stop, false)
        {
            let row = &entries[to];
            self.selected = Some((row.panel.entity_id(), row.group_id));
            self.scroll.scroll_to_item(to);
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
        now: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let is_selected = self
            .selected
            .is_some_and(|(eid, gid)| eid == entry.panel.entity_id() && gid == entry.group_id);
        let highlighted = entry.is_active || is_selected;
        let renaming_input = self
            .rename
            .as_ref()
            .filter(|r| {
                r.panel.entity_id() == entry.panel.entity_id() && r.group_id == entry.group_id
            })
            .map(|r| r.input.clone());

        let accent = entry.hue.unwrap_or(if entry.agent_name.is_some() {
            t.primary
        } else {
            t.subtle
        });
        let avatar_bg = accent.opacity(if highlighted { 0.24 } else { 0.14 });
        let icon_name = if entry.agent_name.is_some() {
            IconName::Bot
        } else {
            IconName::SquareTerminal
        };
        let time_label = format_age(now, entry.since);
        let group_id = entry.group_id;
        let row_group: SharedString = format!("session-row-{index}-{group_id}").into();

        let entry_click = entry.clone();
        let entry_rename = entry.clone();
        let entry_close = entry.clone();
        let title_for_rename = entry.title.clone();
        let panel_for_rename = entry.panel.clone();

        let avatar = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(30.))
            .h(px(30.))
            .rounded(px(9.))
            .bg(avatar_bg)
            .border_1()
            .border_color(accent.opacity(if highlighted { 0.45 } else { 0.22 }))
            .child(Icon::new(icon_name).size(px(15.)).text_color(accent))
            .when_some(entry.look, |d, look| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(-2.))
                        .right(px(-2.))
                        .p(px(1.5))
                        .rounded_full()
                        .bg(t.chrome(t.panel))
                        .child(look_dot(look, cx)),
                )
            });

        let title_el = match renaming_input {
            Some(input) => div()
                .id(("session-rename", group_id))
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
            None => div()
                .min_w_0()
                .truncate()
                .text_size(t.ui_text())
                .font_weight(if highlighted || entry.look.is_some() {
                    t.medium()
                } else {
                    t.fonts.ui_weight
                })
                .text_color(if highlighted {
                    t.foreground
                } else {
                    t.foreground.opacity(0.88)
                })
                .child(single_line(&entry.title))
                .into_any_element(),
        };

        let right_meta = h_flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.muted_foreground)
                    .group_hover(row_group.clone(), |s| s.invisible().w(px(0.)))
                    .child(time_label),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(2.))
                    .invisible()
                    .group_hover(row_group.clone(), |s| s.visible())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new(("session-rename-btn", group_id))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Pencil)
                            .tooltip("Rename session")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_rename(
                                    entry_rename.panel.clone(),
                                    entry_rename.group_id,
                                    entry_rename.title.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new(("session-close-btn", group_id))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Close session")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_entry(&entry_close, window, cx);
                            })),
                    ),
            );

        div()
            .id(("session-row", group_id))
            .debug_selector(move || format!("session-row-{group_id}"))
            .group(row_group)
            .pressable(cx)
            .flex()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2()
            .mx_1p5()
            .rounded(px(8.))
            .border_1()
            .border_color(if highlighted {
                t.border_strong.opacity(0.6)
            } else {
                gpui::transparent_black()
            })
            .when(highlighted, |d| d.bg(t.active))
            .when(!highlighted, |d| d.hover(|s| s.bg(t.hover)))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                if e.click_count() >= 2 {
                    this.start_rename(
                        panel_for_rename.clone(),
                        group_id,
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
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(title_el)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.muted_foreground)
                            .child(single_line(&entry.subtitle)),
                    ),
            )
            .child(right_meta)
            .into_any_element()
    }
}

impl Focusable for SessionsSidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SessionsSidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        let entries = self.all_sessions(cx);
        let now = now_secs();
        let has_query = !self.search.read(cx).value().trim().is_empty();

        let body: AnyElement = if entries.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .text_center()
                .child(
                    Icon::new(IconName::SquareTerminal)
                        .size(px(22.))
                        .text_color(t.muted_foreground.opacity(0.6)),
                )
                .child(
                    div()
                        .text_size(t.ui_text())
                        .font_weight(t.medium())
                        .text_color(t.muted_foreground)
                        .child(if has_query {
                            "No matching sessions"
                        } else {
                            "No active sessions"
                        }),
                )
                .when(!has_query, |d| {
                    d.child(
                        Button::new("sessions-empty-new")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("New Session")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.spawn_new_session(window, cx);
                            })),
                    )
                })
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = entries
                .into_iter()
                .enumerate()
                .map(|(i, entry)| self.render_row(i, entry, now, cx))
                .collect();
            div()
                .id("sessions-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .py_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows)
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
                let entries = this.all_sessions(cx);
                let target = this
                    .selected
                    .and_then(|(eid, gid)| {
                        entries
                            .iter()
                            .find(|r| r.panel.entity_id() == eid && r.group_id == gid)
                    })
                    .or_else(|| entries.iter().find(|r| r.is_active))
                    .or_else(|| entries.first());
                if let Some(row) = target.cloned() {
                    this.start_rename(row.panel, row.group_id, row.title, window, cx);
                }
            }))
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(t.border.opacity(0.6))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search).xsmall()),
                    )
                    .child(
                        Button::new("sessions-new-btn")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("New terminal session")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.spawn_new_session(window, cx);
                            })),
                    ),
            )
            .child(body)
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
