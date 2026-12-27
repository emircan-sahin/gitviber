//! Settings → Voice: live readiness card, single-row masked Gemini API key (always hidden,
//! never readable back as plaintext), style/language selection, microphone picker, in-app
//! modifier hotkey, and shell safety.

use gitviber_ui::keymap::IS_MAC;
use gitviber_ui::settings::*;
use gitviber_ui::{ActiveAppTheme as _, Settings, store};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Entity, Global, IntoElement, ParentElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rems,
};

use super::SettingsWindow;
use super::fields::{choice, segmented, switch, text};
use super::shell::{Group, Page, Row};
use crate::voice_overlay::modifier_label;

/// What Gemini's transcription takes by hand, by its BCP-47 code (Google's "Supported
/// languages" table for live transcription), and es-ES, offered before the whole list was.
const LANGUAGES: &[(&str, &str)] = &[
    ("af-ZA", "Afrikaans"),
    ("am-ET", "Amharic"),
    ("ar-EG", "Arabic (Egypt)"),
    ("hy-AM", "Armenian"),
    ("as-IN", "Assamese"),
    ("az-AZ", "Azerbaijani"),
    ("be-BY", "Belarusian"),
    ("bn-BD", "Bengali (Bangladesh)"),
    ("bn-IN", "Bengali (India)"),
    ("bs-BA", "Bosnian"),
    ("bg-BG", "Bulgarian"),
    ("rup-BG", "Bulgarian (Aromanian)"),
    ("my-MM", "Burmese"),
    ("yue-Hant-HK", "Cantonese (Traditional)"),
    ("ca-ES", "Catalan"),
    ("ceb", "Cebuano"),
    ("cmn-Hans-CN", "Chinese (Mandarin, Simplified)"),
    ("hr-HR", "Croatian"),
    ("cs-CZ", "Czech"),
    ("da-DK", "Danish"),
    ("nl-NL", "Dutch"),
    ("en-GB", "English (Great Britain)"),
    ("en-IN", "English (India)"),
    ("en-US", "English (United States)"),
    ("et-EE", "Estonian"),
    ("fa-IR", "Farsi"),
    ("fil-PH", "Filipino"),
    ("fi-FI", "Finnish"),
    ("fr-FR", "French"),
    ("gl-ES", "Galician"),
    ("ka-GE", "Georgian"),
    ("de-DE", "German"),
    ("el-GR", "Greek"),
    ("gu-IN", "Gujarati"),
    ("ha-NG", "Hausa"),
    ("he-IL", "Hebrew"),
    ("hi-IN", "Hindi"),
    ("hu-HU", "Hungarian"),
    ("is-IS", "Icelandic"),
    ("id-ID", "Indonesian"),
    ("it-IT", "Italian"),
    ("ja-JP", "Japanese"),
    ("jv-ID", "Javanese"),
    ("kea-CV", "Kabuverdianu"),
    ("kn-IN", "Kannada"),
    ("kk-KZ", "Kazakh"),
    ("km-KH", "Khmer"),
    ("ko-KR", "Korean"),
    ("ky-KG", "Kyrgyz"),
    ("lv-LV", "Latvian"),
    ("ln-CD", "Lingala"),
    ("lt-LT", "Lithuanian"),
    ("mk-MK", "Macedonian"),
    ("ms-MY", "Malay"),
    ("ml-IN", "Malayalam"),
    ("mt-MT", "Maltese"),
    ("mr-IN", "Marathi"),
    ("mn-MN", "Mongolian"),
    ("ne-NP", "Nepali"),
    ("nb-NO", "Norwegian"),
    ("or-IN", "Oriya"),
    ("pl-PL", "Polish"),
    ("pt-BR", "Portuguese (Brazil)"),
    ("pt-PT", "Portuguese (Portugal)"),
    ("pa-IN", "Punjabi"),
    ("pa-Guru-IN", "Punjabi (Gurmukhi)"),
    ("ro-RO", "Romanian"),
    ("ru-RU", "Russian"),
    ("sr-RS", "Serbian"),
    ("sd-Arab-IN", "Sindhi (Arabic script)"),
    ("sk-SK", "Slovak"),
    ("sl-SI", "Slovenian"),
    ("es-419", "Spanish (Latin America)"),
    ("es-ES", "Spanish (Spain)"),
    ("es-US", "Spanish (United States)"),
    ("sw-KE", "Swahili (Kenya)"),
    ("sv-SE", "Swedish"),
    ("tg-TJ", "Tajik"),
    ("te-IN", "Telugu"),
    ("th-TH", "Thai"),
    ("tr-TR", "Turkish"),
    ("uk-UA", "Ukrainian"),
    ("uz-UZ", "Uzbek"),
    ("vi-VN", "Vietnamese"),
];

/// Whether Gemini refused the key tried last, until one works: kept for the app's run, so the
/// banner doesn't call the key ready again in a window opened later.
#[derive(Default)]
struct KeyRefused(bool);

impl Global for KeyRefused {}

/// What a test of the key said. A request that didn't reach Gemini says nothing about the key.
pub(super) fn note_key_check(res: &Result<String, String>, cx: &mut gpui_kit::App) {
    match res {
        Ok(_) => cx.set_global(KeyRefused(false)),
        Err(e) if e == gitviber_voice::KEY_REFUSED => cx.set_global(KeyRefused(true)),
        Err(_) => {}
    }
}

fn key_refused(cx: &gpui_kit::App) -> bool {
    cx.try_global::<KeyRefused>().is_some_and(|k| k.0)
}

/// What the banner says of dictation: its badge, title and what to do.
fn banner_words(
    enabled: bool,
    has_key: bool,
    refused: bool,
    tap: bool,
) -> (&'static str, &'static str, &'static str) {
    if !enabled {
        (
            "Off",
            "Voice dictation is off",
            "Turn it on below to dictate into the text field you're in, or your terminal.",
        )
    } else if !has_key {
        (
            "Key needed",
            "Add a Gemini API key to start",
            "Paste your key below and save it.",
        )
    } else if refused {
        (
            "Key refused",
            "Gemini refused your API key",
            "Paste a working key below and save it.",
        )
    } else if tap {
        (
            "Ready",
            "Ready to dictate",
            "Tap once to start, tap again to insert.",
        )
    } else {
        (
            "Ready",
            "Ready to dictate",
            "Hold your shortcut while speaking, release to insert.",
        )
    }
}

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
        let refused = key_refused(cx);
        let tap = s.voice_trigger == VoiceTriggerSetting::TapToToggle;
        let (badge_label, title, subtitle) = banner_words(s.voice_enabled, has_key, refused, tap);
        let dot_color = if !s.voice_enabled {
            t.muted_foreground
        } else if !has_key {
            t.modified
        } else if refused {
            t.destructive
        } else {
            t.added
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
        let caption = if testing {
            Some(("Checking the key…".to_string(), t.muted_foreground))
        } else if let Some((ok, msg)) = status_text.clone() {
            Some((msg, if ok { t.added } else { t.destructive }))
        } else if has_saved {
            None
        } else if has_env {
            Some((
                "Using GEMINI_API_KEY from your environment.".into(),
                t.muted_foreground,
            ))
        } else {
            Some((
                "Get a free or paid key in Google AI Studio.".into(),
                t.muted_foreground,
            ))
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
                            .disabled(testing)
                            .on_click(move |_, w, cx| {
                                let raw = input_save.read(cx).value().to_string();
                                save_key_and_clear(&weak_save, &input_save, &raw, w, cx);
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
                                            // No key, so none refused.
                                            cx.set_global(KeyRefused(false));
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
            .children(
                caption
                    .map(|(text, color)| div().text_size(rems(0.72)).text_color(color).child(text)),
            )
            .into_any_element()
    })
    .description("Saved on this computer. Anyone who can open your files could read it.");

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

    let lang_options: Vec<(String, String)> = std::iter::once(("auto", "Auto-detect"))
        .chain(LANGUAGES.iter().copied())
        .map(|(code, name)| (code.to_string(), name.to_string()))
        .collect();

    let mic_hint = if win.data.voice_mic_denied {
        "Microphone permission is currently denied in System Settings → Privacy → Microphone."
    } else {
        "The microphone dictation listens to."
    };

    Page::new().groups([
        Group::new().items([banner]),
        Group::new().title("Gemini Voice Dictation").items([
            switch(
                "Enable voice dictation",
                "Off by default. Your voice goes to Google Gemini only while you record.",
                |s| s.voice_enabled,
                |s, v| s.voice_enabled = v,
            ),
            key_row,
            segmented(
                "voice-style",
                "Transcription style",
                "Smart removes filler words, fixes punctuation and follows a correction made in \
                 the same breath (“Tuesday, no, Wednesday”). Verbatim keeps the words as spoken.",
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
                "Auto-detect also follows you when you switch languages mid-sentence.",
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
                "Tap to Toggle: tap to start, tap again to insert, with no key to hold down. Hold \
                 to Talk: record while you hold it.",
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
                    "Tap this key inside GitViber to dictate; macOS asks no extra permission. \
                     Shortcuts like ⌘C and holding ⌘ still work."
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
                "Terminals only; text fields are never submitted. Off by default so voice input \
                 never runs a shell command before you review it.",
                |s| s.voice_auto_submit,
                |s, v| s.voice_auto_submit = v,
            ),
            text(
                "voice-vocabulary",
                "Custom vocabulary",
                "Names and terms it should spell right, separated by commas (e.g. GitViber, \
                 GPUI, nextest).",
                "GitViber, GPUI, nextest",
                true,
                |s| s.voice_vocabulary.clone(),
                |s, v| s.voice_vocabulary = v.to_string(),
            ),
        ]),
    ])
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
            // Saved, then tried at once: the answer takes the caption's place.
            let _ = weak.update(cx, |w, cx| {
                w.data.voice_has_saved_key = true;
                w.test_voice_key(cx);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn a_refused_key_is_said_until_one_works(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            let said = |cx: &gpui_kit::App| banner_words(true, true, key_refused(cx), true).0;
            assert_eq!(said(cx), "Ready");
            note_key_check(&Err(gitviber_voice::KEY_REFUSED.into()), cx);
            assert_eq!(said(cx), "Key refused");
            // Not reaching Gemini says nothing about the key.
            note_key_check(&Err("Could not reach Gemini API: timed out".into()), cx);
            assert_eq!(said(cx), "Key refused");
            note_key_check(&Ok("Gemini API key verified.".into()), cx);
            assert_eq!(said(cx), "Ready");
        });
    }
}
