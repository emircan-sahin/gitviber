//! Settings → Voice: masked Gemini API key (always hidden, never readable back as plaintext),
//! model/style/language selection, microphone picker, in-app modifier hotkey, and shell safety.

use gitviber_ui::keymap::IS_MAC;
use gitviber_ui::settings::*;
use gitviber_ui::{ActiveAppTheme as _, store};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Entity, IntoElement, ParentElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
    px, rems,
};

use super::SettingsWindow;
use super::fields::{choice, segmented, switch, text};
use super::shell::{Group, Page, Row};

pub fn page(win: &SettingsWindow, _cx: &gpui_kit::App) -> Page {
    let dir = store::config_dir();
    let has_saved = gitviber_voice::has_saved_key(&dir);
    let has_env = gitviber_voice::has_env_key();
    let status_text = win.data.voice_status.clone();
    let testing = win.data.voice_testing;
    let weak = win.weak.clone();

    let key_row = Row::new("Gemini API key", move |_, window, cx| {
        let input: Entity<InputState> =
            window.use_keyed_state("voice-api-key-input", cx, |w, cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder(if has_saved {
                        "•••••••••••• (saved — type to replace)"
                    } else {
                        "Paste Gemini API key (always masked)"
                    })
            });
        let input_save = input.clone();
        let input_enter = input.clone();
        let weak_save = weak.clone();
        let weak_test = weak.clone();
        let weak_clear = weak.clone();
        let weak_enter = weak.clone();

        // Keep input subscription alive via window keyed state so Enter saves directly.
        window.use_keyed_state("voice-api-key-sub", cx, move |w, cx| {
            cx.subscribe_in(&input_enter, w, move |_, input, e: &InputEvent, w, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    let raw = input.read(cx).value().to_string();
                    if !raw.trim().is_empty() {
                        save_key_and_clear(&weak_enter, input, &raw, w, cx);
                    }
                }
            })
        });

        let t = cx.app_theme().clone();
        let badge = if has_saved {
            "Saved locally (encrypted). Characters are never shown."
        } else if has_env {
            "Using GEMINI_API_KEY from your environment."
        } else {
            "Not configured yet. Get a key in Google AI Studio."
        };

        v_flex()
            .gap_1p5()
            .w(px(340.))
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(Input::new(&input).small()))
                    .child(
                        Button::new("voice-key-save")
                            .primary()
                            .small()
                            .label("Save")
                            .on_click(move |_, w, cx| {
                                let raw = input_save.read(cx).value().to_string();
                                save_key_and_clear(&weak_save, &input_save, &raw, w, cx);
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Button::new("voice-key-test")
                            .ghost()
                            .xsmall()
                            .label(if testing { "Testing…" } else { "Test Key" })
                            .disabled(testing || (!has_saved && !has_env))
                            .on_click(move |_, _, cx| {
                                let _ = weak_test.update(cx, |w, cx| w.test_voice_key(cx));
                            }),
                    )
                    .when(has_saved, |d| {
                        d.child(
                            Button::new("voice-key-clear")
                                .ghost()
                                .xsmall()
                                .label("Clear")
                                .on_click(move |_, _, cx| {
                                    let _ = gitviber_voice::clear_api_key(&store::config_dir());
                                    let _ = weak_clear.update(cx, |w, cx| {
                                        w.data.voice_status =
                                            Some((false, "Saved Gemini API key cleared.".into()));
                                        cx.notify();
                                    });
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(rems(0.72))
                    .text_color(t.muted_foreground)
                    .child(badge),
            )
            .when_some(status_text.clone(), |d, (ok, msg)| {
                d.child(
                    div()
                        .text_size(rems(0.72))
                        .text_color(if ok { t.added } else { t.destructive })
                        .child(msg),
                )
            })
            .into_any_element()
    })
    .description(
        "Stored encrypted in GitViber's app data folder (never in settings.json, git repos, or \
         logs). Always masked with dots and never displayed back.",
    );

    let mut device_options = vec![(String::new(), "System Default".to_string())];
    for dev in &win.data.voice_devices {
        device_options.push((dev.clone(), dev.clone()));
    }

    let modifier_options: Vec<(String, String)> = if IS_MAC {
        vec![
            (
                VoiceModifierSetting::LeftCommand.as_str().into(),
                "Left ⌘".into(),
            ),
            (
                VoiceModifierSetting::RightCommand.as_str().into(),
                "Right ⌘".into(),
            ),
            (
                VoiceModifierSetting::LeftOption.as_str().into(),
                "Left ⌥".into(),
            ),
            (
                VoiceModifierSetting::RightOption.as_str().into(),
                "Right ⌥".into(),
            ),
            (VoiceModifierSetting::Off.as_str().into(), "Off".into()),
        ]
    } else {
        vec![
            (
                VoiceModifierSetting::Off.as_str().into(),
                "Off (Ctrl+Alt+V)".into(),
            ),
            (
                VoiceModifierSetting::LeftOption.as_str().into(),
                "Alt tap".into(),
            ),
            (
                VoiceModifierSetting::LeftCommand.as_str().into(),
                "Super tap".into(),
            ),
        ]
    };

    let lang_options: Vec<(String, String)> = vec![
        ("auto".into(), "Auto-detect (88 languages)".into()),
        ("tr-TR".into(), "Türkçe (tr-TR)".into()),
        ("en-US".into(), "English (en-US)".into()),
        ("de-DE".into(), "Deutsch (de-DE)".into()),
        ("fr-FR".into(), "Français (fr-FR)".into()),
        ("es-ES".into(), "Español (es-ES)".into()),
    ];

    let mic_hint = match gitviber_voice::mic_permission() {
        gitviber_voice::MicPermission::Denied => {
            "Microphone permission is currently denied in System Settings → Privacy → Microphone."
        }
        _ => "Choose the microphone GitViber captures when voice dictation starts.",
    };

    Page::new().groups([
        Group::new().title("Gemini Voice Dictation").items([
            switch(
                "Enable voice dictation",
                "Off by default. Audio streams directly to Google Gemini only while you are \
                 actively recording.",
                |s| s.voice_enabled,
                |s, v| s.voice_enabled = v,
            ),
            key_row,
            choice(
                "Gemini model",
                "Gemini Live streams real-time preview while you speak. Flash and Pro transcribe \
                 the whole recording once you stop.",
                vec![
                    (
                        VoiceModelSetting::GeminiLive.as_str().into(),
                        "Gemini Live Transcribe (Fast streaming)".into(),
                    ),
                    (
                        VoiceModelSetting::Gemini25Flash.as_str().into(),
                        "Gemini 2.5 Flash (Fast batch)".into(),
                    ),
                    (
                        VoiceModelSetting::Gemini25Pro.as_str().into(),
                        "Gemini 2.5 Pro (Best cleanup)".into(),
                    ),
                ],
                |s| s.voice_model.as_str().to_string(),
                |s, v| {
                    if let Some(m) = VoiceModelSetting::parse(v) {
                        s.voice_model = m;
                    }
                },
            ),
            segmented(
                "voice-style",
                "Transcription style",
                "Smart Cleanup removes filler words and adds clean punctuation; Verbatim keeps \
                 every word as spoken.",
                vec![
                    (VoiceStyleSetting::Smart.as_str().into(), "Smart".into()),
                    (
                        VoiceStyleSetting::Verbatim.as_str().into(),
                        "Verbatim".into(),
                    ),
                ],
                |s| s.voice_style.as_str().to_string(),
                |s, v| {
                    if let Some(st) = VoiceStyleSetting::parse(v) {
                        s.voice_style = st;
                    }
                },
            ),
            choice(
                "Language",
                "Auto-detect handles Turkish, English, and mid-sentence code-switching.",
                lang_options,
                |s| s.voice_language.clone(),
                |s, v| s.voice_language = v.to_string(),
            ),
        ]),
        Group::new().title("Hotkey, Audio & Safety").items([
            choice(
                "Microphone",
                mic_hint,
                device_options,
                |s| s.voice_device.clone(),
                |s, v| s.voice_device = v.to_string(),
            ),
            segmented(
                "voice-trigger",
                "Trigger mode",
                "Tap to Toggle starts on one tap and inserts on the next (easier on hands/RSI). \
                 Hold to Talk records while held.",
                vec![
                    (
                        VoiceTriggerSetting::TapToToggle.as_str().into(),
                        "Tap to Toggle".into(),
                    ),
                    (
                        VoiceTriggerSetting::HoldToTalk.as_str().into(),
                        "Hold to Talk".into(),
                    ),
                ],
                |s| s.voice_trigger.as_str().to_string(),
                |s, v| {
                    if let Some(t) = VoiceTriggerSetting::parse(v) {
                        s.voice_trigger = t;
                    }
                },
            ),
            choice(
                "Quick modifier key (in-app)",
                if IS_MAC {
                    "Single tap inside GitViber (no Accessibility permission needed). Chords like \
                     ⌘C and holding ⌘ for the shortcut overlay keep working."
                } else {
                    "Single modifier tap inside GitViber, or use Ctrl+Alt+V (rebindable under \
                     Keyboard Shortcuts)."
                },
                modifier_options,
                |s| s.voice_modifier.as_str().to_string(),
                |s, v| {
                    if let Some(m) = VoiceModifierSetting::parse(v) {
                        s.voice_modifier = m;
                    }
                },
            ),
            switch(
                "Press Enter automatically after dictation",
                "Off by default so voice input never accidentally runs a shell command before you \
                 review it.",
                |s| s.voice_auto_submit,
                |s, v| s.voice_auto_submit = v,
            ),
            text(
                "voice-vocabulary",
                "Custom vocabulary",
                "Optional comma-separated product, repo, or technical terms to bias recognition \
                 accuracy (e.g. GitViber, GPUI, nextest).",
                "GitViber, GPUI, nextest",
                true,
                |s| s.voice_vocabulary.clone(),
                |s, v| s.voice_vocabulary = v.to_string(),
            ),
        ]),
    ])
}

fn save_key_and_clear(
    weak: &gpui_kit::WeakEntity<SettingsWindow>,
    input: &Entity<InputState>,
    raw: &str,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let dir = store::config_dir();
    match gitviber_voice::save_api_key(&dir, raw) {
        Ok(()) => {
            input.update(cx, |i, cx| i.set_value("", window, cx));
            let _ = weak.update(cx, |w, cx| {
                w.data.voice_status = Some((true, "Gemini API key saved (encrypted).".into()));
                cx.notify();
            });
        }
        Err(err) => {
            let _ = weak.update(cx, |w, cx| {
                w.data.voice_status = Some((false, err));
                cx.notify();
            });
        }
    }
}
