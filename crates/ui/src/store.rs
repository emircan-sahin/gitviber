//! Where the app keeps its files, and writing them without blocking a frame or losing what's
//! there: a file that can't be read is moved aside rather than overwritten, a save writes only
//! the keys this process changed into the file as it is on disk (another process's edits to the
//! rest stay), and one writer per file runs at a time, newest last.

use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};

use gpui_kit::{App, AppContext as _};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// As tauri.conf.json's identifier, so the native app's files sit where the old app's did.
pub const APP_ID: &str = "app.gitviber.desktop";

/// Makes `dir` the config dir for this process unless GITVIBER_CONFIG_DIR names one: for an
/// example binary, which shouldn't rewrite the app's own files. The first call wins.
pub fn use_config_dir(dir: PathBuf) {
    gitviber_core::paths::use_root(dir);
}

/// The app's config dir: ~/Library/Application Support/<id> on macOS, $XDG_CONFIG_HOME/<id> on
/// Linux, %APPDATA%\<id> on Windows. GITVIBER_CONFIG_DIR puts it elsewhere (tests, a second profile);
/// a test or example that sets none gets a private one, never the user's.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("GITVIBER_CONFIG_DIR") {
        return dir.into();
    }
    if let Some(dir) = gitviber_core::paths::own_root() {
        return dir;
    }
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
    };
    let base = if cfg!(target_os = "macos") {
        home().join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home().join(".config"))
    };
    base.join(APP_ID)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replaces `path` with `text` through a temporary file of its own (two writers never share
/// one), synced before the rename, so a crash mid-write leaves the old file.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    write_atomic_bytes(path, text.as_bytes())
}

pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // For the owner alone: unsaved text and agents' answers can hold secrets.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// `<name>.bad-<unix seconds>` beside `path`.
fn aside(path: &Path) -> Option<PathBuf> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(path.with_file_name(format!("{name}.bad-{secs}")))
}

/// Moves an unreadable file aside to `<name>.bad-<unix seconds>`, for the user to look at.
pub fn quarantine(path: &Path) -> Option<PathBuf> {
    let aside = aside(path)?;
    std::fs::rename(path, &aside).ok()?;
    eprintln!(
        "gitviber: {} couldn't be read; it's kept as {}",
        path.display(),
        aside.display()
    );
    Some(aside)
}

/// A store's file as `T`; its default when there's none. One that can't be read or doesn't
/// parse is moved aside (`quarantine`), so that the next save can't replace it with an empty one.
pub fn read_or_set_aside<T: DeserializeOwned + Default>(path: &Path) -> T {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| {
            quarantine(path);
            T::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => T::default(),
        Err(_) => {
            quarantine(path);
            T::default()
        }
    }
}

/// Copies a file that read only in part to `<name>.bad-<unix seconds>`, before it's saved
/// without what didn't read.
pub fn keep_copy(path: &Path) -> Option<PathBuf> {
    let aside = aside(path)?;
    write_atomic_bytes(&aside, &std::fs::read(path).ok()?).ok()?;
    eprintln!(
        "gitviber: part of {} couldn't be read and is left out; the file as it was is kept as {}",
        path.display(),
        aside.display()
    );
    Some(aside)
}

/// A file's JSON object; None when it isn't there. One that can't be read or isn't a JSON
/// object is moved aside (`quarantine`) and read as none, so the next save can't overwrite it.
pub fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let object = match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => Some(map),
            _ => {
                quarantine(path);
                None
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => {
            quarantine(path);
            None
        }
    };
    files()
        .0
        .lock()
        .unwrap()
        .entry(path.to_path_buf())
        .or_default()
        .last = Some(object.clone().unwrap_or_default());
    object
}

/// What the file at `path` is taken to say, replacing its text: a save writes the keys that differ
/// from this (see `save_object`). For a reader that changes values as it loads them.
pub(crate) fn take_as_read(path: &Path, object: Map<String, Value>) {
    files()
        .0
        .lock()
        .unwrap()
        .entry(path.to_path_buf())
        .or_default()
        .last = Some(object);
}

/// What a save writes over the file as it is now: `ours`' keys this process `changed`, and the
/// ones the file lacks; the rest stays as the file has it.
pub fn merge(
    on_disk: Option<Map<String, Value>>,
    ours: &Map<String, Value>,
    changed: &BTreeSet<String>,
) -> Map<String, Value> {
    let mut out = on_disk.unwrap_or_default();
    for (key, value) in ours {
        if changed.contains(key) || !out.contains_key(key) {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

/// What a file's writer has to write next.
enum Pending {
    /// The newest object, and every key changed since the last write, merged into the file.
    Merge(Map<String, Value>, BTreeSet<String>),
    /// The whole text, as it is.
    Text(String),
}

#[derive(Default)]
struct FileState {
    /// What this process last read or saved, to tell which keys a save changed. None until it
    /// did either.
    last: Option<Map<String, Value>>,
    waiting: Option<Pending>,
    writing: bool,
    /// The writer took `waiting` and is writing it now. Only this is waited for on a flush: a
    /// writer still queued may never run (a headless executor), so its work is done inline.
    in_flight: bool,
}

type Files = (Mutex<HashMap<PathBuf, FileState>>, Condvar);

fn files() -> &'static Files {
    static FILES: LazyLock<Files> = LazyLock::new(|| (Mutex::new(HashMap::new()), Condvar::new()));
    &FILES
}

fn write_pending(path: &Path, pending: Pending) {
    let report = |err| eprintln!("gitviber: couldn't write {}: {err}", path.display());
    match pending {
        Pending::Merge(ours, changed) => {
            if let Err(err) = write_merged(path, &ours, &changed) {
                report(err);
                not_saved(path, changed);
            }
        }
        // The next one holds everything again.
        Pending::Text(text) => {
            if let Err(err) = write_atomic(path, &text) {
                report(err);
            }
        }
    }
}

/// `keys` didn't reach the disk: the save that follows writes them, changed again or not.
fn not_saved(path: &Path, keys: BTreeSet<String>) {
    let mut map = files().0.lock().unwrap();
    let Some(file) = map.get_mut(path) else {
        return;
    };
    match (&mut file.waiting, &mut file.last) {
        (Some(Pending::Merge(_, waiting)), _) => waiting.extend(keys),
        // A first save, which changes nothing and only adds: as before any save.
        (_, last) if keys.is_empty() => *last = None,
        (_, Some(last)) => last.retain(|key, _| !keys.contains(key)),
        (_, None) => {}
    }
}

fn write_merged(
    path: &Path,
    ours: &Map<String, Value>,
    changed: &BTreeSet<String>,
) -> std::io::Result<()> {
    let on_disk = match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(Value::Object(map)) => Some(map),
            // Broken since it was read (a hand edit): kept, not written over.
            _ => {
                quarantine(path);
                None
            }
        },
        Err(_) => None,
    };
    let merged = merge(on_disk, ours, changed);
    let text = serde_json::to_string_pretty(&Value::Object(merged)).unwrap_or_default();
    write_atomic(path, &text)
}

/// Saves `ours` off the main thread: only the keys that differ from what this process last read
/// or saved are written into the file. Saves made while one is being written wait and go as one.
/// A process that never read the file can't tell what it changed: its first save only adds keys
/// the file lacks, so defaults never replace what's there.
pub fn save_object(cx: &mut App, path: PathBuf, ours: Map<String, Value>) {
    let (lock, _) = files();
    {
        let mut map = lock.lock().unwrap();
        let file = map.entry(path.clone()).or_default();
        let changed: BTreeSet<String> = match &file.last {
            Some(last) => ours
                .iter()
                .filter(|(k, v)| last.get(*k) != Some(*v))
                .map(|(k, _)| k.clone())
                .collect(),
            None => BTreeSet::new(),
        };
        if changed.is_empty() && file.last.is_some() {
            return;
        }
        file.last = Some(ours.clone());
        let keys = match file.waiting.take() {
            Some(Pending::Merge(_, mut keys)) => {
                keys.extend(changed);
                keys
            }
            _ => changed,
        };
        file.waiting = Some(Pending::Merge(ours, keys));
        if file.writing {
            return;
        }
        file.writing = true;
    }
    spawn_writer(cx, path);
}

/// Writes `text` over the file off the main thread, one writer per file, newest text last: a
/// slider's drag of saves can't land out of order. A failure is reported and the app goes on.
pub fn write_in_background(cx: &mut App, path: PathBuf, text: String) {
    {
        let mut map = files().0.lock().unwrap();
        let file = map.entry(path.clone()).or_default();
        file.waiting = Some(Pending::Text(text));
        if file.writing {
            return;
        }
        file.writing = true;
    }
    spawn_writer(cx, path);
}

fn spawn_writer(cx: &mut App, path: PathBuf) {
    let (lock, done) = files();
    cx.background_spawn(async move {
        loop {
            let next = {
                let mut map = lock.lock().unwrap();
                let file = map.entry(path.clone()).or_default();
                let next = file.waiting.take();
                file.in_flight = next.is_some();
                if next.is_none() {
                    file.writing = false;
                    done.notify_all();
                }
                next
            };
            let Some(pending) = next else { break };
            write_pending(&path, pending);
            if let Some(file) = lock.lock().unwrap().get_mut(&path) {
                file.in_flight = false;
            }
            done.notify_all();
        }
    })
    .detach();
}

/// Writes what waits for `path`, on this thread, after a write of it in flight. Blocks: for a
/// background thread that goes on only once it's on the disk.
pub fn settle(path: &Path) {
    let (lock, done) = files();
    let mut map = lock.lock().unwrap();
    while map.get(path).is_some_and(|f| f.in_flight) {
        map = done.wait(map).unwrap();
    }
    let Some(file) = map.get_mut(path) else {
        return;
    };
    let Some(waiting) = file.waiting.take() else {
        return;
    };
    // Held as the writer holds it: nobody else writes this file meanwhile.
    file.in_flight = true;
    drop(map);
    write_pending(path, waiting);
    if let Some(file) = lock.lock().unwrap().get_mut(path) {
        file.in_flight = false;
    }
    done.notify_all();
}

/// Writes what is still waiting, on this thread, after the write in flight: for quitting, when
/// background work stops.
pub fn flush(_: &mut App) {
    let (lock, done) = files();
    let mut map = lock.lock().unwrap();
    while map.values().any(|f| f.in_flight) {
        map = done.wait(map).unwrap();
    }
    let waiting: Vec<(PathBuf, Pending)> = map
        .iter_mut()
        .filter_map(|(path, f)| f.waiting.take().map(|p| (path.clone(), p)))
        .collect();
    drop(map);
    for (path, pending) in waiting {
        write_pending(&path, pending);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        crate::test_support::temp_dir(&format!("store-{name}"))
    }

    /// New or written over a file others could read, and the copy of one that read in part.
    #[cfg(unix)]
    #[test]
    fn files_are_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp("owner");
        let path = dir.join("file-edits.json");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        write_atomic(&path, "{}").unwrap();
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(mode(&keep_copy(&path).unwrap()), 0o600);
        write_atomic(&path, "{\"a\":1}").unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn an_unreadable_file_is_kept_aside() {
        let dir = temp("bad");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{\"uiScale\": 1.2,").unwrap();
        assert!(read_object(&path).is_none());
        assert!(!path.exists());
        let aside: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings.json.bad-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            std::fs::read_to_string(aside[0].path()).unwrap(),
            "{\"uiScale\": 1.2,"
        );
        // A missing file is no reason to move anything.
        assert!(read_object(&dir.join("none.json")).is_none());
    }

    fn aside_of(dir: &Path, name: &str) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{name}.bad-"))
            })
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect()
    }

    /// A store that reads as empty because it couldn't be read mustn't then be saved over it.
    #[test]
    fn a_store_that_doesnt_parse_is_set_aside() {
        let dir = temp("typed");
        let path = dir.join("refs.json");
        assert_eq!(read_or_set_aside::<Vec<u32>>(&path), Vec::<u32>::new());
        std::fs::write(&path, "[1, 2]").unwrap();
        assert_eq!(read_or_set_aside::<Vec<u32>>(&path), [1, 2]);
        assert!(path.exists());
        // A field of another type, as a later build may write.
        std::fs::write(&path, r#"[1, "two"]"#).unwrap();
        assert_eq!(read_or_set_aside::<Vec<u32>>(&path), Vec::<u32>::new());
        assert!(!path.exists());
        assert_eq!(aside_of(&dir, "refs.json"), [r#"[1, "two"]"#]);
    }

    /// A full disk, say: what didn't reach the file still counts as changed.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_write_that_failed_is_made_by_the_next_save(cx: &mut gpui_kit::TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp("failed-write");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"a": 1, "b": 1}"#).unwrap();
        let ours = |a: u32| {
            let ours = serde_json::json!({ "a": a, "b": 1 });
            ours.as_object().cloned().unwrap()
        };
        let writable = |mode| {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let save = |ours, cx: &mut gpui_kit::TestAppContext| {
            cx.update(|cx| {
                save_object(cx, path.clone(), ours);
                flush(cx);
            });
        };
        let on_disk = || read_object(&path).map(Value::Object);
        assert!(on_disk().is_some());
        writable(0o500);
        save(ours(2), cx);
        writable(0o700);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, r#"{"a": 1, "b": 1}"#, "the write failed");
        // Nothing changed since, as far as the app goes.
        save(ours(2), cx);
        assert_eq!(on_disk(), Some(serde_json::json!({ "a": 2, "b": 1 })));

        // A first save, which only adds what the file lacks, is made again too.
        let path = dir.join("fresh.json");
        writable(0o500);
        cx.update(|cx| {
            save_object(cx, path.clone(), ours(3));
            flush(cx);
        });
        writable(0o700);
        assert!(!path.exists());
        cx.update(|cx| {
            save_object(cx, path.clone(), ours(3));
            flush(cx);
        });
        assert!(path.exists());
    }

    #[gpui_kit::test]
    fn a_file_broken_since_it_was_read_is_kept(cx: &mut gpui_kit::TestAppContext) {
        let dir = temp("broken-later");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{\"a\": 1,").unwrap();
        let ours = serde_json::json!({ "a": 2 }).as_object().cloned().unwrap();
        cx.update(|cx| {
            save_object(cx, path.clone(), ours);
            flush(cx);
        });
        assert_eq!(aside_of(&dir, "settings.json"), ["{\"a\": 1,"]);
    }

    /// Settings::default() saved by a process that never loaded the user's file.
    #[gpui_kit::test]
    fn a_save_without_a_read_only_adds(cx: &mut gpui_kit::TestAppContext) {
        let path = temp("unread").join("settings.json");
        std::fs::write(&path, r#"{ "a": 1, "theirs": true }"#).unwrap();
        let save = |cx: &mut gpui_kit::TestAppContext, ours: Value| -> Value {
            cx.update(|cx| {
                save_object(cx, path.clone(), ours.as_object().cloned().unwrap());
                flush(cx);
            });
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
        };
        assert_eq!(
            save(cx, serde_json::json!({ "a": 0, "b": 0 })),
            serde_json::json!({ "a": 1, "b": 0, "theirs": true })
        );
        // From here on it knows what it had: a change counts.
        assert_eq!(
            save(cx, serde_json::json!({ "a": 5, "b": 0 })),
            serde_json::json!({ "a": 5, "b": 0, "theirs": true })
        );
    }

    #[test]
    fn a_save_keeps_what_another_process_wrote() {
        let disk = serde_json::json!({ "a": 1, "b": 2, "theirs": true })
            .as_object()
            .cloned();
        let ours = serde_json::json!({ "a": 10, "b": 2, "c": 3 })
            .as_object()
            .cloned()
            .unwrap();
        let changed: BTreeSet<String> = ["a".to_string()].into();
        let merged = merge(disk, &ours, &changed);
        assert_eq!(
            Value::Object(merged),
            serde_json::json!({ "a": 10, "b": 2, "c": 3, "theirs": true })
        );
    }

    /// A headless executor runs a queued writer only when it's driven: a flush mustn't wait on it.
    #[gpui_kit::test]
    fn a_flush_writes_what_a_writer_never_started(cx: &mut gpui_kit::TestAppContext) {
        let path = temp("flush").join("state.json");
        let ours = serde_json::json!({ "a": 1 }).as_object().cloned().unwrap();
        cx.update(|cx| {
            save_object(cx, path.clone(), ours);
            flush(cx);
        });
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back, serde_json::json!({ "a": 1 }));
        // The queued writer finds nothing left, and a later save still goes out.
        cx.run_until_parked();
        let ours = serde_json::json!({ "a": 2 }).as_object().cloned().unwrap();
        cx.update(|cx| save_object(cx, path.clone(), ours));
        cx.run_until_parked();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back, serde_json::json!({ "a": 2 }));
    }

    #[test]
    fn writers_racing_on_one_file_leave_valid_json() {
        let dir = temp("race");
        let path = dir.join("state.json");
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for j in 0..50 {
                        let text = serde_json::to_string(
                            &serde_json::json!({ "writer": i, "n": j, "pad": "x".repeat(4096) }),
                        )
                        .unwrap();
                        write_atomic(&path, &text).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<Value>(&text).is_ok());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty());
    }
}
