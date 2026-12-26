//! A test that asks for no folder of its own can't reach the user's: run as a child process with
//! none of the variables that would keep it off, on a home that stands in for the real one.

use std::path::{Path, PathBuf};

use gpui_kit::TestAppContext;

use crate::Settings;

const CHILD: &str = "GITVIBER_GUARD_CHILD";
const NAME: &str = "guard_tests::a_test_that_forgets_its_folder_leaves_the_users_alone";
const THEIRS: &str = r#"{ "uiScale": 1.2, "terminalLineHeight": 1.4 }"#;

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.file_type().unwrap().is_dir() {
            true => found.extend(files_under(&entry.path())),
            false => found.push(entry.path()),
        }
    }
    found
}

/// What `an_svg_preview_draws_both_and_frees_them` did to a developer's settings at every run:
/// default settings, never read from the file, then one change saved.
fn forgetful(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        crate::test_support::install_theme(cx);
        Settings::update(cx, |s| s.obsidian = !s.obsidian);
        crate::store::flush(cx);
    });
    for dir in [
        gitviber_core::paths::cache_dir().unwrap(),
        gitviber_core::paths::log_dir().unwrap(),
    ] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("left"), "").unwrap();
    }
}

#[gpui_kit::test]
fn a_test_that_forgets_its_folder_leaves_the_users_alone(cx: &mut TestAppContext) {
    if std::env::var_os(CHILD).is_some() {
        return forgetful(cx);
    }
    let home = crate::test_support::temp_dir("guard-home");
    let base = if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        ".config"
    };
    let settings = home
        .join(base)
        .join(crate::store::APP_ID)
        .join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, THEIRS).unwrap();

    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args([NAME, "--exact", "--nocapture"]);
    child.env(CHILD, "1").env("HOME", &home);
    // As plain `cargo test` from a terminal has it.
    for var in [
        "GITVIBER_CONFIG_DIR",
        "NEXTEST",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
    ] {
        child.env_remove(var);
    }
    let out = child.output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_eq!(std::fs::read_to_string(&settings).unwrap(), THEIRS);
    assert_eq!(files_under(&home), [settings]);
}
