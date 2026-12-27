//! settings.json files as past releases wrote them (`fixtures/`, one pair per release that
//! changed the schema: every default, and every setting away from its default), loaded by this
//! build. An update may not change a value the file has.

use serde_json::{Map, Value};

use super::*;
use crate::keymap::IS_MAC;

macro_rules! releases {
    ($($version:literal),*) => {
        [$(
            (
                concat!($version, "-defaults"),
                include_str!(concat!("fixtures/", $version, "-defaults.json")),
            ),
            (
                concat!($version, "-custom"),
                include_str!(concat!("fixtures/", $version, "-custom.json")),
            ),
        )*]
    };
}

/// Keys a later release stopped reading. They stay in the file, and each says where its value
/// went.
const RETIRED: &[&str] = &[
    // 0.1.23's alone; dropped on purpose by 0.1.24 (see `markdown_font`).
    "readingFont",
    // Converted into `readingFontSize`, checked below.
    "readingFontOffset",
    // Dictation always streams now, with the recording as its fallback: nothing left to choose.
    "voiceModel",
];

/// Values only macOS can show, which `normalize` replaces elsewhere.
const MAC_ONLY: &[&str] = &["SF Mono", "Menlo", "Monaco", "Charter"];

fn parse(text: &str) -> Map<String, Value> {
    serde_json::from_str(text).expect("a fixture is a JSON object")
}

#[test]
fn every_past_releases_file_keeps_its_values() {
    let fixtures = releases!(
        "v0.1.18", "v0.1.20", "v0.1.22", "v0.1.23", "v0.1.24", "v0.1.30", "v0.1.31", "v0.1.32",
        "v0.1.36", "v0.1.37", "v0.1.38", "v0.1.40"
    );
    let known: Vec<String> = Settings::keys().collect();
    let mut changed = vec![];
    for (name, text) in fixtures {
        let file = parse(text);
        let (settings, _) = Settings::from_value(&Value::Object(file.clone()));
        let loaded = settings.to_map();
        for (key, value) in &file {
            if key == migrate::KEY {
                continue;
            }
            if !known.contains(key) {
                assert!(RETIRED.contains(&key.as_str()), "{name}: {key} is gone");
                continue;
            }
            if !IS_MAC && value.as_str().is_some_and(|v| MAC_ONLY.contains(&v)) {
                continue;
            }
            if loaded[key] != *value {
                changed.push(format!("{name}: {key} {value} -> {}", loaded[key]));
            }
        }
        if let (Some(offset), false) = (
            file.get("readingFontOffset").and_then(Value::as_f64),
            file.contains_key("readingFontSize"),
        ) {
            let code = file["codeFontSize"].as_f64().expect("a size");
            let want = ((code + offset) * 4. / 3.).round() as f32;
            assert_eq!(settings.reading_font_size, want, "{name}");
        }
    }
    assert!(changed.is_empty(), "{}", changed.join("\n"));
}

/// Chose a 1.2 line height on 0.1.35, saved any setting on 0.1.36 (which wrote its own defaults
/// for the keys it added, and 1.2 happened to be the line height one), then updated.
#[test]
fn a_line_height_chosen_before_it_was_the_default_stays() {
    let mut file = parse(include_str!("fixtures/v0.1.32-defaults.json"));
    file.insert("terminalLineHeight".into(), 1.2.into());
    for (key, value) in parse(include_str!("fixtures/v0.1.36-defaults.json")) {
        file.entry(key).or_insert(value);
    }
    let (s, _) = Settings::from_value(&Value::Object(file));
    assert_eq!(s.terminal_line_height, 1.2);
    assert_eq!(s.terminal_font, TerminalFont::Editor);
    assert_eq!(s.terminal_font_size, 13.);
    assert_eq!(s.terminal_cursor, TerminalCursor::Block);
    assert_eq!(s.terminal_theme, TerminalColorTheme::App);
}

/// The defaults, pinned: changing one, or adding a setting, is done here too, on purpose.
#[test]
fn the_defaults_are_the_pinned_ones() {
    let mut pinned = parse(include_str!("fixtures/defaults.json"));
    if !IS_MAC {
        pinned.insert("codeFont".into(), "JetBrains Mono".into());
        pinned.insert("voiceModifier".into(), "off".into());
    }
    let now = Settings::default().to_map();
    assert!(!pinned.contains_key(migrate::KEY), "not a setting");
    let mut wrong = vec![];
    for (key, value) in &now {
        match pinned.get(key) {
            None => wrong.push(format!("add to fixtures/defaults.json: \"{key}\": {value}")),
            Some(was) if was != value => wrong.push(format!(
                "{key}: the default was {was}, now {value}. Users who saved it keep {was}; \
                 whoever has no {key} in their file changes with the update."
            )),
            Some(_) => {}
        }
    }
    for key in pinned.keys().filter(|k| !now.contains_key(*k)) {
        wrong.push(format!(
            "{key} is gone: a setting is never renamed or removed without a migration"
        ));
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
