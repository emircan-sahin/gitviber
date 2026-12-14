//! Dragging to reorder: what follows the pointer while a tab, a terminal or a project is
//! dragged, and the line on the edge of the tab it would land beside.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, App, BoxShadow, Div, Global, Hsla, ParentElement as _, Pixels, Point, ScrollHandle,
    SharedString, Size, StyleRefinement, Styled as _, div, point, prelude::FluentBuilder as _, px,
    rems,
};

use crate::theme::ActiveAppTheme;

/// Margin past a window's viewport edge before a tab/pane drag enters tear-out mode.
pub const TEAR_OUT_MARGIN: f32 = 28.;
/// Width of the edge auto-scroll zone on overflowing horizontal tab strips.
const AUTO_SCROLL_EDGE: f32 = 36.;
/// Max pixels scrolled per drag-move event inside an overflowing strip's edge zone.
const AUTO_SCROLL_MAX_STEP: f32 = 16.;

/// Whether an active tab/pane drag is inside its origin window, over another GitViber window,
/// or pulled cleanly outside to tear off into a new pop-out window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DragOutsideMode {
    #[default]
    Inside,
    TearOut,
    DockToWindow,
}

#[derive(Default)]
struct DragOutsideState(DragOutsideMode);

impl Global for DragOutsideState {}

pub fn set_drag_outside(mode: DragOutsideMode, cx: &mut App) {
    if drag_outside_mode(cx) != mode {
        cx.default_global::<DragOutsideState>().0 = mode;
    }
}

pub fn drag_outside_mode(cx: &App) -> DragOutsideMode {
    cx.try_global::<DragOutsideState>()
        .map_or(DragOutsideMode::Inside, |s| s.0)
}

/// True when `pos` lies at least `margin` pixels outside `viewport`.
pub fn is_outside_viewport(pos: Point<Pixels>, viewport: Size<Pixels>, margin: f32) -> bool {
    let x = f32::from(pos.x);
    let y = f32::from(pos.y);
    let w = f32::from(viewport.width);
    let h = f32::from(viewport.height);
    x < -margin || y < -margin || x > w + margin || y > h + margin
}

/// Horizontal drop zone on a tab: outer 25% edges reorder/insert beside the tab, center 50%
/// targets the tab itself (for merge/split). Very narrow tabs (< 48 px) fall back to Left/Right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabZone {
    Left,
    Center,
    Right,
}

pub fn tab_zone(x: f32, width: f32) -> TabZone {
    if width <= 0. {
        return TabZone::Right;
    }
    if width < 48. {
        return if x < width * 0.5 {
            TabZone::Left
        } else {
            TabZone::Right
        };
    }
    let edge = width * 0.25;
    if x < edge {
        TabZone::Left
    } else if x > width - edge {
        TabZone::Right
    } else {
        TabZone::Center
    }
}

/// True when pointer `x` lies in the right half of a tab of `width`.
pub fn pointer_on_right(x: f32, width: f32) -> bool {
    width > 0. && x >= width * 0.5
}

/// Insertion index for placing an item before (`right = false`) or after (`right = true`) `target`.
pub fn insert_index(target: usize, right: bool) -> usize {
    if right { target + 1 } else { target }
}

/// Final index for a `remove(from)` + `insert(to)` reorder when dropping on the `right` (or left)
/// side of `target`. Equals `from` when the drop would leave the item in its current place.
pub fn reorder_target(from: usize, target: usize, right: bool) -> usize {
    let slot = insert_index(target, right);
    if from < slot { slot - 1 } else { slot }
}

/// Scroll offset delta (signed, in pixels) when dragging within the edge zone of a horizontal
/// strip of `strip_width`. Positive scrolls left (toward 0), negative scrolls right (toward -max).
pub fn auto_scroll_delta(local_x: f32, strip_width: f32) -> f32 {
    if strip_width <= AUTO_SCROLL_EDGE * 2. || local_x < 0. || local_x > strip_width {
        return 0.;
    }
    if local_x < AUTO_SCROLL_EDGE {
        let t = (AUTO_SCROLL_EDGE - local_x) / AUTO_SCROLL_EDGE;
        AUTO_SCROLL_MAX_STEP * t.clamp(0., 1.)
    } else if local_x > strip_width - AUTO_SCROLL_EDGE {
        let t = (local_x - (strip_width - AUTO_SCROLL_EDGE)) / AUTO_SCROLL_EDGE;
        -AUTO_SCROLL_MAX_STEP * t.clamp(0., 1.)
    } else {
        0.
    }
}

/// Gently scrolls an overflowing horizontal tab strip while dragging near its left/right edges.
pub fn auto_scroll_strip(scroll: &ScrollHandle, local_x: f32, strip_width: f32) -> bool {
    let max_x = f32::from(scroll.max_offset().x);
    if max_x <= 0.5 {
        return false;
    }
    let delta = auto_scroll_delta(local_x, strip_width);
    if delta.abs() < 0.25 {
        return false;
    }
    let offset = scroll.offset();
    let cur = f32::from(offset.x);
    let next = (cur + delta).clamp(-max_x, 0.);
    if (next - cur).abs() < 0.25 {
        return false;
    }
    scroll.set_offset(point(px(next), offset.y));
    true
}

/// `label` on a raised chip, after `leading` (an icon or a project tile) when given.
pub fn drag_chip(leading: Option<AnyElement>, label: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.app_theme();
    let outside = if cx.has_active_drag() {
        drag_outside_mode(cx)
    } else {
        DragOutsideMode::Inside
    };
    let badge = match outside {
        DragOutsideMode::Inside => None,
        DragOutsideMode::TearOut => Some((IconName::SquareArrowOutUpRight, "New Window")),
        DragOutsideMode::DockToWindow => Some((IconName::PanelBottom, "Move to Window")),
    };
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .px_3()
        .py_1()
        .rounded(px(4.))
        .bg(t.elevated)
        .border_1()
        .border_color(if badge.is_some() {
            t.primary
        } else {
            t.border_strong
        })
        .shadow_md()
        .text_color(t.foreground)
        .text_size(t.ui_text())
        .when_some(leading, |d, l| d.child(l))
        .child(label.into())
        .when_some(badge, |d, (icon, text)| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .ml_1()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(px(3.))
                    .bg(t.primary.opacity(0.16))
                    .text_color(t.primary)
                    .text_size(rems(0.6875))
                    .child(Icon::new(icon).size(px(11.)).text_color(t.primary))
                    .child(text),
            )
        })
}

/// Where a tab dropped on the one at `to` lands: on its left from the right, on its right from
/// the left; that edge takes the drop line. None over itself.
pub fn drop_edge(from: usize, to: usize) -> Option<bool> {
    (from != to).then_some(from < to)
}

/// The drop line on a tab's left (`right` false) or right edge: an inset shadow, as the tab's own
/// border already has its color.
pub fn drop_line(style: StyleRefinement, right: bool, color: Hsla) -> StyleRefinement {
    let x = if right { px(-2.) } else { px(2.) };
    style.shadow(vec![BoxShadow {
        color,
        offset: point(x, px(0.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;

    #[test]
    fn tab_zone_splits_edges_and_center_and_falls_back_when_narrow() {
        assert_eq!(tab_zone(10., 100.), TabZone::Left);
        assert_eq!(tab_zone(50., 100.), TabZone::Center);
        assert_eq!(tab_zone(90., 100.), TabZone::Right);
        // Narrow tabs skip center to keep reordering effortless.
        assert_eq!(tab_zone(15., 40.), TabZone::Left);
        assert_eq!(tab_zone(25., 40.), TabZone::Right);
    }

    #[test]
    fn reorder_target_matches_remove_then_insert_and_detects_noops() {
        // [A(0), B(1), C(2), D(3)]
        assert_eq!(reorder_target(0, 2, false), 1); // A before C -> [B, A, C, D]
        assert_eq!(reorder_target(0, 2, true), 2); // A after C -> [B, C, A, D]
        assert_eq!(reorder_target(3, 1, false), 1); // D before B -> [A, D, B, C]
        assert_eq!(reorder_target(3, 1, true), 2); // D after B -> [A, B, D, C]
        // Adjacent no-ops:
        assert_eq!(reorder_target(1, 0, true), 1); // B right of A -> unchanged
        assert_eq!(reorder_target(1, 2, false), 1); // B left of C -> unchanged
    }

    #[test]
    fn auto_scroll_delta_only_triggers_near_edges() {
        assert!(auto_scroll_delta(5., 300.) > 0.);
        assert_eq!(auto_scroll_delta(150., 300.), 0.);
        assert!(auto_scroll_delta(295., 300.) < 0.);
        assert_eq!(auto_scroll_delta(-10., 300.), 0.);
        assert_eq!(auto_scroll_delta(10., 60.), 0.);
    }

    #[test]
    fn outside_viewport_respects_margin() {
        let vp = size(px(800.), px(600.));
        assert!(!is_outside_viewport(
            point(px(400.), px(300.)),
            vp,
            TEAR_OUT_MARGIN
        ));
        assert!(!is_outside_viewport(
            point(px(-10.), px(300.)),
            vp,
            TEAR_OUT_MARGIN
        ));
        assert!(is_outside_viewport(
            point(px(-30.), px(300.)),
            vp,
            TEAR_OUT_MARGIN
        ));
        assert!(is_outside_viewport(
            point(px(400.), px(635.)),
            vp,
            TEAR_OUT_MARGIN
        ));
    }
}
