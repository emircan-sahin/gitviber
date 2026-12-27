//! Unsaved typing the editors keep on disk, by the folder it was typed in: each editor's crate
//! registers its store at startup. Removing or moving a worktree would strand it there, where
//! nothing lists or opens it, so whoever removes a folder asks here first (`under`) and lets it go
//! after (`drop_under`), and whoever moves one takes it along (`move_under`). A view made before
//! then mustn't write its typing back there (`mark`, `gone_since`). The stores are read into
//! memory at their first use.

use gpui_kit::{App, Global};

use crate::workspace::Selection;

/// One editor's store.
#[derive(Clone, Copy)]
pub struct Store {
    /// Every file with typing kept, as (folder, path in it).
    pub files: fn(&mut App) -> Vec<(String, String)>,
    /// Forgets what's kept for one of them.
    pub forget: fn(&str, &str, &mut App),
    /// Keeps what's kept for one of them as another, (folder, path in it) each.
    pub rename: fn((&str, &str), (&str, &str), &mut App),
}

#[derive(Default)]
struct Stores(Vec<Store>);

impl Global for Stores {}

/// Takes what else is kept by folder, like a commit message's draft, from a folder to where it
/// is now.
pub type Mover = fn(from: &str, to: &str, cx: &mut App);

#[derive(Default)]
struct Movers(Vec<Mover>);

impl Global for Movers {}

pub fn register_mover(cx: &mut App, mover: Mover) {
    cx.default_global::<Movers>().0.push(mover);
}

/// Whether an editor keeps typing for a tab of the project at `root` that shows `selection`.
pub type Holds = fn(root: &str, selection: &Selection, cx: &mut App) -> bool;

#[derive(Default)]
struct Holders(Vec<Holds>);

impl Global for Holders {}

pub fn register_holds(cx: &mut App, holds: Holds) {
    cx.default_global::<Holders>().0.push(holds);
}

/// Whether a tab not built yet (restored, or let go) has typing kept for it, which its view
/// will start from.
pub fn holds(root: &str, selection: &Selection, cx: &mut App) -> bool {
    let all = cx
        .try_global::<Holders>()
        .map_or_else(Vec::new, |h| h.0.clone());
    all.iter().any(|holds| holds(root, selection, cx))
}

/// The folders removed or moved away this run, in the order they went.
#[derive(Default)]
struct Gone(Vec<String>);

impl Global for Gone {}

/// Taken as an editor view is made, for `gone_since`.
pub fn mark(cx: &App) -> usize {
    cx.try_global::<Gone>().map_or(0, |g| g.0.len())
}

/// Whether `file` of `folder` was under a folder removed or moved away since `mark`: what a view
/// from before that holds is for a file that isn't there any more.
pub fn gone_since(mark: usize, folder: &str, file: &str, cx: &App) -> bool {
    cx.try_global::<Gone>().is_some_and(|g| {
        g.0[mark..]
            .iter()
            .any(|d| within(folder, file, d).is_some())
    })
}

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

/// Where (`folder`, `file`) is kept once `from` is at `to`; None when it didn't move.
fn moved(folder: &str, file: &str, from: &str, to: &str) -> Option<(String, String)> {
    let inside = |rest: &&str| rest.is_empty() || rest.starts_with('/');
    if let Some(rest) = folder.strip_prefix(from).filter(inside) {
        return Some((format!("{to}{rest}"), file.to_string()));
    }
    // Reached through an outer folder's tree.
    let path = format!("{to}/{}", within(folder, file, from)?);
    let file = path.strip_prefix(folder)?.strip_prefix('/')?;
    Some((folder.to_string(), file.to_string()))
}

/// Takes the typing kept for files under `from` along to `to`, where the folder is now.
pub fn move_under(from: &str, to: &str, cx: &mut App) {
    for store in stores(cx) {
        for (folder, file) in (store.files)(cx) {
            if let Some((new_folder, new_file)) = moved(&folder, &file, from, to) {
                (store.rename)((&folder, &file), (&new_folder, &new_file), cx);
            }
        }
    }
    let movers = cx
        .try_global::<Movers>()
        .map_or_else(Vec::new, |m| m.0.clone());
    for mover in movers {
        mover(from, to, cx);
    }
    cx.default_global::<Gone>().0.push(from.to_string());
}

/// Forgets the typing kept for files under `dir`, which is gone.
pub fn drop_under(dir: &str, cx: &mut App) {
    cx.default_global::<Gone>().0.push(dir.to_string());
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

    #[test]
    fn a_moved_folders_files_are_kept_where_they_went() {
        let at = |folder, file| moved(folder, file, "/w/a", "/w/z");
        let kept = |folder: &str, file: &str| Some((folder.to_string(), file.to_string()));
        assert_eq!(at("/w/a", "x.rs"), kept("/w/z", "x.rs"));
        assert_eq!(at("/w/a/sub", "x.rs"), kept("/w/z/sub", "x.rs"));
        assert_eq!(at("/w", "a/x.rs"), kept("/w", "z/x.rs"));
        assert_eq!(at("/w/ab", "x.rs"), None);
        assert_eq!(at("/w", "a.rs"), None);
    }
}
