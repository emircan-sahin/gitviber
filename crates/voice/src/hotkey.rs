//! In-app modifier-tap state machine (Left/Right Command on macOS via local `NSEvent` monitor,
//! side-agnostic modifier tap or chord on Linux) and macOS microphone permission probe.
//! Zero Accessibility permissions and zero `vendor/` forks required.

use std::time::{Duration, Instant};

/// Maximum duration a single modifier tap may be held and still count as a tap.
pub const TAP_MAX_MS: u64 = 320;
/// Minimum cooldown after a tap trigger to eliminate accidental double-fires.
pub const TAP_COOLDOWN_MS: u64 = 250;
/// Hold threshold for Push-to-Talk mode.
pub const HOLD_MIN_MS: u64 = 260;

/// Which physical modifier key triggers in-app voice dictation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierKey {
    LeftCommand,
    RightCommand,
    LeftOption,
    RightOption,
    /// Side-agnostic fallback (used on Linux where GPUI reports side-agnostic modifier masks).
    AnyAlt,
    AnySuper,
}

/// How the hotkey triggers recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerMode {
    /// Tap once to start, tap again to stop and insert (best for motor/RSI accessibility).
    TapToToggle,
    /// Hold to speak, release to stop and insert.
    HoldToTalk,
}

/// Output action produced by [`ModifierTapMachine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    None,
    Toggle,
    StartHold,
    StopHold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MachineState {
    Idle,
    Armed { at: Instant, hold_started: bool },
    Disarmed,
}

/// Allocation-free, debounced modifier tap / hold recognizer.
pub struct ModifierTapMachine {
    state: MachineState,
    last_trigger: Option<Instant>,
}

impl Default for ModifierTapMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl ModifierTapMachine {
    pub const fn new() -> Self {
        Self {
            state: MachineState::Idle,
            last_trigger: None,
        }
    }

    pub fn reset(&mut self) {
        self.state = MachineState::Idle;
    }

    /// True while a Hold-to-Talk press that started recording is still down.
    pub fn is_holding(&self) -> bool {
        matches!(
            self.state,
            MachineState::Armed {
                hold_started: true,
                ..
            }
        )
    }

    /// Any non-target key press, mouse click, or window blur disarms an in-progress tap so
    /// chords like `Cmd+C`, `Cmd+Tab`, or `Cmd+Click` never trigger voice dictation.
    pub fn cancel_chord(&mut self) {
        if matches!(
            self.state,
            MachineState::Armed {
                hold_started: false,
                ..
            }
        ) {
            self.state = MachineState::Disarmed;
        }
    }

    /// Called when the target modifier transitions pressed/released (with `only_target` true iff
    /// no other modifier key is simultaneously held).
    pub fn on_modifier(
        &mut self,
        target_down: bool,
        only_target: bool,
        mode: TriggerMode,
        now: Instant,
    ) -> HotkeyAction {
        match self.state {
            MachineState::Idle => {
                if target_down && only_target {
                    self.state = MachineState::Armed {
                        at: now,
                        hold_started: false,
                    };
                } else if target_down {
                    self.state = MachineState::Disarmed;
                }
                HotkeyAction::None
            }
            MachineState::Armed { at, hold_started } => {
                if !target_down {
                    self.state = MachineState::Idle;
                    if hold_started {
                        self.last_trigger = Some(now);
                        return HotkeyAction::StopHold;
                    }
                    if mode == TriggerMode::TapToToggle
                        && now.saturating_duration_since(at) <= Duration::from_millis(TAP_MAX_MS)
                        && !self.in_cooldown(now)
                    {
                        self.last_trigger = Some(now);
                        return HotkeyAction::Toggle;
                    }
                    return HotkeyAction::None;
                }
                if !only_target && !hold_started {
                    self.state = MachineState::Disarmed;
                }
                HotkeyAction::None
            }
            MachineState::Disarmed => {
                if !target_down {
                    self.state = MachineState::Idle;
                }
                HotkeyAction::None
            }
        }
    }

    /// Periodic tick (or timer callback) for Hold-to-Talk mode: promotes `Armed` to `StartHold`
    /// once held for `HOLD_MIN_MS` without any other key pressed.
    pub fn tick_hold(&mut self, mode: TriggerMode, now: Instant) -> HotkeyAction {
        if mode != TriggerMode::HoldToTalk {
            return HotkeyAction::None;
        }
        if let MachineState::Armed {
            at,
            hold_started: false,
        } = self.state
            && now.saturating_duration_since(at) >= Duration::from_millis(HOLD_MIN_MS)
            && !self.in_cooldown(now)
        {
            self.state = MachineState::Armed {
                at,
                hold_started: true,
            };
            return HotkeyAction::StartHold;
        }
        HotkeyAction::None
    }

    fn in_cooldown(&self, now: Instant) -> bool {
        self.last_trigger.is_some_and(|prev| {
            now.saturating_duration_since(prev) < Duration::from_millis(TAP_COOLDOWN_MS)
        })
    }
}

/// Raw physical modifier event delivered from the macOS local `NSEvent` monitor.
#[derive(Clone, Copy, Debug)]
pub enum LocalKeyEvent {
    Flags {
        key_code: u16,
        device_flags: u64,
        /// When it happened: events are read in batches, and a tap is told from a hold by time.
        at: Instant,
    },
    OtherKeyOrClick,
}

/// Microphone authorization status reported by the OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicPermission {
    Authorized,
    NotDetermined,
    Denied,
    Unsupported,
}

#[cfg(target_os = "macos")]
pub mod macos {
    use std::sync::mpsc;
    use std::time::Instant;

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    use super::{LocalKeyEvent, MicPermission, ModifierKey};

    // macOS NSEventMask bits.
    const MASK_LEFT_MOUSE_DOWN: u64 = 1 << 1;
    const MASK_RIGHT_MOUSE_DOWN: u64 = 1 << 3;
    const MASK_KEY_DOWN: u64 = 1 << 10;
    const MASK_FLAGS_CHANGED: u64 = 1 << 12;

    // NSEventType values.
    const EVENT_FLAGS_CHANGED: u64 = 12;

    // macOS virtual keyCodes for left/right modifier keys.
    pub const KEY_LEFT_CMD: u16 = 55;
    pub const KEY_RIGHT_CMD: u16 = 54;
    pub const KEY_LEFT_OPT: u16 = 58;
    pub const KEY_RIGHT_OPT: u16 = 61;

    // IOLLEvent.h device-dependent modifier masks.
    const NX_DEVICELCMDKEYMASK: u64 = 0x0000_0008;
    const NX_DEVICERCMDKEYMASK: u64 = 0x0000_0010;
    const NX_DEVICELALTKEYMASK: u64 = 0x0000_0020;
    const NX_DEVICERALTKEYMASK: u64 = 0x0000_0040;
    // Standard device-independent modifier flags (Shift/Ctrl/Opt/Cmd).
    const MOD_SHIFT: u64 = 1 << 17;
    const MOD_CTRL: u64 = 1 << 18;
    const MOD_OPT: u64 = 1 << 19;
    const MOD_CMD: u64 = 1 << 20;

    /// Decodes whether `target` is down and whether it is the sole modifier held.
    pub fn decode_flags(target: ModifierKey, key_code: u16, flags: u64) -> Option<(bool, bool)> {
        let (expected_code, dev_mask, independent_mask) = match target {
            ModifierKey::LeftCommand => (KEY_LEFT_CMD, NX_DEVICELCMDKEYMASK, MOD_CMD),
            ModifierKey::RightCommand => (KEY_RIGHT_CMD, NX_DEVICERCMDKEYMASK, MOD_CMD),
            ModifierKey::LeftOption => (KEY_LEFT_OPT, NX_DEVICELALTKEYMASK, MOD_OPT),
            ModifierKey::RightOption => (KEY_RIGHT_OPT, NX_DEVICERALTKEYMASK, MOD_OPT),
            ModifierKey::AnyAlt => {
                return Some((
                    (flags & MOD_OPT) != 0,
                    (flags & (MOD_SHIFT | MOD_CTRL | MOD_CMD)) == 0,
                ));
            }
            ModifierKey::AnySuper => {
                return Some((
                    (flags & MOD_CMD) != 0,
                    (flags & (MOD_SHIFT | MOD_CTRL | MOD_OPT)) == 0,
                ));
            }
        };
        let target_down = (flags & dev_mask) != 0;
        let other_mods = (MOD_SHIFT | MOD_CTRL | MOD_OPT | MOD_CMD) & !independent_mask;
        let opposite_side = match target {
            ModifierKey::LeftCommand => NX_DEVICERCMDKEYMASK,
            ModifierKey::RightCommand => NX_DEVICELCMDKEYMASK,
            ModifierKey::LeftOption => NX_DEVICERALTKEYMASK,
            ModifierKey::RightOption => NX_DEVICELALTKEYMASK,
            _ => 0,
        };
        let only_target = target_down && (flags & (other_mods | opposite_side)) == 0;
        // Always report release even if another modifier transitioned; only arm on matching key_code.
        if key_code == expected_code || !target_down {
            Some((target_down, only_target))
        } else {
            Some((target_down, false))
        }
    }

    /// `flags` as if `held` weren't down: its own bit, and the bit both sides share unless the
    /// other side is down too. Lets another key be tapped while the hold-to-talk key stays down.
    pub fn without(flags: u64, held: ModifierKey) -> u64 {
        let (own, other, shared) = match held {
            ModifierKey::LeftCommand => (NX_DEVICELCMDKEYMASK, NX_DEVICERCMDKEYMASK, MOD_CMD),
            ModifierKey::RightCommand => (NX_DEVICERCMDKEYMASK, NX_DEVICELCMDKEYMASK, MOD_CMD),
            ModifierKey::LeftOption => (NX_DEVICELALTKEYMASK, NX_DEVICERALTKEYMASK, MOD_OPT),
            ModifierKey::RightOption => (NX_DEVICERALTKEYMASK, NX_DEVICELALTKEYMASK, MOD_OPT),
            ModifierKey::AnyAlt => return flags & !MOD_OPT,
            ModifierKey::AnySuper => return flags & !MOD_CMD,
        };
        let flags = flags & !own;
        if flags & other == 0 {
            flags & !shared
        } else {
            flags
        }
    }

    /// Guard owning an installed `NSEvent` local monitor. Removed automatically on drop.
    pub struct LocalMonitor {
        token: *mut AnyObject,
    }

    impl LocalMonitor {
        /// Installs an in-app-only `NSEvent` local monitor (requires ZERO Accessibility permissions).
        /// Must be called on the main thread.
        pub fn install(tx: mpsc::SyncSender<LocalKeyEvent>) -> Option<Self> {
            let cls = AnyClass::get(c"NSEvent")?;
            let mask =
                MASK_FLAGS_CHANGED | MASK_KEY_DOWN | MASK_LEFT_MOUSE_DOWN | MASK_RIGHT_MOUSE_DOWN;
            let block = RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
                if !event.is_null() {
                    // SAFETY: `event` is a valid NSEvent passed by AppKit on the main thread.
                    unsafe {
                        let ev_type: u64 = msg_send![event, type];
                        if ev_type == EVENT_FLAGS_CHANGED {
                            let key_code: u16 = msg_send![event, keyCode];
                            let device_flags: u64 = msg_send![event, modifierFlags];
                            let _ = tx.try_send(LocalKeyEvent::Flags {
                                key_code,
                                device_flags,
                                at: Instant::now(),
                            });
                        } else {
                            let _ = tx.try_send(LocalKeyEvent::OtherKeyOrClick);
                        }
                    }
                }
                event
            });
            // SAFETY: Called on the main AppKit thread; `NSEvent` retains the block until
            // `removeMonitor:` is called in `Drop`.
            let token: *mut AnyObject = unsafe {
                msg_send![cls, addLocalMonitorForEventsMatchingMask: mask, handler: &*block]
            };
            if token.is_null() {
                None
            } else {
                Some(Self { token })
            }
        }
    }

    impl Drop for LocalMonitor {
        fn drop(&mut self) {
            if !self.token.is_null()
                && let Some(cls) = AnyClass::get(c"NSEvent")
            {
                // SAFETY: `self.token` was returned by `addLocalMonitorForEventsMatchingMask:`.
                unsafe {
                    let _: () = msg_send![cls, removeMonitor: self.token];
                }
                self.token = std::ptr::null_mut();
            }
        }
    }

    /// Queries macOS TCC microphone authorization status without triggering a prompt.
    pub fn mic_permission() -> MicPermission {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return MicPermission::Unsupported;
        };
        let Some(ns_string) = AnyClass::get(c"NSString") else {
            return MicPermission::Unsupported;
        };
        // AVMediaTypeAudio = "soun"
        let media = c"soun";
        // SAFETY: Read-only AppKit/AVFoundation class query; nil-checked.
        unsafe {
            let s: *mut AnyObject = msg_send![ns_string, stringWithUTF8String: media.as_ptr()];
            if s.is_null() {
                return MicPermission::Unsupported;
            }
            let status: isize = msg_send![cls, authorizationStatusForMediaType: s];
            match status {
                0 => MicPermission::NotDetermined,
                1 | 2 => MicPermission::Denied,
                3 => MicPermission::Authorized,
                _ => MicPermission::Unsupported,
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn mic_permission() -> MicPermission {
    MicPermission::Authorized
}

#[cfg(target_os = "macos")]
pub fn mic_permission() -> MicPermission {
    macos::mic_permission()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_held_key_can_be_left_out_of_another_keys_flags() {
        use macos::{KEY_RIGHT_OPT, decode_flags, without};
        // Left ⌘ held (its own bit and the shared one), right ⌥ pressed.
        let flags = (1 << 20) | 0x08 | (1 << 19) | 0x40;
        let decode = |flags| decode_flags(ModifierKey::RightOption, KEY_RIGHT_OPT, flags);
        assert_eq!(decode(flags), Some((true, false)));
        assert_eq!(
            decode(without(flags, ModifierKey::LeftCommand)),
            Some((true, true))
        );
        // The other ⌘ down too is still a chord.
        assert_eq!(
            decode(without(flags | 0x10, ModifierKey::LeftCommand)),
            Some((true, false))
        );
    }

    #[test]
    fn quick_tap_toggles_and_respects_cooldown() {
        let mut m = ModifierTapMachine::new();
        let t0 = Instant::now();
        assert_eq!(
            m.on_modifier(true, true, TriggerMode::TapToToggle, t0),
            HotkeyAction::None
        );
        assert_eq!(
            m.on_modifier(
                false,
                false,
                TriggerMode::TapToToggle,
                t0 + Duration::from_millis(120)
            ),
            HotkeyAction::Toggle
        );
        // Immediate second tap within cooldown is ignored.
        assert_eq!(
            m.on_modifier(
                true,
                true,
                TriggerMode::TapToToggle,
                t0 + Duration::from_millis(180)
            ),
            HotkeyAction::None
        );
        assert_eq!(
            m.on_modifier(
                false,
                false,
                TriggerMode::TapToToggle,
                t0 + Duration::from_millis(240)
            ),
            HotkeyAction::None
        );
        // Tap after cooldown triggers again.
        let t2 = t0 + Duration::from_millis(500);
        m.on_modifier(true, true, TriggerMode::TapToToggle, t2);
        assert_eq!(
            m.on_modifier(
                false,
                false,
                TriggerMode::TapToToggle,
                t2 + Duration::from_millis(100)
            ),
            HotkeyAction::Toggle
        );
    }

    #[test]
    fn chord_or_long_hold_never_triggers_tap() {
        let mut m = ModifierTapMachine::new();
        let t0 = Instant::now();
        // Cmd+C cancels tap.
        m.on_modifier(true, true, TriggerMode::TapToToggle, t0);
        m.cancel_chord();
        assert_eq!(
            m.on_modifier(
                false,
                false,
                TriggerMode::TapToToggle,
                t0 + Duration::from_millis(90)
            ),
            HotkeyAction::None
        );
        // Holding for 1450 ms (ShortcutOverlay) never triggers tap on release.
        let t1 = t0 + Duration::from_secs(1);
        m.on_modifier(true, true, TriggerMode::TapToToggle, t1);
        assert_eq!(
            m.on_modifier(
                false,
                false,
                TriggerMode::TapToToggle,
                t1 + Duration::from_millis(1500)
            ),
            HotkeyAction::None
        );
    }

    #[test]
    fn hold_to_talk_starts_after_threshold_and_stops_on_release() {
        let mut m = ModifierTapMachine::new();
        let t0 = Instant::now();
        m.on_modifier(true, true, TriggerMode::HoldToTalk, t0);
        assert_eq!(
            m.tick_hold(TriggerMode::HoldToTalk, t0 + Duration::from_millis(100)),
            HotkeyAction::None
        );
        assert_eq!(
            m.tick_hold(TriggerMode::HoldToTalk, t0 + Duration::from_millis(300)),
            HotkeyAction::StartHold
        );
        assert_eq!(
            m.on_modifier(
                false,
                false,
                TriggerMode::HoldToTalk,
                t0 + Duration::from_millis(1200)
            ),
            HotkeyAction::StopHold
        );
    }
}
