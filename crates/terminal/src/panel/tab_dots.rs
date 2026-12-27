//! A split tab's dots, one per pane in its agent's look, with a steady caret + halo marking the
//! focused pane on the active tab so you always see which pane you're in even while dots pulse.
//! Past `MAX_DOTS` the row turns into a count per look, so a big split doesn't push the title out.

use super::*;
use crate::agent::Look;

/// Six dots still read one by one at a glance; more turn into counts.
const MAX_DOTS: usize = 6;

/// One pane's dot in a split tab's row.
pub(super) struct PaneDot {
    pub id: PaneId,
    pub look: Option<Look>,
    pub focused: bool,
    pub label: String,
}

/// Panes by look, the most urgent first and the idle ones (no agent, no news) last; only looks
/// that some pane has.
fn tally(looks: &[Option<Look>]) -> Vec<(Option<Look>, usize)> {
    Look::ALL
        .iter()
        .map(|l| Some(*l))
        .chain([None])
        .map(|l| (l, looks.iter().filter(|x| **x == l).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// The dots in words: "2 agents working, 1 waiting for you, 3 idle".
fn summary(looks: &[Option<Look>]) -> String {
    tally(looks)
        .into_iter()
        .map(|(look, n)| match look {
            Some(Look::Needs) => format!("{n} waiting for you"),
            Some(Look::Unread) => format!("{n} not viewed"),
            Some(Look::Working) if n == 1 => "1 agent working".into(),
            Some(Look::Working) => format!("{n} agents working"),
            Some(Look::Done) => format!("{n} finished"),
            None => format!("{n} idle"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 1-based position of the focused pane in the split's layout order.
fn focused_position(panes: &[PaneDot]) -> Option<usize> {
    panes.iter().position(|p| p.focused).map(|i| i + 1)
}

/// An idle pane's dot: crisp foreground on the active tab's focused pane (never confused with
/// `Unread`'s info blue), muted on an inactive tab's focused pane, subtle on the rest.
fn idle_dot(focused: bool, tab_active: bool, t: &AppTheme) -> AnyElement {
    let color = match (focused, tab_active) {
        (true, true) => t.foreground,
        (true, false) => t.muted_foreground,
        (false, _) => t.subtle,
    };
    div()
        .flex_none()
        .rounded_full()
        .bg(color)
        .size(px(if focused { 6. } else { 4. }))
        .into_any_element()
}

/// Crisp upward-pointing triangle (`▲`) directly under the focused pane's dot, pointing at it.
/// Steady (never pulses), so even when every pane's dot is working/pulsing the active one reads
/// at a glance.
fn active_caret(id: PaneId, color: gpui::Hsla) -> AnyElement {
    div()
        .debug_selector(move || format!("tab-pane-active-indicator-{id}"))
        .flex_none()
        .w(px(7.))
        .h(px(4.))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let mut path = gpui::PathBuilder::fill();
                    let top = gpui::point(bounds.center().x, bounds.top());
                    let left = gpui::point(bounds.left(), bounds.bottom());
                    let right = gpui::point(bounds.right(), bounds.bottom());
                    path.move_to(top);
                    path.line_to(right);
                    path.line_to(left);
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// `panes`: each pane in the split's layout order. Clicking any dot activates its tab and focuses
/// that pane; dragging a dot moves that single pane independently to another tab, split edge, or
/// new tab; right-clicking offers Move to New Tab / Move to Tab / Pop Out / Close Pane.
pub(super) fn split_dots(
    gid: u64,
    tab_active: bool,
    panes: &[PaneDot],
    other_tabs: &[(u64, String)],
    swipe_target: Option<(PaneId, f32)>,
    cx: &mut Context<TerminalPanel>,
) -> AnyElement {
    let t = cx.app_theme().clone();
    let looks: Vec<Option<Look>> = panes.iter().map(|p| p.look).collect();
    if panes.len() <= MAX_DOTS {
        let weak = cx.entity().downgrade();
        let mut row = h_flex()
            .id(("terminal-tab-dots", gid))
            .h_full()
            .gap(px(2.))
            .items_center();
        for pane in panes {
            let id = pane.id;
            let active_focus = tab_active && pane.focused;
            let swipe_p = swipe_target
                .filter(|(target_id, _)| *target_id == id)
                .map(|(_, p)| p);
            let tip = format!("{} · Drag to move · Middle-click to kill", pane.label);
            let dragged = reorder::DraggedPane::new(id, gid, pane.label.clone());
            let other_tabs = other_tabs.to_vec();
            let weak_menu = weak.clone();
            let weak_drag = weak.clone();
            let dot = match pane.look {
                Some(l) => attention::look_dot(l, cx),
                None => idle_dot(pane.focused, tab_active, &t),
            };
            let halo = div()
                .flex()
                .flex_none()
                .size(px(16.))
                .items_center()
                .justify_center()
                .rounded_full()
                .when(active_focus, |d| d.bg(t.primary.opacity(0.18)))
                .when_some(swipe_p, |d, p| {
                    d.bg(t.primary.opacity(0.12 + 0.24 * p))
                        .border_1()
                        .border_color(t.primary.opacity(0.35 + 0.65 * p))
                })
                .when(!active_focus && swipe_p.is_none(), |d| {
                    d.hover(|s| s.bg(t.active))
                })
                .child(dot);
            row = row.child(
                div()
                    .id(("terminal-tab-pane-dot", id))
                    .debug_selector(move || format!("tab-pane-dot-{id}"))
                    .relative()
                    .flex()
                    .flex_none()
                    .w(px(16.))
                    .h_full()
                    .items_center()
                    .justify_center()
                    .cursor_grab()
                    .on_drag(dragged, move |p, _, _, cx| {
                        let _ = weak_drag.update(cx, |this, cx| {
                            this.begin_pane_drag(id, cx);
                        });
                        cx.new(|_| p.clone())
                    })
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.kill(vec![id], "this terminal", window, cx);
                        }),
                    )
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.divider = None;
                        this.focus_pane(id, cx);
                        this.focus_active(window, cx);
                        this.show_switch(id, cx);
                    }))
                    .context_menu(move |menu, window, cx| {
                        let weak = weak_menu.clone();
                        let item = |label: &'static str,
                                    run: fn(
                            &mut TerminalPanel,
                            PaneId,
                            &mut Window,
                            &mut Context<TerminalPanel>,
                        )| {
                            let weak = weak.clone();
                            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| run(this, id, window, cx));
                            })
                        };
                        let mut menu = menu
                            .item(item("Move to New Tab", |this, id, w, cx| {
                                this.detach_pane_to_new_group(id, w, cx)
                            }))
                            .when(!other_tabs.is_empty(), |menu| {
                                let targets = other_tabs.clone();
                                let weak = weak.clone();
                                menu.submenu("Move to Tab", window, cx, move |sub, _, _| {
                                    targets.iter().fold(sub, |sub, (target_gid, name)| {
                                        let target_gid = *target_gid;
                                        let weak = weak.clone();
                                        sub.item(PopupMenuItem::new(name.clone()).on_click(
                                            move |_, w, cx| {
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.move_pane_to_group(
                                                        id, target_gid, None, w, cx,
                                                    )
                                                });
                                            },
                                        ))
                                    })
                                })
                            });
                        menu = menu
                            .item(item("Pop Out to Window", |this, id, w, cx| {
                                this.pop_out_pane(id, w, cx)
                            }))
                            .separator()
                            .item(item("Close Pane", |this, id, w, cx| {
                                this.kill(vec![id], "this terminal", w, cx)
                            }));
                        menu
                    })
                    .child(halo)
                    .when(active_focus, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(3.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(active_caret(id, t.primary)),
                        )
                    }),
            );
        }
        return row.into_any_element();
    }

    let focused_pos = focused_position(panes);
    let sum = summary(&looks);
    let tip = match focused_pos.filter(|_| tab_active) {
        Some(at) => format!("Pane {at} of {} · {sum}", panes.len()),
        None => sum,
    };
    let mut row = h_flex().gap_1p5().items_center();
    if tab_active && let Some(at) = focused_pos {
        row = row.child(
            div()
                .debug_selector(move || format!("tab-pane-active-count-{gid}"))
                .text_size(px(10.5))
                .font_weight(t.medium())
                .text_color(t.primary)
                .child(format!("{at}/{}", panes.len())),
        );
    }
    row.children(tally(&looks).into_iter().map(|(look, n)| {
        h_flex()
            .gap(px(3.))
            .items_center()
            .child(match look {
                Some(l) => attention::look_dot(l, cx),
                None => idle_dot(false, false, &t),
            })
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(t.muted_foreground)
                    .child(n.to_string()),
            )
    }))
    .id(("terminal-tab-dots", gid))
    .tooltip(move |window, cx| {
        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Look, PaneDot, focused_position, summary, tally};

    #[test]
    fn tally_puts_the_most_urgent_first_and_idle_last() {
        let looks = [
            None,
            Some(Look::Working),
            Some(Look::Needs),
            None,
            Some(Look::Working),
        ];
        assert_eq!(
            tally(&looks),
            vec![(Some(Look::Needs), 1), (Some(Look::Working), 2), (None, 2)]
        );
        assert!(tally(&[]).is_empty());
    }

    #[test]
    fn summary_says_each_look_with_its_count() {
        let looks = [Some(Look::Working), Some(Look::Needs), Some(Look::Working)];
        assert_eq!(summary(&looks), "1 waiting for you, 2 agents working");
        let looks = [
            Some(Look::Working),
            Some(Look::Done),
            Some(Look::Unread),
            None,
        ];
        assert_eq!(
            summary(&looks),
            "1 not viewed, 1 agent working, 1 finished, 1 idle"
        );
    }

    #[test]
    fn focused_position_tracks_one_based_index_across_panes() {
        let make = |focused_idx: Option<usize>| {
            (0..5)
                .map(|i| PaneDot {
                    id: i as u64 + 1,
                    look: Some(Look::Working),
                    focused: focused_idx == Some(i),
                    label: format!("{} · zsh", i + 1),
                })
                .collect::<Vec<_>>()
        };
        for i in 0..5 {
            assert_eq!(focused_position(&make(Some(i))), Some(i + 1));
        }
        assert_eq!(focused_position(&make(None)), None);
        assert_eq!(focused_position(&[]), None);
    }
}
