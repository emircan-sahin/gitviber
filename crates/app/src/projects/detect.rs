//! A picture for a project the user gave none: looked for in a short list of the usual places,
//! else its language's mark, by its manifest. Looked for once a launch, off the UI thread; a
//! chosen image always wins over what's found.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gitviber_ui::projects::FoundIcon;
use gpui_kit::{AsyncApp, Task};

use super::{icons, lanes, *};

/// Where a project keeps its own picture, seen from its root or from a web app in it.
const DIRS: [&str; 10] = [
    "",
    "public",
    "static",
    "app",
    "src/app",
    "assets",
    "src-tauri/icons",
    "packaging/icons",
    "icons",
    "resources",
];
/// Folders that hold a web app of their own.
const APPS: [&str; 5] = ["site", "web", "website", "frontend", "client"];
/// Of `apps/`, how many are looked into.
const APPS_MAX: usize = 8;
/// Best first.
const NAMES: [&str; 5] = ["icon", "favicon", "apple-touch-icon", "app-icon", "logo"];
const KINDS: [&str; 5] = ["png", "ico", "webp", "jpg", "jpeg"];
/// A manifest and a file name whose icon is its language's.
const MANIFESTS: [(&str, &str); 17] = [
    ("Cargo.toml", "main.rs"),
    ("tsconfig.json", "main.ts"),
    ("package.json", "main.js"),
    ("pyproject.toml", "main.py"),
    ("requirements.txt", "main.py"),
    ("setup.py", "main.py"),
    ("go.mod", "main.go"),
    ("Package.swift", "main.swift"),
    ("pubspec.yaml", "main.dart"),
    ("build.gradle.kts", "main.kt"),
    ("build.gradle", "main.java"),
    ("pom.xml", "main.java"),
    ("Gemfile", "main.rb"),
    ("composer.json", "main.php"),
    ("mix.exs", "main.ex"),
    ("CMakeLists.txt", "main.cpp"),
    ("Makefile", "Makefile"),
];

#[derive(Default)]
struct Detected {
    /// Looked for this launch.
    asked: HashSet<String>,
    /// The first look also throws away the pictures nothing names any more.
    pruned: bool,
    tasks: Vec<Task<()>>,
}

impl Global for Detected {}

/// The web apps inside `root`, each with its own usual places.
fn apps(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = APPS.iter().map(|a| PathBuf::from(*a)).collect();
    if let Ok(entries) = std::fs::read_dir(root.join("apps")) {
        let mut inside: Vec<PathBuf> = entries
            .take(64)
            .flatten()
            .map(|e| Path::new("apps").join(e.file_name()))
            .collect();
        inside.sort();
        out.extend(inside.into_iter().take(APPS_MAX));
    }
    out
}

/// The files that may be the project's picture, best first, relative to `root`.
fn candidates(root: &Path) -> impl Iterator<Item = PathBuf> {
    let web = ["", "public", "static", "app", "src/app"];
    let dirs: Vec<PathBuf> = DIRS
        .iter()
        .map(PathBuf::from)
        .chain(
            apps(root)
                .into_iter()
                .flat_map(|a| web.iter().map(move |w| a.join(w))),
        )
        .filter(|d| root.join(d).is_dir())
        .collect();
    dirs.into_iter().flat_map(|dir| {
        NAMES.iter().flat_map(move |name| {
            let dir = dir.clone();
            KINDS
                .iter()
                .map(move |kind| dir.join(format!("{name}.{kind}")))
        })
    })
}

/// What `root` has to show for itself. Blocking.
fn look(root: &Path) -> Option<FoundIcon> {
    let image = candidates(root)
        .filter(|rel| root.join(rel).is_file())
        // A few are tried: one may be broken, too large or a wide wordmark.
        .take(4)
        .find_map(|rel| icons::found_id(root, &rel));
    let mark = MANIFESTS
        .iter()
        .find(|(manifest, _)| root.join(manifest).is_file())
        .map(|(_, mark)| mark.to_string());
    (image.is_some() || mark.is_some()).then_some(FoundIcon { image, mark })
}

/// Drops the found pictures no project names, so a changed one doesn't stay on disk for ever.
fn prune(kept: &HashSet<u64>) {
    let Ok(entries) = std::fs::read_dir(icons::found_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u64>().ok());
        if id.is_some_and(|id| !kept.contains(&id)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Looks for the pictures of the projects not looked at yet this launch.
pub fn look_for_new(cx: &mut App) {
    let detected = cx.try_global::<Detected>();
    let new: Vec<String> = UiState::get(cx)
        .recent_projects
        .iter()
        .filter(|p| detected.is_none_or(|d| !d.asked.contains(*p)))
        .cloned()
        .collect();
    if new.is_empty() {
        return;
    }
    let kept: HashSet<u64> = UiState::get(cx)
        .project_org
        .found
        .values()
        .filter_map(|f| f.image)
        .collect();
    let detected = cx.default_global::<Detected>();
    detected.asked.extend(new.iter().cloned());
    let first = !std::mem::replace(&mut detected.pruned, true);
    let task = cx.spawn(async move |cx| {
        let cx: &AsyncApp = cx;
        if first {
            cx.background_spawn(async move { prune(&kept) }).await;
        }
        let looking = lanes(&new).into_iter().map(|lane| async move {
            for path in lane {
                let root = PathBuf::from(&path);
                // A folder that isn't there keeps what was found: it may only be unplugged.
                let found = cx
                    .background_spawn(async move { root.is_dir().then(|| look(&root)) })
                    .await;
                if let Some(found) = found {
                    cx.update(|cx| note(path, found, cx));
                }
            }
        });
        futures::future::join_all(looking).await;
    });
    cx.default_global::<Detected>().tasks.push(task);
}

fn note(path: String, found: Option<FoundIcon>, cx: &mut App) {
    let state = UiState::get(cx);
    if state.project_org.found.get(&path) == found.as_ref()
        || !state.recent_projects.contains(&path)
    {
        return;
    }
    UiState::update_later(cx, |s| {
        match found {
            Some(found) => s.project_org.found.insert(path, found),
            None => s.project_org.found.remove(&path),
        };
    });
}

/// Icon → Automatic: the chosen picture goes, and the project is looked at afresh.
pub fn again(path: &str, cx: &mut App) {
    icons::reset(path, cx);
    cx.default_global::<Detected>().asked.remove(path);
    look_for_new(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(dir: &Path, rel: &str, width: u32, height: u32) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::DynamicImage::new_rgba8(width, height)
            .save(path)
            .unwrap();
    }

    #[test]
    fn a_picture_is_found_in_the_usual_places_and_else_the_language() {
        gitviber_ui::test_support::config_dir("project-detect");
        let root = gitviber_ui::test_support::temp_dir("detect-roots");

        let web = root.join("web-app");
        png(&web, "apps/site/public/favicon.png", 64, 64);
        std::fs::write(web.join("package.json"), "{}").unwrap();
        let found = look(&web).unwrap();
        assert!(found.image.is_some());
        assert_eq!(found.mark.as_deref(), Some("main.js"));

        // A wordmark is no icon; nothing deeper than the list is walked.
        let rust = root.join("rust");
        png(&rust, "assets/logo.png", 600, 100);
        png(&rust, "docs/deep/icon.png", 64, 64);
        std::fs::write(rust.join("Cargo.toml"), "").unwrap();
        let found = look(&rust).unwrap();
        assert_eq!(found.image, None);
        assert_eq!(found.mark.as_deref(), Some("main.rs"));

        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(look(&empty), None);

        // A link out of the project isn't followed.
        #[cfg(unix)]
        {
            png(&root, "outside.png", 64, 64);
            std::os::unix::fs::symlink(root.join("outside.png"), empty.join("icon.png")).unwrap();
            assert_eq!(look(&empty), None);
        }
    }

    #[test]
    fn pictures_nothing_names_are_pruned() {
        gitviber_ui::test_support::config_dir("project-prune");
        let dir = icons::found_dir();
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["1.png", "2.png"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        prune(&HashSet::from([2]));
        assert!(!dir.join("1.png").exists());
        assert!(dir.join("2.png").exists());
    }
}
