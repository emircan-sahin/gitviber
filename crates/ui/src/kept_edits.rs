//! Unsaved typing the editors keep on disk, by the folder it was typed in: each editor's crate
//! registers its store at startup. Removing a worktree would strand it there, where nothing lists
//! or opens it, so whoever removes a folder asks here first (`under`) and lets it go after
//! (`drop_under`). The stores are read into memory at their first use.

use gpui_kit::{App, Global};

/// One editor's store.
#[derive(Clone, Copy)]
pub struct Store {
    /// Every file with typing kept, as (folder, path in it).
    pub files: fn(&mut App) -> Vec<(String, String)>,
    /// Forgets what's kept for one of them.
    pub forget: fn(&str, &str, &mut App),
}

#[derive(Default)]
struct Stores(Vec<Store>);

impl Global for Stores {}

pub fn register(cx: &mut App, store: Store) {
    cx.default_global::<Stores>().0.push(store);
}

fn stores(cx: &App) -> Vec<Store> {
    cx.try_global::<Stores>()
        .map_or_else(Vec::new, |s| s.0.clone())
}

/// Where `file` of `folder` is inside `dir`; None when it's elsewhere. By the whole path: a
/// worktree inside another is also reached through the outer one's tree.
fn within(folder: &str, file: &str, dir: &str) -> Option<String> {
    let path = format!("{folder}/{file}");
    Some(path.strip_prefix(dir)?.strip_prefix('/')?.to_string())
}

/// The files under `dir` with typing kept, by their paths there, each once.
pub fn under(dir: &str, cx: &mut App) -> Vec<String> {
    let mut out = Vec::new();
    for store in stores(cx) {
        let files = (store.files)(cx);
        out.extend(files.iter().filter_map(|(d, f)| within(d, f, dir)));
    }
    out.sort();
    out.dedup();
    out
}

/// Forgets the typing kept for files under `dir`, which is gone.
pub fn drop_under(dir: &str, cx: &mut App) {
    for store in stores(cx) {
        for (folder, file) in (store.files)(cx) {
            if within(&folder, &file, dir).is_some() {
                (store.forget)(&folder, &file, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_under_its_folder_and_that_ones_parents_only() {
        let at = |folder, file, dir| within(folder, file, dir);
        assert_eq!(at("/w/a", "x.rs", "/w/a").as_deref(), Some("x.rs"));
        assert_eq!(at("/w/a/sub", "x.rs", "/w/a").as_deref(), Some("sub/x.rs"));
        assert_eq!(at("/w", "a/x.rs", "/w/a").as_deref(), Some("x.rs"));
        assert_eq!(at("/w/ab", "x.rs", "/w/a"), None);
        assert_eq!(at("/w", "a.rs", "/w/a"), None);
    }
}
