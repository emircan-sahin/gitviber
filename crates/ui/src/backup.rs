//! A copy of the config files from before a version's first write, so that whatever an update
//! gets wrong can be put back. `version.json` lists the versions that have run on the folder, and
//! `backups/<unix time>-before-<version>/` holds the files as each new one found them; the newest
//! few are kept. Restoring the settings is Settings → Updates.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use gpui_kit::Global;

use crate::store;

/// What the user set or built up. Secrets (the voice keys, the saved browser sessions) and the
/// terminals' history stay out.
pub const FILES: &[&str] = &[
    "settings.json",
    "state.json",
    "terminals.json",
    "palette.json",
    "github.json",
    "refs.json",
    "history.json",
    "browser.json",
    "changes.json",
    // Unsaved edits: text the user typed.
    "edits.json",
    "file-edits.json",
    "vault-edits.json",
    "guides.json",
    "review-notes.json",
    "vaults.json",
];
const KEEP: usize = 5;
/// Versions remembered: going back to one of them makes no new backup.
const REMEMBERED: usize = 50;
const VERSIONS: &str = "version.json";
const DIR: &str = "backups";
/// A copy being made, renamed once it's whole.
const PARTIAL: &str = ".partial";

#[derive(Clone, Debug, PartialEq)]
pub struct Backup {
    pub dir: PathBuf,
    /// Unix seconds.
    pub at: u64,
    /// The version that was about to run.
    pub version: String,
}

/// The backups that have settings to restore, as this launch left them, newest first.
#[derive(Clone, Debug, Default)]
pub struct Backups(pub Vec<Backup>);

impl Global for Backups {}

/// Call before anything loads or writes the config files. A failed copy is tried again at the
/// next launch.
pub fn on_launch(version: &str) -> Backups {
    // A snapshot pictures the config folder as it is.
    if std::env::var_os("GITVIBER_SNAPSHOT").is_none() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if let Err(err) = before_first_write(&store::config_dir(), version, now) {
            eprintln!("gitviber: couldn't back up the settings: {err}");
        }
    }
    let mut backups = list(&store::config_dir());
    backups.retain(|b| b.dir.join("settings.json").is_file());
    Backups(backups)
}

/// Backs up `config`'s files if `version` never ran on it; what was made, or None when there was
/// nothing to do.
pub fn before_first_write(config: &Path, version: &str, now: u64) -> io::Result<Option<Backup>> {
    let mut seen: Vec<String> = std::fs::read_to_string(config.join(VERSIONS))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if seen.iter().any(|v| v == version) {
        return Ok(None);
    }
    let present: Vec<&str> = FILES
        .iter()
        .copied()
        .filter(|name| config.join(name).is_file())
        .collect();
    // One made already, whose version couldn't be recorded: no second, which would be of files
    // this version has written and would push older ones out.
    let made = list(config).iter().any(|b| b.version == version);
    let backup = if present.is_empty() || made {
        None
    } else {
        let all = config.join(DIR);
        let partial = all.join(PARTIAL);
        remove(&partial)?;
        owner_dir(&partial)?;
        for name in present {
            owner_copy(&config.join(name), &partial.join(name))?;
        }
        let dir = all.join(format!("{now}-before-{version}"));
        std::fs::rename(&partial, &dir)?;
        Some(Backup {
            dir,
            at: now,
            version: version.into(),
        })
    };
    seen.insert(0, version.into());
    seen.truncate(REMEMBERED);
    store::write_atomic(
        &config.join(VERSIONS),
        &serde_json::to_string(&seen).unwrap_or_default(),
    )?;
    for old in list(config).into_iter().skip(KEEP) {
        remove(&old.dir)?;
    }
    Ok(backup)
}

/// `config`'s backups, newest first.
pub fn list(config: &Path) -> Vec<Backup> {
    let Ok(entries) = std::fs::read_dir(config.join(DIR)) else {
        return Vec::new();
    };
    let mut out: Vec<Backup> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (at, version) = name.split_once("-before-")?;
            Some(Backup {
                at: at.parse().ok()?,
                version: version.into(),
                dir: e.path(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.version.cmp(&a.version)));
    out
}

/// A backup folder this wrote: its files by name, then the folder if nothing else is in it.
/// Never recursive.
fn remove(dir: &Path) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for name in FILES {
        match std::fs::remove_file(dir.join(name)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    std::fs::remove_dir(dir)
}

fn owner_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// The bytes of `from` in a new file only the owner reads.
fn owner_copy(from: &Path, to: &Path) -> io::Result<()> {
    let bytes = std::fs::read(from)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(to)?;
    file.write_all(&bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(name: &str) -> PathBuf {
        crate::test_support::temp_dir(&format!("backup-{name}"))
    }

    #[test]
    fn a_new_version_copies_the_files_once_and_no_secrets() {
        let dir = config("once");
        std::fs::write(dir.join("settings.json"), r#"{"terminalLineHeight":1.2}"#).unwrap();
        std::fs::write(dir.join("state.json"), "{}").unwrap();
        for secret in [".voice.key", "voice.key.enc", ".key"] {
            std::fs::write(dir.join(secret), "secret").unwrap();
        }
        std::fs::create_dir_all(dir.join("browser-sessions")).unwrap();
        std::fs::write(dir.join("browser-sessions/a"), "cookie").unwrap();

        let made = before_first_write(&dir, "1.0.0", 100).unwrap().unwrap();
        assert_eq!(made.dir, dir.join("backups/100-before-1.0.0"));
        let mut names: Vec<String> = std::fs::read_dir(&made.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["settings.json", "state.json"]);
        assert_eq!(
            std::fs::read_to_string(made.dir.join("settings.json")).unwrap(),
            r#"{"terminalLineHeight":1.2}"#
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&made.dir), 0o700);
            assert_eq!(mode(&made.dir.join("settings.json")), 0o600);
        }
        // The same version again: nothing.
        assert_eq!(before_first_write(&dir, "1.0.0", 200).unwrap(), None);
        assert_eq!(list(&dir).len(), 1);
    }

    #[test]
    fn five_are_kept_and_going_back_makes_none() {
        let dir = config("five");
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        for i in 1..=7 {
            before_first_write(&dir, &format!("1.0.{i}"), 100 + i).unwrap();
        }
        let versions: Vec<String> = list(&dir).into_iter().map(|b| b.version).collect();
        assert_eq!(versions, ["1.0.7", "1.0.6", "1.0.5", "1.0.4", "1.0.3"]);
        assert!(!dir.join("backups/101-before-1.0.1").exists());
        assert_eq!(before_first_write(&dir, "1.0.2", 300).unwrap(), None);
        assert_eq!(list(&dir).len(), 5);
    }

    #[test]
    fn a_fresh_folder_only_records_the_version() {
        let dir = config("fresh");
        assert_eq!(before_first_write(&dir, "1.0.0", 100).unwrap(), None);
        assert!(!dir.join("backups").exists());
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        assert_eq!(before_first_write(&dir, "1.0.0", 200).unwrap(), None);
    }

    /// Recording the version failed (a full or read-only disk): the next launch makes no second
    /// copy of files this version has since written.
    #[test]
    fn an_unrecorded_version_is_backed_up_once() {
        let dir = config("unrecorded");
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        // A folder where version.json goes: it can't be written.
        std::fs::create_dir(dir.join(VERSIONS)).unwrap();
        assert!(before_first_write(&dir, "1.0.0", 100).is_err());
        assert!(before_first_write(&dir, "1.0.0", 200).is_err());
        assert_eq!(list(&dir).len(), 1);
    }

    #[test]
    #[ignore = "a timing: run with --run-ignored only --no-capture"]
    fn how_long_a_backup_takes() {
        let dir = config("timing");
        for (name, len) in [
            ("settings.json", 2_800),
            ("state.json", 20_300),
            ("terminals.json", 1_800),
            ("github.json", 10_900),
            ("palette.json", 320),
            ("vaults.json", 20),
        ] {
            std::fs::write(dir.join(name), "x".repeat(len)).unwrap();
        }
        for i in 0..8 {
            let new = std::time::Instant::now();
            before_first_write(&dir, &format!("1.0.{i}"), 100 + i).unwrap();
            let new = new.elapsed();
            let same = std::time::Instant::now();
            before_first_write(&dir, &format!("1.0.{i}"), 100 + i).unwrap();
            list(&dir);
            eprintln!(
                "a new version {new:?}, any other launch {:?}",
                same.elapsed()
            );
        }
    }

    /// A copy that stopped partway isn't a backup, and the version isn't taken as run.
    #[test]
    fn a_failed_copy_is_tried_again() {
        let dir = config("failed");
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        // A file where the backups folder goes: nothing can be made in it.
        std::fs::write(dir.join("backups"), "").unwrap();
        assert!(before_first_write(&dir, "1.0.0", 100).is_err());
        std::fs::remove_file(dir.join("backups")).unwrap();
        assert!(before_first_write(&dir, "1.0.0", 200).unwrap().is_some());
    }
}
