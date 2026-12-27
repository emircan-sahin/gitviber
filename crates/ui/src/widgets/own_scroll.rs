//! A scroll area inside another one (a list in a page). GPUI hands every wheel event to each
//! scroll area under the pointer and none stops it, so both move; here one gesture moves one,
//! as in a browser. A gesture that begins over the area, with room to go its way, is the area's
//! to its end, momentum included, and the page stands still even once the area gets there.
//! Any other gesture is the page's, also when the area slides under the pointer during it.
//!
//! gpui-base has no such piece: its `ScrollBounce` never hands the wheel on, its vertical
//! `ScrollableMask` hands it on mid-gesture, at the area's end.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::scroll::ScrollbarHandle;
use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, Pixels, Point, ScrollDelta,
    ScrollWheelEvent, TouchPhase, Window, point, px,
};

/// A wheel without gesture phases (a mouse's) begins anew after this long a silence.
const PAUSE: Duration = Duration::from_millis(250);

/// Wraps `child`, which scrolls itself up and down by `handle`. Put the child's scrollbar
/// inside `child`, so that a wheel over it counts too.
pub fn own_scroll<H: ScrollbarHandle + Clone>(
    id: impl Into<ElementId>,
    handle: &H,
    child: impl IntoElement,
) -> OwnScroll {
    OwnScroll {
        id: id.into(),
        handle: Rc::new(handle.clone()),
        child: child.into_any_element(),
    }
}

pub struct OwnScroll {
    id: ElementId,
    handle: Rc<dyn ScrollbarHandle>,
    child: AnyElement,
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    /// Nothing has moved yet, or only sideways, which isn't the area's to take.
    Open,
    Area,
    Around,
}

/// What the area knows about the wheel's gesture; public only as the element's state.
pub struct Gesture {
    last: Instant,
    /// Fingers are on the trackpad: a rest there, however long, doesn't end the gesture.
    touching: bool,
    owner: Owner,
    /// Of the event in flight: whether the area takes it, and where it stood before.
    takes: bool,
    before: Pixels,
}

impl Gesture {
    fn see(
        &mut self,
        event: &ScrollWheelEvent,
        delta: Point<Pixels>,
        over: bool,
        room: impl FnOnce() -> bool,
        now: Instant,
    ) {
        let phaseless = matches!(event.delta, ScrollDelta::Lines(_)) || !self.touching;
        // Momentum comes as `Moved` right after `Ended`, so it stays with its gesture.
        if event.touch_phase == TouchPhase::Started
            || (phaseless && now.saturating_duration_since(self.last) >= PAUSE)
        {
            self.owner = Owner::Open;
        }
        self.last = now;
        match event.touch_phase {
            TouchPhase::Started => self.touching = true,
            TouchPhase::Ended | TouchPhase::Cancelled => self.touching = false,
            TouchPhase::Moved => {}
        }
        let moves = delta.x != px(0.) || delta.y != px(0.);
        if self.owner == Owner::Open && moves {
            if !over {
                self.owner = Owner::Around;
            } else if delta.y.abs() >= delta.x.abs() {
                self.owner = if room() { Owner::Area } else { Owner::Around };
            }
        }
    }
}

/// How far the area can scroll down, and where it is within that.
fn extent(handle: &dyn ScrollbarHandle) -> (Pixels, Pixels) {
    let max = (handle.content_size().height - handle.viewport_bounds().size.height).max(px(0.));
    // A wheel a div applied itself isn't held to the end until it's drawn again.
    (max, handle.offset().y.clamp(-max, px(0.)))
}

impl IntoElement for OwnScroll {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for OwnScroll {
    type RequestLayoutState = ();
    type PrepaintState = (Rc<RefCell<Gesture>>, Hitbox);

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
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let now = cx.background_executor().now();
        let gesture = window.with_element_state(
            id.expect("OwnScroll has an id"),
            |state: Option<Rc<RefCell<Gesture>>>, _| {
                // An area that appears during a gesture, scrolled into the page, isn't its.
                let state = state.unwrap_or_else(|| {
                    Rc::new(RefCell::new(Gesture {
                        last: now,
                        touching: false,
                        owner: Owner::Around,
                        takes: false,
                        before: px(0.),
                    }))
                });
                (state.clone(), state)
            },
        );
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        (gesture, hitbox)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        (gesture, hitbox): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line = window.line_height();
        let view = window.current_view();
        // Every event is seen, over the area or not: that tells where its gesture began.
        // Registered before the child's, so it runs first, ahead of the areas inside.
        window.on_mouse_event({
            let (gesture, hitbox, handle) = (gesture.clone(), hitbox.clone(), self.handle.clone());
            move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let delta = event.delta.pixel_delta(line);
                let over = hitbox.should_handle_scroll(window);
                let (max, at) = extent(handle.as_ref());
                let room = || {
                    (delta.y < px(0.) && at > px(0.5) - max) || (delta.y > px(0.) && at < px(-0.5))
                };
                let mut g = gesture.borrow_mut();
                g.see(event, delta, over, room, cx.background_executor().now());
                g.takes = over && g.owner == Owner::Area;
                g.before = handle.offset().y;
            }
        });
        // Not the area's: the child's own listener has moved it by now, so it goes back.
        // Registered before the child's too, so in this phase it runs after it.
        window.on_mouse_event({
            let (gesture, hitbox, handle) = (gesture.clone(), hitbox.clone(), self.handle.clone());
            move |_: &ScrollWheelEvent, phase, window, _| {
                if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                    return;
                }
                let at = handle.offset();
                let before = gesture.borrow().before;
                if at.y != before {
                    handle.set_offset(point(at.x, before));
                }
            }
        });
        self.child.paint(window, cx);
        // The area's: moved here and kept from everything else. Registered after the child's,
        // so an area inside this one takes its gesture first.
        window.on_mouse_event({
            let (gesture, handle) = (gesture.clone(), self.handle.clone());
            move |event: &ScrollWheelEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || !gesture.borrow().takes {
                    return;
                }
                let (max, at) = extent(handle.as_ref());
                let to = (at + event.delta.pixel_delta(line).y).clamp(-max, px(0.));
                let offset = handle.offset();
                if to != offset.y {
                    handle.set_offset(point(offset.x, to));
                    cx.notify(view);
                }
                cx.stop_propagation();
            }
        });
    }
}
