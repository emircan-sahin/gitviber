//! The user's settings: the old app's keys and defaults, kept as JSON in the app's config dir.
//! A value that is missing, of the wrong type or out of range falls back to its default, field by
//! field; keys this build doesn't know are kept as they were, for the build that wrote them.
//!
//! Only what the user changes is written over: a value this build can't read stays in the file as
//! it was, for the build that can. `migrate` brings files of earlier versions up to date.
//!
//! Read with `Settings::get(cx)`, change with `Settings::update(cx, |s| ..)`, follow with
//! `cx.observe_global::<Settings>(..)`.

mod migrate;
mod schema;

use std::path::PathBuf;

use gpui_kit::{App, Global, PinchEvent, TouchPhase};
use serde_json::{Map, Value};

pub use schema::*;

use crate::store;

impl Global for Settings {}

/// Trackpad pinch travel that makes one zoom step, matching the terminal and reading views.
pub const PINCH_STEP: f32 = 0.08;

/// Accumulates trackpad `PinchEvent` deltas into discrete zoom steps (`-1`, `0`, or `1`),
/// ignoring micro-pinches below [`PINCH_STEP`] and resetting cleanly between gestures.
#[derive(Clone, Copy, Debug, Default)]
pub struct PinchZoom {
    travel: f32,
}

impl PinchZoom {
    pub const fn new() -> Self {
        Self { travel: 0.0 }
    }

    /// Feeds one pinch event and returns the zoom direction (`1` zoom in, `-1` zoom out, `0` none).
    pub fn step(&mut self, event: &PinchEvent) -> i32 {
        match event.phase {
            TouchPhase::Started => {
                self.travel = 0.0;
            }
            TouchPhase::Cancelled => {
                self.travel = 0.0;
                return 0;
            }
            TouchPhase::Moved | TouchPhase::Ended => {}
        }
        if !event.delta.is_finite() {
            return 0;
        }
        let travel = self.travel + event.delta;
        let dir = if travel.abs() >= PINCH_STEP {
            self.travel = 0.0;
            if travel > 0.0 { 1 } else { -1 }
        } else {
            self.travel = travel;
            0
        };
        if matches!(event.phase, TouchPhase::Ended) {
            self.travel = 0.0;
        }
        dir
    }
}

impl Settings {
    pub fn get(cx: &App) -> &Settings {
        cx.global::<Settings>()
    }

    /// Applies `f`, keeps the values in range, stores the file and tells the observers.
    pub fn update(cx: &mut App, f: impl FnOnce(&mut Settings)) {
        let before = Settings::get(cx).clone();
        let mut next = before.clone();
        f(&mut next);
        next.normalize();
        if next == before {
            return;
        }
        cx.set_global(next);
        save(cx);
    }

    /// Back to the defaults, except what the user built up rather than chose: the repos they
    /// sign off in, their own Open in apps, the folder clones go to.
    pub fn reset(cx: &mut App) {
        Settings::update(cx, |s| *s = s.reset_value());
    }

    /// The defaults with what `reset` keeps from these settings.
    pub fn reset_value(&self) -> Settings {
        Settings {
            sign_off_repos: self.sign_off_repos.clone(),
            open_in_custom: self.open_in_custom.clone(),
            clone_parent: self.clone_parent.clone(),
            ..Settings::default()
        }
    }

    /// These with what `text`, a settings.json from an earlier version, says over them. A setting
    /// the file lacks stays as it is, and so does what `reset` keeps.
    pub fn restored(&self, text: &str) -> Result<Settings, String> {
        let Ok(Value::Object(mut file)) = serde_json::from_str(text) else {
            return Err("it isn't a settings file".into());
        };
        migrate::run(&mut file);
        let mut map = self.to_map();
        for (key, value) in file {
            if let Some(now) = map.get_mut(&key) {
                *now = value;
            }
        }
        let mut out = Settings::read(&map);
        out.normalize();
        out.sign_off_repos = self.sign_off_repos.clone();
        out.open_in_custom = self.open_in_custom.clone();
        out.clone_parent = self.clone_parent.clone();
        Ok(out)
    }

    /// Moves the interface scale one step along UI_SCALES; 0 resets it.
    pub fn step_ui_scale(cx: &mut App, dir: i32) {
        Settings::update(cx, |s| s.ui_scale = step(UI_SCALES, s.ui_scale, dir, 1.0));
    }

    /// Moves the code font a half point; 0 resets it.
    pub fn step_code_font(cx: &mut App, dir: i32) {
        Settings::update(cx, |s| {
            s.code_font_size = if dir == 0 {
                DEFAULT_FONT_SIZE
            } else {
                s.code_font_size + dir as f32 * 0.5
            }
        });
    }

    /// Moves the reading & markdown font size a point; 0 resets it.
    pub fn step_reading_size(cx: &mut App, dir: i32) {
        Settings::update(cx, |s| {
            s.reading_font_size = if dir == 0 {
                DEFAULT_READING_FONT_SIZE
            } else {
                (s.reading_font_size + dir as f32).clamp(READING_FONT_MIN, READING_FONT_MAX)
            }
        });
    }

    /// Moves the terminal font a point; 0 resets it.
    pub fn step_terminal_font(cx: &mut App, dir: i32) {
        Settings::update(cx, |s| {
            s.terminal_font_size = if dir == 0 {
                DEFAULT_TERMINAL_FONT_SIZE
            } else {
                s.terminal_font_size + dir as f32
            }
        });
    }

    /// Whether any zoom or text size setting differs from its default.
    pub fn has_custom_sizes(&self) -> bool {
        let d = Settings::default();
        self.ui_scale != d.ui_scale
            || self.code_font_size != d.code_font_size
            || self.terminal_font_size != d.terminal_font_size
            || self.reading_font_size != d.reading_font_size
    }

    /// Resets app zoom, code/diff, terminal and reading text sizes to their defaults.
    pub fn reset_all_sizes(cx: &mut App) {
        let d = Settings::default();
        Settings::update(cx, |s| {
            s.ui_scale = d.ui_scale;
            s.code_font_size = d.code_font_size;
            s.terminal_font_size = d.terminal_font_size;
            s.reading_font_size = d.reading_font_size;
        });
    }

    pub fn reset_terminal_appearance(&mut self) {
        self.take_terminal_appearance(&Settings::default());
    }

    /// The terminal's look as `from` has it.
    pub fn take_terminal_appearance(&mut self, from: &Settings) {
        self.terminal_font = from.terminal_font;
        self.terminal_font_size = from.terminal_font_size;
        self.terminal_font_weight = from.terminal_font_weight;
        self.terminal_line_height = from.terminal_line_height;
        self.terminal_theme = from.terminal_theme;
        self.terminal_bold_is_bright = from.terminal_bold_is_bright;
        self.terminal_minimum_contrast = from.terminal_minimum_contrast;
        self.terminal_cursor = from.terminal_cursor;
        self.terminal_cursor_blink = from.terminal_cursor_blink;
        self.terminal_smooth_scroll = from.terminal_smooth_scroll;
    }

    /// Parses a settings file's text; anything unreadable is a default.
    pub fn from_json(text: &str) -> Settings {
        Self::from_value(&serde_json::from_str(text).unwrap_or(Value::Null)).0
    }

    pub(crate) fn from_value(value: &Value) -> (Settings, Map<String, Value>) {
        let mut map = value.as_object().cloned().unwrap_or_default();
        migrate::run(&mut map);
        let mut settings = Settings::read(&map);
        settings.normalize();
        let known: Vec<String> = Settings::keys().collect();
        map.retain(|k, _| !known.contains(k) && k != migrate::KEY);
        (settings, map)
    }

    /// The known keys as the file has them. An f32 is written as typed (1.2, not the
    /// 1.2000000476837158 it widens to), which also reads back as unchanged from the file.
    fn to_map(&self) -> Map<String, Value> {
        let Ok(Value::Object(mut map)) = serde_json::to_value(self) else {
            return Map::new();
        };
        for v in map.values_mut() {
            if let Some(n) = v.as_f64()
                && v.is_f64()
                && f64::from(n as f32) == n
                && let Some(short) = (n as f32)
                    .to_string()
                    .parse()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
            {
                *v = Value::Number(short);
            }
        }
        map
    }

    /// The keys a save writes: the settings, and the version the file is brought to.
    fn to_file(&self) -> Map<String, Value> {
        let mut map = self.to_map();
        map.insert(migrate::KEY.into(), migrate::VERSION.into());
        map
    }

    /// What `file` is taken to say once loaded as these settings, so that a save writes only what
    /// changes after this: each setting as this build reads it, so that a value it can't read (or
    /// brought into range) keeps its text on disk. What a migration step converted, and an older
    /// version, are as the file still has them: written with the next change.
    fn as_read(&self, file: &Map<String, Value>) -> Map<String, Value> {
        let mut migrated = file.clone();
        migrate::run(&mut migrated);
        let mut seen = self.to_file();
        for (key, was) in file {
            if migrated.get(key) != Some(was) {
                seen.insert(key.clone(), was.clone());
            }
        }
        seen
    }

    /// The file's text: the known keys as this build has them, then what it didn't know.
    pub fn to_json(&self, unknown: &Map<String, Value>) -> String {
        let mut map = self.to_file();
        for (k, v) in unknown {
            map.entry(k.clone()).or_insert_with(|| v.clone());
        }
        serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_default()
    }
}

/// `value`'s neighbour `dir` steps along `steps`; 0 is `reset`.
fn step(steps: &[f32], value: f32, dir: i32, reset: f32) -> f32 {
    if dir == 0 {
        return reset;
    }
    let i = steps.iter().position(|s| *s == value).unwrap_or(0) as i32;
    steps[(i + dir).clamp(0, steps.len() as i32 - 1) as usize]
}

pub fn settings_path() -> PathBuf {
    store::config_dir().join("settings.json")
}

/// Writes the keys that changed into the file as it is now: a hand edit to another key, or
/// keys this build doesn't know, stay.
fn save(cx: &mut App) {
    let map = Settings::get(cx).to_file();
    store::save_object(cx, settings_path(), map);
}

/// A file that can't be read is moved aside (`settings.json.bad-<time>`) rather than replaced
/// by the defaults at the next save.
pub(crate) fn init(cx: &mut App) {
    let path = settings_path();
    let file = store::read_object(&path).unwrap_or_default();
    let (settings, _) = Settings::from_value(&Value::Object(file.clone()));
    store::take_as_read(&path, settings.as_read(&file));
    cx.set_global(settings);
}

#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod save_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    #[test]
    fn empty_and_broken_files_give_the_defaults() {
        assert_eq!(Settings::from_json(""), Settings::default());
        assert_eq!(Settings::from_json("{not json"), Settings::default());
        assert_eq!(Settings::from_json("[1,2]"), Settings::default());
    }

    /// A value that equals an old release's default is as much a choice as any other: every
    /// save writes all keys, so the file can't tell the two apart. New defaults are for new
    /// installs and for keys the file doesn't have.
    #[test]
    fn a_saved_look_stays_though_it_was_once_the_default() {
        let old = r#"{"terminalFont":"Editor","terminalFontSize":13,"terminalFontWeight":400,
            "terminalLineHeight":1.2,"terminalTheme":"app","terminalCursor":"block"}"#;
        let s = Settings::from_json(old);
        assert_eq!(s.terminal_font, TerminalFont::Editor);
        assert_eq!(s.terminal_font_size, 13.);
        assert_eq!(s.terminal_font_weight, 400);
        assert_eq!(s.terminal_line_height, 1.2);
        assert_eq!(s.terminal_theme, TerminalColorTheme::App);
        assert_eq!(s.terminal_cursor, TerminalCursor::Block);
        assert!(s.terminal_smooth_scroll, "a key the file lacks");
        let retired = Settings::from_json(r#"{"terminalTheme":"ghostty","terminalFontSize":16}"#);
        assert_eq!(retired.terminal_theme, TerminalColorTheme::GruberDarker);
        assert_eq!(retired.terminal_font_size, 16.);
        assert_eq!(TerminalColorTheme::parse("ghostty"), None);
    }

    #[test]
    fn keys_are_the_old_apps() {
        let json: Value = serde_json::from_str(&Settings::default().to_json(&Map::new())).unwrap();
        let map = json.as_object().unwrap();
        for key in [
            "codeFont",
            "customCodeFont",
            "codeFontSize",
            "codeFontWeight",
            "lineHeight",
            "appearance",
            "darkTheme",
            "lightTheme",
            "windowOpacity",
            "backgroundBlur",
            "terminalGlass",
            "uiFont",
            "uiFontWeight",
            "syntaxTheme",
            "lightSyntaxTheme",
            "uiScale",
            "terminalFontSize",
            "browserParkAfterMin",
            "keybindings",
            "signOffRepos",
            "openInCustom",
            "sidebarProjects",
        ] {
            assert!(map.contains_key(key), "{key}");
        }
        assert_eq!(
            map.len(),
            Settings::keys().count() + 1,
            "and settingsVersion"
        );
        assert_eq!(map["codeFontSize"], 13.5);
        assert_eq!(map["darkTheme"], "dark");
        assert_eq!(map["suggestCommand"], "claude -p");
        assert_eq!(map["cloneParent"], Value::Null);
    }

    #[test]
    fn a_bad_field_falls_back_alone() {
        let s = Settings::from_json(
            r#"{"uiScale": "big", "codeFontSize": 15, "darkTheme": "light", "lightTheme": "nord",
                "appearance": "dark", "windowOpacity": 3, "backgroundBlur": 17.4, "terminalFont": "Comic",
                "hiddenVaults": ["a", 2, "b"], "keybindings": {"git.push": ["CMD+U"], "nope": ["cmd+u"]}}"#,
        );
        assert_eq!(s.ui_scale, 1.0);
        assert_eq!(s.code_font_size, 15.0);
        assert_eq!(s.dark_theme, ThemeId::Dark);
        assert_eq!(s.light_theme, ThemeId::Light);
        assert_eq!(s.appearance, Appearance::Dark);
        assert_eq!(s.window_opacity, 50.0);
        assert_eq!(s.background_blur, 17.0);
        assert_eq!(s.terminal_font, TerminalFont::JetBrainsMono);
        assert_eq!(s.hidden_vaults, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(s.keybindings.len(), 1);
        assert_eq!(s.keybindings["git.push"], vec!["cmd+u".to_string()]);
    }

    #[test]
    fn values_are_kept_in_range() {
        let mut s = Settings {
            code_font_size: 99.3,
            terminal_font_size: 1.0,
            custom_code_font: " \"Fira\"; } ".into(),
            ui_font_weight: 700,
            terminal_scrollback: 7,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.code_font_size, CODE_FONT_MAX);
        assert_eq!(s.terminal_font_size, TERMINAL_FONT_MIN);
        // Kept as typed but for the quoting characters: a space mid-name gets typed too.
        assert_eq!(s.custom_code_font, " Fira  ");
        let mut typing = Settings {
            custom_code_font: "Fira ".into(),
            ..Settings::default()
        };
        typing.normalize();
        assert_eq!(typing.custom_code_font, "Fira ");
        assert_eq!(s.ui_font_weight, 500);
        assert_eq!(s.terminal_scrollback, 10_000);
    }

    #[test]
    fn decimals_are_written_as_typed() {
        let s = Settings {
            ui_scale: 1.2,
            line_height: 1.6,
            code_font_size: 13.5,
            ..Settings::default()
        };
        let text = s.to_json(&Map::new());
        assert!(text.contains("\"uiScale\": 1.2,"), "{text}");
        assert!(text.contains("\"lineHeight\": 1.6,"), "{text}");
        assert!(text.contains("\"codeFontSize\": 13.5,"), "{text}");
        assert_eq!(Settings::from_json(&text), s);
    }

    #[test]
    fn unknown_keys_survive_a_save() {
        let (s, unknown) =
            Settings::from_value(&serde_json::json!({"futureThing": [1], "uiScale": 1.2}));
        assert_eq!(s.ui_scale, 1.2);
        let text = s.to_json(&unknown);
        let back: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back["futureThing"], serde_json::json!([1]));
        assert_eq!(Settings::from_json(&text), s);
    }

    #[test]
    fn suggest_models_and_efforts_keep_known_presets_only() {
        let s = Settings::from_json(
            r#"{"suggestModels": {"claude": "opus", "nope": "x", "codex": 3},
                "suggestEfforts": {"claude": "max", "codex": "max", "pi": ""}}"#,
        );
        assert_eq!(s.suggest_models.len(), 1);
        assert_eq!(s.suggest_models["claude"], "opus");
        assert_eq!(
            s.suggest_efforts.get("claude").map(String::as_str),
            Some("max")
        );
        assert!(!s.suggest_efforts.contains_key("codex"));
        assert_eq!(s.suggest_efforts.get("pi").map(String::as_str), Some(""));
    }

    #[test]
    fn review_agent_settings_are_checked_on_load_and_reset() {
        let s = Settings::from_json(
            r#"{"reviewCommand": "codex exec", "reviewLanguage": "Türkçe",
                "reviewModels": {"claude": "opus", "nope": "x", "codex": 3},
                "reviewEfforts": {"claude": "max", "codex": "max", "pi": "", "llm": "high"}}"#,
        );
        assert_eq!(s.review_command.as_deref(), Some("codex exec"));
        assert_eq!(s.review_language, "Türkçe");
        assert_eq!(
            s.review_models.iter().collect::<Vec<_>>(),
            [(&"claude".to_string(), &"opus".to_string())]
        );
        // An effort its CLI doesn't have goes; "" (the CLI's own) stays.
        let efforts: Vec<_> = s
            .review_efforts
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(efforts, [("claude", "max"), ("pi", "")]);
        // A change is checked as a load is.
        let mut changed = s.clone();
        changed.review_models.insert("nope".into(), "x".into());
        changed.normalize();
        assert_eq!(changed.review_models, s.review_models);
        let reset = s.reset_value();
        assert_eq!(reset.review_command, None);
        assert!(reset.review_models.is_empty() && reset.review_efforts.is_empty());
        assert_eq!(reset.review_language, "English");
    }

    /// Only what changed goes into the file as it is now: a hand edit to another key and keys
    /// this build doesn't know stay, and an update that changes nothing writes nothing.
    #[gpui_kit::test]
    fn an_update_reaches_settings_json_and_keeps_the_rest(cx: &mut gpui_kit::TestAppContext) {
        let dir = crate::test_support::config_dir("settings-save");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"uiScale": 1.2, "theirs": [1]}"#).unwrap();
        let read = || -> Value {
            serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap())
                .unwrap()
        };
        cx.update(init);
        cx.update(|cx| Settings::update(cx, |s| s.code_font_size = 15.0));
        cx.run_until_parked();
        cx.update(store::flush);
        let saved = read();
        assert_eq!(saved["codeFontSize"], 15.0);
        assert_eq!(saved["uiScale"], 1.2);
        assert_eq!(saved["theirs"], serde_json::json!([1]));
        // Edited by hand meanwhile: the edit stays through the app's next change.
        let mut edited = saved.clone();
        edited["uiScale"] = 1.4.into();
        std::fs::write(&path, edited.to_string()).unwrap();
        cx.update(|cx| Settings::update(cx, |s| s.code_font_size = 16.0));
        cx.run_until_parked();
        cx.update(store::flush);
        let saved = read();
        assert_eq!(saved["codeFontSize"], 16.0);
        assert_eq!(saved["uiScale"], 1.4);
        assert_eq!(saved["theirs"], serde_json::json!([1]));
        std::fs::remove_file(&path).unwrap();
        cx.update(|cx| Settings::update(cx, |s| s.code_font_size = 16.0));
        cx.run_until_parked();
        cx.update(store::flush);
        assert!(!path.exists());
    }

    #[gpui_kit::test]
    fn the_reading_size_steps_independently_of_code_font(cx: &mut gpui_kit::TestAppContext) {
        crate::test_support::config_dir("settings-reading");
        cx.update(init);
        let get = |cx: &mut gpui_kit::TestAppContext| {
            cx.update(|cx| {
                let s = Settings::get(cx);
                (s.code_font_size, s.reading_font_size)
            })
        };
        assert_eq!(get(cx), (DEFAULT_FONT_SIZE, DEFAULT_READING_FONT_SIZE));
        cx.update(|cx| Settings::step_reading_size(cx, 1));
        assert_eq!(
            get(cx),
            (DEFAULT_FONT_SIZE, DEFAULT_READING_FONT_SIZE + 1.0)
        );
        // Stepping the code font does not move the reading size.
        cx.update(|cx| Settings::step_code_font(cx, 1));
        assert_eq!(get(cx), (14.0, DEFAULT_READING_FONT_SIZE + 1.0));
        for _ in 0..40 {
            cx.update(|cx| Settings::step_reading_size(cx, 1));
        }
        assert_eq!(get(cx), (14.0, READING_FONT_MAX));
        cx.update(|cx| Settings::step_reading_size(cx, -1));
        assert_eq!(get(cx), (14.0, READING_FONT_MAX - 1.0));
        for _ in 0..40 {
            cx.update(|cx| Settings::step_reading_size(cx, -1));
        }
        assert_eq!(get(cx), (14.0, READING_FONT_MIN));
        cx.update(|cx| Settings::step_reading_size(cx, 0));
        assert_eq!(get(cx), (14.0, DEFAULT_READING_FONT_SIZE));
    }

    #[test]
    fn legacy_reading_font_offset_migrates_to_reading_font_size() {
        assert_eq!(
            Settings::from_json(r#"{"readingFontOffset": 0}"#).reading_font_size,
            18.0
        );
        assert_eq!(
            Settings::from_json(r#"{"readingFontOffset": 1.5}"#).reading_font_size,
            20.0
        );
        assert_eq!(
            Settings::from_json(r#"{"readingFontOffset": 0, "codeFontSize": 15}"#)
                .reading_font_size,
            20.0
        );
        assert_eq!(
            Settings::from_json(r#"{"readingFontOffset": 3.0, "readingFontSize": 16}"#)
                .reading_font_size,
            16.0
        );
        assert_eq!(
            Settings::from_json(r#"{"readingFontOffset": -10}"#).reading_font_size,
            READING_FONT_MIN
        );
        assert_eq!(
            Settings::from_json(r#"{"readingFontOffset": 30}"#).reading_font_size,
            READING_FONT_MAX
        );
    }

    #[test]
    fn steps_walk_the_scale() {
        assert_eq!(step(UI_SCALES, 1.0, 1, 1.0), 1.1);
        assert_eq!(step(UI_SCALES, 1.5, 1, 1.0), 1.5);
        assert_eq!(step(UI_SCALES, 0.8, -1, 1.0), 0.8);
        assert_eq!(step(UI_SCALES, 1.3, 0, 1.0), 1.0);
    }

    #[test]
    fn reset_keeps_what_the_user_built_up() {
        let s = Settings {
            ui_scale: 1.3,
            sign_off_repos: vec!["/r".into()],
            clone_parent: Some("/c".into()),
            ..Settings::default()
        };
        let reset = s.reset_value();
        assert_eq!(reset.ui_scale, 1.0);
        assert_eq!(reset.sign_off_repos, vec!["/r".to_string()]);
        assert_eq!(reset.clone_parent.as_deref(), Some("/c"));
    }

    #[test]
    fn pinch_zoom_accumulates_past_deadzone_and_resets_between_gestures() {
        let ev = |delta, phase| PinchEvent {
            delta,
            phase,
            ..Default::default()
        };
        let mut p = PinchZoom::new();
        assert_eq!(p.step(&ev(0.05, TouchPhase::Moved)), 0);
        assert_eq!(p.step(&ev(0.04, TouchPhase::Moved)), 1);
        // Leftover travel cleared after stepping; micro-pinch alone does nothing.
        assert_eq!(p.step(&ev(-0.05, TouchPhase::Moved)), 0);
        assert_eq!(p.step(&ev(-0.04, TouchPhase::Moved)), -1);
        // Gesture ending clears partial travel so a later micro-pinch doesn't inherit it.
        assert_eq!(p.step(&ev(0.05, TouchPhase::Moved)), 0);
        assert_eq!(p.step(&ev(0.0, TouchPhase::Ended)), 0);
        assert_eq!(p.step(&ev(0.05, TouchPhase::Started)), 0);
        assert_eq!(p.step(&ev(0.0, TouchPhase::Cancelled)), 0);
        assert_eq!(p.step(&ev(0.05, TouchPhase::Moved)), 0);
        // Non-finite delta is ignored.
        assert_eq!(p.step(&ev(f32::NAN, TouchPhase::Moved)), 0);
    }

    #[gpui_kit::test]
    fn reset_all_sizes_restores_all_zoom_and_font_sizes_only(cx: &mut gpui_kit::TestAppContext) {
        crate::test_support::config_dir("settings-reset-sizes");
        cx.update(init);
        assert!(!cx.update(|cx| Settings::get(cx).has_custom_sizes()));
        cx.update(|cx| {
            Settings::update(cx, |s| {
                s.ui_scale = 1.3;
                s.code_font_size = 16.0;
                s.terminal_font_size = 18.0;
                s.reading_font_size = 22.0;
                s.word_wrap = true;
            });
        });
        assert!(cx.update(|cx| Settings::get(cx).has_custom_sizes()));
        cx.update(Settings::reset_all_sizes);
        cx.update(|cx| {
            let s = Settings::get(cx);
            let d = Settings::default();
            assert!(!s.has_custom_sizes());
            assert_eq!(s.ui_scale, d.ui_scale);
            assert_eq!(s.code_font_size, d.code_font_size);
            assert_eq!(s.terminal_font_size, d.terminal_font_size);
            assert_eq!(s.reading_font_size, d.reading_font_size);
            assert!(s.word_wrap, "non-size settings stay untouched");
        });
    }
}
