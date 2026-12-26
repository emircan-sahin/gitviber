//! Trackpad horizontal swipe for switching terminal split panes and tabs.
//!
//! Focus-anchored Splits-first (Fork B = S1):
//! - Over a full-screen or mouse-reading program a swipe works too; it has to be more clearly
//!   sideways there. Up, down and diagonal scrolls stay the program's.
//! - Unzoomed splits step across neighbors via `layout::neighbor` (48 px threshold) with an
//!   in-place target-pane outline and no viewport slide.
//! - Reaching a split edge crosses into the adjacent tab (72 px threshold) with a viewport slide
//!   and an incoming-edge Peek Pill, landing on the opposite edge pane.
//! - Zoomed splits walk `layout::pane_order` linearly (56 px threshold) and cross tabs at ends,
//!   staying zoomed there.
//! - Single-pane tabs switch tabs directly (64 px threshold).
//! - First/last boundaries hit a hard rubber-band wall (24 px asymptotic, no wrap) and spring back.

use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use gitviber_ui::gestures::{
    AXIS_RATIO, AXIS_RATIO_TUI, HorizontalSwipe, PHASELESS_IDLE_MS, SwipeDir, SwipeOutcome,
};
use gitviber_ui::settings::TerminalSwipe;
use gpui::{
    AnyElement, App, Bounds, ContentMask, Context, DispatchPhase, Element, ElementId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, InteractiveElement as _,
    IntoElement, LayoutId, ParentElement as _, Pixels, ScrollWheelEvent, Styled as _, Task,
    WeakEntity, Window, div, point, prelude::FluentBuilder as _, px, relative,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};

use super::{Group, TerminalPanel, attention};
use crate::layout::{self, Direction, PaneId, Rect};

const THRESHOLD_PANE: f32 = 48.0;
const THRESHOLD_ZOOMED_PANE: f32 = 56.0;
const THRESHOLD_TAB: f32 = 64.0;
const THRESHOLD_TAB_FROM_SPLIT: f32 = 72.0;
/// Sentinel threshold so `SwipeTarget::Wall` never commits on any platform.
const THRESHOLD_WALL: f32 = 1e6;

const TAB_SLIDE_MAX: f32 = 44.0;
const ZOOMED_SLIDE_MAX: f32 = 28.0;
const WALL_SLIDE_MAX: f32 = 24.0;
const WALL_DECAY: f32 = 160.0;

/// Critically damped spring natural frequency (~180 ms settle time).
const SPRING_OMEGA: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwipeTarget {
    Tab {
        gid: u64,
        index: usize,
        total: usize,
        landing_pane: PaneId,
        crossing_from_split: bool,
    },
    Pane {
        id: PaneId,
        index: usize,
        total: usize,
    },
    ZoomedPane {
        id: PaneId,
        index: usize,
        total: usize,
    },
    Wall,
}

impl SwipeTarget {
    fn threshold(self) -> f32 {
        match self {
            Self::Pane { .. } => THRESHOLD_PANE,
            Self::ZoomedPane { .. } => THRESHOLD_ZOOMED_PANE,
            Self::Tab {
                crossing_from_split: false,
                ..
            } => THRESHOLD_TAB,
            Self::Tab {
                crossing_from_split: true,
                ..
            } => THRESHOLD_TAB_FROM_SPLIT,
            Self::Wall => THRESHOLD_WALL,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ActiveSwipe {
    pub dir: SwipeDir,
    pub target: SwipeTarget,
    pub accum_x: f32,
    pub progress: f32,
    pub armed: bool,
}

/// Plain field on `TerminalPanel` (no extra `Entity`). Owns the phaseless idle timer so it
/// cancels automatically on reset or panel drop.
pub(super) struct SwipeState {
    recognizer: HorizontalSwipe,
    active: Option<ActiveSwipe>,
    spring_offset: f32,
    spring_vel: f32,
    spring_at: Option<Instant>,
    idle_end: Option<Task<()>>,
}

impl Default for SwipeState {
    fn default() -> Self {
        Self::new()
    }
}

impl SwipeState {
    pub(super) fn new() -> Self {
        Self {
            recognizer: HorizontalSwipe::new(),
            active: None,
            spring_offset: 0.0,
            spring_vel: 0.0,
            spring_at: None,
            idle_end: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.recognizer.reset();
        self.active = None;
        self.clear_spring();
        self.idle_end = None;
    }

    fn clear_spring(&mut self) {
        self.spring_offset = 0.0;
        self.spring_vel = 0.0;
        self.spring_at = None;
    }

    pub(super) fn is_visible(&self) -> bool {
        self.active.is_some() || self.spring_offset != 0.0
    }

    pub(super) fn offset_x(&self, reduce_motion: bool) -> f32 {
        if reduce_motion {
            return 0.0;
        }
        if let Some(active) = &self.active {
            drag_offset(active.target, active.accum_x)
        } else {
            self.spring_offset
        }
    }

    fn start_spring_back(&mut self, from_offset: f32, now: Instant, reduce_motion: bool) {
        if reduce_motion || from_offset.abs() < 0.25 {
            self.clear_spring();
            return;
        }
        self.spring_offset = from_offset;
        self.spring_vel = 0.0;
        self.spring_at = Some(now);
    }

    /// Advances the critically damped spring-back; returns `true` while still settling.
    pub(super) fn step_spring(&mut self, now: Instant, reduce_motion: bool) -> bool {
        if reduce_motion {
            self.clear_spring();
            return false;
        }
        if self.active.is_some() {
            return false;
        }
        let Some(prev) = self.spring_at else {
            return false;
        };
        let dt = now
            .saturating_duration_since(prev)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        let exp = (-SPRING_OMEGA * dt).exp();
        let x0 = self.spring_offset;
        let v0 = self.spring_vel;
        let next_x = (x0 + (v0 + SPRING_OMEGA * x0) * dt) * exp;
        let next_v = (v0 - SPRING_OMEGA * (v0 + SPRING_OMEGA * x0) * dt) * exp;
        if next_x.abs() < 0.25 && next_v.abs() < 1.0 {
            self.clear_spring();
            false
        } else {
            self.spring_offset = next_x;
            self.spring_vel = next_v;
            self.spring_at = Some(now);
            true
        }
    }

    /// Active tab-switch target `(gid, progress)` for progressive tab strip highlight.
    pub(super) fn target_tab(&self) -> Option<(u64, f32)> {
        let active = self.active.as_ref()?;
        match active.target {
            SwipeTarget::Tab { gid, .. } => Some((gid, active.progress)),
            _ => None,
        }
    }

    /// Active intra-tab split pane target `(pane_id, progress)` for `tab_dots::split_dots`.
    pub(super) fn target_pane_progress(&self) -> Option<(PaneId, f32)> {
        let active = self.active.as_ref()?;
        match active.target {
            SwipeTarget::Pane { id, .. } | SwipeTarget::ZoomedPane { id, .. } => {
                Some((id, active.progress))
            }
            _ => None,
        }
    }
}

fn drag_offset(target: SwipeTarget, accum_x: f32) -> f32 {
    let travel = accum_x.abs();
    if travel == 0.0 {
        return 0.0;
    }
    let sign = accum_x.signum();
    match target {
        SwipeTarget::Tab { .. } => sign * TAB_SLIDE_MAX * (1.0 - (-travel / 64.0).exp()),
        SwipeTarget::ZoomedPane { .. } => sign * ZOOMED_SLIDE_MAX * (1.0 - (-travel / 56.0).exp()),
        SwipeTarget::Pane { .. } => 0.0,
        SwipeTarget::Wall => sign * WALL_SLIDE_MAX * (1.0 - (-travel / WALL_DECAY).exp()),
    }
}

/// Paint-only horizontal slide wrapper modeled on `ScrollBounce`: shifts the child with
/// `with_element_offset` inside a `with_content_mask` clip so `bounds.size` never changes
/// (0 `TerminalPane::fit` / 0 `SIGWINCH`), and intercepts `ScrollWheelEvent` in Capture phase.
pub(super) struct SwipeViewport {
    id: ElementId,
    panel: WeakEntity<TerminalPanel>,
    offset_x: f32,
    child: AnyElement,
}

impl SwipeViewport {
    pub(super) fn new(
        id: impl Into<ElementId>,
        panel: WeakEntity<TerminalPanel>,
        offset_x: f32,
        child: AnyElement,
    ) -> Self {
        Self {
            id: id.into(),
            panel,
            offset_x,
            child,
        }
    }
}

impl IntoElement for SwipeViewport {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for SwipeViewport {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let offset = if cx.reduce_motion() {
            0.0
        } else {
            self.offset_x
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.with_element_offset(point(px(offset), px(0.)), |window| {
                self.child.prepaint(window, cx);
            });
        });
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox_id = hitbox.id;
        let panel = self.panel.clone();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !hitbox_id.should_handle_scroll(window) {
                return;
            }
            let stop = panel
                .update(cx, |this, cx| this.on_body_scroll_wheel(event, window, cx))
                .unwrap_or(false);
            if stop {
                cx.stop_propagation();
            }
        });
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.child.paint(window, cx);
        });
    }
}

/// Picks the edge pane when crossing into `group` from the side indicated by `dir`:
/// entering from left (`SwipeDir::Next`) lands on the leftmost pane (min `x`, tie-break min `y`);
/// entering from right (`SwipeDir::Prev`) lands on the rightmost pane (max `x + width`, tie-break min `y`).
fn edge_pane(group: &Group, dir: SwipeDir) -> PaneId {
    if group.zoomed || group.panes.len() <= 1 {
        return group.focused;
    }
    let rects = layout::pane_rects(&group.layout, Rect::UNIT);
    match dir {
        SwipeDir::Next => rects
            .into_iter()
            .min_by(|(_, a), (_, b)| {
                let dx = a.x - b.x;
                if dx.abs() > 1e-6 {
                    a.x.total_cmp(&b.x)
                } else {
                    a.y.total_cmp(&b.y)
                }
            })
            .map(|(id, _)| id)
            .unwrap_or(group.focused),
        SwipeDir::Prev => rects
            .into_iter()
            .min_by(|(_, a), (_, b)| {
                let ar = a.x + a.width;
                let br = b.x + b.width;
                let dr = br - ar;
                if dr.abs() > 1e-6 {
                    br.total_cmp(&ar)
                } else {
                    a.y.total_cmp(&b.y)
                }
            })
            .map(|(id, _)| id)
            .unwrap_or(group.focused),
    }
}

impl TerminalPanel {
    fn swipe_blocked(&self, window: &Window, cx: &App) -> bool {
        self.config.swipe == TerminalSwipe::Off
            || self.tabs.groups.is_empty()
            || self.rename.is_some()
            || self.divider.is_some()
            || self.active_drag.is_some()
            || !window.is_window_active()
            || self.panes.values().any(|s| s.view.read(cx).dragging())
    }

    pub(super) fn resolve_swipe_target(&self, dir: SwipeDir, cx: &App) -> SwipeTarget {
        let total_tabs = self.tabs.groups.len();
        let Some(active_idx) = self
            .tabs
            .groups
            .iter()
            .position(|g| Some(g.id) == self.tabs.active)
        else {
            return SwipeTarget::Wall;
        };
        let g = &self.tabs.groups[active_idx];
        let adjacent_tab = |crossing_from_split: bool| -> SwipeTarget {
            let next_idx = match dir {
                SwipeDir::Prev => active_idx.checked_sub(1),
                SwipeDir::Next => (active_idx + 1 < total_tabs).then_some(active_idx + 1),
            };
            match next_idx.and_then(|i| self.tabs.groups.get(i).map(|ng| (i, ng))) {
                Some((index, next_group)) => SwipeTarget::Tab {
                    gid: next_group.id,
                    index,
                    total: total_tabs,
                    landing_pane: edge_pane(next_group, dir),
                    crossing_from_split,
                },
                None => SwipeTarget::Wall,
            }
        };

        if g.panes.len() <= 1 {
            return adjacent_tab(false);
        }

        let order = layout::pane_order(&g.layout);
        if g.zoomed {
            let pos = order.iter().position(|&id| id == g.focused).unwrap_or(0);
            let next_pos = match dir {
                SwipeDir::Prev => pos.checked_sub(1),
                SwipeDir::Next => (pos + 1 < order.len()).then_some(pos + 1),
            };
            return match next_pos {
                Some(index) => SwipeTarget::ZoomedPane {
                    id: order[index],
                    index,
                    total: order.len(),
                },
                None => adjacent_tab(true),
            };
        }

        // Unzoomed split: prefer drawn metrics.bounds (same as focus_toward), fall back to unit
        // layout rects if a pane has not been painted yet.
        let mut rects: Vec<(PaneId, Rect)> = g
            .panes
            .iter()
            .filter_map(|&id| {
                let m = self.panes.get(&id)?.view.read(cx).metrics?;
                let b = m.bounds;
                Some((
                    id,
                    Rect {
                        x: f32::from(b.origin.x) as f64,
                        y: f32::from(b.origin.y) as f64,
                        width: f32::from(b.size.width) as f64,
                        height: f32::from(b.size.height) as f64,
                    },
                ))
            })
            .collect();
        if rects.len() < g.panes.len() {
            // `layout::neighbor` treats `EDGE = 0.5` as pixels, so unit rects (`1.0 × 1.0`)
            // fail the `mid_delta > EDGE` check on a 50/50 split.
            let fallback = Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 1000.0,
            };
            rects = layout::pane_rects(&g.layout, fallback);
        }
        let layout_dir = match dir {
            SwipeDir::Prev => Direction::Left,
            SwipeDir::Next => Direction::Right,
        };
        match layout::neighbor(&rects, g.focused, layout_dir) {
            Some(id) => {
                let index = order.iter().position(|&p| p == id).unwrap_or(0);
                SwipeTarget::Pane {
                    id,
                    index,
                    total: order.len(),
                }
            }
            None => adjacent_tab(true),
        }
    }

    pub(super) fn on_body_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.swipe_blocked(window, cx) {
            if self.swipe.is_visible() || self.swipe.recognizer.is_active() {
                self.swipe.reset();
                cx.notify();
            }
            return false;
        }

        let now = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let prev_offset = self.swipe.offset_x(reduce_motion);
        let mut resolved: Option<SwipeTarget> = None;
        let mut recognizer = self.swipe.recognizer;
        // No program gets sideways wheel reports from us, so none loses them to a swipe.
        let tui = self.active_pane().is_some_and(|pane| {
            pane.read(cx)
                .mode()
                .intersects(TermMode::MOUSE_MODE | TermMode::ALT_SCREEN)
        });
        recognizer.set_ratio(if tui { AXIS_RATIO_TUI } else { AXIS_RATIO });
        let outcome = recognizer.feed(event, self.config.swipe, now, |dir| {
            let target = self.resolve_swipe_target(dir, cx);
            resolved = Some(target);
            target.threshold()
        });
        self.swipe.recognizer = recognizer;

        match outcome {
            SwipeOutcome::PassThrough => false,
            SwipeOutcome::Swallow => true,
            SwipeOutcome::Update {
                dir,
                accum_x,
                progress,
                armed,
                needs_idle_timer,
            } => {
                let target = resolved.unwrap_or_else(|| {
                    self.swipe
                        .active
                        .filter(|a| a.dir == dir)
                        .map(|a| a.target)
                        .unwrap_or_else(|| self.resolve_swipe_target(dir, cx))
                });
                let (display_progress, display_armed) = match target {
                    SwipeTarget::Wall => ((accum_x.abs() / THRESHOLD_TAB).clamp(0.0, 1.0), false),
                    _ => (progress, armed),
                };
                if display_armed && let SwipeTarget::Tab { index, .. } = target {
                    self.strip_scroll.scroll_to_item(index);
                }
                self.swipe.clear_spring();
                self.swipe.active = Some(ActiveSwipe {
                    dir,
                    target,
                    accum_x,
                    progress: display_progress,
                    armed: display_armed,
                });
                if needs_idle_timer {
                    self.swipe.idle_end = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(PHASELESS_IDLE_MS))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            this.swipe.idle_end = None;
                            if this.swipe.recognizer.on_idle_timeout() {
                                let reduce = cx.reduce_motion();
                                let from = this.swipe.offset_x(reduce);
                                this.swipe.active = None;
                                this.swipe.start_spring_back(
                                    from,
                                    cx.background_executor().now(),
                                    reduce,
                                );
                                cx.notify();
                            }
                        });
                    }));
                } else {
                    self.swipe.idle_end = None;
                }
                cx.notify();
                true
            }
            SwipeOutcome::Commit { dir } => {
                let target = self
                    .swipe
                    .active
                    .take()
                    .filter(|a| a.dir == dir)
                    .map(|a| a.target)
                    .unwrap_or_else(|| self.resolve_swipe_target(dir, cx));
                self.swipe.idle_end = None;
                self.swipe.clear_spring();
                match target {
                    SwipeTarget::Tab {
                        gid, landing_pane, ..
                    } => {
                        if !self.tabs.groups.iter().any(|g| g.id == gid) {
                            self.swipe
                                .start_spring_back(prev_offset, now, reduce_motion);
                            cx.notify();
                            return true;
                        }
                        // From a zoomed pane, the next tab's shows zoomed too.
                        let zoomed = self
                            .active_group()
                            .is_some_and(|g| g.zoomed && g.panes.len() > 1);
                        self.activate_group(gid, window, cx);
                        if let Some(g) = self.tabs.groups.iter_mut().find(|g| g.id == gid)
                            && g.panes.len() > 1
                        {
                            let to = if g.zoomed { g.focused } else { landing_pane };
                            g.zoomed |= zoomed;
                            self.focus_pane(to, cx);
                            self.focus_active(window, cx);
                            self.show_switch(to, cx);
                        }
                    }
                    SwipeTarget::Pane { id, .. } | SwipeTarget::ZoomedPane { id, .. } => {
                        self.focus_pane(id, cx);
                        self.focus_active(window, cx);
                        self.show_switch(id, cx);
                    }
                    SwipeTarget::Wall => {
                        self.swipe
                            .start_spring_back(prev_offset, now, reduce_motion);
                    }
                }
                cx.notify();
                true
            }
            SwipeOutcome::Cancel => {
                self.swipe.active = None;
                self.swipe.idle_end = None;
                self.swipe
                    .start_spring_back(prev_offset, now, reduce_motion);
                cx.notify();
                true
            }
        }
    }

    /// Viewport-edge overlay for `SwipeTarget::Tab`, `SwipeTarget::ZoomedPane`, and
    /// `SwipeTarget::Wall`. Mounted as a sibling outside `SwipeViewport` so it stays pinned to
    /// the viewport edge while the body slides.
    pub(super) fn render_swipe_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.swipe.active.as_ref()?;
        let t = &self.theme;
        let is_next = active.dir == SwipeDir::Next;
        let p = active.progress;
        let armed = active.armed;

        match active.target {
            SwipeTarget::Pane { .. } => None,
            SwipeTarget::Wall => {
                let bumper = div()
                    .debug_selector(|| "terminal-swipe-wall".into())
                    .w(px(4.))
                    .h(px(48.))
                    .rounded_full()
                    .bg(t.muted_foreground.opacity(0.35 * p));
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .when(is_next, |d| d.justify_end().pr(px(6.)))
                        .when(!is_next, |d| d.justify_start().pl(px(6.)))
                        .child(bumper)
                        .into_any_element(),
                )
            }
            SwipeTarget::Tab {
                gid, index, total, ..
            } => {
                let g = self.tabs.groups.iter().find(|g| g.id == gid)?;
                let title = self.group_title(gid, cx);
                let cwd = self
                    .panes
                    .get(&g.panes[0])
                    .map(|s| s.view.read(cx).cwd().to_path_buf())
                    .unwrap_or_default();
                let outside = self.outside.get(&gid);
                let colors = self.strip_look(Vec::new(), cx);
                let hue = self.tab_hue(&cwd, !outside.is_some_and(|o| o.linked), &colors, cx);
                let look =
                    crate::agent::most_urgent(g.panes.iter().map(|id| self.look_of_pane(*id)));
                let look_text = look.map(|l| self.look_label(&g.panes, l));
                let split_count = (g.panes.len() > 1).then(|| format!("{} panes", g.panes.len()));
                let eyebrow = if is_next {
                    format!("NEXT TAB · {}/{}", index + 1, total)
                } else {
                    format!("PREV TAB · {}/{}", index + 1, total)
                };
                Some(self.render_peek_pill(
                    "terminal-swipe-pill",
                    is_next,
                    eyebrow,
                    title,
                    hue,
                    look,
                    look_text,
                    split_count,
                    p,
                    armed,
                    cx,
                ))
            }
            SwipeTarget::ZoomedPane { id, index, total } => {
                let title = self.pane_title(id, cx);
                let look = self.look_of_pane(id);
                let look_text = look.map(|l| self.look_label(&[id], l));
                let eyebrow = format!("PANE {}/{} · Zoomed", index + 1, total);
                Some(self.render_peek_pill(
                    "terminal-swipe-pill",
                    is_next,
                    eyebrow,
                    title,
                    None,
                    look,
                    look_text,
                    None,
                    p,
                    armed,
                    cx,
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_peek_pill(
        &self,
        selector: &'static str,
        is_next: bool,
        eyebrow: String,
        title: String,
        hue: Option<gpui::Hsla>,
        look: Option<crate::agent::Look>,
        look_text: Option<String>,
        extra: Option<String>,
        progress: f32,
        armed: bool,
        cx: &App,
    ) -> AnyElement {
        let t = &self.theme;
        let make_chevron = || {
            Icon::new(if is_next {
                IconName::ChevronRight
            } else {
                IconName::ChevronLeft
            })
            .size(px(14.))
            .text_color(if armed { t.primary } else { t.muted_foreground })
        };
        let border = if armed { t.primary } else { t.border_strong };
        let bar_color = if armed {
            t.primary
        } else {
            t.muted_foreground.opacity(0.6)
        };
        let meta: Option<String> = match (look_text, extra) {
            (Some(a), Some(b)) => Some(format!("{a} · {b}")),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let pill = div()
            .debug_selector(move || selector.into())
            .relative()
            .overflow_hidden()
            .min_w(px(176.))
            .max_w(px(260.))
            .rounded(px(10.))
            .border_1()
            .border_color(border)
            .bg(t.elevated)
            .shadow_md()
            .when(armed, |d| {
                d.child(div().absolute().inset_0().bg(t.primary.opacity(0.14)))
            })
            .when_some(hue, |d, hue| {
                d.child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .bottom(px(8.))
                        .left_0()
                        .w(px(3.))
                        .rounded_r_full()
                        .bg(hue),
                )
            })
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .when(!is_next, |d| d.child(make_chevron()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if armed { t.primary } else { t.muted_foreground })
                                    .child(eyebrow),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .min_w_0()
                                    .children(look.map(|l| attention::look_dot(l, cx)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(t.chrome_foreground)
                                            .child(title),
                                    ),
                            )
                            .when_some(meta, |d, text| {
                                d.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(t.muted_foreground)
                                        .child(text),
                                )
                            }),
                    )
                    .when(is_next, |d| d.child(make_chevron())),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(2.))
                    .bg(t.border.opacity(0.5))
                    .child(
                        div()
                            .h_full()
                            .w(relative(progress.clamp(0.0, 1.0)))
                            .bg(bar_color),
                    ),
            );

        let edge_rail = armed.then(|| {
            div()
                .absolute()
                .top(px(12.))
                .bottom(px(12.))
                .w(px(3.))
                .rounded_full()
                .bg(t.primary)
                .when(is_next, |d| d.right(px(2.)))
                .when(!is_next, |d| d.left(px(2.)))
        });

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .when(is_next, |d| d.justify_end().pr(px(14.)))
            .when(!is_next, |d| d.justify_start().pl(px(14.)))
            .children(edge_rail)
            .child(pill)
            .into_any_element()
    }

    /// In-place target-pane outline + compact edge badge for `SwipeTarget::Pane` (unzoomed split
    /// focus, with no viewport slide and no `NEXT TAB` eyebrow).
    pub(super) fn render_pane_swipe_overlay(
        &self,
        pane_id: PaneId,
        cx: &App,
    ) -> Option<AnyElement> {
        let active = self.swipe.active.as_ref()?;
        let SwipeTarget::Pane { id, index, total } = active.target else {
            return None;
        };
        if id != pane_id {
            return None;
        }
        let t = &self.theme;
        let p = active.progress;
        let armed = active.armed;
        let is_next = active.dir == SwipeDir::Next;
        let title = self.pane_title(pane_id, cx);
        let look = self.look_of_pane(pane_id);
        let badge = div()
            .debug_selector(move || format!("terminal-swipe-pane-badge-{pane_id}"))
            .relative()
            .overflow_hidden()
            .max_w(px(220.))
            .rounded(px(8.))
            .border_1()
            .border_color(if armed { t.primary } else { t.border_strong })
            .bg(t.elevated)
            .shadow_md()
            .child(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t.primary)
                            .child(format!("{}/{}", index + 1, total)),
                    )
                    .children(look.map(|l| attention::look_dot(l, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.chrome_foreground)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(2.))
                    .bg(t.border.opacity(0.5))
                    .child(div().h_full().w(relative(p.clamp(0.0, 1.0))).bg(t.primary)),
            );

        Some(
            div()
                .debug_selector(move || format!("terminal-swipe-pane-outline-{pane_id}"))
                .absolute()
                .inset_0()
                .border_2()
                .border_color(t.primary.opacity(0.25 + 0.75 * p))
                .bg(t.primary.opacity(0.06 * p))
                .flex()
                .items_center()
                .when(is_next, |d| d.justify_start().pl(px(10.)))
                .when(!is_next, |d| d.justify_end().pr(px(10.)))
                .child(badge)
                .into_any_element(),
        )
    }
}
