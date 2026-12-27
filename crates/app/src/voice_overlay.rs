//! Floating bottom Voice Dictation HUD (`deferred`, non-focus-stealing), cross-platform hotkey
//! coordination (macOS local `NSEvent` modifier monitor + Linux `ModifiersChanged`/chord), and
//! putting the text where the caret was: a text field, else the terminal.

#[cfg(target_os = "macos")]
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gitviber_ui::keymap::IS_MAC;
use gitviber_ui::memory::Live;
use gitviber_ui::settings::{VoiceModifierSetting, VoiceStyleSetting, VoiceTriggerSetting};
use gitviber_ui::widgets::{Keycaps, Pressable as _, field_name, focus_ring, single_line};
use gitviber_ui::{ActiveAppTheme as _, Settings, store};
#[cfg(target_os = "macos")]
use gitviber_voice::LocalKeyEvent;
use gitviber_voice::{
    DEFAULT_MAX_DURATION, HotkeyAction, MicPermission, ModifierKey, ModifierTapMachine,
    TranscribeOptions, TranscriptionStyle, TriggerMode, VoiceEvent, VoiceSession, load_api_key,
    mic_permission, sanitize_for_field, sanitize_for_terminal,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    AnyInputState, EditorState, InputState, SelectAll, TextareaState,
};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, HighlightStyle,
    InteractiveElement as _, IntoElement, ModifiersChangedEvent, MouseButton, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, Subscription,
    Task, WeakEntity, Window, canvas, deferred, div, fill, linear_color_stop, linear_gradient,
    point, prelude::FluentBuilder as _, px, rems, size,
};

use crate::settings_window::{self, Section};

const BAR_COUNT: usize = 16;
const WAVEFORM_WIDTH: f32 = 78.;
/// Body and secondary text: 12.5 and 11 px.
const BODY_REMS: f32 = 12.5 / 16.;
const SECONDARY_REMS: f32 = 11. / 16.;
/// The live preview's widest, and the most lines it shows: older words leave at the top.
const PREVIEW_WIDTH: f32 = 560.;
const PREVIEW_LINES: f32 = 3.;
/// 13 px text at a line height of 1.45.
const PREVIEW_TEXT_REMS: f32 = 13. / 16.;
const PREVIEW_LINE_REMS: f32 = PREVIEW_TEXT_REMS * 1.45;
/// Text longer than this takes the preview's full width, so it stops resizing as words arrive.
const PREVIEW_FILLS_AT: usize = 80;
/// The pill keeps this width while dictating, so it never moves as its words change.
const PILL_WIDTH: f32 = 460.;
/// Cancelling more speech than this can be taken back, for `UNDO_FOR`: the cancel key sits
/// beside the talk key, and one wrong tap must not lose minutes of it.
const UNDO_AFTER: Duration = Duration::from_secs(5);
const UNDO_FOR: Duration = Duration::from_secs(6);

/// Where a dictation's text goes, chosen as it starts.
enum Target {
    /// The terminal pane that was in front, if one was.
    Terminal(Option<WeakEntity<gitviber_terminal::TerminalPane>>),
    /// The text field that had the caret.
    Field(Field),
    /// A password field had the caret: the text is only offered to copy.
    Copy,
}

struct Field {
    input: WeakField,
    focus: FocusHandle,
    /// Its given name, or its placeholder when that is short enough to be one.
    name: SharedString,
}

enum WeakField {
    Input(WeakEntity<InputState>),
    Textarea(WeakEntity<TextareaState>),
    Editor(WeakEntity<EditorState>),
}

impl Field {
    /// Still there and on screen: text put anywhere else would be lost unseen.
    fn is_shown(&self, window: &Window) -> bool {
        let alive = match &self.input {
            WeakField::Input(weak) => weak.upgrade().is_some(),
            WeakField::Textarea(weak) => weak.upgrade().is_some(),
            WeakField::Editor(weak) => weak.upgrade().is_some(),
        };
        alive && window.is_action_available_in(&SelectAll, &self.focus)
    }
}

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
    /// Stopped, the words still on their way: the preview keeps its draft until the final
    /// text takes its place.
    Finalizing {
        started: Instant,
        /// How long was recorded.
        recorded: Duration,
        transcript: String,
        interim: String,
    },
    Inserted {
        preview: String,
        until: Instant,
    },
    /// A long dictation just cancelled: its session is held, to be finished by Undo.
    Cancelled {
        transcript: String,
        interim: String,
    },
    /// The dictation had no words: said briefly, so it doesn't just vanish.
    Silent {
        until: Instant,
    },
    TranscriptReady {
        text: String,
        /// Why it is offered when that isn't the target's doing: something broke off.
        warning: Option<String>,
    },
    /// A finished transcript just dismissed, held to be offered again by Undo.
    Dismissed {
        text: String,
        warning: Option<String>,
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
    target: Target,
    /// What had focus at the start, until the first poll looks for its text field again: one
    /// focused again just before (the command palette closing) hasn't been drawn yet.
    unsettled: Option<FocusHandle>,
    tap: ModifierTapMachine,
    cancel_tap: ModifierTapMachine,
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
    #[cfg(any(test, not(target_os = "macos")))]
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
            target: Target::Copy,
            unsettled: None,
            tap: ModifierTapMachine::new(),
            cancel_tap: ModifierTapMachine::new(),
            poll_task: None,
            #[cfg(target_os = "macos")]
            _monitor: None,
            #[cfg(target_os = "macos")]
            monitor_rx: None,
            #[cfg(target_os = "macos")]
            _monitor_task: None,
            #[cfg(any(test, not(target_os = "macos")))]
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
            let want = s.voice_enabled;
            // Tests feed `handle_local_events` themselves: AppKit monitors are main-thread only.
            if want && self._monitor.is_none() && !cfg!(test) {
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
                self.reset_taps();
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
    /// brief `Inserted`, `Cancelled` and "No speech heard" notes, so Vim/shell Escape keys are
    /// never swallowed right after dictation.
    pub fn is_cancellable(&self) -> bool {
        !matches!(
            self.phase,
            Phase::Idle
                | Phase::Inserted { .. }
                | Phase::Cancelled { .. }
                | Phase::Dismissed { .. }
                | Phase::Silent { .. }
        )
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

    /// Snapshot-only helper: `GITVIBER_SNAPSHOT_OPEN=voice[:finishing|ready|cancelled|error]`
    /// pictures the overlay with a long dictation.
    #[cfg(feature = "snapshot")]
    pub(crate) fn preview_for_snapshot(
        &mut self,
        state: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const SETTLED: &str = "Kenar çubuğundaki proje listesini yeniden düzenleyelim, klasörler \
            açılıp kapanabilsin ve üzerine gelince isimler hemen görünsün. Sonra oturumları \
            projelere göre grupla, bölünmüş ekranlarda büyütülmüş olan pencere öyle kalsın. \
            Ayrıca sesli yazdırmada en son söylediğim kelimeleri görebilmem lazım, uzun \
            cümlelerde baş tarafı kayıp gitsin.";
        const INTERIM: &str = "Bir de iptal tuşu ekle, sağ option'a basınca kayıt silinsin ve \
            metin hiçbir yere yazılmasın, ve sonra agent tarafındaki pencereyi de düzeltelim, \
            çünkü orada yazdığım metin terminale gidiyor";
        let started = Instant::now() - Duration::from_secs(14);
        self.aim(window, cx);
        match state {
            "ready" => {
                self.phase = Phase::TranscriptReady {
                    text: format!("{SETTLED}\n\n{INTERIM}."),
                    warning: None,
                };
            }
            "finishing" => {
                self.phase = Phase::Finalizing {
                    started,
                    recorded: Duration::from_secs(14),
                    transcript: SETTLED.into(),
                    interim: INTERIM.into(),
                };
            }
            "error" => {
                self.phase = Phase::Error {
                    message: "Microphone disconnected. Couldn't reach Gemini. Check your \
                        connection."
                        .into(),
                    open_settings: false,
                };
            }
            _ => {
                self.phase = Phase::Listening {
                    started,
                    levels: [
                        0.22, 0.35, 0.50, 0.72, 0.45, 0.88, 0.96, 0.65, 0.92, 0.80, 0.58, 0.74,
                        0.42, 0.30, 0.24, 0.18,
                    ],
                    interim: INTERIM.into(),
                    transcript: SETTLED.into(),
                };
                if state == "cancelled" {
                    self.cancel(cx);
                }
            }
        }
        cx.notify();
    }

    /// Takes down where the text will go: the focused text field, else the terminal in front.
    fn aim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.target = capture_target(window, cx);
        self.unsettled = window.focused(cx);
    }

    fn settle_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.unsettled.take()
            && matches!(self.target, Target::Terminal(_))
            && window.focused(cx) == Some(focus)
            && window.has_focused_input(cx)
        {
            self.target = capture_target(window, cx);
        }
    }

    /// The finished transcript, into the target; offered to copy when the target is gone. Text
    /// meant for a field never reaches the terminal. True when it went in.
    fn deliver(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let clean = sanitize_for_terminal(raw);
        if clean.is_empty() {
            self.phase = Phase::Silent {
                until: Instant::now() + Duration::from_millis(2500),
            };
            return true;
        }
        let inserted = match &self.target {
            Target::Terminal(pane) => {
                let auto_submit = Settings::get(cx).voice_auto_submit;
                gitviber_terminal::inject_dictated_text(
                    window,
                    pane.as_ref(),
                    &clean,
                    auto_submit,
                    cx,
                )
                .then(|| clean.clone())
            }
            Target::Field(field) => insert_into_field(field, raw, window, cx),
            Target::Copy => None,
        };
        let brief = inserted.is_some();
        match inserted {
            Some(text) => {
                self.phase = Phase::Inserted {
                    preview: text,
                    until: Instant::now() + Duration::from_millis(1200),
                };
            }
            None => self.offer(raw, None),
        }
        brief
    }

    /// The transcript for the user to copy.
    fn offer(&mut self, raw: &str, warning: Option<String>) {
        let text = match self.target {
            Target::Terminal(_) => sanitize_for_terminal(raw),
            Target::Field(_) | Target::Copy => sanitize_for_field(raw, true),
        };
        self.phase = Phase::TranscriptReady { text, warning };
    }

    /// The pill's word on where the text will go, and a sentence about it. "Copy" as soon as
    /// the target is gone.
    fn destination(&self, window: &mut Window, cx: &mut App) -> (SharedString, &'static str) {
        match &self.target {
            Target::Terminal(Some(pane))
                if gitviber_terminal::voice_target(window, cx).map(|p| p.entity_id())
                    == Some(pane.entity_id()) =>
            {
                let name = gitviber_terminal::voice_pane_name(window, cx)
                    .map_or_else(|| "Terminal".into(), SharedString::from);
                (name, "The text goes into the terminal")
            }
            Target::Field(field) if field.is_shown(window) => {
                (field.name.clone(), "The text goes in at the cursor")
            }
            _ => ("Copy".into(), "The text will be offered to copy"),
        }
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
        self.cancel_tap.cancel_chord();
    }

    /// A held key's release goes to whoever has focus now: stop here, or the mic stays on.
    pub fn window_blurred(&mut self, cx: &mut Context<Self>) {
        if self.tap.is_holding() {
            self.stop_and_commit(cx);
        }
        self.reset_taps();
    }

    fn reset_taps(&mut self) {
        self.tap.reset();
        self.cancel_tap.reset();
    }

    /// One transition of the cancel key: a clean tap drops an active dictation.
    fn cancel_key(&mut self, down: bool, only: bool, now: Instant, cx: &mut Context<Self>) {
        let action = self
            .cancel_tap
            .on_modifier(down, only, TriggerMode::TapToToggle, now);
        if action == HotkeyAction::Toggle && self.is_active() {
            self.cancel(cx);
        }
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
        self.handle_modifiers(&e.modifiers, window, cx);
    }

    #[cfg(any(test, not(target_os = "macos")))]
    fn handle_modifiers(
        &mut self,
        m: &gpui_kit::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = Settings::get(cx);
        if !s.voice_enabled || !window.is_window_active() {
            self.window_blurred(cx);
            return;
        }
        let trigger = modifier_from_setting(s.voice_modifier);
        let cancel = cancel_modifier(s.voice_modifier).and_then(modifier_from_setting);
        let mode = trigger_from_setting(s.voice_trigger);
        let now = Instant::now();
        if let Some(cancel) = cancel {
            let mut rest = *m;
            // Holding the talk key must not turn a tap of the cancel key into a chord.
            if let Some(held) = trigger
                && mode == TriggerMode::HoldToTalk
                && self.is_active()
            {
                if is_alt(held) {
                    rest.alt = false;
                } else {
                    rest.platform = false;
                }
            }
            let (down, only) = modifier_state(&rest, cancel);
            self.cancel_key(down, only, now, cx);
        }
        let Some(trigger) = trigger else {
            return;
        };
        let (target_down, only_target) = modifier_state(m, trigger);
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

    #[cfg(target_os = "macos")]
    fn drain_macos_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rx) = &self.monitor_rx else {
            return;
        };
        let events: Vec<LocalKeyEvent> = rx.try_iter().collect();
        self.handle_local_events(events, window, cx);
    }

    #[cfg(target_os = "macos")]
    fn handle_local_events(
        &mut self,
        events: Vec<LocalKeyEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gitviber_voice::hotkey::macos::{decode_flags, without};

        let s = Settings::get(cx);
        if !s.voice_enabled || !window.is_window_active() {
            if !events.is_empty() {
                self.window_blurred(cx);
            }
            return;
        }
        let trigger = modifier_from_setting(s.voice_modifier);
        let cancel = cancel_modifier(s.voice_modifier).and_then(modifier_from_setting);
        let mode = trigger_from_setting(s.voice_trigger);
        for ev in events {
            match ev {
                LocalKeyEvent::OtherKeyOrClick => self.note_other_input(),
                LocalKeyEvent::Flags {
                    key_code,
                    device_flags,
                    at,
                } => {
                    if let Some(cancel) = cancel {
                        // Holding the talk key must not turn a tap of the cancel key into a chord.
                        let flags = match trigger {
                            Some(held) if mode == TriggerMode::HoldToTalk && self.is_active() => {
                                without(device_flags, held)
                            }
                            _ => device_flags,
                        };
                        if let Some((down, only)) = decode_flags(cancel, key_code, flags) {
                            self.cancel_key(down, only, at, cx);
                        }
                    }
                    if let Some(trigger) = trigger
                        && let Some((down, only)) = decode_flags(trigger, key_code, device_flags)
                    {
                        let action = self.tap.on_modifier(down, only, mode, at);
                        self.apply_hotkey_action(action, window, cx);
                    }
                }
            }
        }
        if mode == TriggerMode::HoldToTalk {
            let action = self.tap.tick_hold(mode, Instant::now());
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
        // A cancelled dictation still waiting for Undo ends here.
        self.session = None;
        self.poll_task = None;
        let (opts, preferred_device) = match request_options(cx) {
            Ok(request) => request,
            Err((message, open_settings)) => {
                self.phase = Phase::Error {
                    message,
                    open_settings,
                };
                cx.notify();
                return;
            }
        };

        self.aim(window, cx);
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
        if self.finalize() {
            cx.notify();
        }
    }

    /// The preview as it is, under "Polishing…". False when nothing was being recorded.
    fn finalize(&mut self) -> bool {
        self.phase = match &mut self.phase {
            Phase::Connecting { started } => Phase::Finalizing {
                started: *started,
                recorded: started.elapsed(),
                transcript: String::new(),
                interim: String::new(),
            },
            Phase::Listening {
                started,
                interim,
                transcript,
                ..
            } => Phase::Finalizing {
                started: *started,
                recorded: started.elapsed(),
                transcript: std::mem::take(transcript),
                interim: std::mem::take(interim),
            },
            _ => return false,
        };
        true
    }

    /// A newer guess at the words not yet final.
    fn show_interim(&mut self, text: String) {
        if let Phase::Listening { interim, .. } | Phase::Finalizing { interim, .. } =
            &mut self.phase
        {
            *interim = text;
        }
    }

    /// The final text so far, in the draft's place.
    fn show_final(&mut self, text: String) {
        if let Phase::Listening {
            interim,
            transcript,
            ..
        }
        | Phase::Finalizing {
            interim,
            transcript,
            ..
        } = &mut self.phase
            && !text.is_empty()
        {
            *transcript = text;
            interim.clear();
        }
    }

    /// Cancels an active dictation, or dismisses what is shown. A long one, or a finished
    /// transcript not yet copied, is held for Undo.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Phase::TranscriptReady { text, warning } = &mut self.phase {
            let (text, warning) = (std::mem::take(text), warning.take());
            // Its recording is done with.
            self.discard(cx);
            self.phase = Phase::Dismissed { text, warning };
            self.expire_undo(cx);
            return;
        }
        let long = match &self.phase {
            Phase::Listening { started, .. } => started.elapsed() > UNDO_AFTER,
            Phase::Finalizing { recorded, .. } => *recorded > UNDO_AFTER,
            _ => false,
        };
        if long {
            self.hold(cx);
        } else {
            self.discard(cx);
        }
    }

    /// Stops the microphone and keeps the dictation for `UNDO_FOR`.
    fn hold(&mut self, cx: &mut Context<Self>) {
        self.finalize();
        let Phase::Finalizing {
            transcript,
            interim,
            ..
        } = &mut self.phase
        else {
            return;
        };
        let (transcript, interim) = (std::mem::take(transcript), std::mem::take(interim));
        if let Some(session) = &self.session {
            session.hold();
        }
        self.phase = Phase::Cancelled {
            transcript,
            interim,
        };
        // In the polling's place: what the session says waits for Undo.
        self.expire_undo(cx);
    }

    /// Lets what is held for Undo go after `UNDO_FOR`.
    fn expire_undo(&mut self, cx: &mut Context<Self>) {
        self.poll_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = this.update(cx, |this, cx| {
                if matches!(
                    this.phase,
                    Phase::Cancelled { .. } | Phase::Dismissed { .. }
                ) {
                    this.discard(cx);
                }
            });
        }));
        cx.notify();
    }

    /// Drops the dictation and its audio.
    fn discard(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            session.cancel();
        }
        self.poll_task = None;
        self.phase = Phase::Idle;
        cx.notify();
    }

    /// Finishes a cancelled dictation as if Stop had been pressed, into the same target.
    fn undo_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Phase::Dismissed { text, warning } = &mut self.phase {
            let (text, warning) = (std::mem::take(text), warning.take());
            self.poll_task = None;
            self.phase = Phase::TranscriptReady { text, warning };
            cx.notify();
            return;
        }
        let Phase::Cancelled {
            transcript,
            interim,
        } = &mut self.phase
        else {
            return;
        };
        let (transcript, interim) = (std::mem::take(transcript), std::mem::take(interim));
        if let Some(session) = &self.session {
            session.resume();
        }
        self.phase = Phase::Finalizing {
            started: Instant::now(),
            // Long enough that cancelling it again can be undone too.
            recorded: UNDO_AFTER * 2,
            transcript,
            interim,
        };
        self.start_polling(window, cx);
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
        self.settle_target(window, cx);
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
                VoiceEvent::Interim(text) => self.show_interim(text),
                VoiceEvent::Transcript(text) => self.show_final(text),
                VoiceEvent::Finalizing => {
                    // Stopped by the recorder itself: the length cap or a lost microphone.
                    if matches!(self.phase, Phase::Listening { .. }) {
                        self.finalize();
                    }
                }
                VoiceEvent::Finished(raw_text) => {
                    self.session = None;
                    if !self.deliver(&raw_text, window, cx) {
                        cx.notify();
                        return false;
                    }
                }
                VoiceEvent::Salvaged { text, warning } => {
                    self.session = None;
                    self.offer(&text, Some(warning));
                    cx.notify();
                    return false;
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
            Phase::Inserted { until, .. } | Phase::Silent { until } => {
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.phase, Phase::Idle) {
            return div().into_any_element();
        }
        // Notices stack in the bottom right corner: the pill and its words keep left of them.
        let notices = if window.notifications(cx).is_empty() {
            px(0.)
        } else {
            let n = &cx.theme().notification;
            n.width + n.margins.right + px(8.)
        };
        let t = cx.app_theme().clone();
        let reduce_motion = cx.reduce_motion();
        let room = window.viewport_size().width - notices - t.scaled(48.);
        let width = t.scaled(PREVIEW_WIDTH).min(room);
        let cancel_key = cancel_modifier(Settings::get(cx).voice_modifier);
        // Where the text will go matters only while it is on its way.
        let target = self.is_active().then(|| self.destination(window, cx));

        let (preview, pill_body): (Option<AnyElement>, AnyElement) = match &self.phase {
            Phase::Idle => return div().into_any_element(),
            Phase::Connecting { started } => (
                None,
                active_row()
                    .child(glow_dot(t.muted_foreground, cx))
                    .child(status_word("Connecting…", cx))
                    .child(timer_label(*started, cx))
                    .children(target.map(|to| destination_label(to, cx)))
                    .child(cancel_button(cancel_key, cx))
                    .into_any_element(),
            ),
            Phase::Listening {
                started,
                levels,
                interim,
                transcript,
            } => (
                (!transcript.is_empty() || !interim.is_empty())
                    .then(|| live_preview(transcript, interim, true, width, cx)),
                active_row()
                    .child(glow_dot(t.destructive, cx))
                    .child(waveform_bars(levels, reduce_motion, cx))
                    .child(timer_label(*started, cx))
                    .children(target.map(|to| destination_label(to, cx)))
                    .child(stop_button(cx))
                    .child(cancel_button(cancel_key, cx))
                    .into_any_element(),
            ),
            Phase::Finalizing {
                started,
                transcript,
                interim,
                ..
            } => (
                (!transcript.is_empty() || !interim.is_empty())
                    .then(|| live_preview(transcript, interim, false, width, cx)),
                active_row()
                    .child(glow_dot(t.muted_foreground, cx))
                    .child(status_word("Polishing…", cx))
                    .child(timer_label(*started, cx))
                    .children(target.map(|to| destination_label(to, cx)))
                    .child(cancel_button(cancel_key, cx))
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
                            .size(t.scaled(20.))
                            .rounded_full()
                            .bg(t.added.opacity(0.18))
                            .child(
                                Icon::new(IconName::Check)
                                    .size(t.scaled(12.))
                                    .text_color(t.added),
                            ),
                    )
                    .child(
                        div()
                            .max_w(t.scaled(340.))
                            .truncate()
                            .text_size(rems(BODY_REMS))
                            .text_color(t.foreground)
                            .child(tail(&single_line(preview), 40)),
                    )
                    .into_any_element(),
            ),
            Phase::Silent { .. } => (
                None,
                div()
                    .debug_selector(|| "voice-silent".into())
                    .text_size(rems(BODY_REMS))
                    .text_color(t.muted_foreground)
                    .child("No speech heard")
                    .into_any_element(),
            ),
            Phase::Cancelled { .. } | Phase::Dismissed { .. } => (
                None,
                h_flex()
                    .items_center()
                    .gap_2()
                    .text_size(rems(BODY_REMS))
                    .text_color(t.muted_foreground)
                    .child(if matches!(self.phase, Phase::Cancelled { .. }) {
                        "Cancelled"
                    } else {
                        "Dismissed"
                    })
                    .child("·")
                    .child(
                        Button::new("voice-undo")
                            .ghost()
                            .xsmall()
                            .label("Undo")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.undo_cancel(window, cx);
                            })),
                    )
                    .into_any_element(),
            ),
            Phase::TranscriptReady { text, warning } => {
                let copy_text = text.clone();
                (
                    Some(whole_transcript(text, width, cx)),
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .max_w(width - t.scaled(140.))
                                .line_clamp(2)
                                .text_size(rems(BODY_REMS))
                                .text_color(if warning.is_some() {
                                    t.modified
                                } else {
                                    t.muted_foreground
                                })
                                .child(
                                    warning
                                        .clone()
                                        .unwrap_or_else(|| "Transcript ready to copy".into()),
                                ),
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
                        .child(dismiss_button(cx))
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
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(t.scaled(22.))
                                .rounded_full()
                                .bg(t.destructive.opacity(0.16))
                                .child(
                                    Icon::new(IconName::MicOff)
                                        .size(t.scaled(12.))
                                        .text_color(t.destructive),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "voice-error".into())
                                .max_w((width - t.scaled(220.)).min(t.scaled(300.)))
                                .text_size(rems(BODY_REMS))
                                .line_height(rems(BODY_REMS * 1.35))
                                .text_color(t.foreground)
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
                        .child(dismiss_button(cx))
                        .into_any_element(),
                )
            }
        };

        let active = self.is_active();
        // Non-focus-stealing floating capsule above the status bar. Bottom-anchored: the preview
        // grows upward and the pill stays put.
        deferred(
            div()
                .id("voice-overlay-host")
                .absolute()
                .bottom(t.scaled(38.))
                .left_0()
                .right(notices)
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .children(preview)
                .child(
                    // A native web view draws over everything, and only hides where something
                    // takes the pointer on its 64 px grid: taller than the pill, for that.
                    div()
                        .relative()
                        .child(
                            div()
                                .absolute()
                                .top(-t.scaled(14.))
                                .bottom(-t.scaled(14.))
                                .left_0()
                                .right_0()
                                .occlude(),
                        )
                        .child(
                            v_flex()
                                .id("voice-pill")
                                .debug_selector(|| "voice-pill".into())
                                .justify_center()
                                // Two lines of an error grow it; nothing else does.
                                .min_h(t.scaled(42.))
                                .py(t.scaled(4.))
                                .when(active, |d| d.w(t.scaled(PILL_WIDTH).min(room)))
                                .px(t.scaled(14.))
                                .rounded(t.scaled(21.))
                                .border_1()
                                .border_color(t.foreground.opacity(0.13))
                                .bg(t.elevated.opacity(0.98))
                                .shadow_xl()
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(pill_body),
                        ),
                ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

/// The pill's row while dictating.
fn active_row() -> gpui_kit::Div {
    h_flex().w_full().items_center().gap_3()
}

/// The word in the waveform's place when nothing is being recorded, as wide as it.
fn status_word(word: &'static str, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    div()
        .flex_none()
        .w(t.scaled(WAVEFORM_WIDTH))
        .text_size(rems(BODY_REMS))
        .text_color(t.foreground)
        .child(word)
        .into_any_element()
}

/// The bubble above the pill, as wide as `text` needs up to `width`.
fn bubble(text: &str, width: gpui_kit::Pixels, cx: &App) -> gpui_kit::Div {
    let t = cx.app_theme();
    div()
        .debug_selector(|| "voice-live-preview".into())
        .map(|d| {
            if text.chars().count() > PREVIEW_FILLS_AT {
                d.w(width)
            } else {
                d.max_w(width)
            }
        })
        .flex()
        .flex_col()
        .px_4()
        .py_2()
        .rounded(t.scaled(9.))
        .border_1()
        .border_color(t.foreground.opacity(0.11))
        .bg(t.elevated)
        .shadow_xl()
        .text_size(rems(PREVIEW_TEXT_REMS))
        .line_height(rems(PREVIEW_LINE_REMS))
        .text_color(t.foreground)
        // A browser page under it makes room, and the wheel stays here.
        .occlude()
}

/// The newest words, wrapped to `PREVIEW_LINES` lines and held at the end, the unsettled ones
/// lighter. Older words fade out at the top.
fn live_preview(
    settled: &str,
    interim: &str,
    listening: bool,
    width: gpui_kit::Pixels,
    cx: &App,
) -> AnyElement {
    let t = cx.app_theme();
    let mut text = settled.replace(['\n', '\r'], " ");
    if !text.is_empty() && !interim.is_empty() {
        text.push(' ');
    }
    let from = text.len();
    text.push_str(&interim.replace(['\n', '\r'], " "));
    if listening {
        text.push('▏');
    }
    let live = HighlightStyle {
        color: Some(t.foreground.opacity(0.65)),
        ..Default::default()
    };
    let highlights = (from < text.len()).then_some((from..text.len(), live));
    let under = t.elevated;
    // Over the text's own box: only text taller than the lines shown has anything to fade.
    let fade = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let line = rems(PREVIEW_LINE_REMS).to_pixels(window.rem_size());
            let shown = line * PREVIEW_LINES;
            if bounds.size.height <= shown + px(2.) {
                return;
            }
            let top = point(bounds.left(), bounds.bottom() - shown);
            window.paint_quad(fill(
                gpui_kit::Bounds::new(top, size(bounds.size.width, line)),
                linear_gradient(
                    180.,
                    linear_color_stop(under, 0.),
                    linear_color_stop(under.opacity(0.), 1.),
                ),
            ));
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    bubble(&text, width, cx)
        .child(
            div()
                .debug_selector(|| "voice-preview-clip".into())
                .flex()
                .flex_col()
                // What doesn't fit leaves at the top.
                .justify_end()
                .overflow_hidden()
                .max_h(rems(PREVIEW_LINE_REMS * PREVIEW_LINES))
                .child(
                    div()
                        .debug_selector(|| "voice-preview-text".into())
                        .relative()
                        .flex_none()
                        .child(StyledText::new(text).with_highlights(highlights))
                        .child(fade),
                ),
        )
        .into_any_element()
}

/// All of a transcript that is waiting to be copied, scrolling when it is long.
fn whole_transcript(text: &str, width: gpui_kit::Pixels, cx: &App) -> AnyElement {
    bubble(text, width, cx)
        .child(
            div()
                .id("voice-transcript")
                .debug_selector(|| "voice-transcript".into())
                .max_h(rems(PREVIEW_LINE_REMS * 8.))
                .overflow_y_scroll()
                .child(text.to_string()),
        )
        .into_any_element()
}

/// The last `max` characters of a line.
fn tail(line: &str, max: usize) -> String {
    match line.char_indices().rev().nth(max) {
        Some((at, c)) => format!("…{}", &line[at + c.len_utf8()..]),
        None => line.to_string(),
    }
}

fn destination_label((name, hint): (SharedString, &'static str), cx: &App) -> AnyElement {
    let t = cx.app_theme();
    h_flex()
        .id("voice-destination")
        .debug_selector(|| "voice-destination".into())
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_1()
        .text_size(rems(BODY_REMS))
        .text_color(t.muted_foreground)
        .child("→")
        .child(
            div()
                .max_w(t.scaled(140.))
                .truncate()
                .text_color(t.foreground)
                .child(name),
        )
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint).build(window, cx)
        })
        .into_any_element()
}

fn glow_dot(color: gpui_kit::Hsla, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(t.scaled(16.))
        .rounded_full()
        .bg(color.opacity(0.20))
        .child(div().size(t.scaled(8.)).rounded_full().bg(color))
        .into_any_element()
}

fn timer_label(started: Instant, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    let secs = started.elapsed().as_secs();
    div()
        .flex_none()
        .font_family(t.fonts.code.clone())
        .text_size(rems(SECONDARY_REMS))
        .text_color(t.muted_foreground)
        .child(format!("{}:{:02}", secs / 60, secs % 60))
        .into_any_element()
}

fn waveform_bars(levels: &[f32; BAR_COUNT], reduce_motion: bool, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    if reduce_motion {
        let cur = levels[BAR_COUNT - 1].clamp(0.1, 1.0);
        return div()
            .flex_none()
            .w(t.scaled(WAVEFORM_WIDTH))
            .h(t.scaled(5.))
            .rounded_full()
            .bg(t.foreground.opacity(0.12))
            .overflow_hidden()
            .child(
                div()
                    .h_full()
                    .w(t.scaled(WAVEFORM_WIDTH * cur))
                    .bg(t.foreground.opacity(0.7)),
            )
            .into_any_element();
    }
    // Center-weighted envelope so bars swell organically in the middle and taper at the ends.
    let mid = (BAR_COUNT as f32 - 1.0) / 2.0;
    h_flex()
        .flex_none()
        .items_center()
        .justify_between()
        .w(t.scaled(WAVEFORM_WIDTH))
        .h(t.scaled(22.))
        .children(levels.iter().enumerate().map(|(i, &lvl)| {
            let dist = ((i as f32 - mid) / mid).abs();
            let envelope = 1.0 - 0.58 * dist * dist;
            let amp = (lvl * envelope).clamp(0.06, 1.0);
            div()
                .w(t.scaled(2.5))
                .h(t.scaled((3.5 + amp * 18.5).clamp(3.5, 22.0)))
                .rounded_full()
                .bg(t.foreground.opacity(0.30 + 0.55 * amp))
        }))
        .into_any_element()
}

fn stop_button(cx: &mut Context<VoiceOverlay>) -> AnyElement {
    let t = cx.app_theme().clone();
    // The keys' ring in the button's own blue wouldn't show on it.
    let ring = focus_ring(t.primary_foreground);
    div()
        .id("voice-stop-btn")
        .pressable(cx)
        .focus_visible(move |s| s.shadow(ring))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(t.scaled(26.))
        .rounded_full()
        .bg(t.primary)
        .hover(|s| s.bg(t.primary.opacity(0.88)))
        .text_color(t.primary_foreground)
        .child(Icon::new(IconName::Check).size(t.scaled(14.)))
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("Stop & insert text").build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.stop_and_commit(cx);
        }))
        .into_any_element()
}

/// "Cancel", with the key that does the same on its cap.
fn cancel_button(key: Option<VoiceModifierSetting>, cx: &mut Context<VoiceOverlay>) -> AnyElement {
    let t = cx.app_theme().clone();
    let (cap, hint): (&str, SharedString) = match key.and_then(modifier_label) {
        Some(name) => (
            // The symbol alone on the cap; the side is in the tooltip.
            name.rsplit(' ').next().unwrap_or(name),
            format!(
                "Cancel (tap {}, or Esc)",
                name.replace("Right", "right").replace("Left", "left")
            )
            .into(),
        ),
        None => ("esc", "Cancel (Esc)".into()),
    };
    h_flex()
        .id("voice-cancel-btn")
        .debug_selector(|| "voice-cancel".into())
        .pressable(cx)
        .flex_none()
        .items_center()
        .gap_1()
        .h(t.scaled(26.))
        .px(t.scaled(8.))
        .rounded(t.scaled(6.))
        .hover(|s| s.bg(t.hover))
        .text_size(rems(BODY_REMS))
        .text_color(t.muted_foreground)
        .child("Cancel")
        .child(Keycaps::keys([cap.to_string()]).compact())
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.cancel(cx);
        }))
        .into_any_element()
}

/// The ✕ on a result or an error.
fn dismiss_button(cx: &mut Context<VoiceOverlay>) -> AnyElement {
    let t = cx.app_theme().clone();
    div()
        .id("voice-dismiss-btn")
        .pressable(cx)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(t.scaled(26.))
        .rounded_full()
        .bg(t.hover.opacity(0.75))
        .hover(|s| s.bg(t.active).text_color(t.foreground))
        .text_color(t.muted_foreground)
        .child(Icon::new(IconName::X).size(t.scaled(13.)))
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("Dismiss (Esc)").build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.cancel(cx);
        }))
        .into_any_element()
}

/// The request to make from the settings, or why none can be made and whether Settings helps.
fn request_options(cx: &App) -> Result<(TranscribeOptions, Option<String>), (String, bool)> {
    let s = Settings::get(cx);
    if !s.voice_enabled {
        return Err((
            "Voice dictation is turned off. Enable it in Settings → Voice.".into(),
            true,
        ));
    }
    if mic_permission() == MicPermission::Denied {
        return Err((
            "Microphone access is denied. Allow GitViber in System Settings → Privacy → Microphone."
                .into(),
            true,
        ));
    }
    let Some(api_key) = load_api_key(&store::config_dir()) else {
        return Err((
            "Add your Gemini API key in Settings → Voice to start dictating.".into(),
            true,
        ));
    };
    let vocabulary = s
        .voice_vocabulary
        .split([',', '\n'])
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    let opts = TranscribeOptions {
        api_key,
        style: match s.voice_style {
            VoiceStyleSetting::Smart => TranscriptionStyle::Smart,
            VoiceStyleSetting::Verbatim => TranscriptionStyle::Verbatim,
        },
        language: (!s.voice_language.trim().is_empty()).then(|| s.voice_language.clone()),
        custom_vocabulary: vocabulary,
    };
    let device = (!s.voice_device.trim().is_empty()).then(|| s.voice_device.clone());
    Ok((opts, device))
}

/// A voice modifier's name on this system; None when Off. Linux tells no sides apart.
pub(crate) fn modifier_label(setting: VoiceModifierSetting) -> Option<&'static str> {
    use VoiceModifierSetting as Key;
    Some(match (IS_MAC, setting) {
        (_, Key::Off) => return None,
        (true, Key::LeftCommand) => "Left ⌘",
        (true, Key::RightCommand) => "Right ⌘",
        (true, Key::LeftOption) => "Left ⌥",
        (true, Key::RightOption) => "Right ⌥",
        (false, Key::LeftOption | Key::RightOption) => "Alt",
        (false, Key::LeftCommand | Key::RightCommand) => "Super",
    })
}

/// The key a clean tap of cancels with: right Option, or the left one when the right one talks.
/// Linux can't tell the two apart, so it has none when Alt talks.
pub(crate) fn cancel_modifier(trigger: VoiceModifierSetting) -> Option<VoiceModifierSetting> {
    use VoiceModifierSetting as Key;
    match trigger {
        Key::LeftOption | Key::RightOption if !IS_MAC => None,
        Key::RightOption => Some(Key::LeftOption),
        _ => Some(Key::RightOption),
    }
}

fn capture_target(window: &mut Window, cx: &mut App) -> Target {
    let Some(input) = window.focused_input(cx) else {
        return Target::Terminal(gitviber_terminal::voice_target(window, cx));
    };
    macro_rules! look {
        ($state:expr, $kind:ident) => {
            (
                WeakField::$kind($state.downgrade()),
                $state.read(cx).presentation(),
            )
        };
    }
    let (weak, shown) = match &input {
        AnyInputState::Input(state) => look!(state, Input),
        AnyInputState::Textarea(state) => look!(state, Textarea),
        AnyInputState::Editor(state) => look!(state, Editor),
        AnyInputState::Otp(_) => return Target::Copy,
    };
    if shown.is_masked() {
        return Target::Copy;
    }
    // A read-only view is no place to type: dictation goes on to the terminal.
    if !shown.is_editable() {
        return Target::Terminal(gitviber_terminal::voice_target(window, cx));
    }
    let id = match &weak {
        WeakField::Input(weak) => weak.entity_id(),
        WeakField::Textarea(weak) => weak.entity_id(),
        WeakField::Editor(weak) => weak.entity_id(),
    };
    let placeholder = shown.placeholder();
    let name = field_name(id, cx).unwrap_or_else(|| {
        if matches!(weak, WeakField::Editor(_)) {
            "Editor".into()
        } else if placeholder.is_empty() || placeholder.chars().count() > 24 {
            "Text field".into()
        } else {
            placeholder.clone()
        }
    });
    Target::Field(Field {
        input: weak,
        focus: input.focus_handle(cx),
        name,
    })
}

/// Puts `raw` at the field's caret, over its selection, as one undo step. None when the field is
/// gone, off screen or won't take it.
fn insert_into_field(
    field: &Field,
    raw: &str,
    window: &mut Window,
    cx: &mut App,
) -> Option<String> {
    if !field.is_shown(window) {
        return None;
    }
    macro_rules! insert {
        ($weak:expr) => {
            $weak.upgrade()?.update(cx, |state, cx| {
                let shown = state.presentation();
                if shown.is_masked() || !shown.is_editable() {
                    return None;
                }
                let value = state.value();
                let over = state.selected_range();
                let before = value.get(..over.start).unwrap_or("");
                let text = spaced(before, sanitize_for_field(raw, shown.is_multi_line()));
                state.replace(text.clone(), window, cx);
                // A number or pattern field may refuse the words: they must not vanish.
                let took = state.value() != value || value.get(over) == Some(text.as_str());
                took.then_some(text)
            })
        };
    }
    match &field.input {
        WeakField::Input(weak) => insert!(weak),
        WeakField::Textarea(weak) => insert!(weak),
        WeakField::Editor(weak) => insert!(weak),
    }
}

/// `text` to go after `before`, with a space when the two would run together.
fn spaced(before: &str, text: String) -> String {
    let runs_on = before
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || ".,;:!?)".contains(c));
    if runs_on && text.starts_with(char::is_alphanumeric) {
        format!(" {text}")
    } else {
        text
    }
}

#[cfg(any(test, not(target_os = "macos")))]
fn is_alt(key: ModifierKey) -> bool {
    matches!(
        key,
        ModifierKey::LeftOption | ModifierKey::RightOption | ModifierKey::AnyAlt
    )
}

/// Whether `key` is down in `m`, and whether it is the only modifier held.
#[cfg(any(test, not(target_os = "macos")))]
fn modifier_state(m: &gpui_kit::Modifiers, key: ModifierKey) -> (bool, bool) {
    if is_alt(key) {
        (m.alt, m.alt && !m.control && !m.shift && !m.platform)
    } else {
        (m.platform, m.platform && !m.control && !m.alt && !m.shift)
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::input::{Input, Textarea, Undo};
    use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};

    struct Host {
        voice: Entity<VoiceOverlay>,
        field: Entity<InputState>,
        body: Entity<TextareaState>,
        secret: Entity<InputState>,
        show_field: bool,
        /// Windows hold their workspace weakly.
        workspace: Option<Entity<gitviber_ui::Workspace>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .when(self.show_field, |d| d.child(Input::new(&self.field)))
                .child(Textarea::new(&self.body))
                .child(Input::new(&self.secret))
                .child(self.voice.clone())
        }
    }

    /// A window with the overlay, three fields and a terminal pane on screen behind them.
    fn open(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        let config = gitviber_ui::test_support::config_dir("voice-overlay");
        // SAFETY: nextest gives each test its own process; set before any thread starts.
        unsafe { std::env::set_var("HOME", &config) };
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            gitviber_terminal::init(cx);
            Settings::update(cx, |s| s.voice_enabled = true);
        });
        let mut host = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Host {
                voice: cx.new(|cx| VoiceOverlay::new(window, cx)),
                field: cx.new(|cx| InputState::new(window, cx).placeholder("Summary")),
                body: cx.new(|cx| TextareaState::new(window, cx).placeholder("Description")),
                secret: cx.new(|cx| InputState::new(window, cx).masked(true)),
                show_field: true,
                workspace: None,
            });
            host = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let host = host.unwrap();
        cx.update(|window, cx| {
            window.activate_window();
            let ws = cx.new(gitviber_ui::Workspace::new);
            gitviber_ui::Workspace::register_window(&ws, window, cx);
            host.update(cx, |h, _| h.workspace = Some(ws));
            let panel = gitviber_terminal::window_panel(window, cx, true).unwrap();
            panel.update(cx, |p, cx| p.new_terminal(window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                gitviber_terminal::voice_target(window, cx).is_some(),
                "a terminal to steal the text"
            );
        });
        (host, cx)
    }

    fn voice(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<VoiceOverlay> {
        host.read_with(cx, |h, _| h.voice.clone())
    }

    fn aim(voice: &Entity<VoiceOverlay>, cx: &mut VisualTestContext) -> SharedString {
        voice.update_in(cx, |v, window, cx| {
            v.aim(window, cx);
            v.destination(window, cx).0
        })
    }

    fn destination(voice: &Entity<VoiceOverlay>, cx: &mut VisualTestContext) -> SharedString {
        voice.update_in(cx, |v, window, cx| v.destination(window, cx).0)
    }

    fn say(voice: &Entity<VoiceOverlay>, raw: &str, cx: &mut VisualTestContext) {
        voice.update_in(cx, |v, window, cx| {
            v.deliver(raw, window, cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn offered(voice: &Entity<VoiceOverlay>, cx: &mut VisualTestContext) -> Option<String> {
        voice.read_with(cx, |v, _| match &v.phase {
            Phase::TranscriptReady { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    fn listen(
        voice: &Entity<VoiceOverlay>,
        settled: &str,
        interim: &str,
        cx: &mut VisualTestContext,
    ) {
        voice.update(cx, |v, cx| {
            v.phase = Phase::Listening {
                started: Instant::now(),
                levels: [0.3; BAR_COUNT],
                interim: interim.into(),
                transcript: settled.into(),
            };
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn text_goes_to_the_focused_field_at_its_caret_as_one_undo_step(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let (field, body) = host.read_with(cx, |h, _| (h.field.clone(), h.body.clone()));
        cx.update(|window, cx| {
            body.update(cx, |b, cx| {
                b.focus(window, cx);
                b.insert("fix bug", window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(aim(&v, cx), "Description");

        // Focus leaves while the words are still on their way.
        cx.update(|window, cx| field.update(cx, |f, cx| f.focus(window, cx)));
        cx.run_until_parked();
        say(&v, "and add\ntests", cx);
        let value = |cx: &mut VisualTestContext| body.read_with(cx, |b, _| b.value().to_string());
        assert_eq!(value(cx), "fix bug and add\ntests");
        assert!(offered(&v, cx).is_none());

        cx.update(|window, cx| body.update(cx, |b, cx| b.focus(window, cx)));
        cx.run_until_parked();
        cx.dispatch_action(Undo);
        assert_eq!(value(cx), "fix bug");

        // Over a selection, and on one line.
        cx.update(|window, cx| {
            field.update(cx, |f, cx| {
                f.focus(window, cx);
                f.insert("old words", window, cx);
                f.set_selected_range(0..3, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(aim(&v, cx), "Summary");
        say(&v, "New\ntwo", cx);
        assert_eq!(
            field.read_with(cx, |f, _| f.value().to_string()),
            "New two words"
        );
    }

    #[gpui_kit::test]
    fn a_field_that_left_the_screen_offers_a_copy(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let field = host.read_with(cx, |h, _| h.field.clone());
        cx.update(|window, cx| field.update(cx, |f, cx| f.focus(window, cx)));
        cx.run_until_parked();
        assert_eq!(aim(&v, cx), "Summary");
        host.update(cx, |h, cx| {
            h.show_field = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(destination(&v, cx), "Copy", "said at once");
        say(&v, "Merhaba", cx);
        assert_eq!(offered(&v, cx).as_deref(), Some("Merhaba"));
        assert_eq!(field.read_with(cx, |f, _| f.value().to_string()), "");

        // Dropped altogether.
        let gone = cx.update(|window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx));
            Field {
                input: WeakField::Input(input.downgrade()),
                focus: cx.focus_handle(),
                name: "Gone".into(),
            }
        });
        cx.run_until_parked();
        v.update(cx, |v, _| v.target = Target::Field(gone));
        say(&v, "Dünya", cx);
        assert_eq!(offered(&v, cx).as_deref(), Some("Dünya"));
    }

    #[gpui_kit::test]
    fn a_field_that_refuses_the_words_offers_a_copy(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let digits = cx.update(|window, cx| {
            cx.new(|cx| InputState::new(window, cx).validate(|t, _| t.parse::<u32>().is_ok()))
        });
        host.update(cx, |h, cx| {
            h.field = digits.clone();
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| digits.update(cx, |d, cx| d.focus(window, cx)));
        cx.run_until_parked();
        aim(&v, cx);
        say(&v, "kırk iki", cx);
        assert_eq!(offered(&v, cx).as_deref(), Some("kırk iki"));
        assert_eq!(digits.read_with(cx, |d, _| d.value().to_string()), "");
    }

    #[gpui_kit::test]
    fn a_password_field_is_never_typed_into(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let secret = host.read_with(cx, |h, _| h.secret.clone());
        cx.update(|window, cx| secret.update(cx, |s, cx| s.focus(window, cx)));
        cx.run_until_parked();
        assert_eq!(aim(&v, cx), "Copy");
        say(&v, "gizli", cx);
        assert_eq!(offered(&v, cx).as_deref(), Some("gizli"));
        assert_eq!(secret.read_with(cx, |s, _| s.value().to_string()), "");
    }

    #[gpui_kit::test]
    fn without_a_field_the_terminal_is_the_target_until_one_shows(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        assert_eq!(aim(&v, cx), "Terminal");
        // Focused again just before the start (the palette closing), not yet drawn.
        let field = host.read_with(cx, |h, _| h.field.clone());
        let early = v.update_in(cx, |v, window, cx| {
            field.update(cx, |f, cx| f.focus(window, cx));
            v.aim(window, cx);
            v.destination(window, cx).0
        });
        assert_eq!(early, "Terminal");
        cx.run_until_parked();
        v.update_in(cx, |v, window, cx| v.settle_target(window, cx));
        assert_eq!(destination(&v, cx), "Summary");
    }

    #[gpui_kit::test]
    fn the_pill_names_a_split_pane_and_a_named_field(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        cx.update(|window, cx| {
            let panel = gitviber_terminal::window_panel(window, cx, false).unwrap();
            panel.update(cx, |p, cx| {
                p.split(gitviber_terminal::layout::Dir::Row, None, window, cx)
            });
        });
        cx.run_until_parked();
        assert_ne!(aim(&v, cx), "Terminal", "which of the two");

        // Another tab in front: the pane it was aimed at is not on screen.
        cx.update(|window, cx| {
            let panel = gitviber_terminal::window_panel(window, cx, false).unwrap();
            panel.update(cx, |p, cx| p.new_terminal(window, cx));
        });
        cx.run_until_parked();
        assert_eq!(destination(&v, cx), "Copy");

        let body = host.read_with(cx, |h, _| h.body.clone());
        cx.update(|window, cx| {
            gitviber_ui::widgets::name_field(&body, "Instructions", cx);
            body.update(cx, |b, cx| b.focus(window, cx));
        });
        cx.run_until_parked();
        assert_eq!(aim(&v, cx), "Instructions");
    }

    #[gpui_kit::test]
    fn a_short_cancel_vanishes_and_a_long_one_can_be_undone(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let idle =
            |cx: &mut VisualTestContext| v.read_with(cx, |v, _| matches!(v.phase, Phase::Idle));
        listen(&v, "Bir.", "iki", cx);
        v.update(cx, |v, cx| v.cancel(cx));
        cx.run_until_parked();
        assert!(idle(cx));
        assert!(cx.debug_bounds("voice-pill").is_none());

        let cancel_long = |cx: &mut VisualTestContext| {
            listen(&v, "Bir.", "iki", cx);
            v.update(cx, |v, cx| {
                if let Phase::Listening { started, .. } = &mut v.phase {
                    *started -= UNDO_AFTER;
                }
                v.cancel(cx);
            });
            cx.run_until_parked();
            // Nothing is being recorded, and Esc is the terminal's again.
            assert!(v.read_with(cx, |v, _| !v.is_active() && !v.is_cancellable()));
        };
        cancel_long(cx);
        v.update_in(cx, |v, window, cx| v.undo_cancel(window, cx));
        v.read_with(cx, |v, _| {
            assert!(matches!(
                &v.phase,
                Phase::Finalizing { transcript, interim, .. }
                    if transcript == "Bir." && interim == "iki"
            ));
        });
        // Cancelled once more while polishing: still not lost, for six seconds.
        v.update(cx, |v, cx| v.cancel(cx));
        cx.executor()
            .advance_clock(UNDO_FOR - Duration::from_millis(100));
        cx.run_until_parked();
        assert!(!idle(cx));
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(idle(cx));
    }

    #[test]
    fn the_cancel_key_is_never_the_one_that_talks() {
        use VoiceModifierSetting as Key;
        for trigger in [
            Key::Off,
            Key::LeftCommand,
            Key::RightCommand,
            Key::LeftOption,
            Key::RightOption,
        ] {
            assert_ne!(cancel_modifier(trigger), Some(trigger), "{trigger:?}");
        }
        if IS_MAC {
            assert_eq!(cancel_modifier(Key::RightCommand), Some(Key::RightOption));
            assert_eq!(cancel_modifier(Key::RightOption), Some(Key::LeftOption));
        }
    }

    #[gpui_kit::test]
    fn the_draft_stays_until_the_final_text_takes_its_place(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let shown = |cx: &mut VisualTestContext| {
            v.read_with(cx, |v, _| match &v.phase {
                Phase::Finalizing {
                    transcript,
                    interim,
                    ..
                } => (transcript.clone(), interim.clone()),
                _ => panic!("not finalizing"),
            })
        };
        listen(&v, "", "bir WhatsApp puan", cx);
        v.update(cx, |v, cx| v.stop_and_commit(cx));
        assert_eq!(shown(cx), (String::new(), "bir WhatsApp puan".into()));
        v.update(cx, |v, _| v.show_interim("bir sub agent".into()));
        assert_eq!(shown(cx).1, "bir sub agent");
        v.update(cx, |v, _| {
            v.show_final("Bir subagent.".into());
            v.show_final(String::new());
        });
        assert_eq!(shown(cx), ("Bir subagent.".into(), String::new()));
    }

    /// Escape reaches the overlay before the terminal or editor, often meant for them: the
    /// finished text it dismisses can be had back for a while.
    #[gpui_kit::test]
    fn a_dismissed_transcript_can_be_undone(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let dismiss = |cx: &mut VisualTestContext| {
            v.update(cx, |v, cx| {
                v.offer("Bir subagent.", Some("It broke off.".into()));
                cx.notify();
            });
            cx.run_until_parked();
            assert!(v.update(cx, |v, cx| v.handle_escape(cx)));
            cx.run_until_parked();
            // The next Esc is the terminal's.
            assert!(v.read_with(cx, |v, _| !v.is_cancellable()));
        };
        dismiss(cx);
        v.update_in(cx, |v, window, cx| v.undo_cancel(window, cx));
        v.read_with(cx, |v, _| {
            assert!(matches!(
                &v.phase,
                Phase::TranscriptReady { text, warning: Some(w) }
                    if text == "Bir subagent." && w == "It broke off."
            ));
        });
        dismiss(cx);
        cx.executor().advance_clock(UNDO_FOR);
        cx.run_until_parked();
        assert!(v.read_with(cx, |v, _| matches!(v.phase, Phase::Idle)));
        assert!(cx.debug_bounds("voice-pill").is_none());
    }

    #[gpui_kit::test]
    fn silence_is_said_and_then_goes_away(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        aim(&v, cx);
        say(&v, "  ", cx);
        assert!(cx.debug_bounds("voice-silent").is_some());
        assert!(v.read_with(cx, |v, _| !v.is_cancellable() && offered_none(&v.phase)));
    }

    #[gpui_kit::test]
    fn a_long_error_wraps_instead_of_being_cut(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        let show = |message: &str, cx: &mut VisualTestContext| {
            v.update(cx, |v, cx| {
                v.phase = Phase::Error {
                    message: message.into(),
                    open_settings: false,
                };
                cx.notify();
            });
            cx.run_until_parked();
            cx.debug_bounds("voice-error").unwrap().size.height
        };
        let one = show("No microphone found.", cx);
        let two = show(
            "Microphone disconnected. Couldn't reach Gemini. Check your connection.",
            cx,
        );
        assert!(two >= one * 2., "{one:?} {two:?}");
    }

    fn offered_none(phase: &Phase) -> bool {
        !matches!(phase, Phase::TranscriptReady { .. })
    }

    #[gpui_kit::test]
    fn a_long_preview_keeps_its_newest_words_in_view(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        listen(&v, "", "Merhaba", cx);
        let pill = cx.debug_bounds("voice-pill").unwrap();
        let line = cx.debug_bounds("voice-preview-clip").unwrap().size.height;

        let settled = "Kenar çubuğundaki proje listesini yeniden düzenleyelim. ".repeat(20);
        listen(&v, &settled, "en son söylediğim de görünsün", cx);
        let clip = cx.debug_bounds("voice-preview-clip").unwrap();
        let text = cx.debug_bounds("voice-preview-text").unwrap();
        let bubble = cx.debug_bounds("voice-live-preview").unwrap();
        // Three lines, within the rounding of each to whole pixels.
        assert!(
            (clip.size.height - line * PREVIEW_LINES).abs() <= px(2.),
            "{clip:?} {line:?}"
        );
        assert!(text.size.height > clip.size.height, "{text:?}");
        assert_eq!(text.bottom(), clip.bottom(), "the end stays in view");
        assert!(text.top() < clip.top());
        let window = cx.update(|window, _| window.viewport_size().width);
        assert!(bubble.size.width <= px(PREVIEW_WIDTH).min(window - px(32.)));
        let after = cx.debug_bounds("voice-pill").unwrap();
        assert_eq!(after.origin.y, pill.origin.y, "the pill stays put");
    }

    /// The pill and its words keep left of the notices in the corner, rather than cover them.
    #[gpui_kit::test]
    fn the_pill_and_its_words_keep_clear_of_notices(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        cx.simulate_resize(size(px(1200.), px(800.)));
        let v = voice(&host, cx);
        let words = "Kenar çubuğundaki proje listesini yeniden düzenleyelim. ".repeat(4);
        listen(&v, &words, "", cx);
        let centre = |b: gpui_kit::Bounds<gpui_kit::Pixels>| b.left() + b.size.width / 2.;
        let alone = cx.debug_bounds("voice-pill").unwrap();
        assert_eq!(
            centre(alone),
            px(600.),
            "centred while nothing is in the way"
        );

        cx.update(|window, cx| {
            window.push_notification(
                gpui_kit::component::notification::Notification::info("Restore 3 terminals?"),
                cx,
            )
        });
        listen(&v, &words, "", cx);
        let notices = cx.update(|_, cx| {
            let n = &gpui_kit::component::Theme::global(cx).notification;
            px(1200.) - n.margins.right - n.width
        });
        for part in ["voice-pill", "voice-live-preview"] {
            let right = cx.debug_bounds(part).unwrap().right();
            assert!(
                right <= notices,
                "{part} ends at {right:?}, over {notices:?}"
            );
        }
    }

    /// A modifier event of the macOS monitor: the key code and `NSEvent` flags.
    #[cfg(target_os = "macos")]
    fn flags(key_code: u16, device_flags: u64, at: Instant) -> LocalKeyEvent {
        LocalKeyEvent::Flags {
            key_code,
            device_flags,
            at,
        }
    }

    #[cfg(target_os = "macos")]
    const RIGHT_OPT: u64 = (1 << 19) | 0x40;
    #[cfg(target_os = "macos")]
    const LEFT_CMD: u64 = (1 << 20) | 0x08;

    #[cfg(target_os = "macos")]
    fn keys(voice: &Entity<VoiceOverlay>, events: Vec<LocalKeyEvent>, cx: &mut VisualTestContext) {
        voice.update_in(cx, |v, window, cx| {
            v.handle_local_events(events, window, cx)
        });
    }

    fn active(voice: &Entity<VoiceOverlay>, cx: &mut VisualTestContext) -> bool {
        voice.read_with(cx, |v, _| v.is_active())
    }

    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn a_clean_tap_of_the_cancel_key_cancels_and_a_chord_does_not(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        listen(&v, "", "bir", cx);
        let t = Instant::now();
        let ms = Duration::from_millis;
        // ⌥Q types @ on a Turkish layout; ⌥-Shift; a long hold.
        keys(
            &v,
            vec![
                flags(61, RIGHT_OPT, t),
                LocalKeyEvent::OtherKeyOrClick,
                flags(61, 0, t + ms(80)),
                flags(61, RIGHT_OPT, t + ms(500)),
                flags(56, RIGHT_OPT | (1 << 17), t + ms(520)),
                flags(56, RIGHT_OPT, t + ms(540)),
                flags(61, 0, t + ms(560)),
                flags(61, RIGHT_OPT, t + ms(1_000)),
                flags(61, 0, t + ms(1_900)),
            ],
            cx,
        );
        assert!(active(&v, cx));
        keys(
            &v,
            vec![
                flags(61, RIGHT_OPT, t + ms(3_000)),
                flags(61, 0, t + ms(3_100)),
            ],
            cx,
        );
        assert!(!active(&v, cx));
    }

    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn holding_to_talk_the_cancel_key_still_cancels_and_leaving_stops(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        cx.update(|_, cx| {
            Settings::update(cx, |s| s.voice_trigger = VoiceTriggerSetting::HoldToTalk)
        });
        let ms = Duration::from_millis;
        let held = |cx: &mut VisualTestContext| {
            listen(&v, "", "bir", cx);
            let t = Instant::now() - ms(600);
            keys(&v, vec![flags(55, LEFT_CMD, t)], cx);
            t
        };
        let t = held(cx);
        keys(
            &v,
            vec![
                flags(61, LEFT_CMD | RIGHT_OPT, t + ms(400)),
                flags(61, LEFT_CMD, t + ms(450)),
            ],
            cx,
        );
        assert!(!active(&v, cx));
        keys(&v, vec![flags(55, 0, t + ms(500))], cx);

        std::thread::sleep(ms(300));
        held(cx);
        v.update(cx, |v, cx| v.window_blurred(cx));
        assert!(v.read_with(cx, |v, _| matches!(v.phase, Phase::Finalizing { .. })));
    }

    /// The Linux path, where GPUI reports modifiers without sides.
    #[gpui_kit::test]
    fn an_alt_tap_cancels_and_alt_with_another_modifier_does_not(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let v = voice(&host, cx);
        listen(&v, "", "bir", cx);
        let none = gpui_kit::Modifiers::default();
        let alt = gpui_kit::Modifiers { alt: true, ..none };
        let shifted = gpui_kit::Modifiers { shift: true, ..alt };
        let press = |m: &[gpui_kit::Modifiers], cx: &mut VisualTestContext| {
            v.update_in(cx, |v, window, cx| {
                for m in m {
                    v.handle_modifiers(m, window, cx);
                }
            });
        };
        press(&[alt, shifted, alt, none], cx);
        assert!(active(&v, cx));
        press(&[alt, none], cx);
        assert!(!active(&v, cx));
    }
}
