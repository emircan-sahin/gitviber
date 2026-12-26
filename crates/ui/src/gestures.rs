//! Pure, allocation-free trackpad horizontal swipe recognizer.
//!
//! Enforces a permanent per-gesture axis lock (never unlocking mid-gesture) so diagonal
//! vertical scrolling never triggers a horizontal swipe, and drains trailing momentum packets
//! after commit so one gesture can move at most one step.

use std::time::{Duration, Instant};

use gpui_kit::{ScrollDelta, ScrollWheelEvent, TouchPhase};

use crate::settings::TerminalSwipe;

/// Cumulative movement on the dominant axis before locking vertical or horizontal.
pub const DEADZONE: f32 = 24.0;
/// Minimum `|sum_x| / |sum_y|` ratio required to lock onto the horizontal axis.
pub const AXIS_RATIO: f32 = 1.8;
/// The same over a full-screen or mouse-reading program, which scrolls by the same gesture: only
/// a clearly sideways one is taken from it.
pub const AXIS_RATIO_TUI: f32 = 2.5;
/// Silence window that ends `DrainingMomentum` or phaseless `VerticalLocked` when no `Started`
/// phase is delivered.
pub const MOMENTUM_DRAIN_MS: u64 = 250;
/// Inactivity timeout for phaseless streams (Linux Wayland) to cancel an uncommitted drag.
pub const PHASELESS_IDLE_MS: u64 = 120;
/// Minimum fraction of threshold required for a quick flick to commit on `TouchPhase::Ended`.
pub const FLICK_MIN_PROGRESS: f32 = 0.45;
/// Minimum recent horizontal velocity (px/s over the last 50 ms) for a quick flick commit.
pub const FLICK_MIN_VELOCITY: f32 = 480.0;
/// Trailing window (ms) used to measure flick velocity and recency.
pub const FLICK_WINDOW_MS: u64 = 50;

/// Direction along a 1D horizontal ribbon (left = `Prev`, right = `Next`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeDir {
    Prev,
    Next,
}

/// Platform commit semantics for horizontal trackpad swipes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipePlatform {
    /// macOS (and phased streams): drag with pullback cancelability, commit on `Ended`.
    Phased,
    /// Windows (`DirectManipulation` delays `Ended` until inertia finishes): commit immediately
    /// upon crossing threshold and drain trailing inertia.
    ImmediateCommit,
}

impl SwipePlatform {
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::ImmediateCommit
        } else {
            Self::Phased
        }
    }
}

/// Result of feeding one `ScrollWheelEvent` into [`HorizontalSwipe`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SwipeOutcome {
    /// Event does not belong to a horizontal swipe; let vertical scroll / children handle it.
    PassThrough,
    /// Consume the event (`stop_propagation`) without changing visual preview state.
    Swallow,
    /// Active horizontal drag in progress; consume event and update live preview.
    Update {
        dir: SwipeDir,
        accum_x: f32,
        progress: f32,
        armed: bool,
        needs_idle_timer: bool,
    },
    /// Commit one step in `dir` and enter `DrainingMomentum`.
    Commit { dir: SwipeDir },
    /// Gesture cancelled (pullback, `TouchPhase::Cancelled`, or timeout); spring back to rest.
    Cancel,
}

#[derive(Clone, Copy, Debug)]
struct VelocityRing {
    entries: [(Instant, f32); 8],
    len: usize,
    head: usize,
}

impl VelocityRing {
    fn new(now: Instant, dx: f32) -> Self {
        let mut entries = [(now, 0.0); 8];
        entries[0] = (now, dx);
        Self {
            entries,
            len: 1,
            head: 1,
        }
    }

    fn push(&mut self, now: Instant, dx: f32) {
        self.entries[self.head] = (now, dx);
        self.head = (self.head + 1) % self.entries.len();
        if self.len < self.entries.len() {
            self.len += 1;
        }
    }

    /// Horizontal velocity (px/s) over samples within the trailing `FLICK_WINDOW_MS` window.
    fn velocity(&self, now: Instant) -> f32 {
        let window = Duration::from_millis(FLICK_WINDOW_MS);
        let mut sum = 0.0_f32;
        let mut oldest: Option<Instant> = None;
        let cap = self.entries.len();
        let start = (self.head + cap - self.len) % cap;
        for i in 0..self.len {
            let (ts, dx) = self.entries[(start + i) % cap];
            if now.saturating_duration_since(ts) <= window {
                sum += dx;
                oldest = Some(match oldest {
                    Some(prev) => prev.min(ts),
                    None => ts,
                });
            }
        }
        let Some(oldest) = oldest else {
            return 0.0;
        };
        let dt = now
            .saturating_duration_since(oldest)
            .as_secs_f32()
            .max(0.016);
        sum / dt
    }
}

#[derive(Clone, Copy, Debug)]
#[expect(clippy::large_enum_variant)]
enum State {
    Idle,
    Undecided {
        sum_x: f32,
        sum_y: f32,
        resting: bool,
        has_phases: bool,
        last_at: Instant,
    },
    VerticalLocked {
        has_phases: bool,
        last_at: Instant,
    },
    HorizontalActive {
        dir: SwipeDir,
        accum_x: f32,
        threshold: f32,
        has_phases: bool,
        last_at: Instant,
        samples: VelocityRing,
    },
    DrainingMomentum {
        last_at: Instant,
    },
}

/// Allocation-free horizontal two-finger swipe recognizer.
#[derive(Clone, Copy, Debug)]
pub struct HorizontalSwipe {
    platform: SwipePlatform,
    state: State,
    ratio: f32,
}

impl Default for HorizontalSwipe {
    fn default() -> Self {
        Self::new()
    }
}

impl HorizontalSwipe {
    pub const fn new() -> Self {
        Self::with_platform(SwipePlatform::current())
    }

    pub const fn with_platform(platform: SwipePlatform) -> Self {
        Self {
            platform,
            state: State::Idle,
            ratio: AXIS_RATIO,
        }
    }

    /// How much more sideways than up or down a gesture must be; read while its axis is still
    /// open, which is decided once, at its start.
    pub fn set_ratio(&mut self, ratio: f32) {
        self.ratio = ratio;
    }

    pub fn reset(&mut self) {
        self.state = State::Idle;
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, State::HorizontalActive { .. })
    }

    /// Cancels an uncommitted phaseless drag (Wayland) after `PHASELESS_IDLE_MS` of inactivity.
    /// Returns `true` if a horizontal swipe was active and needs to spring back.
    pub fn on_idle_timeout(&mut self) -> bool {
        if matches!(
            self.state,
            State::HorizontalActive {
                has_phases: false,
                ..
            }
        ) {
            self.state = State::Idle;
            true
        } else {
            false
        }
    }

    /// Feeds one `ScrollWheelEvent` and returns the resulting [`SwipeOutcome`].
    pub fn feed(
        &mut self,
        event: &ScrollWheelEvent,
        mode: TerminalSwipe,
        now: Instant,
        mut threshold_for: impl FnMut(SwipeDir) -> f32,
    ) -> SwipeOutcome {
        if mode == TerminalSwipe::Off {
            let was_active = self.is_active();
            self.state = State::Idle;
            return if was_active {
                SwipeOutcome::Cancel
            } else {
                SwipeOutcome::PassThrough
            };
        }

        if event.modifiers.modified() {
            let was_active = self.is_active();
            if was_active {
                self.state = State::Idle;
                return SwipeOutcome::Cancel;
            }
            return SwipeOutcome::PassThrough;
        }

        let ScrollDelta::Pixels(delta) = event.delta else {
            let was_active = self.is_active();
            if was_active {
                self.state = State::Idle;
                return SwipeOutcome::Cancel;
            }
            return SwipeOutcome::PassThrough;
        };

        let raw_x = f32::from(delta.x);
        let raw_y = f32::from(delta.y);
        if !raw_x.is_finite() || !raw_y.is_finite() {
            return SwipeOutcome::PassThrough;
        }

        let dx = match mode {
            TerminalSwipe::Natural => raw_x,
            TerminalSwipe::Reversed => -raw_x,
            TerminalSwipe::Off => unreachable!(),
        };
        let dy = raw_y;
        let phase = event.touch_phase;
        let drain_gap = Duration::from_millis(MOMENTUM_DRAIN_MS);

        if let State::DrainingMomentum { last_at } = self.state {
            if phase == TouchPhase::Started || now.saturating_duration_since(last_at) >= drain_gap {
                self.state = State::Idle;
            } else {
                self.state = State::DrainingMomentum { last_at: now };
                return if dx.abs() > dy.abs() {
                    SwipeOutcome::Swallow
                } else {
                    SwipeOutcome::PassThrough
                };
            }
        }

        if let State::VerticalLocked {
            has_phases,
            last_at,
        } = self.state
        {
            if phase == TouchPhase::Started
                || (!has_phases && now.saturating_duration_since(last_at) >= drain_gap)
            {
                self.state = State::Idle;
            } else if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                // macOS delivers post-lift momentum packets with `TouchPhase::Moved` (`NSEventPhaseNone`);
                // draining momentum keeps vertical inertia flowing while blocking stray lateral tails
                // from entering phaseless immediate-commit mode.
                self.state = State::DrainingMomentum { last_at: now };
                return SwipeOutcome::PassThrough;
            } else {
                self.state = State::VerticalLocked {
                    has_phases,
                    last_at: now,
                };
                return SwipeOutcome::PassThrough;
            }
        }

        if let State::HorizontalActive {
            mut dir,
            mut accum_x,
            mut threshold,
            has_phases,
            last_at,
            mut samples,
        } = self.state
        {
            if phase == TouchPhase::Cancelled {
                self.state = State::Idle;
                return SwipeOutcome::Cancel;
            }
            if phase == TouchPhase::Started {
                self.state = State::Undecided {
                    sum_x: 0.0,
                    sum_y: 0.0,
                    resting: dx == 0.0 && dy == 0.0,
                    has_phases: true,
                    last_at: now,
                };
                return SwipeOutcome::Cancel;
            }
            let moved = dx != 0.0;
            if moved {
                accum_x += dx;
                samples.push(now, dx);
                if accum_x != 0.0 {
                    let next_dir = if accum_x < 0.0 {
                        SwipeDir::Next
                    } else {
                        SwipeDir::Prev
                    };
                    if next_dir != dir {
                        dir = next_dir;
                        threshold = threshold_for(dir).max(1.0);
                    }
                }
            }

            if phase == TouchPhase::Ended {
                let vx = samples.velocity(now);
                let recent = moved
                    || now.saturating_duration_since(last_at)
                        < Duration::from_millis(FLICK_WINDOW_MS);
                let flick = accum_x.abs() >= FLICK_MIN_PROGRESS * threshold
                    && vx.abs() >= FLICK_MIN_VELOCITY
                    && vx.signum() == accum_x.signum()
                    && recent;
                self.state = State::DrainingMomentum { last_at: now };
                if accum_x.abs() >= threshold || flick {
                    return SwipeOutcome::Commit { dir };
                }
                return SwipeOutcome::Cancel;
            }

            let next_last = if moved { now } else { last_at };
            let immediate = self.platform == SwipePlatform::ImmediateCommit || !has_phases;
            if immediate && accum_x.abs() >= threshold {
                self.state = State::DrainingMomentum { last_at: now };
                return SwipeOutcome::Commit { dir };
            }

            self.state = State::HorizontalActive {
                dir,
                accum_x,
                threshold,
                has_phases,
                last_at: next_last,
                samples,
            };
            return SwipeOutcome::Update {
                dir,
                accum_x,
                progress: (accum_x.abs() / threshold).clamp(0.0, 1.0),
                armed: accum_x.abs() >= threshold,
                needs_idle_timer: !has_phases,
            };
        }

        // Idle or Undecided.
        if matches!(self.state, State::Idle) {
            if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                return SwipeOutcome::PassThrough;
            }
            let has_phases = phase == TouchPhase::Started;
            let resting = has_phases && dx == 0.0 && dy == 0.0;
            self.state = State::Undecided {
                sum_x: 0.0,
                sum_y: 0.0,
                resting,
                has_phases,
                last_at: now,
            };
            if resting {
                return SwipeOutcome::PassThrough;
            }
        }

        let State::Undecided {
            mut sum_x,
            mut sum_y,
            mut resting,
            mut has_phases,
            last_at,
        } = self.state
        else {
            unreachable!()
        };

        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.state = State::Idle;
            return SwipeOutcome::PassThrough;
        }
        if phase == TouchPhase::Started {
            sum_x = 0.0;
            sum_y = 0.0;
            has_phases = true;
            resting = dx == 0.0 && dy == 0.0;
            if resting {
                self.state = State::Undecided {
                    sum_x,
                    sum_y,
                    resting,
                    has_phases,
                    last_at: now,
                };
                return SwipeOutcome::PassThrough;
            }
        } else if resting && dx == 0.0 && dy == 0.0 {
            // Two fingers resting on the trackpad then lifted without moving.
            self.state = State::Idle;
            return SwipeOutcome::PassThrough;
        } else if !has_phases && now.saturating_duration_since(last_at) >= drain_gap {
            sum_x = 0.0;
            sum_y = 0.0;
        }

        if dx != 0.0 || dy != 0.0 {
            resting = false;
        }
        sum_x += dx;
        sum_y += dy;

        let ax = sum_x.abs();
        let ay = sum_y.abs();
        if ax >= DEADZONE && ax >= self.ratio * ay {
            let dir = if sum_x < 0.0 {
                SwipeDir::Next
            } else {
                SwipeDir::Prev
            };
            let threshold = threshold_for(dir).max(1.0);
            let immediate = self.platform == SwipePlatform::ImmediateCommit || !has_phases;
            if immediate && ax >= threshold {
                self.state = State::DrainingMomentum { last_at: now };
                return SwipeOutcome::Commit { dir };
            }
            self.state = State::HorizontalActive {
                dir,
                accum_x: sum_x,
                threshold,
                has_phases,
                last_at: now,
                samples: VelocityRing::new(now, dx),
            };
            SwipeOutcome::Update {
                dir,
                accum_x: sum_x,
                progress: (ax / threshold).clamp(0.0, 1.0),
                armed: ax >= threshold,
                needs_idle_timer: !has_phases,
            }
        } else if ay >= DEADZONE && ax < self.ratio * ay {
            self.state = State::VerticalLocked {
                has_phases,
                last_at: now,
            };
            SwipeOutcome::PassThrough
        } else {
            self.state = State::Undecided {
                sum_x,
                sum_y,
                resting,
                has_phases,
                last_at: now,
            };
            if dx.abs() > self.ratio * dy.abs() {
                SwipeOutcome::Swallow
            } else {
                SwipeOutcome::PassThrough
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Modifiers, point, px};

    use super::*;

    fn px_event(dx: f32, dy: f32, touch_phase: TouchPhase) -> ScrollWheelEvent {
        ScrollWheelEvent {
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            touch_phase,
            ..Default::default()
        }
    }

    #[test]
    fn diagonal_vertical_scroll_stays_vertical_locked_forever() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        // ~20 deg off vertical: tan(20 deg) ~= 0.364.
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Started),
                TerminalSwipe::Natural,
                t0,
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        for i in 1..=5 {
            let out = swipe.feed(
                &px_event(-3.6, -10.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(i * 8),
                |_| 64.0,
            );
            assert_eq!(out, SwipeOutcome::PassThrough);
        }
        // Even strong pure-horizontal drift mid-gesture must stay VerticalLocked.
        for i in 6..=15 {
            let out = swipe.feed(
                &px_event(-30.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(i * 8),
                |_| 64.0,
            );
            assert_eq!(out, SwipeOutcome::PassThrough);
        }
        assert!(!swipe.is_active());
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(140),
                |_| 64.0,
            ),
            SwipeOutcome::PassThrough
        );
    }

    #[test]
    fn horizontal_lock_consumes_and_commits_on_ended() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        // Sub-deadzone horizontal leans horizontal -> Swallow so dy never leaks.
        assert_eq!(
            swipe.feed(
                &px_event(-6.0, -1.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(8),
                |_| 64.0
            ),
            SwipeOutcome::Swallow
        );
        // Crosses deadzone -> HorizontalActive.
        let out = swipe.feed(
            &px_event(-20.0, -1.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        assert!(matches!(
            out,
            SwipeOutcome::Update {
                dir: SwipeDir::Next,
                armed: false,
                needs_idle_timer: false,
                ..
            }
        ));
        // Crosses threshold -> armed.
        let out = swipe.feed(
            &px_event(-56.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(24),
            |_| 64.0,
        );
        assert!(matches!(
            out,
            SwipeOutcome::Update {
                dir: SwipeDir::Next,
                armed: true,
                ..
            }
        ));
        // Lifting fingers commits.
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(32),
                |_| 64.0
            ),
            SwipeOutcome::Commit {
                dir: SwipeDir::Next
            }
        );
    }

    #[test]
    fn cancel_by_pullback_below_threshold() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        swipe.feed(
            &px_event(-80.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        // Pull back to -20px (< 64px) and pause before lifting.
        let out = swipe.feed(
            &px_event(60.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(40),
            |_| 64.0,
        );
        assert!(matches!(out, SwipeOutcome::Update { armed: false, .. }));
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(120),
                |_| 64.0
            ),
            SwipeOutcome::Cancel
        );
    }

    #[test]
    fn quick_flick_commits_below_threshold_when_fast() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        // 3 packets totaling -36px (56% of 64px >= 45%) in 32ms -> |vx| > 900 px/s >= 480 px/s.
        swipe.feed(
            &px_event(-12.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(8),
            |_| 64.0,
        );
        swipe.feed(
            &px_event(-12.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        swipe.feed(
            &px_event(-12.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(24),
            |_| 64.0,
        );
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(32),
                |_| 64.0
            ),
            SwipeOutcome::Commit {
                dir: SwipeDir::Next
            }
        );

        // Same distance but pausing 60ms before lifting cancels instead of flicking.
        let t1 = t0 + Duration::from_secs(1);
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t1,
            |_| 64.0,
        );
        swipe.feed(
            &px_event(-36.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t1 + Duration::from_millis(10),
            |_| 64.0,
        );
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t1 + Duration::from_millis(75),
                |_| 64.0
            ),
            SwipeOutcome::Cancel
        );
    }

    #[test]
    fn post_ended_momentum_drain_never_double_triggers() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        swipe.feed(
            &px_event(-80.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(24),
                |_| 64.0
            ),
            SwipeOutcome::Commit {
                dir: SwipeDir::Next
            }
        );
        // 20 trailing momentum Moved packets never trigger a second commit.
        for i in 1..=20 {
            let out = swipe.feed(
                &px_event(-40.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(24 + i * 16),
                |_| 64.0,
            );
            assert_eq!(out, SwipeOutcome::Swallow);
        }
        // A fresh TouchPhase::Started immediately unlocks a new gesture.
        let t_next = t0 + Duration::from_millis(400);
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Started),
                TerminalSwipe::Natural,
                t_next,
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        let out = swipe.feed(
            &px_event(70.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t_next + Duration::from_millis(16),
            |_| 64.0,
        );
        assert!(matches!(
            out,
            SwipeOutcome::Update {
                dir: SwipeDir::Prev,
                armed: true,
                ..
            }
        ));
    }

    #[test]
    fn resting_zero_zero_cancel_guard_resets_to_idle() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Started),
                TerminalSwipe::Natural,
                t0,
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        // Subsequent (0, 0) Moved while resting resets cleanly to Idle.
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(16),
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        assert!(!swipe.is_active());
    }

    #[test]
    fn phaseless_wayland_auto_commits_and_idle_timeout_cancels() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        // Phaseless stream sends Moved only.
        let out = swipe.feed(
            &px_event(-28.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        assert!(matches!(
            out,
            SwipeOutcome::Update {
                dir: SwipeDir::Next,
                armed: false,
                needs_idle_timer: true,
                ..
            }
        ));
        // Stopping short and timing out cancels cleanly.
        assert!(swipe.on_idle_timeout());
        assert!(!swipe.on_idle_timeout());

        // Reaching threshold auto-commits immediately and drains trailing packets.
        let t1 = t0 + Duration::from_millis(300);
        swipe.feed(
            &px_event(-30.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t1,
            |_| 64.0,
        );
        assert_eq!(
            swipe.feed(
                &px_event(-40.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t1 + Duration::from_millis(16),
                |_| 64.0
            ),
            SwipeOutcome::Commit {
                dir: SwipeDir::Next
            }
        );
        assert_eq!(
            swipe.feed(
                &px_event(-40.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t1 + Duration::from_millis(32),
                |_| 64.0
            ),
            SwipeOutcome::Swallow
        );
    }

    #[test]
    fn windows_immediate_commit_mode_commits_on_threshold() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::ImmediateCommit);
        let t0 = Instant::now();
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        let out = swipe.feed(
            &px_event(-30.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        assert!(matches!(out, SwipeOutcome::Update { armed: false, .. }));
        // Crossing threshold commits immediately without waiting for delayed Ended.
        assert_eq!(
            swipe.feed(
                &px_event(-40.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(32),
                |_| 64.0
            ),
            SwipeOutcome::Commit {
                dir: SwipeDir::Next
            }
        );
        // Trailing inertia packets before Ended are drained.
        assert_eq!(
            swipe.feed(
                &px_event(-50.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(48),
                |_| 64.0
            ),
            SwipeOutcome::Swallow
        );
    }

    #[test]
    fn scroll_delta_lines_ignored() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        let e = ScrollWheelEvent {
            delta: ScrollDelta::Lines(point(-5.0, 0.0)),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        };
        assert_eq!(
            swipe.feed(&e, TerminalSwipe::Natural, t0, |_| 64.0),
            SwipeOutcome::PassThrough
        );
    }

    #[test]
    fn modifier_keys_ignored() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        let mut e = px_event(-80.0, 0.0, TouchPhase::Moved);
        e.modifiers = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            swipe.feed(&e, TerminalSwipe::Natural, t0, |_| 64.0),
            SwipeOutcome::PassThrough
        );
    }

    #[test]
    fn nan_and_inf_deltas_ignored() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        assert_eq!(
            swipe.feed(
                &px_event(f32::NAN, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0,
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        assert_eq!(
            swipe.feed(
                &px_event(f32::INFINITY, 0.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0,
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        assert!(!swipe.is_active());
    }

    #[test]
    fn reversed_and_off_modes() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        assert_eq!(
            swipe.feed(
                &px_event(-80.0, 0.0, TouchPhase::Moved),
                TerminalSwipe::Off,
                t0,
                |_| 64.0
            ),
            SwipeOutcome::PassThrough
        );
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Reversed,
            t0,
            |_| 64.0,
        );
        let out = swipe.feed(
            &px_event(-70.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Reversed,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        // Reversed flips dx < 0 to Prev.
        assert!(matches!(
            out,
            SwipeOutcome::Update {
                dir: SwipeDir::Prev,
                armed: true,
                ..
            }
        ));
    }

    #[test]
    fn touch_phase_cancelled_resets_active_swipe() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        swipe.feed(
            &px_event(0.0, 0.0, TouchPhase::Started),
            TerminalSwipe::Natural,
            t0,
            |_| 64.0,
        );
        swipe.feed(
            &px_event(-40.0, 0.0, TouchPhase::Moved),
            TerminalSwipe::Natural,
            t0 + Duration::from_millis(16),
            |_| 64.0,
        );
        assert!(swipe.is_active());
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Cancelled),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(24),
                |_| 64.0
            ),
            SwipeOutcome::Cancel
        );
        assert!(!swipe.is_active());
    }

    #[test]
    fn vertical_scroll_momentum_tail_never_triggers_tab_switch() {
        let mut swipe = HorizontalSwipe::with_platform(SwipePlatform::Phased);
        let t0 = Instant::now();
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Started),
                TerminalSwipe::Natural,
                t0,
                |_| 80.0
            ),
            SwipeOutcome::PassThrough
        );
        // Lock vertical scroll.
        for i in 1..=4 {
            assert_eq!(
                swipe.feed(
                    &px_event(-2.0, -12.0, TouchPhase::Moved),
                    TerminalSwipe::Natural,
                    t0 + Duration::from_millis(i * 8),
                    |_| 80.0
                ),
                SwipeOutcome::PassThrough
            );
        }
        // Fingers lift.
        assert_eq!(
            swipe.feed(
                &px_event(0.0, 0.0, TouchPhase::Ended),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(40),
                |_| 80.0
            ),
            SwipeOutcome::PassThrough
        );
        // macOS momentum packets arrive as TouchPhase::Moved with vertical + stray lateral deltas.
        assert_eq!(
            swipe.feed(
                &px_event(-4.0, -24.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(56),
                |_| 80.0
            ),
            SwipeOutcome::PassThrough
        );
        for i in 1..=8 {
            let out = swipe.feed(
                &px_event(-45.0, -4.0, TouchPhase::Moved),
                TerminalSwipe::Natural,
                t0 + Duration::from_millis(56 + i * 16),
                |_| 80.0,
            );
            assert_eq!(out, SwipeOutcome::Swallow);
        }
        assert!(!swipe.is_active());
    }
}
