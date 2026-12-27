//! Typing in a file tab that isn't saved yet, kept across closing the project, quitting and a
//! crash (file-edits.json beside the settings): the file's next tab starts from it. A diff's typing
//! has a file of its own (Changes' edits.json): the two editors of a file mustn't take each other's.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gitviber_ui::kept_edits;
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

/// This store, for who removes a folder.
pub(crate) const KEPT: kept_edits::Store = kept_edits::Store {
    files: |cx| {
        let all = edits(cx).0.iter();
        all.flat_map(|(root, files)| files.keys().map(|f| (root.clone(), f.clone())))
            .collect()
    },
    forget: |root, file, cx| set(root, file, None, cx),
    rename: |(root, file), (to_root, to_file), cx| {
        let edit = get(root, file, cx);
        set(root, file, None, cx);
        set(to_root, to_file, edit, cx);
    },
};

fn write(cx: &mut App) {
    let text = serde_json::to_string(cx.global::<Edits>()).unwrap_or_default();
    write_in_background(cx, path(), text);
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
    write(cx);
}

/// Waits for what was kept to be on the disk; off the UI thread, before a save writes over the
/// file: cut short there, the text is still here.
pub(crate) fn settle() {
    store::settle(&path());
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn who_removes_a_folder_finds_and_drops_its_typing(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("files-kept-edits");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            crate::init(cx);
            let edit = |text: &str| {
                Some(Edit {
                    text: text.into(),
                    base: 1,
                })
            };
            set("/w/gone", "a.rs", edit("a"), cx);
            set("/w/stays", "b.rs", edit("b"), cx);
            assert_eq!(kept_edits::under("/w/gone", cx), ["a.rs"]);
            kept_edits::drop_under("/w/gone", cx);
            assert_eq!(get("/w/gone", "a.rs", cx), None);
            assert_eq!(get("/w/stays", "b.rs", cx), edit("b"));
            kept_edits::move_under("/w/stays", "/w/moved", cx);
            assert_eq!(get("/w/stays", "b.rs", cx), None);
            assert_eq!(get("/w/moved", "b.rs", cx), edit("b"));
        });
    }
}
