//! The app's own folders, where the Tauri build kept them, so an update finds its logs and
//! cache where the last version left them. A test, benchmark or example gets folders of its own
//! instead (`own_root`): forgetting to ask for them must not cost a developer their settings.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The bundle identifier, which names the folders.
pub const IDENTIFIER: &str = "app.gitviber.desktop";

#[cfg(unix)]
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// An XDG folder, or its default under home.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg(var: &str, default: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(default)))
}

#[cfg(windows)]
fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Keeps this process's config, cache, logs and skill links under `dir` unless
/// GITVIBER_CONFIG_DIR names a folder: for an example or a snapshot. The first call wins.
pub fn use_root(dir: PathBuf) {
    let _ = ROOT.set(dir);
}

/// The folder this process keeps to when GITVIBER_CONFIG_DIR names none: `use_root`'s, or a
/// private one for whatever cargo built to test, measure or show the code. None for the app.
pub fn own_root() -> Option<PathBuf> {
    ROOT.get().cloned().or_else(private_root)
}

/// GITVIBER_CONFIG_DIR's folder, else `own_root`.
pub fn isolated_root() -> Option<PathBuf> {
    std::env::var_os("GITVIBER_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(own_root)
}

/// `home` as looked up, for what the app writes there (the agents' skill links), or a folder of
/// this process's own when it has an `own_root`. A test that made itself a home in the temp
/// folder keeps that one.
pub fn own_home(home: Option<PathBuf>) -> Option<PathBuf> {
    match own_root() {
        Some(root) if !home.as_deref().is_some_and(is_temporary) => Some(root.join("home")),
        _ => home,
    }
}

fn is_temporary(path: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    [std::env::temp_dir(), "/tmp".into()].iter().any(|temp| {
        [path.to_path_buf(), real(path)].iter().any(|p| {
            [temp.clone(), real(temp)]
                .iter()
                .any(|t| p != t && p.starts_with(t))
        })
    })
}

/// Made once for a process cargo built to run as a test, benchmark or example, and removed when
/// it exits. Panics rather than fall back on the user's folders.
fn private_root() -> Option<PathBuf> {
    static PRIVATE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PRIVATE
        .get_or_init(|| {
            let test = cfg!(test) || std::env::current_exe().is_ok_and(|exe| is_cargo_run(&exe));
            test.then(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let dir = std::env::temp_dir()
                    .join(format!("gitviber-private-{}-{nanos}", std::process::id()));
                // `create_dir`, not `_all`: a folder already there is someone else's.
                std::fs::create_dir(&dir).unwrap_or_else(|e| {
                    panic!("no private folder for this test at {}: {e}", dir.display())
                });
                #[cfg(unix)]
                {
                    extern "C" fn remove() {
                        if let Some(Some(dir)) = PRIVATE.get() {
                            let _ = std::fs::remove_dir_all(dir);
                        }
                    }
                    // SAFETY: registers a plain function; it runs once, on the process's exit.
                    unsafe { libc::atexit(remove) };
                }
                dir
            })
        })
        .clone()
}

/// Whether `exe` sits where cargo puts tests, benchmarks and examples: `deps/<name>-<hash>`,
/// `<hash>/out/<name>` (cargo 1.100's layout) or `examples/<name>` beside either. Told from the
/// place, not from a variable like NEXTEST: the app started in a terminal that has one set must
/// still open the user's own settings, and plain `cargo test` sets none. The app itself, from a
/// bundle, a package or `target/<profile>/`, is in no such place.
fn is_cargo_run(exe: &Path) -> bool {
    let hash = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let name = |p: Option<&Path>| {
        p.and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let dir = exe.parent();
    let above = dir.and_then(Path::parent);
    match name(dir).as_str() {
        "deps" => exe
            .file_stem()
            .and_then(|s| s.to_str()?.rsplit_once('-'))
            .is_some_and(|(_, h)| hash(h)),
        "out" => hash(&name(above)),
        "examples" => above.is_some_and(|d| d.join("deps").is_dir() || d.join("build").is_dir()),
        _ => false,
    }
}

/// ~/Library/Caches/app.gitviber.desktop on macOS: the shell integration's scripts.
/// Under `isolated_root` when there is one.
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(root) = isolated_root() {
        return Some(root.join("cache"));
    }
    #[cfg(target_os = "macos")]
    let base = home().map(|h| h.join("Library/Caches"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = xdg("XDG_CACHE_HOME", ".cache");
    #[cfg(windows)]
    let base = local_app_data();
    Some(base?.join(IDENTIFIER))
}

/// ~/Library/Logs/app.gitviber.desktop on macOS: the error log (errors.rs).
/// Under `isolated_root` when there is one.
pub fn log_dir() -> Option<PathBuf> {
    if let Some(root) = isolated_root() {
        return Some(root.join("logs"));
    }
    #[cfg(target_os = "macos")]
    return Some(home()?.join("Library/Logs").join(IDENTIFIER));
    #[cfg(all(unix, not(target_os = "macos")))]
    return Some(
        xdg("XDG_DATA_HOME", ".local/share")?
            .join(IDENTIFIER)
            .join("logs"),
    );
    #[cfg(windows)]
    return Some(local_app_data()?.join(IDENTIFIER).join("logs"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_cargo_runs_for_us_is_told_from_the_app() {
        for exe in [
            "/r/target/debug/deps/gitviber_ui-4a7bb38ecc5b9f3b",
            "/r/target/release/build/gitviber-diff/cd49586ff445e36e/out/it-cd49586ff445e36e",
            "/r/target/debug/build/gitviber-ui/9a0701a9073e31fb/out/widgets",
        ] {
            assert!(is_cargo_run(Path::new(exe)), "{exe}");
        }
        for exe in [
            "/Applications/GitViber.app/Contents/MacOS/gitviber",
            "/usr/bin/gitviber",
            "/tmp/.mount_GitVibAbc123/usr/bin/gitviber",
            "/r/target/debug/gitviber",
            "/r/target/fast/gitviber",
            "/r/target/fast-quick/gitviber",
            "/home/me/deps/gitviber",
            "/home/me/out/gitviber",
            "/home/me/examples/gitviber",
        ] {
            assert!(!is_cargo_run(Path::new(exe)), "{exe}");
        }
    }

    /// Holds where this very test runs from, so a cargo that moves its tests fails here.
    #[test]
    fn this_process_is_told_for_a_test() {
        assert!(is_cargo_run(&std::env::current_exe().unwrap()));
    }

    #[test]
    fn a_home_of_the_users_is_replaced_and_a_tests_own_is_kept() {
        let root = own_root().unwrap();
        let theirs = Some(PathBuf::from("/Users/someone"));
        assert_eq!(own_home(theirs), Some(root.join("home")));
        assert_eq!(own_home(None), Some(root.join("home")));
        let made = Some(std::env::temp_dir().join("gitviber-a-home"));
        assert_eq!(own_home(made.clone()), made);
    }
}
