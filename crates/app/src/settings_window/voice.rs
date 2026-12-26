//! Settings → Voice: live readiness card, single-row masked Gemini API key (always hidden,
//! never readable back as plaintext), model/style/language selection, microphone picker, in-app
//! modifier hotkey, and shell safety.

use gitviber_ui::keymap::IS_MAC;
use gitviber_ui::settings::*;
use gitviber_ui::{ActiveAppTheme as _, Settings, store};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Entity, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rems,
};

use super::SettingsWindow;
use super::fields::{choice, pick, segmented, switch, text};
use super::shell::{Group, Page, Row};
use crate::voice_overlay::modifier_label;

pub fn page(win: &SettingsWindow, cx: &gpui_kit::App) -> Page {
    let has_saved = win.data.voice_has_saved_key;
    let has_env = gitviber_voice::has_env_key();
    let has_key = has_saved || has_env;
    let status_text = win.data.voice_status.clone();
    let testing = win.data.voice_testing;
    let weak = win.weak.clone();

    let s = Settings::get(cx).clone();
    let banner = Row::custom(move |_, cx| {
        let t = cx.app_theme().clone();
        let (dot_color, badge_label, title, subtitle) = if !s.voice_enabled {
            (
                t.muted_foreground,
                "Off",
                "Voice dictation is off",
                "Turn it on below to dictate into the text field you're in, or your terminal.",
            )
        } else if !has_key {
            (
                t.modified,
                "Key needed",
                "Add a Gemini API key to start",
                "Paste your key below. It is saved on this computer and always masked.",
            )
        } else {
            let model = match s.voice_model {
                VoiceModelSetting::GeminiLive => "Gemini Live streaming",
                VoiceModelSetting::Flash => "Gemini 3.5 Flash-Lite",
                VoiceModelSetting::Pro => "Gemini 3.8 Flash",
            };
            (
                t.added,
                "Ready",
                "Ready to dictate",
                if s.voice_trigger == VoiceTriggerSetting::TapToToggle {
                    if model.starts_with("Gemini Live") {
                        "Gemini Live streaming · Tap once to start, tap again to insert."
                    } else {
                        "Tap once to record, tap again to transcribe and insert."
                    }
                } else {
                    "Hold your shortcut while speaking, release to insert."
                },
            )
        };
        let key_chip = match (IS_MAC, s.voice_modifier) {
            (true, key) => modifier_label(key).unwrap_or("Manual"),
            (false, VoiceModifierSetting::LeftOption | VoiceModifierSetting::RightOption) => {
                "Alt · Ctrl+Alt+V"
            }
            (false, VoiceModifierSetting::LeftCommand | VoiceModifierSetting::RightCommand) => {
                "Super · Ctrl+Alt+V"
            }
            (false, VoiceModifierSetting::Off) => "Ctrl+Alt+V",
        };
        h_flex()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .w(px(34.))
                            .h(px(34.))
                            .rounded_full()
                            .bg(dot_color.opacity(0.14))
                            .child(Icon::new(IconName::Mic).size(px(16.)).text_color(dot_color)),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(rems(0.84))
                                            .font_weight(t.semibold())
                                            .text_color(t.foreground)
                                            .child(title),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .px_2()
                                            .py(px(1.5))
                                            .rounded_full()
                                            .bg(dot_color.opacity(0.14))
                                            .child(
                                                div()
                                                    .w(px(6.))
                                                    .h(px(6.))
                                                    .rounded_full()
                                                    .bg(dot_color),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(t.medium())
                                                    .text_color(dot_color)
                                                    .child(badge_label),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.73))
                                    .text_color(t.muted_foreground)
                                    .child(subtitle),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px_2p5()
                    .py_1()
                    .rounded(px(7.))
                    .bg(t.hover.opacity(0.75))
                    .border_1()
                    .border_color(t.border.opacity(0.6))
                    .font_family(t.fonts.code.clone())
                    .text_size(px(11.5))
                    .font_weight(t.medium())
                    .text_color(t.foreground.opacity(0.85))
                    .child(key_chip),
            )
            .into_any_element()
    })
    .keywords(["voice", "status", "gemini", "microphone", "dictation"]);

    let key_row = Row::new("Gemini API key", move |_, window, cx| {
        let input: Entity<InputState> =
            window.use_keyed_state("voice-api-key-input", cx, |w, cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder(key_placeholder(has_saved))
            });
        let input_save = input.clone();
        let input_clear = input.clone();
        let input_enter = input.clone();
        let weak_save = weak.clone();
        let weak_test = weak.clone();
        let weak_clear = weak.clone();
        let weak_enter = weak.clone();

        // Sync masked placeholder only when `has_saved` changes (never trigger render loops).
        let last_saved: Entity<bool> =
            window.use_keyed_state("voice-api-key-saved-flag", cx, |_, _| has_saved);
        if *last_saved.read(cx) != has_saved {
            last_saved.update(cx, |flag, _| *flag = has_saved);
            let want_placeholder = key_placeholder(has_saved);
            input.update(cx, |i, cx| {
                i.set_placeholder(want_placeholder, window, cx);
            });
        }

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
        let (caption, caption_color) = if let Some((ok, msg)) = status_text.clone() {
            (msg, if ok { t.added } else { t.destructive })
        } else if has_saved {
            (
                "Encrypted on disk · never shown back in plaintext.".into(),
                t.muted_foreground,
            )
        } else if has_env {
            (
                "Using GEMINI_API_KEY from your environment.".into(),
                t.muted_foreground,
            )
        } else {
            (
                "Get a free or paid key in Google AI Studio.".into(),
                t.muted_foreground,
            )
        };

        v_flex()
            .gap_1p5()
            .w(px(390.))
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
                    )
                    .child(
                        Button::new("voice-key-test")
                            .ghost()
                            .small()
                            .label(if testing { "Testing…" } else { "Test" })
                            .disabled(testing || !has_key)
                            .on_click(move |_, _, cx| {
                                let _ = weak_test.update(cx, |w, cx| w.test_voice_key(cx));
                            }),
                    )
                    .when(has_saved, |d| {
                        d.child(
                            Button::new("voice-key-clear")
                                .ghost()
                                .small()
                                .label("Clear")
                                .on_click(move |_, w, cx| {
                                    match gitviber_voice::clear_api_key(&store::config_dir()) {
                                        Ok(()) => {
                                            input_clear.update(cx, |i, cx| {
                                                i.set_value("", w, cx);
                                                i.set_placeholder(key_placeholder(false), w, cx);
                                            });
                                            let _ = weak_clear.update(cx, |win, cx| {
                                                win.data.voice_has_saved_key = false;
                                                win.data.voice_status = Some((
                                                    true,
                                                    "Saved Gemini API key cleared.".into(),
                                                ));
                                                cx.notify();
                                            });
                                        }
                                        Err(err) => {
                                            let _ = weak_clear.update(cx, |win, cx| {
                                                win.data.voice_status = Some((false, err));
                                                cx.notify();
                                            });
                                        }
                                    }
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(rems(0.72))
                    .text_color(caption_color)
                    .child(caption),
            )
            .into_any_element()
    })
    .description(
        "Saved in GitViber's app data folder, not in settings.json, repositories or logs. It is \
         encrypted, but what opens it sits beside it: anyone who can read your files can read it.",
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

    // The cancel key can't be the trigger's, so that one isn't offered.
    let trigger = Settings::get(cx).voice_modifier;
    let cancel_options: Vec<(SharedString, SharedString)> = modifier_options
        .iter()
        .map(|(value, _)| {
            let key = VoiceModifierSetting::parse(value).unwrap_or(VoiceModifierSetting::Off);
            (value, key)
        })
        .filter(|(_, key)| *key == VoiceModifierSetting::Off || *key != trigger)
        .map(|(value, key)| {
            let label = modifier_label(key).map_or_else(
                || "Off (Esc only)".to_string(),
                |name| {
                    if IS_MAC {
                        name.to_string()
                    } else {
                        format!("{name} tap")
                    }
                },
            );
            (value.clone().into(), label.into())
        })
        .collect();

    let lang_options: Vec<(String, String)> = vec![
        ("auto".into(), "Auto-detect (88 languages)".into()),
        ("tr-TR".into(), "Türkçe (tr-TR)".into()),
        ("en-US".into(), "English (en-US)".into()),
        ("de-DE".into(), "Deutsch (de-DE)".into()),
        ("fr-FR".into(), "Français (fr-FR)".into()),
        ("es-ES".into(), "Español (es-ES)".into()),
    ];

    let mic_hint = if win.data.voice_mic_denied {
        "Microphone permission is currently denied in System Settings → Privacy → Microphone."
    } else {
        "Choose the microphone GitViber captures when voice dictation starts."
    };

    Page::new().groups([
        Group::new().items([banner]),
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
                "Gemini Live shows the words while you speak. The other two transcribe the whole \
                 recording once you stop.",
                vec![
                    (
                        VoiceModelSetting::GeminiLive.as_str().into(),
                        "Gemini Live (Streaming)".into(),
                    ),
                    (
                        VoiceModelSetting::Flash.as_str().into(),
                        "Gemini 3.5 Flash-Lite".into(),
                    ),
                    (
                        VoiceModelSetting::Pro.as_str().into(),
                        "Gemini 3.8 Flash".into(),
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
                "Smart cleans up speech and punctuation. In Live mode, you can correct earlier \
                 words by voice. Verbatim keeps the words as spoken.",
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
            cancel_key(cancel_options),
            switch(
                "Press Enter automatically after dictation",
                "Terminals only; text fields are never submitted. Off by default so voice input \
                 never runs a shell command before you review it.",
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

fn cancel_key(options: Vec<(SharedString, SharedString)>) -> Row {
    // The default beside the trigger in use: resetting mustn't ask for the trigger's own key.
    fn fallback(cx: &gpui_kit::App) -> VoiceModifierSetting {
        Settings::default()
            .voice_cancel_modifier
            .cancel_beside(Settings::get(cx).voice_modifier, IS_MAC)
    }
    pick(
        "Cancel key",
        options,
        |cx| Settings::get(cx).voice_cancel_modifier.as_str().into(),
        |v, cx| {
            if let Some(key) = VoiceModifierSetting::parse(&v) {
                Settings::update(cx, |s| s.voice_cancel_modifier = key);
            }
        },
    )
    .description(
        "Tap it alone while dictating to throw the recording away. Typing with it (⌥ characters) \
         doesn't cancel, and Esc always does.",
    )
    .on_reset(
        |cx| Settings::get(cx).voice_cancel_modifier != fallback(cx),
        |cx| {
            let key = fallback(cx);
            Settings::update(cx, |s| s.voice_cancel_modifier = key);
        },
    )
}

fn key_placeholder(has_saved: bool) -> &'static str {
    if has_saved {
        "••••••••••••  (saved — paste to replace)"
    } else {
        "Paste Gemini API key"
    }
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
            input.update(cx, |i, cx| {
                i.set_value("", window, cx);
                i.set_placeholder(key_placeholder(true), window, cx);
            });
            let _ = weak.update(cx, |w, cx| {
                w.data.voice_has_saved_key = true;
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
