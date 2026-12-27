//! The GitViber app as a library: the binary's `main` and the examples run it.

mod command_icon;
mod crash;
mod dialogs;
mod help;
mod instance;
mod layout;
#[cfg(test)]
mod leaks;
mod live_updates;
mod menus;
mod native_updater;
mod open_in_button;
mod open_repo;
mod opened;
mod overlay;
mod palette;
mod placeholders;
mod popout_tab;
mod projects;
mod quit;
mod settings_window;
mod status_bar;
mod tab_strip;
mod top_bar;
pub mod updates;
mod voice_overlay;
mod wake;
mod welcome;
mod workspace_view;

use std::path::PathBuf;
use std::rc::Rc;

use gitviber_history::HistoryPanel;
use gitviber_ui::assets::Assets;
use gitviber_ui::{UiState, Workspace, windows};
use gpui_kit::App;

pub use instance::second_launch;
pub use palette::{Mode as PaletteMode, Palette};
pub use settings_window::open as open_settings;
pub use workspace_view::{WorkspaceView, open_main_window};

/// The project a snapshot opens: `gitviber <path>`, else the one used last, while it's there.
pub fn project_to_open(cx: &App) -> Option<PathBuf> {
    first_folder(project_candidates(cx))
}

/// Where a launch could open, in order: the arguments, then the project used last.
fn project_candidates(cx: &App) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    out.extend(UiState::get(cx).recent_projects.first().map(PathBuf::from));
    out
}

/// The first of `candidates` that is a folder, as its real path. Reads the disk: off the UI
/// thread, as a gone network mount can take seconds to say so.
fn first_folder(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates
        .into_iter()
        .filter(|p| p.is_dir())
        .find_map(|p| p.canonicalize().ok())
}

/// Everything before the first window: the UI layer, core, the app's commands and placeholders.
pub fn init(cx: &mut App) {
    gitviber_core::api::app::set_build_commit(env!("GITVIBER_COMMIT"));
    // On the first launch the old app's data goes into the files the stores load from here on.
    gitviber_ui::legacy::import_once();
    // A new version's first write comes after a copy of what was there.
    let backups = gitviber_ui::backup::on_launch(env!("CARGO_PKG_VERSION"));
    cx.set_global(backups);
    gitviber_ui::init(cx);
    let core = gitviber_ui::start_core(cx);
    // After core's own panic hook, which it wraps; a snapshot isn't a session to warn about.
    if std::env::var_os("GITVIBER_SNAPSHOT").is_none() {
        crash::install(cx);
    }
    windows::install_app_actions(cx);
    placeholders::register(cx);
    // Features after the placeholders: a panel or chip registered with the same id replaces one.
    // The diff's own keys are only those the app's commands don't cover (Changes binds them).
    gitviber_diff::set_core(core, cx);
    gitviber_changes::init(cx);
    gitviber_terminal::init(cx);
    gitviber_browser::init(cx);
    gitviber_files::init(cx);
    gitviber_obsidian::init(cx);
    gitviber_refs::init(cx);
    gitviber_history::init(cx);
    gitviber_github::init(cx);
    gitviber_review::init(cx);
    // Bridges last: they hand one feature's data to another's hooks.
    install_bridges(cx);
    settings_window::install(cx);
    help::install(cx);
    live_updates::install(cx);
    dialogs::install(cx);
    projects::install(cx);
    quit::install(cx);
    popout_tab::install(cx);
    native_updater::install(cx);
    gitviber_ui::open_in::refresh(cx);
    palette::import_legacy();
    // Every store has taken its keys in its init.
    gitviber_ui::legacy::finish();
}

fn install_bridges(cx: &mut App) {
    gitviber_github::install_bridges(cx);
    gitviber_files::explorer::set_history_handler(cx, Rc::new(show_history));
}

/// Show History: the History panel, narrowed to that file (or folder, `file` false).
pub(crate) fn show_history(path: &str, file: bool, window: &mut gpui_kit::Window, cx: &mut App) {
    // Mid-switch the path is the last worktree's.
    let Some(ws) = Workspace::for_window(window, cx).filter(|ws| !ws.read(cx).project_loading(cx))
    else {
        return;
    };
    ws.update(cx, |ws, cx| ws.show_panel(gitviber_history::PANEL, cx));
    let panel = Workspace::ensure_panel(&ws, gitviber_history::PANEL, window, cx);
    if let Some(p) = panel.and_then(|p| p.view().downcast::<HistoryPanel>().ok()) {
        p.update(cx, |p, cx| p.show_history_of(path.to_string(), file, cx));
    }
}

/// GITVIBER_SNAPSHOT_OPEN pictures more than the main window: `settings:<section>` the settings
/// window, `overlay`, `palette`, `about`… one of the main window's dialogs over it.
#[cfg(feature = "snapshot")]
fn snapshot_root(window: &mut gpui_kit::Window, cx: &mut App) -> gpui_kit::AnyView {
    let open = std::env::var("GITVIBER_SNAPSHOT_OPEN").unwrap_or_default();
    if let Some(section) = open.strip_prefix("settings") {
        let section = section
            .strip_prefix(':')
            .and_then(settings_window::Section::parse)
            .unwrap_or(settings_window::Section::Appearance);
        return settings_window::view(section, window, cx).into();
    }
    let view = workspace_view::main_view(project_to_open(cx), window, cx);
    if !open.is_empty() {
        let view_for_open = view.clone();
        window.defer(cx, move |window, cx| {
            snapshot_open(&open, &view_for_open, window, cx)
        });
    }
    view.into()
}

#[cfg(feature = "snapshot")]
fn snapshot_open(
    what: &str,
    view: &gpui_kit::Entity<workspace_view::WorkspaceView>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    let Some(ws) = gitviber_ui::Workspace::for_window(window, cx) else {
        return;
    };
    match what {
        "palette" => Palette::open(PaletteMode::Commands, &ws, window, cx),
        "files" => Palette::open(PaletteMode::Files, &ws, window, cx),
        "overlay" => window.dispatch_action(
            Box::new(gitviber_ui::actions::workbench::ShortcutOverlay),
            cx,
        ),
        "sessions" => {
            window.dispatch_action(Box::new(gitviber_ui::actions::view::Sessions), cx);
            view.update(cx, |v, cx| {
                v.spawn_session_for_snapshot(window, cx);
                v.spawn_session_for_snapshot(window, cx);
            });
            if let Some(panel) = gitviber_terminal::window_panel(window, cx, false) {
                // Then one in a few other saved projects, for the list's project sections.
                let saved = gitviber_ui::UiState::get(cx).recent_projects.clone();
                panel.update(cx, |p, cx| {
                    p.split(gitviber_terminal::layout::Dir::Row, None, window, cx);
                    for path in saved.iter().skip(1).take(4) {
                        p.open_terminal(path.into(), None, window, cx);
                    }
                });
            }
        }
        voice if voice == "voice" || voice.starts_with("voice:") => {
            window.dispatch_action(Box::new(gitviber_ui::actions::view::Sessions), cx);
            let state = voice.strip_prefix("voice:").unwrap_or_default();
            view.update(cx, |v, cx| v.preview_voice_for_snapshot(state, window, cx));
        }
        "about" | "licenses" | "clone" => open_dialog(what, window, cx),
        other if other.starts_with("agent:") => {
            window.dispatch_action(Box::new(gitviber_ui::actions::view::Sessions), cx);
            let what = &other["agent:".len()..];
            view.update(cx, |v, cx| v.preview_agent_for_snapshot(what, window, cx));
        }
        "rail" => view.update(cx, |v, cx| v.open_rail_for_snapshot(window, cx)),
        other => eprintln!("gitviber: nothing to open for GITVIBER_SNAPSHOT_OPEN={other}"),
    }
}

/// Opens one of the app's dialogs in `window` by name ("about", "licenses", "clone"), for the
/// examples that open and close them.
pub fn open_dialog(name: &str, window: &mut gpui_kit::Window, cx: &mut App) {
    match name {
        "about" => dialogs::about::open(window, cx),
        "licenses" => dialogs::licenses::open(window, cx),
        "clone" => dialogs::clone::open(window, cx),
        _ => {}
    }
}

/// Starts the app, then `started` once it's up (the main window opens first).
pub fn run(started: impl FnOnce(&mut App) + 'static) {
    #[cfg(feature = "snapshot")]
    if let Some(out) = std::env::var_os("GITVIBER_SNAPSHOT") {
        let wait = std::env::var("GITVIBER_SNAPSHOT_WAIT")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(3.);
        let (w, h) = std::env::var("GITVIBER_SNAPSHOT_SIZE")
            .ok()
            .and_then(|s| {
                let (w, h) = s.split_once('x')?;
                Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
            })
            .unwrap_or((1400., 900.));
        let size = gpui_kit::size(gpui_kit::px(w), gpui_kit::px(h));
        let shot = gitviber_ui::dev::snapshot_with(
            std::path::Path::new(&out),
            size,
            wait,
            init,
            snapshot_root,
        );
        if let Err(err) = shot {
            eprintln!("gitviber: snapshot failed: {err}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }
    // macOS delivers what the Dock, Finder or `open -a` opens with as URLs, before the app is up
    // on a cold launch: they wait here for core.
    let (urls_tx, mut urls_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    let application = gpui_kit::application().with_assets(Assets);
    application.on_open_urls(move |urls| {
        let _ = urls_tx.unbounded_send(urls);
    });
    application.run(move |cx| {
        init(cx);
        // Before the window: what the launch opens is looked up while the window is made.
        opened::install(cx);
        // Before it too: the window's place, once saved, would count as a past launch.
        let preset_notice = gitviber_ui::keymap::switch_notice(cx);
        open_main_window(None, cx);
        // After it: the menu bar isn't in the window's first frame.
        menus::install(cx);
        if let Some(notice) = preset_notice {
            settings_window::preset_toast(notice, cx);
        }
        let (raise_tx, mut raise_rx) = futures::channel::mpsc::unbounded::<()>();
        let core = gitviber_ui::core(cx);
        instance::listen(move |paths| {
            if paths.is_empty() {
                let _ = raise_tx.unbounded_send(());
            } else {
                gitviber_core::opened::push(&core, paths);
            }
        });
        let raise = cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while raise_rx.next().await.is_some() {
                cx.update(|cx| {
                    if let Some(w) = workspace_view::main_window(cx) {
                        let _ = w.update(cx, |_, window, _| window.activate_window());
                    }
                    cx.activate(true);
                });
            }
        });
        let urls = cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while let Some(urls) = urls_rx.next().await {
                cx.update(|cx| opened::open_urls(urls, cx));
            }
        });
        cx.set_global(OpenUrls(urls, raise));
        if !windows::background_launch() {
            cx.activate(true);
        }
        started(cx);
    });
}

/// Takes the open-documents events and later launches' raises for as long as the app runs.
struct OpenUrls(
    #[allow(dead_code)] gpui_kit::Task<()>,
    #[allow(dead_code)] gpui_kit::Task<()>,
);
impl gpui_kit::Global for OpenUrls {}
