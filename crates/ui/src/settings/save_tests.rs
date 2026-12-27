//! What loading and saving do to the file: only what the user changed, the keys the file lacked
//! and the version differ afterwards.

use serde_json::{Value, json};

use super::*;
use crate::test_support::config_dir;

/// Loads `file`, changes the word wrap, and reads back what's on disk.
fn saved_after_a_change(
    name: &str,
    file: &Value,
    cx: &mut gpui_kit::TestAppContext,
) -> Map<String, Value> {
    let path = config_dir(name).join("settings.json");
    std::fs::write(&path, file.to_string()).unwrap();
    cx.update(init);
    cx.run_until_parked();
    cx.update(store::flush);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        file.to_string(),
        "loading writes nothing"
    );
    cx.update(|cx| Settings::update(cx, |s| s.word_wrap = !s.word_wrap));
    cx.run_until_parked();
    cx.update(store::flush);
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

/// The keys of `file` whose value the save changed.
fn rewritten<'a>(file: &'a Value, saved: &Map<String, Value>) -> Vec<&'a str> {
    file.as_object()
        .unwrap()
        .iter()
        .filter(|(k, v)| saved.get(*k) != Some(*v))
        .map(|(k, _)| k.as_str())
        .collect()
}

#[gpui_kit::test]
fn a_value_this_build_cant_read_stays_until_its_changed(cx: &mut gpui_kit::TestAppContext) {
    let file = json!({
        "wordWrap": false,
        // Newer themes and fonts, a size and a line height out of this build's range, one wrong
        // type, and a key binding for a command it doesn't have.
        "terminalTheme": "future-theme",
        "terminalFont": "Berkeley Mono",
        "terminalLineHeight": 1.45,
        "codeFontSize": 40,
        "uiScale": "big",
        "keybindings": {"future.command": ["cmd+u"]},
        "theirs": [1],
    });
    let saved = saved_after_a_change("settings-keep", &file, cx);
    assert_eq!(rewritten(&file, &saved), ["wordWrap"]);
    assert_eq!(saved["wordWrap"], true);
    assert_eq!(saved[migrate::KEY], migrate::VERSION);
    cx.update(|cx| Settings::update(cx, |s| s.terminal_line_height = 1.2));
    cx.run_until_parked();
    cx.update(store::flush);
    let path = settings_path();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(saved["terminalLineHeight"], 1.2);
    assert_eq!(saved["terminalTheme"], "future-theme");
}

#[gpui_kit::test]
fn a_newer_versions_file_keeps_its_version(cx: &mut gpui_kit::TestAppContext) {
    let file = json!({
        "wordWrap": false,
        "settingsVersion": migrate::VERSION + 5,
        // A step's source key without its target: not this build's to convert.
        "readingFontOffset": 3.0,
    });
    let saved = saved_after_a_change("settings-newer", &file, cx);
    assert_eq!(rewritten(&file, &saved), ["wordWrap"]);
    assert_eq!(saved["readingFontSize"], 18.0, "the default");
}

#[gpui_kit::test]
fn a_migration_is_written_with_the_next_change(cx: &mut gpui_kit::TestAppContext) {
    let file = json!({
        "wordWrap": false,
        "settingsVersion": 0,
        "readingFontOffset": 3.0,
        "keybindings": {"git.push": ["cmd+u"]},
    });
    let saved = saved_after_a_change("settings-migrate", &file, cx);
    let mut changed = rewritten(&file, &saved);
    changed.sort_unstable();
    assert_eq!(changed, ["settingsVersion", "wordWrap"]);
    assert_eq!(saved["readingFontSize"], 22.0);
    assert_eq!(saved["keymapPreset"], "classic");
}

#[test]
fn each_step_runs_once_and_keeps_what_is_there() {
    let mut file = json!({
        "readingFontOffset": 3.0,
        "readingFontSize": 14.0,
        "keybindings": {"git.push": ["cmd+u"]},
        "keymapPreset": "vscode",
    });
    let was = file.clone();
    migrate::run(file.as_object_mut().unwrap());
    assert_eq!(file["readingFontSize"], was["readingFontSize"]);
    assert_eq!(file["keymapPreset"], was["keymapPreset"]);
    assert_eq!(file[migrate::KEY], migrate::VERSION);
}

#[test]
fn a_backup_restores_what_it_says_and_leaves_the_rest() {
    let now = Settings {
        terminal_line_height: 1.0,
        voice_enabled: true,
        sign_off_repos: vec!["/r".into()],
        reading_font_size: 18.,
        ..Settings::default()
    };
    let old = now
        .restored(
            r#"{"terminalLineHeight": 1.2, "readingFontOffset": 3.0, "signOffRepos": [],
            "theirs": 1}"#,
        )
        .unwrap();
    assert_eq!(old.terminal_line_height, 1.2);
    assert_eq!(old.reading_font_size, 22., "converted as a load would");
    assert!(old.voice_enabled, "newer than the backup");
    assert_eq!(old.sign_off_repos, ["/r"]);
    assert!(now.restored("[]").is_err());
}
