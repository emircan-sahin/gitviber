//! What the views say about the workspace: tabs an agent opened with `gitviber browser` (taken
//! into the workspace of the worktree its pane opened in, else of its terminal's window; never
//! made the active tab unless opened to show the user), tabs their agents closed, the devices and
//! schemes they chose, and popups of the user's tabs. Plus what the app tells the browser: its
//! settings, a pane that closed, an agent done in a worktree, worktrees removed.

use super::devices::DeviceChoice;
use super::hub::Hub;
use super::tab::{BrowserTab, Saved, Scheme};
use crate::Event;
use gitviber_core::Event as CoreEvent;
use gitviber_ui::workspace::{selection_key, Selection, Toast, Workspace};
use gitviber_ui::{CoreEvents, Settings};
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Entity, Global, Subscription, Task, WeakEntity,
    Window,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn key_of(id: &str) -> String {
    format!("browser::{id}")
}

/// Every window's workspace, with its window.
fn workspaces(cx: &mut App) -> Vec<(AnyWindowHandle, Entity<Workspace>)> {
    cx.windows()
        .into_iter()
        .filter_map(|w| {
            let ws = w
                .update(cx, |_, window, cx| Workspace::for_window(window, cx))
                .ok()??;
            Some((w, ws))
        })
        .collect()
}

/// The window whose workspace has `root` open: an agent's tab goes to its pane's worktree.
fn workspace_of(root: &str, cx: &mut App) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    let want = crate::root_key(root);
    workspaces(cx).into_iter().find(|(_, ws)| {
        ws.read(cx).project().is_some_and(|p| {
            let open = crate::root_key(&p.read(cx).root().to_string_lossy());
            want == open || std::path::Path::new(&want).starts_with(&open)
        })
    })
}

/// Popped-out browser tabs tracked weakly so popups, agent commands, handoffs and notification
/// clicks continue to find them while hosted outside the main Workspace.
struct PopoutEntry {
    id: String,
    window: AnyWindowHandle,
    main_window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
    tab: WeakEntity<BrowserTab>,
}

#[derive(Default)]
struct PopoutTabs(Vec<PopoutEntry>);

impl Global for PopoutTabs {}

/// Registers a popped-out tab if it is a `BrowserTab` (key `browser::<id>`).
pub fn register_popout_tab(
    tab_key: &str,
    window: AnyWindowHandle,
    main_window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
    view: Option<AnyView>,
    cx: &mut App,
) {
    let Some(id) = tab_key.strip_prefix("browser::") else {
        return;
    };
    let Some(tab) = view.and_then(|v| v.downcast::<BrowserTab>().ok()) else {
        return;
    };
    let list = &mut cx.default_global::<PopoutTabs>().0;
    list.retain(|e| e.id != id && e.tab.upgrade().is_some());
    list.push(PopoutEntry {
        id: id.to_string(),
        window,
        main_window,
        workspace,
        tab: tab.downgrade(),
    });
}

/// Unregisters a popped-out browser tab on dock-back or close.
pub fn unregister_popout_tab(tab_key: &str, cx: &mut App) {
    let Some(id) = tab_key.strip_prefix("browser::") else {
        return;
    };
    if let Some(list) = cx.try_global::<PopoutTabs>() {
        let _ = list;
        cx.global_mut::<PopoutTabs>()
            .0
            .retain(|e| e.id != id && e.tab.upgrade().is_some());
    }
}

enum TabHost {
    Workspace {
        window: AnyWindowHandle,
        workspace: Entity<Workspace>,
        view: Option<Entity<BrowserTab>>,
    },
    Popout {
        window: AnyWindowHandle,
        main_window: AnyWindowHandle,
        workspace: Option<Entity<Workspace>>,
        view: Entity<BrowserTab>,
    },
}

/// The host window and tab view showing page `id`, whether docked in a Workspace or popped out.
fn tab_of(id: &str, cx: &mut App) -> Option<TabHost> {
    let key = key_of(id);
    if let Some(found) = workspaces(cx).into_iter().find_map(|(w, ws)| {
        let entry = ws.read(cx).find_tab(&key)?;
        let view = entry
            .item
            .handle()
            .and_then(|h| h.view().downcast::<BrowserTab>().ok());
        Some(TabHost::Workspace {
            window: w,
            workspace: ws,
            view,
        })
    }) {
        return Some(found);
    }
    cx.try_global::<PopoutTabs>().and_then(|tabs| {
        tabs.0.iter().find_map(|e| {
            if e.id != id {
                return None;
            }
            let view = e.tab.upgrade()?;
            Some(TabHost::Popout {
                window: e.window,
                main_window: e.main_window,
                workspace: e.workspace.upgrade(),
                view,
            })
        })
    })
}

#[derive(Default)]
struct Told {
    downloads: Option<Instant>,
    popups: Option<Instant>,
}

impl Global for Told {}

/// One toast for a burst of refusals.
fn once_in_a_while(at: fn(&mut Told) -> &mut Option<Instant>, cx: &mut App) -> bool {
    let told = at(cx.default_global::<Told>());
    if told.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
        return false;
    }
    *told = Some(Instant::now());
    true
}

fn toast_in_front(toast: Toast, cx: &mut App) {
    let Some(w) = cx
        .active_window()
        .or_else(|| cx.windows().into_iter().next())
    else {
        return;
    };
    let _ = w.update(cx, |_, window, cx| {
        match Workspace::for_window(window, cx) {
            Some(ws) => ws.update(cx, |ws, cx| ws.toast(toast, cx)),
            None => toast.show(window, cx),
        }
    });
}

/// An event of the views' that the workspace acts on (hub.rs passes them on).
pub(super) fn workspace_event(event: Event, cx: &mut App) {
    match event.name {
        "browser-open" => {
            #[derive(Deserialize)]
            struct Opened {
                id: String,
                url: String,
                root: String,
                pty: u32,
                show: bool,
            }
            if let Ok(o) = serde_json::from_value::<Opened>(event.payload) {
                open_agent_tab(o.id, o.url, o.root, o.pty, o.show, cx);
            }
        }
        "browser-handoff" => {
            #[derive(Deserialize)]
            struct Handoff {
                id: String,
                url: String,
                root: String,
                pty: u32,
                #[serde(default)]
                reason: Option<String>,
            }
            if let Ok(h) = serde_json::from_value::<Handoff>(event.payload) {
                handoff_agent_tab(h.id, h.url, h.root, h.pty, h.reason, cx);
            }
        }
        "browser-closed" => {
            #[derive(Deserialize)]
            struct Id {
                id: String,
            }
            let Ok(Id { id }) = serde_json::from_value(event.payload) else {
                return;
            };
            match tab_of(&id, cx) {
                Some(TabHost::Workspace { workspace, .. }) => {
                    // Closed for good: its page can't come back as it was.
                    workspace.update(cx, |ws, cx| ws.force_close_tabs(&[key_of(&id).into()], cx));
                }
                Some(TabHost::Popout { window, .. }) => {
                    unregister_popout_tab(&key_of(&id), cx);
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
                None => {}
            }
            if let Some(hub) = Hub::global(cx) {
                hub.update(cx, |hub, _| hub.forget(&id));
            }
        }
        "browser-device" => {
            #[derive(Deserialize)]
            struct Device {
                id: String,
                device: Option<DeviceChoice>,
            }
            let Ok(d) = serde_json::from_value::<Device>(event.payload) else {
                return;
            };
            let found = match tab_of(&d.id, cx) {
                Some(TabHost::Workspace {
                    window,
                    view: Some(tab),
                    ..
                })
                | Some(TabHost::Popout {
                    window, view: tab, ..
                }) => Some((window, tab)),
                _ => None,
            };
            if let Some((w, tab)) = found {
                let _ = w.update(cx, |_, window, cx| {
                    tab.update(cx, |tab, cx| tab.set_device(d.device, window, cx))
                });
            }
        }
        "browser-appearance" => {
            #[derive(Deserialize)]
            struct Shown {
                id: String,
                dark: Option<bool>,
            }
            let Ok(s) = serde_json::from_value::<Shown>(event.payload) else {
                return;
            };
            let found = match tab_of(&s.id, cx) {
                Some(TabHost::Workspace {
                    window,
                    view: Some(tab),
                    ..
                })
                | Some(TabHost::Popout {
                    window, view: tab, ..
                }) => Some((window, tab)),
                _ => None,
            };
            if let Some((w, tab)) = found {
                let _ = w.update(cx, |_, window, cx| {
                    tab.update(cx, |tab, cx| tab.set_scheme(s.dark, window, cx))
                });
            }
        }
        #[cfg(target_os = "linux")]
        "browser-inspector" => {
            #[derive(Deserialize)]
            struct Inspector {
                id: String,
                inspector: Option<String>,
            }
            let Ok(i) = serde_json::from_value::<Inspector>(event.payload) else {
                return;
            };
            let found = match tab_of(&i.id, cx) {
                Some(TabHost::Workspace {
                    window,
                    view: Some(tab),
                    ..
                })
                | Some(TabHost::Popout {
                    window, view: tab, ..
                }) => Some((window, tab)),
                _ => None,
            };
            match found {
                Some((w, tab)) => {
                    let _ = w.update(cx, |_, window, cx| {
                        tab.update(cx, |tab, cx| tab.set_inspector(i.inspector, window, cx))
                    });
                }
                // Its tab went first: nothing would show it.
                None => {
                    if let Some(inspector) = i.inspector {
                        crate::close(&inspector);
                    }
                }
            }
        }
        "browser-popup" => {
            #[derive(Deserialize)]
            struct Popped {
                id: Option<String>,
                opener: String,
                url: String,
            }
            let Ok(p) = serde_json::from_value::<Popped>(event.payload) else {
                return;
            };
            let Some(id) = p.id else {
                return;
            };
            open_popup(id, p.opener, p.url, cx);
        }
        "browser-popup-blocked" if once_in_a_while(|t| &mut t.popups, cx) => {
            toast_in_front(
                Toast::info("This page tried to open several windows at once.")
                    .title("Popup blocked"),
                cx,
            );
        }
        "browser-download-blocked" if once_in_a_while(|t| &mut t.downloads, cx) => {
            toast_in_front(
                Toast::info("A page started several downloads at once, or one out of sight.")
                    .title("Download blocked"),
                cx,
            );
        }
        _ => {}
    }
}

/// The workspace whose terminal has pane `pty` (including popped-out terminal windows).
fn workspace_with_pane(pty: u32, cx: &mut App) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    gitviber_terminal::workspace_of_pty(pty, cx).or_else(|| {
        workspaces(cx).into_iter().find(|(w, _)| {
            w.update(cx, |_, window, cx| {
                gitviber_terminal::window_panel(window, cx, false).is_some_and(|panel| {
                    let panel = panel.read(cx);
                    panel.panes().any(|p| p.read(cx).pty_id() == Some(pty))
                })
            })
            .unwrap_or(false)
        })
    })
}

fn open_agent_tab(id: String, url: String, root: String, pty: u32, show: bool, cx: &mut App) {
    // Its worktree's window first; else its terminal's, as terminals stay through a switch and
    // open in other projects too. A window gone meanwhile leaves it running out of sight.
    let Some((w, ws)) = workspace_of(&root, cx).or_else(|| workspace_with_pane(pty, cx)) else {
        return;
    };
    let selection = Selection::Browser {
        id: id.clone(),
        url: url.clone(),
        title: None,
        device: None,
        zoom: None,
        scheme: None,
    };
    let _ = w.update(cx, |_, window, cx| {
        if show {
            ws.update(cx, |ws, cx| ws.open(selection, false, window, cx));
            return;
        }
        add_agent_tab_to_workspace(&ws, selection, root, window, cx);
    });
}

fn add_agent_tab_to_workspace(
    ws: &Entity<Workspace>,
    selection: Selection,
    root: String,
    window: &mut Window,
    cx: &mut App,
) -> String {
    let saved = Saved::of(&selection).unwrap_or_else(|| unreachable!());
    let weak = ws.downgrade();
    let project = ws
        .read(cx)
        .project()
        .map(|p| p.read(cx).root().to_path_buf());
    let tab = cx.new(|cx| {
        let mut tab = BrowserTab::new(saved, root, weak, window, cx);
        if let Some(project) = project {
            tab.set_home(&project.to_string_lossy());
        }
        tab
    });
    // No selection: an agent's tab isn't saved with the workspace nor let go for memory, as
    // its page can't come back as it was.
    let key = selection_key(&selection);
    ws.update(cx, |ws, cx| ws.add_tab(key.clone(), tab, None, cx));
    key
}

/// Brings an existing agent tab forward when handed off via `tab show`, showing a workspace toast
/// and firing a desktop notification off the UI thread if the window is not active.
fn handoff_agent_tab(
    id: String,
    url: String,
    root: String,
    pty: u32,
    reason: Option<String>,
    cx: &mut App,
) {
    let toast_body = reason
        .clone()
        .unwrap_or_else(|| "An agent handed this browser tab to you.".into());
    if let Some(TabHost::Popout { window, .. }) = tab_of(&id, cx) {
        let active = window
            .update(cx, |_, window, cx| {
                window.activate_window();
                Toast::info(toast_body)
                    .title("Browser tab needs your input")
                    .show(window, cx);
                window.is_window_active()
            })
            .unwrap_or(false);
        if !active {
            notify_desktop(&id, reason.as_deref(), cx);
        }
        return;
    }
    let target = match tab_of(&id, cx) {
        Some(TabHost::Workspace {
            window, workspace, ..
        }) => Some((window, workspace, true)),
        _ => workspace_of(&root, cx)
            .or_else(|| workspace_with_pane(pty, cx))
            .map(|(w, ws)| (w, ws, false)),
    };
    let Some((w, ws, already_in_ws)) = target else {
        notify_desktop(&id, reason.as_deref(), cx);
        return;
    };
    let key = key_of(&id);
    let active = w
        .update(cx, |_, window, cx| {
            if !already_in_ws {
                let selection = Selection::Browser {
                    id: id.clone(),
                    url: if url.is_empty() {
                        super::url::BLANK.into()
                    } else {
                        url
                    },
                    title: None,
                    device: None,
                    zoom: None,
                    scheme: None,
                };
                add_agent_tab_to_workspace(&ws, selection, root, window, cx);
            }
            ws.update(cx, |ws, cx| {
                if ws.terminal_maximized() {
                    ws.set_terminal_maximized(false, cx);
                }
                ws.activate_tab(&key, window, cx);
                ws.toast(
                    Toast::info(toast_body).title("Browser tab needs your input"),
                    cx,
                );
            });
            window.is_window_active()
        })
        .unwrap_or(false);
    if !active {
        notify_desktop(&id, reason.as_deref(), cx);
    }
}

fn notify_desktop(id: &str, reason: Option<&str>, cx: &mut App) {
    if cfg!(test) {
        return;
    }
    let s = gitviber_ui::Settings::get(cx);
    let sound = s
        .notify_sound
        .then(|| s.notify_sound_name.as_str().to_string());
    let body = reason
        .unwrap_or("An agent needs your input in a browser tab.")
        .to_string();
    let target = format!("browser:{id}");
    cx.background_spawn(async move {
        let _ = gitviber_core::notifications::send(
            "GitViber Browser",
            &body,
            Some(&target),
            sound.as_deref(),
        );
    })
    .detach();
}

/// A popup of a user's tab joins its opener's workspace beside it and comes forward, as a browser
/// does; light or dark as the opener shows (a device's user agent would load it again).
fn open_popup(id: String, opener: String, url: String, cx: &mut App) {
    let (w, ws, scheme, beside) = match tab_of(&opener, cx) {
        Some(TabHost::Workspace {
            window, workspace, ..
        }) => {
            let scheme = workspace
                .read(cx)
                .find_tab(&key_of(&opener))
                .and_then(|t| t.item.selection())
                .and_then(Saved::of)
                .and_then(|s| s.scheme);
            (window, workspace, scheme, Some(key_of(&opener)))
        }
        Some(TabHost::Popout {
            main_window,
            workspace: Some(workspace),
            ..
        }) => (main_window, workspace, None, None),
        _ => {
            // Its opener went before the tab could be made: nothing would ever show or close it.
            crate::close(&id);
            return;
        }
    };
    let selection = Selection::Browser {
        id,
        url,
        title: None,
        device: None,
        zoom: None,
        scheme: scheme.map(|s| if s == Scheme::Dark { "dark" } else { "light" }.to_string()),
    };
    let _ = w.update(cx, |_, window, cx| {
        ws.update(cx, |ws, cx| match beside {
            Some(key) => ws.open_beside(selection, key.into(), window, cx),
            None => ws.open(selection, false, window, cx),
        });
        window.activate_window();
    });
}

/// What the browser keeps of the app while it runs: its settings sent as they change, agents
/// finishing, worktrees removed.
pub(super) struct Watch {
    _settings: Subscription,
    _core: Option<Subscription>,
}

impl Global for Watch {}

/// Each agent's skill as the latest sync left it. Only this side writes the skill: Settings shows
/// this and hears it change, so what it shows is never read before a write it asked for has
/// finished.
pub struct SkillStatus {
    pub skill: Option<crate::skill::Skill>,
    /// The sync going: a newer one replaces it.
    sync: Task<()>,
    syncing: bool,
}

impl Global for SkillStatus {}

impl Default for SkillStatus {
    fn default() -> Self {
        Self {
            skill: None,
            sync: Task::ready(()),
            syncing: false,
        }
    }
}

impl SkillStatus {
    /// None before the first sync is done and while one is going: what it had may be rewritten.
    pub fn get(cx: &App) -> Option<&crate::skill::Skill> {
        let status = cx.try_global::<Self>()?;
        status.skill.as_ref().filter(|_| !status.syncing)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AppliedSettings {
    live: u32,
    park: u32,
    drawn: u32,
    console: bool,
    control: bool,
    muted: bool,
    skill: bool,
    autonomous: bool,
    global_sessions: bool,
}

/// Settings → Browser, as the views and the socket take it; the skill off the UI thread.
fn send_settings(was: &mut Option<AppliedSettings>, cx: &mut App) {
    let s = Settings::get(cx);
    let now = AppliedSettings {
        live: s.browser_live_hidden,
        park: s.browser_park_after_min,
        drawn: s.browser_agent_drawn,
        console: s.browser_console,
        control: s.browser_agent_control,
        muted: s.browser_mute_agent_tabs,
        skill: s.browser_agent_control && s.browser_agent_skill,
        autonomous: s.browser_agent_autonomous,
        global_sessions: s.browser_global_sessions,
    };
    if *was == Some(now) {
        return;
    }
    let skill_was = was.map(|w| (w.skill, w.autonomous));
    *was = Some(now);
    crate::configure(now.live, now.park, now.drawn, now.console, now.muted);
    crate::sessions::set_global_by_default(now.global_sessions);
    if let Some(handle) = crate::installed() {
        crate::server::set_enabled(handle, now.control);
    }
    // Written at launch too: a new version's HELP or autonomous-mode change replaces what's there.
    if skill_was != Some((now.skill, now.autonomous))
        && (now.skill || skill_was.is_none_or(|(on, _)| on))
    {
        let (skill, autonomous) = (now.skill, now.autonomous);
        let sync = cx.spawn(async move |cx| {
            let done = cx
                .background_spawn(async move { crate::skill::sync(Some(skill), autonomous) })
                .await;
            cx.update(|cx| {
                let status = cx.global_mut::<SkillStatus>();
                status.skill = Some(done);
                status.syncing = false;
            });
        });
        let status = cx.default_global::<SkillStatus>();
        status.sync = sync;
        status.syncing = true;
    }
}

pub(super) fn watch(cx: &mut App) {
    let mut sent = None;
    send_settings(&mut sent, cx);
    let settings = cx.observe_global::<Settings>(move |cx| send_settings(&mut sent, cx));
    let core = gitviber_ui::has_core(cx).then(|| {
        let mut states: HashMap<u32, Option<&'static str>> = HashMap::new();
        let mut finishing: HashMap<String, Task<()>> = HashMap::new();
        cx.subscribe(
            &CoreEvents::global(cx),
            move |_, event: &CoreEvent, cx| match event {
                CoreEvent::WorktreesRemoved(roots) => {
                    for root in roots {
                        crate::close_root(root);
                    }
                }
                CoreEvent::AgentState(a) => {
                    let was = states.insert(a.id, a.state);
                    let done = was.flatten() == Some("working") && a.state != Some("working");
                    if !done || !Settings::get(cx).browser_reload_on_agent_done {
                        return;
                    }
                    let Some(dir) = gitviber_ui::core(cx).ptys.pane(a.id) else {
                        return;
                    };
                    let dir = dir.to_string_lossy().into_owned();
                    // Agents in one worktree often finish together: one reload for them.
                    let key = dir.clone();
                    finishing.retain(|_, t| !t.is_ready());
                    let task = cx.spawn(async move |cx| {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        cx.update(|_| crate::agent_done(&dir));
                    });
                    finishing.insert(key, task);
                }
                CoreEvent::NotificationClick(Some(target)) => {
                    if let Some(id) = target.strip_prefix("browser:") {
                        match tab_of(id, cx) {
                            Some(TabHost::Workspace {
                                window, workspace, ..
                            }) => {
                                let key = key_of(id);
                                let _ = window.update(cx, |_, window, cx| {
                                    window.activate_window();
                                    workspace.update(cx, |ws, cx| {
                                        if ws.terminal_maximized() {
                                            ws.set_terminal_maximized(false, cx);
                                        }
                                        ws.activate_tab(&key, window, cx);
                                    });
                                });
                            }
                            Some(TabHost::Popout { window, .. }) => {
                                let _ = window.update(cx, |_, window, _| window.activate_window());
                            }
                            None => {}
                        }
                    }
                }
                _ => {}
            },
        )
    });
    cx.set_global(Watch {
        _settings: settings,
        _core: core,
    });
}

/// Every page's cookies, cache and storage, and the sessions agents saved, once the user says so.
pub(super) fn clear_data(window: &mut Window, cx: &mut App) {
    let answer = window.prompt(
        gpui::PromptLevel::Warning,
        "Clear the browser's data?",
        Some("Every tab's cookies, cache and storage go, and the sessions agents saved. Your own browser's data isn't touched."),
        &["Clear", "Cancel"],
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let Some(handle) = crate::installed() else {
                return;
            };
            let done = cx
                .background_spawn(async move {
                    crate::clear_data(handle)?;
                    let data = handle.path().app_data_dir()?;
                    crate::Shelf::clear_all(&data)
                        .map_err(|e| format!("Couldn't delete saved sessions: {e}"))
                })
                .await;
            let toast = match done {
                Ok(()) => Toast::success("The browser's data is cleared."),
                Err(e) => Toast::error(e).title("Couldn't clear the browser's data"),
            };
            let _ = cx.update(|window, cx| match Workspace::for_window(window, cx) {
                Some(ws) => ws.update(cx, |ws, cx| ws.toast(toast, cx)),
                None => toast.show(window, cx),
            });
        })
        .detach();
}

/// A new user tab in `window`'s workspace, beside the code (Open Browser; the classic keys' ⇧⌘B).
pub fn open_new_tab(window: &mut Window, cx: &mut App) {
    let Some(ws) = Workspace::for_window(window, cx) else {
        return;
    };
    let selection = Selection::Browser {
        id: super::new_id(),
        url: super::url::BLANK.into(),
        title: None,
        device: None,
        zoom: None,
        scheme: None,
    };
    ws.update(cx, |ws, cx| ws.open(selection, false, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings reads the skill's status from here, written once each sync has: it showed one
    /// read before the main window's write was done, and none changed as the switch flipped.
    #[gpui::test]
    fn the_skill_status_is_the_latest_syncs(cx: &mut gpui::TestAppContext) {
        let home = gitviber_ui::test_support::temp_dir("browser-skill-home");
        gitviber_ui::test_support::config_dir("browser-skill");
        // SAFETY: nextest gives each test its own process; nothing reads HOME meanwhile.
        unsafe { std::env::set_var("HOME", &home) };
        cx.update(gitviber_ui::init);
        let mut sent = None;
        cx.update(|cx| send_settings(&mut sent, cx));
        assert!(
            cx.update(|cx| SkillStatus::get(cx).is_none()),
            "not before it's done"
        );
        cx.run_until_parked();
        let first = cx.update(|cx| SkillStatus::get(cx).cloned()).unwrap();
        assert!(!first.targets.is_empty());
        let heard = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = heard.clone();
        let _watch =
            cx.update(|cx| cx.observe_global::<SkillStatus>(move |_| count.set(count.get() + 1)));
        cx.update(|cx| {
            Settings::update(cx, |s| {
                s.browser_agent_control = !s.browser_agent_control;
            });
            send_settings(&mut sent, cx);
        });
        assert!(
            cx.update(|cx| SkillStatus::get(cx).is_none()),
            "not while the next one is going"
        );
        cx.run_until_parked();
        assert!(heard.get() > 0, "Settings hears the new sync");
        assert!(cx.update(|cx| SkillStatus::get(cx).is_some()));

        // Toggling autonomous mode while control + skill are on triggers a fresh sync.
        let before = heard.get();
        cx.update(|cx| {
            Settings::update(cx, |s| {
                s.browser_agent_control = true;
                s.browser_agent_skill = true;
                s.browser_agent_autonomous = true;
            });
            send_settings(&mut sent, cx);
        });
        assert!(
            cx.update(|cx| SkillStatus::get(cx).is_none()),
            "re-syncing after toggling autonomous"
        );
        cx.run_until_parked();
        assert!(heard.get() > before, "Settings hears autonomous sync");
        assert!(cx.update(|cx| SkillStatus::get(cx).is_some()));
    }
}
