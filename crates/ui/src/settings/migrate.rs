//! settings.json from earlier versions. `settingsVersion` says how many of the steps below a file
//! has been through; the rest run, in order, on the file as read, and are written with the next
//! change.
//!
//! A step renames, converts or splits a key. It never replaces a value a setting can take, an old
//! default included: that may be the user's choice. A new setting needs no step, as a missing key
//! is its default, unless it takes over from another key: then the step copies what that one said.

use serde_json::{Map, Value};

use super::schema::*;
use crate::keymap::{Overrides, Preset};

pub(super) const KEY: &str = "settingsVersion";
/// A step is never removed or moved: add to the end.
const STEPS: &[fn(&mut Map<String, Value>)] = &[reading_size, keymap_preset];
pub(super) const VERSION: u64 = STEPS.len() as u64;

/// Brings `file` up to this build's version. One from a newer build is left as it is.
pub(super) fn run(file: &mut Map<String, Value>) {
    let from = file.get(KEY).and_then(Value::as_u64).unwrap_or(0);
    if from >= VERSION {
        return;
    }
    for step in &STEPS[from as usize..] {
        step(file);
    }
    file.insert(KEY.into(), VERSION.into());
}

/// The reading size was an offset from the code font's (`readingFontOffset`) until 0.1.38.
fn reading_size(file: &mut Map<String, Value>) {
    if file.contains_key("readingFontSize") {
        return;
    }
    let Some(offset) = file
        .get("readingFontOffset")
        .and_then(f32::from_setting)
        .filter(|o| o.is_finite())
    else {
        return;
    };
    // The code font as that build had it: what the file said, in its range.
    let mut code = Settings::read(file);
    code.normalize();
    let size = ((code.code_font_size + offset) * 4.0 / 3.0)
        .round()
        .clamp(READING_FONT_MIN, READING_FONT_MAX);
    file.insert("readingFontSize".into(), size.into());
}

/// A file from before presets (0.1.22): its rebound keys were made over the classic ones.
fn keymap_preset(file: &mut Map<String, Value>) {
    let rebound = file
        .get("keybindings")
        .and_then(Overrides::from_setting)
        .is_some_and(|k| !k.is_empty());
    if !file.contains_key("keymapPreset") && rebound {
        file.insert("keymapPreset".into(), Preset::Classic.as_str().into());
    }
}
