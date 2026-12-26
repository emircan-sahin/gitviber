//! Typing in a file tab that isn't saved yet, kept across closing the project, quitting and a
//! crash (file-edits.json beside the settings): the file's next tab starts from it. A diff's typing
//! has a file of its own (Changes' edits.json): the two editors of a file mustn't take each other's.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gitviber_ui::store::{self, config_dir, write_in_background};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Past this an edit isn't written on each pause in the typing, but when its view goes, before a
/// save and at quit.
pub(crate) const MAX_PAUSE_BYTES: usize = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Edit {
    /// What's typed, as the file would hold it.
    pub text: String,
    /// `code::text_hash` of the file as it was when the typing began.
    pub base: u64,
}

/// By repo root, then the file's path in it. Not capped by count: it's work nobody else has.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
struct Edits(BTreeMap<String, BTreeMap<String, Edit>>);

impl Global for Edits {}

fn path() -> PathBuf {
    config_dir().join("file-edits.json")
}

fn edits(cx: &mut App) -> &mut Edits {
    if !cx.has_global::<Edits>() {
        let path = path();
        let read = store::read_object(&path).map(|o| serde_json::from_value(Value::Object(o)));
        let read = match read {
            Some(Ok(edits)) => edits,
            // Another build's: set aside, not written over by the next key typed.
            Some(Err(_)) => {
                store::quarantine(&path);
                Edits::default()
            }
            None => Edits::default(),
        };
        cx.set_global::<Edits>(read);
    }
    cx.global_mut::<Edits>()
}

pub(crate) fn get(root: &str, file: &str, cx: &mut App) -> Option<Edit> {
    edits(cx).0.get(root)?.get(file).cloned()
}

/// Keeps `edit` for the file (None: nothing in it is unsaved), and writes them.
pub(crate) fn set(root: &str, file: &str, edit: Option<Edit>, cx: &mut App) {
    let all = edits(cx);
    if all.0.get(root).and_then(|f| f.get(file)) == edit.as_ref() {
        return;
    }
    match edit {
        Some(e) => {
            let files = all.0.entry(root.to_string()).or_default();
            files.insert(file.to_string(), e);
        }
        None => {
            if let Some(files) = all.0.get_mut(root) {
                files.remove(file);
                if files.is_empty() {
                    all.0.remove(root);
                }
            }
        }
    }
    let text = serde_json::to_string(&*all).unwrap_or_default();
    write_in_background(cx, path(), text);
}

/// Waits for what was kept to be on the disk; off the UI thread, before a save writes over the
/// file: cut short there, the text is still here.
pub(crate) fn settle() {
    store::settle(&path());
}
