//! Downloads on Linux: user tabs save into the Downloads folder (user_downloads.rs, `browser-download`),
//! while agent tabs save into each tab's own cache folder (downloads.rs) and report outcomes in
//! the pane's next reply. All WebKit download callbacks run on the WebKit thread.

use super::agent;
use super::engine::{connect_signal, page_of, take_error, text};
use super::wpe::{self, Ptr};
use crate::downloads::{self as agent_dl, Outcome};
use crate::user_downloads::{allow, made_since, Claims, Progress, State};
use glib::ffi::GError;
use glib::gobject_ffi::{g_object_ref, g_object_unref, GObject};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// How often a user download going tells how far it got.
const TICK: Duration = Duration::from_millis(250);

/// Active user-download count per tab, plus any park held waiting for them to finish.
#[derive(Default)]
struct UserState {
    active: HashMap<String, usize>,
    held_park: HashMap<String, u64>,
}

fn user_state() -> &'static Mutex<UserState> {
    static STATE: OnceLock<Mutex<UserState>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

/// A tab with a user download going waits to park until its downloads end.
pub(super) fn hold_park(tab: &str, since: u64) -> bool {
    let mut state = user_state().lock().unwrap_or_else(PoisonError::into_inner);
    if state.active.get(tab).copied().unwrap_or(0) > 0 {
        state.held_park.insert(tab.to_string(), since);
        true
    } else {
        false
    }
}

fn user_count_inc(tab: &str) {
    let mut state = user_state().lock().unwrap_or_else(PoisonError::into_inner);
    *state.active.entry(tab.to_string()).or_default() += 1;
}

fn user_count_dec(tab: &str) {
    let retry = {
        let mut state = user_state().lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.active.entry(tab.to_string()).or_default();
        *entry = entry.saturating_sub(1);
        if *entry == 0 {
            state.active.remove(tab);
            state.held_park.remove(tab)
        } else {
            None
        }
    };
    if let Some(since) = retry {
        let id = tab.to_string();
        if let Some(app) = crate::installed() {
            let _ = app.run_on_main_thread(move || super::begin_park(&id, since));
        }
    }
}

enum Kind {
    User {
        reserved: Option<SystemTime>,
        quiet: bool,
    },
    Agent {
        mime: String,
    },
}

struct Saver {
    tab: String,
    key: u64,
    /// WebKit's download, ref'd until it ends.
    download: Ptr,
    /// Where it's written, once WebKit asked.
    path: Option<PathBuf>,
    name: String,
    /// Why no place was given it, when none was: WebKit only says it was cancelled.
    refused: Option<String>,
    kind: Kind,
}

thread_local! {
    static GOING: RefCell<Vec<Saver>> = RefCell::default();
    static CLAIMS: RefCell<Claims> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(1) };
    /// When each user tab started its latest downloads (user_downloads.rs `allow`).
    static RECENT: RefCell<HashMap<String, Vec<Instant>>> = RefCell::default();
}

/// The download's file name until the server suggests one: its address's last part.
unsafe fn file_of(api: &wpe::Api, download: Ptr) -> String {
    let req = (api.webkit_download_get_request)(download);
    let uri = if req.is_null() {
        String::new()
    } else {
        text((api.webkit_uri_request_get_uri)(req))
    };
    let last = url::Url::parse(&uri)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut s| s.next_back())
                .map(str::to_string)
        })
        .filter(|c| !c.is_empty());
    agent_dl::file_name(&last.unwrap_or_default())
}

/// A page's navigation became `download` (WebKit's session signal).
pub(super) unsafe extern "C" fn began(_session: Ptr, download: Ptr, _data: *mut c_void) {
    let Ok(api) = wpe::api() else { return };
    let Some(app) = crate::installed() else {
        return;
    };
    let num = page_of((api.webkit_download_get_web_view)(download));
    if let Some(num) = num {
        super::engine::blank_if_new(num);
    }
    let Some((tab, shown)) = num.and_then(super::tab_of) else {
        (api.webkit_download_cancel)(download);
        return;
    };
    // Agent tab opened for the user (`tab new --show`): no agent can collect it, and it may not
    // drop files into Downloads.
    if agent::strict(&tab) {
        (api.webkit_download_cancel)(download);
        return;
    }
    if agent::saves_for_user(&tab) {
        began_user(api, app, download, tab, shown);
    } else {
        began_agent(api, download, tab);
    }
}

unsafe fn began_user(api: &wpe::Api, app: &crate::Handle, download: Ptr, tab: String, shown: bool) {
    let going = GOING.with_borrow(|g| {
        g.iter()
            .filter(|s| matches!(s.kind, Kind::User { .. }))
            .count()
    });
    let allowed = shown
        && RECENT
            .with_borrow_mut(|r| allow(r.entry(tab.clone()).or_default(), going, Instant::now()));
    if !allowed {
        (api.webkit_download_cancel)(download);
        app.emit("browser-download-blocked", serde_json::json!({ "id": tab }));
        return;
    }
    let key = NEXT.replace(NEXT.get() + 1);
    let download = g_object_ref(download as *mut GObject) as Ptr;
    let name = file_of(api, download);
    user_count_inc(&tab);
    GOING.with_borrow_mut(|g| {
        g.push(Saver {
            tab,
            key,
            download,
            path: None,
            name,
            refused: None,
            kind: Kind::User {
                reserved: None,
                quiet: false,
            },
        })
    });
    connect_download(download, key);
    say(key, State::Going, None);
    glib::timeout_add_local(TICK, move || {
        if GOING.with_borrow(|g| {
            g.iter()
                .any(|s| s.key == key && matches!(s.kind, Kind::User { .. }))
        }) {
            say(key, State::Going, None);
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

unsafe fn began_agent(api: &wpe::Api, download: Ptr, tab: String) {
    let key = NEXT.replace(NEXT.get() + 1);
    let download = g_object_ref(download as *mut GObject) as Ptr;
    let name = file_of(api, download);
    agent_dl::state().began(&tab, agent::pane_of(&tab));
    GOING.with_borrow_mut(|g| {
        g.push(Saver {
            tab,
            key,
            download,
            path: None,
            name,
            refused: None,
            kind: Kind::Agent {
                mime: "unknown type".into(),
            },
        })
    });
    connect_download(download, key);
}

unsafe fn connect_download(download: Ptr, key: u64) {
    let data = key as usize as *mut c_void;
    connect_signal(
        download,
        c"decide-destination",
        on_destination as *const (),
        data,
    );
    connect_signal(download, c"failed", on_failed as *const (), data);
    connect_signal(download, c"finished", on_finished as *const (), data);
}

/// A free path for the file the server suggests: Downloads for a user tab, the tab's cache folder
/// for an agent tab.
unsafe extern "C" fn on_destination(
    download: Ptr,
    suggested: *const c_char,
    data: *mut c_void,
) -> c_int {
    let Ok(api) = wpe::api() else { return 0 };
    let key = data as usize as u64;
    let suggested = text(suggested);
    let response = (api.webkit_download_get_response)(download);
    let mime = if response.is_null() {
        None
    } else {
        let m = text((api.webkit_uri_response_get_mime_type)(response));
        (!m.is_empty()).then_some(m)
    };
    let destination = GOING.with_borrow_mut(|g| {
        let saver = g.iter_mut().find(|s| s.key == key)?;
        match &mut saver.kind {
            Kind::User { reserved, .. } => {
                let placed = crate::installed()
                    .ok_or_else(|| "the browser isn't set up".to_string())
                    .and_then(|app| {
                        app.path()
                            .download_dir()
                            .map_err(|_| "there is no Downloads folder".to_string())
                    })
                    .map(|folder| {
                        let name = agent_dl::file_name(&suggested);
                        let path = CLAIMS.with_borrow_mut(|c| c.claim(&folder, &name));
                        (path, name)
                    });
                match placed {
                    Ok((path, name)) => {
                        *reserved = Some(SystemTime::now());
                        saver.name = path
                            .file_name()
                            .map_or(name, |n| n.to_string_lossy().into_owned());
                        saver.path = Some(path.clone());
                        CString::new(path.to_string_lossy().as_bytes()).ok()
                    }
                    Err(why) => {
                        saver.refused = Some(why);
                        None
                    }
                }
            }
            Kind::Agent { mime: stored_mime } => {
                if let Some(m) = mime {
                    *stored_mime = m;
                }
                let placed = crate::installed()
                    .ok_or_else(|| "the browser isn't set up".to_string())
                    .and_then(agent_dl::cache)
                    .and_then(|cache| {
                        let live = |id: &str| agent_dl::state().live(id);
                        agent_dl::tab_folder(&cache, &saver.tab, SystemTime::now(), live)
                            .map_err(|e| format!("couldn't make its folder: {e}"))
                    })
                    .map(|folder| {
                        let name = agent_dl::file_name(&suggested);
                        let path = agent_dl::state().claim(&saver.tab, &folder, &name);
                        (path, name)
                    });
                match placed {
                    Ok((path, name)) => {
                        saver.name = path
                            .file_name()
                            .map_or(name, |n| n.to_string_lossy().into_owned());
                        saver.path = Some(path.clone());
                        CString::new(path.to_string_lossy().as_bytes()).ok()
                    }
                    Err(why) => {
                        saver.refused = Some(why);
                        None
                    }
                }
            }
        }
    });
    match destination {
        Some(path) => (api.webkit_download_set_destination)(download, path.as_ptr()),
        None => (api.webkit_download_cancel)(download),
    }
    1
}

unsafe extern "C" fn on_failed(_download: Ptr, error: *mut GError, data: *mut c_void) {
    let Ok(api) = wpe::api() else { return };
    let key = data as usize as u64;
    let Some((is_user, refused, made)) = GOING.with_borrow_mut(|g| {
        g.iter_mut().find(|s| s.key == key).map(|s| match &s.kind {
            Kind::User { reserved, .. } => {
                let made = match (&s.path, *reserved) {
                    (Some(p), Some(since)) if made_since(p, since) => Some(p.clone()),
                    _ => None,
                };
                (true, s.refused.take(), made)
            }
            Kind::Agent { .. } => {
                let made = s
                    .path
                    .as_ref()
                    .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()))
                    .cloned();
                (false, s.refused.take(), made)
            }
        })
    }) else {
        return;
    };
    let cancelled = !error.is_null()
        && (*error).domain == (api.webkit_download_error_quark)()
        && (*error).code == wpe::DOWNLOAD_CANCELLED;
    let why = if error.is_null() {
        String::new()
    } else {
        take_error(glib::ffi::g_error_copy(error))
    };
    if let Some(path) = made {
        let _ = std::fs::remove_file(path);
    }
    if is_user {
        match (refused, cancelled) {
            (Some(why), _) => end_user(key, State::Failed, Some(why)),
            (None, true) => end_user(key, State::Cancelled, None),
            (None, false) => end_user(key, State::Failed, Some(why)),
        }
    } else {
        let reason = match (refused, cancelled) {
            (Some(why), _) => why,
            (None, true) => "cancelled".into(),
            (None, false) => why,
        };
        end_agent(key, Err(reason));
    }
}

/// WebKit says finished after a failure too: only a download still going is done.
unsafe extern "C" fn on_finished(_download: Ptr, data: *mut c_void) {
    let key = data as usize as u64;
    let is_user = GOING.with_borrow(|g| {
        g.iter()
            .find(|s| s.key == key)
            .map(|s| matches!(s.kind, Kind::User { .. }))
    });
    match is_user {
        Some(true) => end_user(key, State::Done, None),
        Some(false) => end_agent(key, Ok(())),
        None => {}
    }
}

/// Where user download `key` is now, told to the app page.
fn say(key: u64, state: State, why: Option<&str>) {
    let (Ok(api), Some(app)) = (wpe::api(), crate::installed()) else {
        return;
    };
    GOING.with_borrow(|g| {
        let Some(s) = g
            .iter()
            .find(|s| s.key == key)
            .filter(|s| matches!(s.kind, Kind::User { quiet: false, .. }))
        else {
            return;
        };
        // SAFETY: the download is ours (ref'd) while it's in GOING.
        let (received, total) = unsafe {
            let response = (api.webkit_download_get_response)(s.download);
            let total = if response.is_null() {
                0
            } else {
                (api.webkit_uri_response_get_content_length)(response)
            };
            (
                (api.webkit_download_get_received_data_length)(s.download),
                total,
            )
        };
        let path = s.path.as_deref().map(Path::to_string_lossy);
        app.emit(
            "browser-download",
            Progress {
                tab: &s.tab,
                key,
                name: &s.name,
                state,
                received: received as i64,
                total: if total == 0 { -1 } else { total as i64 },
                path: path.as_deref(),
                why,
            },
        );
    });
}

fn end_user(key: u64, state: State, why: Option<String>) {
    if !GOING.with_borrow(|g| g.iter().any(|s| s.key == key)) {
        return;
    }
    say(key, state, why.as_deref());
    let Some(saver) = GOING.with_borrow_mut(|g| {
        let at = g.iter().position(|s| s.key == key)?;
        Some(g.remove(at))
    }) else {
        return;
    };
    if let Some(path) = &saver.path {
        CLAIMS.with_borrow_mut(|c| c.release(path));
    }
    user_count_dec(&saver.tab);
    // SAFETY: our reference, taken in `began`.
    unsafe { g_object_unref(saver.download as *mut GObject) };
}

fn end_agent(key: u64, result: Result<(), String>) {
    let Some(saver) = GOING.with_borrow_mut(|g| {
        let at = g.iter().position(|s| s.key == key)?;
        Some(g.remove(at))
    }) else {
        return;
    };
    let mime = match &saver.kind {
        Kind::Agent { mime } => mime.clone(),
        Kind::User { .. } => String::new(),
    };
    let outcome = match result {
        Ok(()) => match &saver.path {
            Some(path) => Outcome::Done {
                name: saver.name.clone(),
                path: path.clone(),
                size: std::fs::metadata(path).map_or(0, |m| m.len()),
                mime,
            },
            None => Outcome::Failed {
                name: saver.name.clone(),
                why: "it was given no file".into(),
            },
        },
        Err(why) => Outcome::Failed {
            name: saver.name.clone(),
            why,
        },
    };
    agent_dl::state().ended(&saver.tab, saver.path.as_deref(), outcome, Instant::now());
    // SAFETY: our reference, taken in `began`.
    unsafe { g_object_unref(saver.download as *mut GObject) };
}

/// The user cancelled download `key`; it ends as WebKit reports it cancelled.
pub(super) fn cancel(key: u64) {
    let Ok(api) = wpe::api() else { return };
    if let Some(download) =
        GOING.with_borrow(|g| g.iter().find(|s| s.key == key).map(|s| s.download))
    {
        // SAFETY: ours while in GOING.
        unsafe { (api.webkit_download_cancel)(download) };
    }
}

/// The tab closed: its downloads stop, unreported, their partial files and agent folder go.
pub(super) fn forget(tab: &str) {
    RECENT.with_borrow_mut(|r| r.remove(tab));
    {
        let mut state = user_state().lock().unwrap_or_else(PoisonError::into_inner);
        state.held_park.remove(tab);
    }
    let mut cancel_user = Vec::new();
    let mut cancel_agent = Vec::new();
    GOING.with_borrow_mut(|g| {
        let mut rest = Vec::with_capacity(g.len());
        for mut s in std::mem::take(g) {
            if s.tab == tab {
                match &mut s.kind {
                    Kind::User { quiet, .. } => {
                        *quiet = true;
                        cancel_user.push(s.download);
                        rest.push(s);
                    }
                    Kind::Agent { .. } => {
                        cancel_agent.push(s.download);
                    }
                }
            } else {
                rest.push(s);
            }
        }
        *g = rest;
    });
    if let Ok(api) = wpe::api() {
        for download in cancel_user {
            // SAFETY: ours while in GOING; its failure ends it.
            unsafe { (api.webkit_download_cancel)(download) };
        }
        for download in cancel_agent {
            // SAFETY: removed from GOING so its callbacks are no-ops; cancel and release our ref.
            unsafe {
                (api.webkit_download_cancel)(download);
                g_object_unref(download as *mut GObject);
            }
        }
    }
    agent_dl::state().forget(tab);
    agent_dl::remove_folder(tab);
}

/// Every tab went: clear all active downloads (both agent and user) and agent folders.
pub(super) fn forget_all() {
    let mut ids: HashSet<String> = agent_dl::state().ids().into_iter().collect();
    GOING.with_borrow(|g| {
        for s in g {
            ids.insert(s.tab.clone());
        }
    });
    RECENT.with_borrow(|r| {
        for id in r.keys() {
            ids.insert(id.clone());
        }
    });
    {
        let state = user_state().lock().unwrap_or_else(PoisonError::into_inner);
        for id in state.active.keys().chain(state.held_park.keys()) {
            ids.insert(id.clone());
        }
    }
    for id in ids {
        forget(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_download_hold_park_tracks_active_count_and_forget_clears_state() {
        let tab = format!("test-tab-{}", std::process::id());
        assert!(!hold_park(&tab, 10));

        user_count_inc(&tab);
        user_count_inc(&tab);
        assert!(hold_park(&tab, 42));

        // First decrement keeps active count at 1 and preserves held_park.
        user_count_dec(&tab);
        assert!(hold_park(&tab, 43));

        // Second decrement drops count to 0 and clears active + held_park.
        user_count_dec(&tab);
        assert!(!hold_park(&tab, 44));

        // Extra decrement saturates cleanly without underflow.
        user_count_dec(&tab);
        assert!(!hold_park(&tab, 45));

        // `forget` clears held_park and RECENT even without WPE loaded.
        RECENT.with_borrow_mut(|r| {
            r.insert(tab.clone(), vec![Instant::now()]);
        });
        user_count_inc(&tab);
        assert!(hold_park(&tab, 99));
        forget(&tab);
        assert!(RECENT.with_borrow(|r| !r.contains_key(&tab)));
        assert!(!user_state().lock().unwrap().held_park.contains_key(&tab));
        user_count_dec(&tab);
    }
}
