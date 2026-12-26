//! Agent Inbox combines live terminal agents and the latest task for each custom agent.
use gitviber_ui::avatars;
use gitviber_ui::memory::Live;
use gitviber_ui::widgets::Ends;
use gitviber_ui::windows::TOP_BAR_HEIGHT;
use gitviber_ui::workspace::{BarItem, BarSlot, PanelContext, Toast, register_bar_item};
use gpui::{Anchor, AnyWindowHandle, KeyDownEvent, Render, SharedString, rems};
use gpui_kit::component::popover::Popover;

use super::attention::{AgentNews, all_agents, badge_look, corner_badge, menu_dot};
use super::sessions_sidebar::Jobs;
use super::*;
use crate::agent::{Look, Shown, most_urgent};
use gpui::BorrowAppContext as _;

/// Each window's button, for Show Agents.
#[derive(Default)]
struct Buttons(Vec<(AnyWindowHandle, WeakEntity<AgentsButton>)>);

impl gpui::Global for Buttons {}

pub(super) fn register(cx: &mut App) {
    register_bar_item(
        cx,
        BarItem::new("agents", BarSlot::TopActions, bar).order(5),
    );
    cx.on_action(|_: &terminal::ShowAgents, cx| {
        let Some(handle) = cx.active_window() else {
            return;
        };
        let button = cx.try_global::<Buttons>().and_then(|b| {
            b.0.iter()
                .find(|(w, _)| *w == handle)
                .and_then(|(_, b)| b.upgrade())
        });
        let first = rows(cx).first().map(|row| row.key.clone());
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| match button {
                Some(b) if first.is_some() => b.update(cx, |b, cx| {
                    b.open = true;
                    // From the keys: the first row is the one Enter picks, as in a menu.
                    b.selected = first;
                    b.tick(cx);
                    cx.notify();
                }),
                _ => Toast::info("Run a task in Sessions or start a coding agent in a terminal.")
                    .title("Agent Inbox is empty")
                    .show(window, cx),
            });
        });
    });
}

fn bar(_: &PanelContext, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let button = window.use_keyed_state("terminal-agents-button", cx, AgentsButton::new);
    Some(button.into_any_element())
}

pub(super) struct AgentsButton {
    open: bool,
    selected: Option<Key>,
    detail: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The times move on while it's open; nothing runs while it's closed.
    ticking: Option<Task<()>>,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl AgentsButton {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.default_global::<AgentNews>();
        cx.default_global::<Jobs>();
        let me = cx.weak_entity();
        let buttons = cx.default_global::<Buttons>();
        buttons.0.retain(|(_, b)| b.upgrade().is_some());
        buttons.0.push((window.window_handle(), me));
        AgentsButton {
            open: false,
            selected: None,
            detail: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            ticking: None,
            _subs: vec![
                cx.observe_global::<AgentNews>(|_, cx| cx.notify()),
                cx.observe_global::<Jobs>(|_, cx| cx.notify()),
            ],
            _live: Live::new("AgentsButton"),
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            self.ticking = None;
            return;
        }
        self.ticking.get_or_insert_with(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(30))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.selected = None;
        self.detail = None;
        self.scroll.set_offset(Default::default());
        self.tick(cx);
        cx.notify();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Pane(PaneId),
    Task(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Waiting,
    Failed,
    Working,
    Finished,
}

impl Group {
    fn title(self) -> &'static str {
        match self {
            Self::Waiting => "Needs you",
            Self::Failed => "Failed",
            Self::Working => "In progress",
            Self::Finished => "Finished",
        }
    }
}

struct Row {
    avatar: usize,
    key: Key,
    group: Group,
    name: String,
    source: String,
    since: f64,
    look: Option<Look>,
    panel: Option<WeakEntity<TerminalPanel>>,
}

fn rows(cx: &App) -> Vec<Row> {
    let mut rows = Vec::new();
    for (weak, e) in all_agents(cx) {
        let look = e.look();
        let group = match e.state {
            Shown::Waiting => Group::Waiting,
            Shown::Working | Shown::Running => Group::Working,
            Shown::Finished => Group::Finished,
        };
        let Some(panel) = weak.upgrade() else {
            continue;
        };
        let mut source = panel.read(cx).place_of(Path::new(&e.cwd), cx);
        for label in [e.tab_name, e.pane_name].into_iter().flatten() {
            if !label.is_empty() && label != e.name && label != source {
                source.push_str(" · ");
                source.push_str(&label);
            }
        }
        if e.of > 1 {
            source.push_str(&format!(" · {}/{}", e.at, e.of));
        }
        rows.push(Row {
            avatar: panel
                .read(cx)
                .panes
                .get(&e.pane)
                .and_then(|slot| slot.avatar)
                .map(usize::from)
                .unwrap_or_else(|| avatars::index_for_agent(Some(&e.name), e.pane)),
            key: Key::Pane(e.pane),
            group,
            name: e.name,
            source,
            since: e.since,
            look,
            panel: Some(weak),
        });
    }
    if let Some(jobs) = cx.try_global::<Jobs>() {
        for (name, job) in jobs.iter() {
            let (group, look) = match job.answer() {
                None => (Group::Working, Look::Working),
                Some(Err(_)) => (
                    Group::Failed,
                    if job.unread() {
                        Look::Needs
                    } else {
                        Look::Done
                    },
                ),
                Some(Ok(_)) => (
                    Group::Finished,
                    if job.unread() {
                        Look::Unread
                    } else {
                        Look::Done
                    },
                ),
            };
            let source = if job.is_scheduled() {
                "Scheduled task"
            } else {
                "Manual task"
            };
            rows.push(Row {
                avatar: job.avatar,
                key: Key::Task(name.clone()),
                group,
                name: name.clone(),
                source: source.into(),
                since: job.since(),
                look: Some(look),
                panel: None,
            });
        }
    }
    rows.sort_by(|a, b| {
        a.group
            .cmp(&b.group)
            .then_with(|| {
                b.look
                    .is_some_and(Look::is_news)
                    .cmp(&a.look.is_some_and(Look::is_news))
            })
            .then_with(|| b.since.total_cmp(&a.since))
            .then_with(|| a.key.cmp(&b.key))
    });
    rows
}

fn step<T: PartialEq + Clone>(order: &[T], from: Option<T>, k: &gpui::Keystroke) -> Option<T> {
    let at = from.and_then(|p| order.iter().position(|o| *o == p));
    let to = gitviber_ui::widgets::list_step(k, at, order.len(), Ends::Stop, false)?;
    order.get(to).cloned()
}

fn pick(button: &WeakEntity<AgentsButton>, row: &Row, window: &mut Window, cx: &mut App) {
    match &row.key {
        Key::Task(name) => {
            let _ = button.update(cx, |b, cx| {
                b.detail = Some(name.clone());
                cx.global_mut::<Jobs>().mark_viewed(name);
                cx.notify();
            });
        }
        Key::Pane(pane) => {
            let _ = button.update(cx, |b, cx| b.close(cx));
            if let Some(p) = row.panel.as_ref().and_then(|p| p.upgrade()) {
                let target_window = p.read(cx).own_window;
                if target_window == window.window_handle() {
                    p.update(cx, |p, cx| p.reveal_pane(*pane, window, cx));
                } else {
                    let _ = target_window.update(cx, |_, w, cx| {
                        p.update(cx, |p, cx| p.reveal_pane(*pane, w, cx))
                    });
                }
            }
        }
    }
}

/// "<1m", "42m", "3h 5m", "2d": how long an agent has been in its state, as a glance needs it.
/// No seconds: the menu redraws every 30 s.
fn short_duration(secs: f64) -> String {
    let m = secs.max(0.) as u64 / 60;
    match m {
        0 => "<1m".into(),
        1..60 => format!("{m}m"),
        60..1440 => format!("{}h {}m", m / 60, m % 60),
        _ => format!("{}d", m / 1440),
    }
}

fn inbox(
    weak: WeakEntity<AgentsButton>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    items: Rc<Vec<Row>>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(button) = weak.upgrade() else {
        return div().into_any_element();
    };
    let selected = button.read(cx).selected.clone();
    let t = cx.app_theme().clone();
    let room = (window.viewport_size().height - TOP_BAR_HEIGHT - px(16.)).max(px(120.));
    let width = px(354.).min(window.viewport_size().width - px(24.));
    let mut content = v_flex()
        .id("agent-inbox")
        .debug_selector(|| "agent-inbox".into())
        .track_focus(&focus)
        .w(width)
        .max_h(room);
    if let Some(name) = button.read(cx).detail.clone()
        && let Some(job) = cx.global::<Jobs>().get(&name)
        && (job.active_cancel().is_some() || job.answer().is_some())
    {
        let back = weak.clone();
        let mut header = h_flex()
            .flex_none()
            .gap_2()
            .p_2()
            .child(
                Button::new("back-to-inbox")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .tooltip("Back to Agent Inbox")
                    .on_click(move |_, w, cx| {
                        let _ = back.update(cx, |b, cx| {
                            b.detail = None;
                            w.focus(&b.focus, cx);
                            cx.notify()
                        });
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(t.semibold())
                    .child(name.clone()),
            );
        if let Some(answer) = job.answer() {
            let text = match answer {
                Ok(s) | Err(s) => s.clone(),
            };
            let copy = text.clone();
            header = header.child(
                Button::new("copy-agent-answer")
                    .small()
                    .label("Copy")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                    }),
            );
            if job.unread() {
                header = header.child(
                    Button::new("read-answer")
                        .small()
                        .label("Mark read")
                        .on_click(move |_, _, cx| cx.global_mut::<Jobs>().mark_viewed(&name)),
                );
            }
            content = content
                .child(header)
                .child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_size(rems(0.7))
                        .text_color(if answer.is_err() {
                            t.destructive
                        } else {
                            t.muted_foreground
                        })
                        .child(job.status()),
                )
                .child(
                    div()
                        .id("agent-answer")
                        .debug_selector(|| "agent-answer".into())
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_3()
                        .pb_3()
                        .text_size(t.ui_text())
                        .child(text),
                );
        } else if let Some(stop) = job.active_cancel().cloned() {
            let stopping = stop.load(std::sync::atomic::Ordering::Relaxed);
            content = content
                .child(
                    header.child(
                        Button::new("stop-job")
                            .small()
                            .disabled(stopping)
                            .label("Stop task")
                            .on_click(move |_, _, cx| {
                                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                                cx.update_global::<Jobs, _>(|_, _| {});
                            }),
                    ),
                )
                .child(
                    div()
                        .p_3()
                        .text_color(t.muted_foreground)
                        .child(job.status()),
                );
        }
        return content.into_any_element();
    }
    let mut slots = vec![];
    let mut list = v_flex()
        .id("terminal-agents-rows")
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .p_1()
        .gap_0p5();
    let now = super::attention::now_secs();
    let mut headers = 0;
    for (i, row) in items.iter().enumerate() {
        if i == 0 || items[i - 1].group != row.group {
            headers += 1;
            let count = items[i..]
                .iter()
                .take_while(|r| r.group == row.group)
                .count();
            let (symbol, accent) = match row.group {
                Group::Waiting => (IconName::Bell, t.info),
                Group::Failed => (IconName::CircleX, t.destructive),
                Group::Working => (IconName::LoaderCircle, t.modified),
                Group::Finished => (IconName::CircleCheck, t.added),
            };
            list = list.child(
                h_flex()
                    .flex_none()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .gap_1p5()
                    .text_size(rems(0.6875))
                    .font_weight(t.semibold())
                    .text_color(t.muted_foreground)
                    .child(Icon::new(symbol).size(t.scaled(13.)).text_color(accent))
                    .child(row.group.title())
                    .child(div().flex_1().h(px(1.)).bg(t.border.opacity(0.65)))
                    .child(
                        div()
                            .px_1p5()
                            .rounded_full()
                            .bg(t.hover)
                            .text_color(t.muted_foreground)
                            .child(count.to_string()),
                    ),
            );
        }
        slots.push(i + headers);
        let lit = selected.as_ref() == Some(&row.key);
        let ink = lit.then_some(t.primary_foreground);
        let soft = ink.map_or(t.muted_foreground, |i| i.opacity(0.8));
        let hover = weak.clone();
        let click = weak.clone();
        let key = row.key.clone();
        let target = items.clone();
        let unseen = row.look.is_some_and(Look::is_news) && row.group != Group::Waiting;
        let id: SharedString = match &row.key {
            Key::Pane(p) => format!("agent-row-{p}"),
            Key::Task(name) => format!("agent-task-{name}"),
        }
        .into();
        list = list.child(
            h_flex()
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .flex_none()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(px(5.))
                .cursor_pointer()
                .when(lit, |d| d.bg(t.primary).text_color(t.primary_foreground))
                .on_hover(move |on, _, cx| {
                    let _ = hover.update(cx, |b, cx| {
                        if *on {
                            b.selected = Some(key.clone());
                        } else if b.selected.as_ref() == Some(&key) {
                            b.selected = None;
                        }
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .flex_none()
                        .relative()
                        .size(t.scaled(29.))
                        .child(
                            gpui::img(SharedString::new_static(avatars::path(row.avatar)))
                                .size_full(),
                        )
                        .children(row.look.filter(|l| l.is_news() || *l == Look::Working).map(
                            |l| {
                                div()
                                    .absolute()
                                    .bottom(px(-1.))
                                    .right(px(-2.))
                                    .p(px(1.))
                                    .rounded_full()
                                    .bg(if lit { t.primary } else { t.panel })
                                    .child(menu_dot(l, ink, cx))
                            },
                        )),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(t.medium())
                                        .text_size(rems(0.78))
                                        .child(row.name.clone()),
                                )
                                .when(unseen, |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .text_size(rems(0.66))
                                            .text_color(ink.unwrap_or(t.info))
                                            .child("Unread"),
                                    )
                                })
                                .when(row.since > 0., |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .text_size(rems(0.66))
                                            .text_color(soft)
                                            .child(short_duration(now - row.since)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(0.7))
                                .text_color(soft)
                                .child(row.source.clone()),
                        ),
                )
                .on_click(move |_, w, cx| pick(&click, &target[i], w, cx)),
        );
    }
    let order = items.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    content
        .child(
            h_flex()
                .flex_none()
                .justify_between()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(t.border)
                .child(
                    div()
                        .font_weight(t.semibold())
                        .text_size(rems(0.85))
                        .child("Agent Inbox"),
                )
                .child(
                    div()
                        .text_size(rems(0.7))
                        .text_color(t.muted_foreground)
                        .child(if items.len() == 1 {
                            "1 agent".into()
                        } else {
                            format!("{} agents", items.len())
                        }),
                ),
        )
        .child(list)
        .on_key_down(move |e: &KeyDownEvent, w, cx| {
            let Some(selected) = weak.upgrade().map(|b| b.read(cx).selected.clone()) else {
                return;
            };
            match e.keystroke.key.as_str() {
                "up" | "down" | "home" | "end" | "pageup" | "pagedown" => {
                    let Some(to) = step(&order, selected, &e.keystroke) else {
                        return;
                    };
                    let _ = weak.update(cx, |b, cx| {
                        if let Some(i) = order.iter().position(|p| *p == to) {
                            b.scroll.scroll_to_item(slots[i]);
                        }
                        b.selected = Some(to);
                        cx.notify();
                    });
                }
                "enter" => {
                    if let Some(row) = items.iter().find(|r| Some(&r.key) == selected.as_ref()) {
                        pick(&weak, row, w, cx);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        })
        .into_any_element()
}

impl Render for AgentsButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = Rc::new(rows(cx));
        if let Some(name) = &self.detail
            && !items
                .iter()
                .any(|item| matches!(&item.key, Key::Task(n) if n == name))
        {
            self.detail = None;
        }
        if items.is_empty() {
            self.open = false;
            self.selected = None;
            self.detail = None;
            self.ticking = None;
            return div().into_any_element();
        }
        let loudest = most_urgent(items.iter().map(|r| r.look));
        let news = items
            .iter()
            .filter(|r| r.look.is_some_and(Look::is_news))
            .count();
        let tip: SharedString = if news == 1 {
            "Agent Inbox · 1 needs attention".into()
        } else if news > 1 {
            format!("Agent Inbox · {news} need attention").into()
        } else {
            format!("Agent Inbox · {} total", items.len()).into()
        };
        // Icon-only, so it keeps its square box and its tooltip as its name; the badge sits beside.
        let trigger = Button::new("terminal-agents")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Bot))
            .tooltip(tip);
        // Centered on the 14 px glyph's top-right corner in the 28 px button.
        let t = cx.app_theme();
        let badge = badge_look(loudest).map(|l| corner_badge(l, t.chrome(t.sidebar), px(2.5)));
        let weak = cx.weak_entity();
        let (focus, scroll) = (self.focus.clone(), self.scroll.clone());
        let menu = Popover::new("terminal-agents-menu")
            .anchor(Anchor::TopRight)
            .p_0()
            .track_focus(&self.focus)
            .open(self.open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                if *open {
                    this.open = true;
                    this.tick(cx);
                    cx.notify();
                } else {
                    this.close(cx);
                }
            }))
            .trigger(trigger)
            .content(move |_, window, cx| {
                inbox(
                    weak.clone(),
                    focus.clone(),
                    scroll.clone(),
                    items.clone(),
                    window,
                    cx,
                )
            });
        div()
            .relative()
            .flex()
            .flex_none()
            .child(menu)
            .children(badge)
            .into_any_element()
    }
}

impl TerminalPanel {
    /// The worktree a folder is in, with its branch ("app · main"); else the folder's name.
    pub(super) fn place_of(&self, cwd: &Path, cx: &App) -> String {
        let repo = self
            .workspace()
            .and_then(|ws| ws.read(cx).project().cloned())
            .and_then(|p| gitviber_refs::RepoState::existing(&p, cx));
        let mut known: Vec<(PathBuf, Option<String>)> = self
            .worktrees
            .iter()
            .map(|w| (w.path.clone(), w.branch.clone()))
            .collect();
        if let Some(repo) = &repo {
            known.extend(
                repo.read(cx)
                    .worktrees
                    .iter()
                    .map(|w| (PathBuf::from(&w.path), w.branch.clone())),
            );
        }
        known
            .into_iter()
            .filter(|(p, _)| cwd.starts_with(p))
            .max_by_key(|(p, _)| p.as_os_str().len())
            .map(|(p, branch)| {
                format!(
                    "{} · {}",
                    folder_name(&p),
                    branch.as_deref().unwrap_or("detached")
                )
            })
            .unwrap_or_else(|| folder_name(cwd))
    }
}

#[cfg(test)]
mod tests;
