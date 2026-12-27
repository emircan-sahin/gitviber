//! A value that eases to where it is wanted, both ways, and turns back from wherever it is.

use std::time::{Duration, Instant};

use gpui_kit::base::animation::cubic_bezier;

/// How long a panel takes to come or go.
const PANEL: Duration = Duration::from_millis(180);

/// A value read by the clock (the executor's, so tests can drive it) along
/// `cubic-bezier(0.2, 0.8, 0.2, 1)`. Nothing ticks by itself: whoever draws it asks for the
/// next frame while it is [`moving`](Tween::moving).
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    since: Option<Instant>,
}

impl Tween {
    /// Standing still at `value`.
    pub const fn at(value: f32) -> Self {
        Tween {
            from: value,
            to: value,
            since: None,
        }
    }

    pub fn value(&self, now: Instant) -> f32 {
        match self.since {
            Some(since) if self.moving(now) => {
                let t = now.saturating_duration_since(since).as_secs_f32() / PANEL.as_secs_f32();
                self.from + (self.to - self.from) * cubic_bezier(0.2, 0.8, 0.2, 1.)(t)
            }
            _ => self.to,
        }
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.saturating_duration_since(since) < PANEL)
    }

    /// Heads for `target` from the value it has `now`, so a turn midway never jumps.
    pub fn head_for(&mut self, target: f32, now: Instant) {
        if target != self.to {
            *self = Tween {
                from: self.value(now),
                to: target,
                since: Some(now),
            };
        }
    }
}
