//! Floating bottom Voice Dictation HUD (`deferred`, non-focus-stealing, non-occluding),
//! cross-platform hotkey coordination (macOS local `NSEvent` Left/Right Command monitor + Linux
//! `ModifiersChanged`/chord), and direct safe terminal injection.

#[cfg(target_os = "macos")]
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gitviber_ui::memory::Live;
use gitviber_ui::settings::{
    VoiceModelSetting, VoiceModifierSetting, VoiceStyleSetting, VoiceTriggerSetting,
};
use gitviber_ui::widgets::{Pressable as _, single_line};
use gitviber_ui::{ActiveAppTheme as _, Settings, store};
#[cfg(target_os = "macos")]
use gitviber_voice::LocalKeyEvent;
use gitviber_voice::{
    DEFAULT_MAX_DURATION, HotkeyAction, MicPermission, ModifierKey, ModifierTapMachine,
    TranscribeOptions, TranscriptionStyle, TriggerMode, VoiceEvent, VoiceModel, VoiceSession,
    load_api_key, mic_permission, sanitize_for_terminal,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement,
    ModifiersChangedEvent, MouseButton, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, deferred, div,
    prelude::FluentBuilder as _, px, rems,
};

use crate::settings_window::{self, Section};

const BAR_COUNT: usize = 16;

enum Phase {
    Idle,
    Connecting {
        started: Instant,
    },
    Listening {
        started: Instant,
        levels: [f32; BAR_COUNT],
        interim: String,
        transcript: String,
    },
    Finalizing {
        started: Instant,
        preview: String,
    },
    Inserted {
        preview: String,
        until: Instant,
    },
    TranscriptReady {
        text: String,
    },
    Error {
        message: String,
        open_settings: bool,
    },
}

/// Manages active voice dictation, in-app modifier-tap recognition, and the floating bottom pill.
pub struct VoiceOverlay {
    phase: Phase,
    session: Option<VoiceSession>,
    target: Option<gpui_kit::WeakEntity<gitviber_terminal::TerminalPane>>,
    tap: ModifierTapMachine,
    /// Polls active recording events at ~30 Hz (None while idle).
    poll_task: Option<Task<()>>,
    /// Polls macOS local modifier monitor events lightly while voice is enabled.
    #[cfg(target_os = "macos")]
    _monitor: Option<gitviber_voice::hotkey::macos::LocalMonitor>,
    #[cfg(target_os = "macos")]
    monitor_rx: Option<mpsc::Receiver<LocalKeyEvent>>,
    #[cfg(target_os = "macos")]
    _monitor_task: Option<Task<()>>,
    /// Hold-to-talk check task on non-macOS when a modifier is held.
    #[cfg(not(target_os = "macos"))]
    hold_task: Option<Task<()>>,
    _settings_sub: Subscription,
    _live: Live,
}

impl VoiceOverlay {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings_sub = cx.observe_global_in::<Settings>(window, |this, window, cx| {
            this.sync_macos_monitor(window, cx);
        });
        let mut this = Self {
            phase: Phase::Idle,
            session: None,
            target: None,
            tap: ModifierTapMachine::new(),
            poll_task: None,
            #[cfg(target_os = "macos")]
            _monitor: None,
            #[cfg(target_os = "macos")]
            monitor_rx: None,
            #[cfg(target_os = "macos")]
            _monitor_task: None,
            #[cfg(not(target_os = "macos"))]
            hold_task: None,
            _settings_sub: settings_sub,
            _live: Live::new("VoiceOverlay"),
        };
        this.sync_macos_monitor(window, cx);
        this
    }

    fn sync_macos_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            let s = Settings::get(cx);
            let want = s.voice_enabled && modifier_from_setting(s.voice_modifier).is_some();
            if want && self._monitor.is_none() {
                let (tx, rx) = mpsc::sync_channel::<LocalKeyEvent>(64);
                let mon = gitviber_voice::hotkey::macos::LocalMonitor::install(tx);
                let task = mon.as_ref().map(|_| {
                    cx.spawn_in(window, async move |this, cx| {
                        loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(25))
                                .await;
                            let ok = this.update_in(cx, |this, window, cx| {
                                this.drain_macos_monitor(window, cx);
                            });
                            if ok.is_err() {
                                break;
                            }
                        }
                    })
                });
                self._monitor = mon;
                self.monitor_rx = Some(rx);
                self._monitor_task = task;
            } else if !want && self._monitor.is_some() {
                self._monitor = None;
                self.monitor_rx = None;
                self._monitor_task = None;
                self.tap.reset();
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (window, cx);
    }

    /// True while connecting, listening, or finalizing — used by `ShortcutOverlay` to avoid
    /// flashing the hold-⌘ cheat sheet while stopping dictation with ⌘.
    pub fn is_active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Connecting { .. } | Phase::Listening { .. } | Phase::Finalizing { .. }
        )
    }

    /// True when Voice Hold-to-Talk is configured on Command, so holding ⌘ must not pop up the
    /// full-screen `ShortcutOverlay` mid-speech.
    pub fn claims_command_hold(&self, cx: &App) -> bool {
        let s = Settings::get(cx);
        s.voice_enabled
            && s.voice_trigger == VoiceTriggerSetting::HoldToTalk
            && matches!(
                s.voice_modifier,
                VoiceModifierSetting::LeftCommand | VoiceModifierSetting::RightCommand
            )
    }

    /// True while Escape should cancel or dismiss the overlay. Intentionally `false` during the
    /// brief `Inserted` flash so Vim/shell Escape keys are never swallowed right after dictation.
    pub fn is_cancellable(&self) -> bool {
        !matches!(self.phase, Phase::Idle | Phase::Inserted { .. })
    }

    /// Elapsed seconds while an active recording/connecting/finalizing phase is running.
    pub fn elapsed_secs(&self) -> Option<u64> {
        match &self.phase {
            Phase::Connecting { started }
            | Phase::Listening { started, .. }
            | Phase::Finalizing { started, .. } => Some(started.elapsed().as_secs()),
            _ => None,
        }
    }

    /// Snapshot-only helper so `GITVIBER_SNAPSHOT_OPEN=voice` can visually inspect the live
    /// floating Dynamic-Island capsule and frosted interim transcript bubble.
    #[cfg(feature = "snapshot")]
    pub(crate) fn preview_for_snapshot(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Listening {
            started: Instant::now() - Duration::from_secs(7),
            levels: [
                0.22, 0.35, 0.50, 0.72, 0.45, 0.88, 0.96, 0.65, 0.92, 0.80, 0.58, 0.74, 0.42, 0.30,
                0.24, 0.18,
            ],
            interim: "refactor the sidebar layout and commit cleanly".into(),
            transcript: String::new(),
        };
        cx.notify();
    }

    /// Cancels recording or dismisses an error/result banner cleanly. Returns `true` if handled.
    pub fn handle_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_cancellable() {
            return false;
        }
        self.cancel(cx);
        true
    }

    /// Any non-modifier key press or pointer click disarms an in-progress modifier tap.
    pub fn note_other_input(&mut self) {
        self.tap.cancel_chord();
    }

    pub fn window_blurred(&mut self) {
        self.tap.reset();
    }

    /// Non-macOS GPUI `ModifiersChangedEvent` handler (Linux X11/Wayland).
    pub fn modifiers_changed(
        &mut self,
        e: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "macos")]
        {
            let _ = (e, window, cx);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let s = Settings::get(cx);
            if !s.voice_enabled || !window.is_window_active() {
                self.tap.reset();
                return;
            }
            let Some(target) = modifier_from_setting(s.voice_modifier) else {
                return;
            };
            let m = &e.modifiers;
            let (target_down, only_target) = match target {
                ModifierKey::LeftOption | ModifierKey::RightOption | ModifierKey::AnyAlt => {
                    (m.alt, m.alt && !m.control && !m.shift && !m.platform)
                }
                ModifierKey::LeftCommand | ModifierKey::RightCommand | ModifierKey::AnySuper => {
                    (m.platform, m.platform && !m.control && !m.alt && !m.shift)
                }
            };
            let mode = trigger_from_setting(s.voice_trigger);
            let now = Instant::now();
            let action = self.tap.on_modifier(target_down, only_target, mode, now);
            self.apply_hotkey_action(action, window, cx);
            if mode == TriggerMode::HoldToTalk && target_down && only_target {
                self.hold_task = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(gitviber_voice::hotkey::HOLD_MIN_MS))
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        let s = Settings::get(cx);
                        if s.voice_enabled && window.is_window_active() {
                            let a = this
                                .tap
                                .tick_hold(trigger_from_setting(s.voice_trigger), Instant::now());
                            this.apply_hotkey_action(a, window, cx);
                        }
                    });
                }));
            } else if !target_down {
                self.hold_task = None;
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn drain_macos_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rx) = &self.monitor_rx else {
            return;
        };
        let events: Vec<LocalKeyEvent> = rx.try_iter().collect();
        let s = Settings::get(cx);
        if !s.voice_enabled || !window.is_window_active() {
            if !events.is_empty() {
                self.tap.reset();
            }
            return;
        }
        let Some(target) = modifier_from_setting(s.voice_modifier) else {
            return;
        };
        let mode = trigger_from_setting(s.voice_trigger);
        let now = Instant::now();
        for ev in events {
            match ev {
                LocalKeyEvent::OtherKeyOrClick => self.tap.cancel_chord(),
                LocalKeyEvent::Flags {
                    key_code,
                    device_flags,
                } => {
                    if let Some((down, only)) =
                        gitviber_voice::hotkey::macos::decode_flags(target, key_code, device_flags)
                    {
                        let action = self.tap.on_modifier(down, only, mode, now);
                        self.apply_hotkey_action(action, window, cx);
                    }
                }
            }
        }
        if mode == TriggerMode::HoldToTalk {
            let action = self.tap.tick_hold(mode, now);
            self.apply_hotkey_action(action, window, cx);
        }
    }

    fn apply_hotkey_action(
        &mut self,
        action: HotkeyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            HotkeyAction::None => {}
            HotkeyAction::Toggle => self.toggle(window, cx),
            HotkeyAction::StartHold => {
                if !self.is_active() {
                    self.start(window, cx);
                }
            }
            HotkeyAction::StopHold => {
                if matches!(
                    self.phase,
                    Phase::Connecting { .. } | Phase::Listening { .. }
                ) {
                    self.stop_and_commit(cx);
                }
            }
        }
    }

    /// Toggles voice dictation: starts recording when idle, stops & inserts when listening.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.phase {
            Phase::Connecting { .. } | Phase::Listening { .. } => self.stop_and_commit(cx),
            Phase::Finalizing { .. } => {}
            _ => self.start(window, cx),
        }
    }

    /// Starts a new dictation session after checking API key and microphone permission.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = Settings::get(cx).clone();
        if !s.voice_enabled {
            self.phase = Phase::Error {
                message: "Voice dictation is turned off. Enable it in Settings → Voice.".into(),
                open_settings: true,
            };
            cx.notify();
            return;
        }
        if mic_permission() == MicPermission::Denied {
            self.phase = Phase::Error {
                message: "Microphone access is denied. Allow GitViber in System Settings → Privacy → Microphone.".into(),
                open_settings: true,
            };
            cx.notify();
            return;
        }
        let dir = store::config_dir();
        let Some(api_key) = load_api_key(&dir) else {
            self.phase = Phase::Error {
                message: "Add your Gemini API key in Settings → Voice to start dictating.".into(),
                open_settings: true,
            };
            cx.notify();
            return;
        };

        let vocab: Vec<String> = s
            .voice_vocabulary
            .split([',', '\n'])
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        let opts = TranscribeOptions {
            api_key,
            model: match s.voice_model {
                VoiceModelSetting::GeminiLive => VoiceModel::GeminiLiveTranscribe,
                VoiceModelSetting::Gemini25Flash => VoiceModel::Gemini25Flash,
                VoiceModelSetting::Gemini25Pro => VoiceModel::Gemini25Pro,
            },
            style: match s.voice_style {
                VoiceStyleSetting::Smart => TranscriptionStyle::Smart,
                VoiceStyleSetting::Verbatim => TranscriptionStyle::Verbatim,
            },
            language: (!s.voice_language.trim().is_empty()).then(|| s.voice_language.clone()),
            custom_vocabulary: vocab,
        };
        let preferred_device = (!s.voice_device.trim().is_empty()).then(|| s.voice_device.clone());

        self.target = gitviber_terminal::voice_target(window, cx);
        self.session = Some(VoiceSession::start(
            opts,
            preferred_device,
            DEFAULT_MAX_DURATION,
        ));
        self.phase = Phase::Connecting {
            started: Instant::now(),
        };
        self.start_polling(window, cx);
        cx.notify();
    }

    pub fn stop_and_commit(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.stop_and_commit();
        }
        let (started, preview) = match &self.phase {
            Phase::Connecting { started } => (*started, String::new()),
            Phase::Listening {
                started,
                interim,
                transcript,
                ..
            } => {
                let mut combined = transcript.clone();
                if !interim.is_empty() {
                    if !combined.is_empty() {
                        combined.push(' ');
                    }
                    combined.push_str(interim);
                }
                (*started, combined)
            }
            _ => return,
        };
        self.phase = Phase::Finalizing { started, preview };
        cx.notify();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            session.cancel();
        }
        self.poll_task = None;
        self.phase = Phase::Idle;
        cx.notify();
    }

    fn start_polling(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let keep_going = this.update_in(cx, |this, window, cx| this.poll_once(window, cx));
                match keep_going {
                    Ok(true) => {}
                    _ => break,
                }
            }
        }));
    }

    fn poll_once(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let events = self
            .session
            .as_ref()
            .map(VoiceSession::poll_events)
            .unwrap_or_default();
        let mut changed = false;

        for ev in events {
            changed = true;
            match ev {
                VoiceEvent::Connecting => {}
                VoiceEvent::Listening => {
                    let started = match &self.phase {
                        Phase::Connecting { started } | Phase::Listening { started, .. } => {
                            *started
                        }
                        _ => Instant::now(),
                    };
                    self.phase = Phase::Listening {
                        started,
                        levels: [0.08; BAR_COUNT],
                        interim: String::new(),
                        transcript: String::new(),
                    };
                }
                VoiceEvent::Level(rms) => {
                    if let Phase::Listening { levels, .. } = &mut self.phase {
                        levels.rotate_left(1);
                        levels[BAR_COUNT - 1] = rms.clamp(0.08, 1.0);
                    }
                }
                VoiceEvent::Interim(text) => {
                    if let Phase::Listening { interim, .. } = &mut self.phase {
                        *interim = text;
                    }
                }
                VoiceEvent::Transcript(text) => {
                    if let Phase::Listening {
                        interim,
                        transcript,
                        ..
                    } = &mut self.phase
                    {
                        *transcript = text;
                        interim.clear();
                    }
                }
                VoiceEvent::Finalizing => {
                    if let Phase::Listening {
                        started,
                        interim,
                        transcript,
                        ..
                    } = &self.phase
                    {
                        let mut preview = transcript.clone();
                        if !interim.is_empty() {
                            if !preview.is_empty() {
                                preview.push(' ');
                            }
                            preview.push_str(interim);
                        }
                        self.phase = Phase::Finalizing {
                            started: *started,
                            preview,
                        };
                    }
                }
                VoiceEvent::Finished(raw_text) => {
                    self.session = None;
                    let clean = sanitize_for_terminal(&raw_text);
                    if clean.is_empty() {
                        self.phase = Phase::Idle;
                        cx.notify();
                        return false;
                    }
                    let auto_submit = Settings::get(cx).voice_auto_submit;
                    if gitviber_terminal::inject_dictated_text(
                        window,
                        self.target.as_ref(),
                        &clean,
                        auto_submit,
                        cx,
                    ) {
                        self.phase = Phase::Inserted {
                            preview: clean,
                            until: Instant::now() + Duration::from_millis(1200),
                        };
                    } else {
                        self.phase = Phase::TranscriptReady { text: clean };
                        cx.notify();
                        return false;
                    }
                }
                VoiceEvent::Cancelled => {
                    self.session = None;
                    self.phase = Phase::Idle;
                    cx.notify();
                    return false;
                }
                VoiceEvent::Error(message) => {
                    self.session = None;
                    let open_settings = message.contains("API key") || message.contains("401");
                    self.phase = Phase::Error {
                        message,
                        open_settings,
                    };
                    cx.notify();
                    return false;
                }
            }
        }

        // Update elapsed timer ticks while listening/connecting, or clear brief Inserted flash.
        match &self.phase {
            Phase::Connecting { .. } | Phase::Listening { .. } | Phase::Finalizing { .. } => {
                cx.notify();
                true
            }
            Phase::Inserted { until, .. } => {
                if Instant::now() >= *until {
                    self.phase = Phase::Idle;
                    cx.notify();
                    false
                } else {
                    if changed {
                        cx.notify();
                    }
                    true
                }
            }
            _ => {
                if changed {
                    cx.notify();
                }
                false
            }
        }
    }
}

/// Minimal microphone button for the bottom status bar (icon-only when idle; soft glowing dot +
/// live timer while dictating).
pub fn status_bar_button(voice: &Entity<VoiceOverlay>, cx: &App) -> Option<AnyElement> {
    let enabled = Settings::get(cx).voice_enabled;
    let state = voice.read(cx);
    let active = state.is_active();
    let elapsed = state.elapsed_secs();
    if !enabled && !active {
        return None;
    }
    let t = cx.app_theme().clone();
    let voice_click = voice.clone();
    Some(
        div()
            .id("status-voice")
            .debug_selector(|| "status-voice".into())
            .pressable(cx)
            .flex()
            .items_center()
            .gap(px(5.))
            .h(if active { px(18.) } else { px(20.) })
            .px(if active { px(7.) } else { px(6.) })
            .rounded(if active { px(999.) } else { px(4.) })
            .when(active, |d| {
                d.bg(t.destructive.opacity(0.15))
                    .text_color(t.destructive)
                    .hover(|s| s.bg(t.destructive.opacity(0.24)))
            })
            .when(!active, |d| {
                d.text_color(t.muted_foreground)
                    .hover(|s| s.bg(t.hover).text_color(t.foreground))
            })
            .when(active, |d| {
                let secs = elapsed.unwrap_or(0);
                d.child(div().w(px(6.)).h(px(6.)).rounded_full().bg(t.destructive))
                    .child(
                        div()
                            .font_family(t.fonts.code.clone())
                            .font_weight(t.medium())
                            .child(format!("{}:{:02}", secs / 60, secs % 60)),
                    )
            })
            .when(!active, |d| d.child(Icon::new(IconName::Mic).xsmall()))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(if active {
                    "Stop Voice Dictation"
                } else {
                    "Start Voice Dictation"
                })
                .build(window, cx)
            })
            .on_click(move |_, window, cx| {
                voice_click.update(cx, |v, cx| v.toggle(window, cx));
            })
            .into_any_element(),
    )
}

impl Render for VoiceOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.phase, Phase::Idle) {
            return div().into_any_element();
        }
        let t = cx.app_theme().clone();
        let reduce_motion = cx.reduce_motion();

        let (preview_text, pill_body): (Option<String>, AnyElement) = match &self.phase {
            Phase::Idle => return div().into_any_element(),
            Phase::Connecting { started } => (
                None,
                h_flex()
                    .items_center()
                    .gap_2p5()
                    .child(glow_dot(t.primary))
                    .child(
                        div()
                            .text_size(rems(0.78))
                            .font_weight(t.medium())
                            .text_color(t.foreground.opacity(0.92))
                            .child("Connecting…"),
                    )
                    .child(timer_label(*started, cx))
                    .child(capsule_divider(cx))
                    .child(cancel_circle(cx))
                    .into_any_element(),
            ),
            Phase::Listening {
                started,
                levels,
                interim,
                transcript,
            } => {
                let mut live = transcript.clone();
                if !interim.is_empty() {
                    if !live.is_empty() {
                        live.push(' ');
                    }
                    live.push_str(interim);
                }
                let preview = (!live.is_empty()).then_some(live);
                let bars = waveform_bars(levels, reduce_motion, cx);
                (
                    preview,
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(glow_dot(t.destructive))
                        .child(bars)
                        .child(timer_label(*started, cx))
                        .child(capsule_divider(cx))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .id("voice-stop-btn")
                                        .pressable(cx)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(26.))
                                        .h(px(26.))
                                        .rounded_full()
                                        .bg(t.primary)
                                        .hover(|s| s.bg(t.primary.opacity(0.88)))
                                        .text_color(t.primary_foreground)
                                        .child(Icon::new(IconName::Check).size(px(14.)))
                                        .tooltip(|window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                "Stop & insert text",
                                            )
                                            .build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.stop_and_commit(cx);
                                        })),
                                )
                                .child(cancel_circle(cx)),
                        )
                        .into_any_element(),
                )
            }
            Phase::Finalizing { started, preview } => (
                (!preview.is_empty()).then(|| preview.clone()),
                h_flex()
                    .items_center()
                    .gap_2p5()
                    .child(glow_dot(t.primary))
                    .child(
                        div()
                            .text_size(rems(0.78))
                            .font_weight(t.medium())
                            .text_color(t.foreground.opacity(0.92))
                            .child("Polishing…"),
                    )
                    .child(timer_label(*started, cx))
                    .child(capsule_divider(cx))
                    .child(cancel_circle(cx))
                    .into_any_element(),
            ),
            Phase::Inserted { preview, .. } => (
                None,
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(20.))
                            .h(px(20.))
                            .rounded_full()
                            .bg(t.added.opacity(0.18))
                            .child(Icon::new(IconName::Check).size(px(12.)).text_color(t.added)),
                    )
                    .child(
                        div()
                            .max_w(px(340.))
                            .truncate()
                            .text_size(rems(0.78))
                            .font_weight(t.medium())
                            .text_color(t.foreground)
                            .child(single_line(preview)),
                    )
                    .into_any_element(),
            ),
            Phase::TranscriptReady { text } => {
                let copy_text = text.clone();
                (
                    Some(text.clone()),
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .text_size(rems(0.78))
                                .text_color(t.muted_foreground)
                                .child("Transcript ready to copy"),
                        )
                        .child(
                            Button::new("voice-copy-btn")
                                .primary()
                                .xsmall()
                                .icon(IconName::ClipboardCopy)
                                .label("Copy")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                    this.phase = Phase::Idle;
                                    cx.notify();
                                })),
                        )
                        .child(cancel_circle(cx))
                        .into_any_element(),
                )
            }
            Phase::Error {
                message,
                open_settings,
            } => {
                let show_settings = *open_settings;
                (
                    None,
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(22.))
                                .h(px(22.))
                                .rounded_full()
                                .bg(t.destructive.opacity(0.16))
                                .child(
                                    Icon::new(IconName::MicOff)
                                        .size(px(12.))
                                        .text_color(t.destructive),
                                ),
                        )
                        .child(
                            div()
                                .max_w(px(360.))
                                .truncate()
                                .text_size(rems(0.78))
                                .text_color(t.foreground.opacity(0.92))
                                .child(message.clone()),
                        )
                        .when(show_settings, |d| {
                            d.child(
                                Button::new("voice-open-settings")
                                    .ghost()
                                    .xsmall()
                                    .label("Settings")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.phase = Phase::Idle;
                                        settings_window::open(Some(Section::Voice), cx);
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(cancel_circle(cx))
                        .into_any_element(),
                )
            }
        };

        // Non-focus-stealing, non-occluding Dynamic-Island floating capsule above the status bar.
        deferred(
            div()
                .id("voice-overlay-host")
                .absolute()
                .bottom(px(38.))
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .when_some(preview_text, |d, text| {
                    d.child(
                        h_flex()
                            .debug_selector(|| "voice-live-preview".into())
                            .items_center()
                            .gap_2()
                            .max_w(px(520.))
                            .px_3p5()
                            .py_2()
                            .rounded(px(14.))
                            .border_1()
                            .border_color(t.foreground.opacity(0.11))
                            .bg(t.elevated.opacity(0.95))
                            .shadow_xl()
                            .child(
                                Icon::new(IconName::Sparkles)
                                    .size(px(13.))
                                    .text_color(t.primary),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(0.8125))
                                    .text_color(t.foreground.opacity(0.95))
                                    .child(single_line(&text)),
                            ),
                    )
                })
                .child(
                    v_flex()
                        .id("voice-pill")
                        .debug_selector(|| "voice-pill".into())
                        .justify_center()
                        .h(px(42.))
                        .px(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(t.foreground.opacity(0.13))
                        .bg(t.elevated.opacity(0.98))
                        .shadow_xl()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(pill_body),
                ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

fn glow_dot(color: gpui_kit::Hsla) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(16.))
        .h(px(16.))
        .rounded_full()
        .bg(color.opacity(0.20))
        .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(color))
        .into_any_element()
}

fn capsule_divider(cx: &App) -> AnyElement {
    let t = cx.app_theme();
    div()
        .flex_none()
        .w(px(1.))
        .h(px(18.))
        .bg(t.foreground.opacity(0.10))
        .into_any_element()
}

fn timer_label(started: Instant, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    let secs = started.elapsed().as_secs();
    div()
        .flex_none()
        .font_family(t.fonts.code.clone())
        .text_size(px(12.))
        .font_weight(t.medium())
        .text_color(t.foreground.opacity(0.82))
        .child(format!("{}:{:02}", secs / 60, secs % 60))
        .into_any_element()
}

fn waveform_bars(levels: &[f32; BAR_COUNT], reduce_motion: bool, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    if reduce_motion {
        let cur = levels[BAR_COUNT - 1].clamp(0.1, 1.0);
        return div()
            .w(px(64.))
            .h(px(5.))
            .rounded_full()
            .bg(t.foreground.opacity(0.12))
            .overflow_hidden()
            .child(div().h_full().w(px(64. * cur)).bg(t.primary))
            .into_any_element();
    }
    // Center-weighted envelope so bars swell organically in the middle and taper at the ends.
    let mid = (BAR_COUNT as f32 - 1.0) / 2.0;
    h_flex()
        .items_center()
        .gap(px(2.5))
        .h(px(22.))
        .children(levels.iter().enumerate().map(|(i, &lvl)| {
            let dist = ((i as f32 - mid) / mid).abs();
            let envelope = 1.0 - 0.58 * dist * dist;
            let amp = (lvl * envelope).clamp(0.06, 1.0);
            let h = (3.5 + amp * 18.5).clamp(3.5, 22.0);
            div()
                .w(px(2.5))
                .h(px(h))
                .rounded_full()
                .bg(t.primary.opacity(0.40 + 0.60 * amp))
        }))
        .into_any_element()
}

fn cancel_circle(cx: &mut Context<VoiceOverlay>) -> AnyElement {
    let t = cx.app_theme();
    div()
        .id("voice-cancel-btn")
        .pressable(cx)
        .flex()
        .items_center()
        .justify_center()
        .w(px(26.))
        .h(px(26.))
        .rounded_full()
        .bg(t.hover.opacity(0.75))
        .hover(|s| s.bg(t.active).text_color(t.foreground))
        .text_color(t.muted_foreground)
        .child(Icon::new(IconName::X).size(px(13.)))
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("Cancel (Esc)").build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.cancel(cx);
        }))
        .into_any_element()
}

fn modifier_from_setting(setting: VoiceModifierSetting) -> Option<ModifierKey> {
    match setting {
        VoiceModifierSetting::LeftCommand => Some(ModifierKey::LeftCommand),
        VoiceModifierSetting::RightCommand => Some(ModifierKey::RightCommand),
        VoiceModifierSetting::LeftOption => Some(ModifierKey::LeftOption),
        VoiceModifierSetting::RightOption => Some(ModifierKey::RightOption),
        VoiceModifierSetting::Off => None,
    }
}

fn trigger_from_setting(setting: VoiceTriggerSetting) -> TriggerMode {
    match setting {
        VoiceTriggerSetting::TapToToggle => TriggerMode::TapToToggle,
        VoiceTriggerSetting::HoldToTalk => TriggerMode::HoldToTalk,
    }
}
