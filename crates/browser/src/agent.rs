//! `gitviber browser` commands (control.rs), each run on its request's connection thread
//! (server.rs) as a few steps on the main thread, where the views are, waiting in between.

use super::control::{
    self, AgentScreen, Click, Command, Found, Listed, NewTab, Pane, Reply, Request, Scroll,
    Sessions, Tabs, Target, Wait,
};
use super::downloads;
use super::input::{self, Button, Half, Keys, Pointer};
use super::marks;
use super::network;
use super::notes;
use super::output;
use super::picks::{self, Bounds};
use super::sessions::{self, Scope, Session, Shelf};
use super::{Go, PageState};
use crate::Handle;
use gitviber_core::Res;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant, SystemTime};
use url::Url;

/// A full page's tiles, taken.
struct Tiled {
    plan: marks::Plan,
    view_h: f64,
    /// The page's height, CSS px.
    height: f64,
    /// A tile's width, pixels.
    width: u32,
    /// The scale asked, and the one the tiles came at.
    asked: f64,
    scale: f64,
    /// Where each tile was scrolled to, CSS px, and its PNG.
    ys: Vec<f64>,
    png: Vec<Vec<u8>>,
    /// Where each picture goes: a file, or the app's cache.
    paths: Vec<Option<PathBuf>>,
    /// The page stopped scrolling here (CSS px of it taken): short of its height.
    stopped: Option<f64>,
}

/// The agent script, its parts joined in order (scripts/agent/prelude.js says what each holds).
const AGENT: &str = concat!(
    include_str!("scripts/agent/prelude.js"),
    include_str!("scripts/agent/read.js"),
    include_str!("scripts/agent/act.js"),
    include_str!("scripts/agent/watch.js"),
    include_str!("scripts/agent/run.js"),
);
/// A step on the main thread answers at once: past this the app is stuck.
const STEP: Duration = Duration::from_secs(10);
/// What a script or a picture may take.
const SCRIPT: Duration = Duration::from_secs(30);
/// How long a page gets to load after open, a click or a key before the reply goes anyway.
const LOAD: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);
/// How long an action's requests and redraws get to land before its reply says what changed: a
/// reply sooner would miss the answer to the request a click sent. A load it starts gets LOAD.
const SETTLE: Duration = Duration::from_millis(500);
/// How long a write an action sent (POST, PUT, PATCH, DELETE) may run before its reply goes
/// anyway: a save's answer that came in 700 ms read as `no DOM change`, and the agent spent a
/// turn waiting and looking.
const ANSWER: Duration = Duration::from_secs(3);

/// Whether a request changes something on the server: its answer is what the agent acted for.
fn writes(r: &output::Request) -> bool {
    matches!(
        r.method.to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH" | "DELETE"
    )
}
/// The page still this long counts as done redrawing.
const QUIET: Duration = Duration::from_millis(60);
/// How long a full-page screenshot may take in all.
const FULL_PAGE: Duration = Duration::from_secs(60);
/// An eval's result, cut: an agent reads it.
const EVAL_MAX: usize = 20_000;
/// What `eval`'s script gives: `=` and its value however it came, or `!` and what it threw.
const SERIALIZE: &str = include_str!("scripts/serialize.js");
/// What `wait --fn`'s script gives.
const TRUTHY: &str = include_str!("scripts/truthy.js");
/// The page's storage for a session; in GitViber's world, where the page can't stand in for it.
const STORAGE_READ: &str = "return JSON.stringify({ origin: location.origin, local: Object.entries(localStorage), session: Object.entries(sessionStorage) });";
/// Written only on the session's origin; elsewhere, where the page is instead.
const STORAGE_WRITE: &str = "const s = JSON.parse(input); if (location.origin !== s.origin) return location.origin; localStorage.clear(); sessionStorage.clear(); for (const [k, v] of s.local) localStorage.setItem(k, v); for (const [k, v] of s.session) sessionStorage.setItem(k, v); return '';";
/// The page's IndexedDB for a session (read, or written back); in GitViber's world, like the storage's.
const INDEXED_DB: &str = include_str!("scripts/indexeddb.js");
/// The most of a page's IndexedDB a session keeps, as the JSON the script makes of its values; a
/// database that doesn't fit is named when the session is saved, not saved in part.
const INDEXED_DB_MAX: usize = 8 << 20;
/// How long an agent action pauses when the user clicks or types in its tab before returning
/// an error, giving them time to finish or click "Give back to agent" without breaking the flow.
const USER_PAUSE_WAIT: Duration = Duration::from_secs(60);
/// How long a page has to open its file chooser after the click that asks for it.
const CHOOSER: Duration = Duration::from_secs(3);
/// The page's viewport size, current scroll position, and max scroll on both axes, for the wheel.
const SCROLLED: &str = "return JSON.stringify([innerWidth, Math.round(scrollX), Math.max(0, Math.round(document.documentElement.scrollWidth - innerWidth)), innerHeight, Math.round(scrollY), Math.max(0, Math.round(document.documentElement.scrollHeight - innerHeight))]);";
/// How long a page gets to scroll after the wheel turns: WebKit scrolls on a thread of its own.
const SCROLLING: Duration = Duration::from_millis(100);

pub fn run(app: &Handle, req: Request) -> Reply {
    command(app, req).unwrap_or_else(Reply::error)
}

fn command(app: &Handle, req: Request) -> Res<Reply> {
    // When the CLI's own wait for the reply began, near enough: a batch keeps inside it.
    let started = Instant::now();
    if let Some(op) = control::parse_pane(&req.cmd, &req.args) {
        let op = op?;
        let (pty, root) = pane(app, &req)?;
        // A page shown the user is the one command allowed with control off: its reply is a
        // fixed text, with none of the pane's notes in it.
        let shows = matches!(op, Pane::Tab(Tabs::Show { .. }));
        // A tab command names pages and their titles; a session's, origins and counts only.
        let (reply, marked) = match op {
            Pane::Tab(op) => (
                tabs(app, pty, root, req.tab, op, &req.cwd, req.reveal),
                !shows,
            ),
            Pane::Session(op) => (
                sessions(app, pty, root, req.tab, op, &req.cwd, req.secret.as_deref()),
                false,
            ),
        };
        // What happened to the pane's tabs meanwhile, marked and cleaned as the rest (notes.rs).
        let told = if shows {
            vec![]
        } else {
            notes::take(pty, None)
        };
        let reply = notes::with(reply.unwrap_or_else(Reply::error), &told);
        let nonce = output::nonce().ok_or(NO_NONCE)?;
        let ctx = output::Ctx {
            marked: marked || !told.is_empty(),
            origin: None,
            nonce: &nonce,
            reveal: req.reveal,
            secrets: &secrets(),
            dialog: None,
            looped: false,
        };
        return Ok(output::finish(reply, &ctx));
    }
    let batched = req.cmd == "batch";
    // After which steps the batch may go on past a new page.
    let run_on = if batched {
        control::batch_run_on(&req.args)
    } else {
        vec![]
    };
    let (mut steps, close) = if batched {
        control::batch_closing(&req.args)?
    } else {
        (vec![control::step(&req.cmd, &req.args)?], None)
    };
    let (pty, root) = pane(app, &req)?;
    let (to, home) = (req.tab.clone(), root.clone());
    let name = target(req.tab)?;
    let first = match steps.first() {
        Some((Command::Open(url), _)) => Some(url.clone()),
        _ => None,
    };
    let (id, found) = main(app, move |app| {
        super::agent_tab(app, pty, &root, name.as_deref(), first.as_deref())
    })?;
    // Made: just made, at the address an open asks for.
    let made = found == Found::Made;
    for (cmd, _) in &steps {
        let Command::FillSecret(_, name) = cmd else {
            continue;
        };
        let value = secret_of(req.secret.as_deref(), &req.secrets, name)?;
        remember(&id, |m| {
            m.secrets.retain(|(n, _)| n != name);
            m.secrets.push((name.clone(), value));
        });
    }
    let said = format!("{} {}", req.cmd, req.args.join(" "));
    let all_ran = Cell::new(false);
    let mut reply = drive(app, id, found, |tab| {
        let ran = if batched {
            batch(steps, &run_on, started, &all_ran, |i, cmd, then| {
                tab.step(cmd, then, made && i == 0, &req.cwd, req.reveal)
            })
        } else {
            let (cmd, then) = steps.remove(0);
            tab.step(cmd, then, made, &req.cwd, req.reveal)
        };
        tab.finish(ran, &said, req.reveal, pty)
    })?;
    // A batch's last `tab close`: once every step ran, else the tab stays for a look at it. It
    // takes the tab's turn after the batch, so a command queued meanwhile can come between.
    if let Some(named) = close {
        let tried = all_ran.get() && reply.error.is_none();
        let closed =
            tried.then(|| tabs(app, pty, home, to, Tabs::Close(named), &req.cwd, req.reveal));
        let text = match &closed {
            Some(Ok(r)) => r.out.clone().unwrap_or_default(),
            Some(Err(e)) => e.clone(),
            None => {
                "The tab stays open, as not every step ran: `tab close` when done with it.".into()
            }
        };
        // A failed batch's text is its error, which the CLI prints in place of its out; a close
        // that failed fails the command too (exit 1).
        if reply.error.is_none() && matches!(closed, Some(Err(_))) {
            reply.error = reply.out.take();
            reply.ok = false;
        }
        let said = if reply.error.is_some() {
            &mut reply.error
        } else {
            &mut reply.out
        };
        *said = Some(format!("{}\n{text}", said.take().unwrap_or_default()));
        // --json shows its data's `out` in place of the text.
        if let Some(Value::Object(data)) = reply.data.as_mut() {
            if let Some(Value::String(out)) = data.get_mut("out") {
                out.push('\n');
                out.push_str(&text);
            }
            data.insert("closed".into(), json!(matches!(closed, Some(Ok(_)))));
        }
    }
    Ok(reply)
}

/// The pane the request came from (its token says so: server.rs), and its own folder as its
/// workspace knows it: its tabs go to that worktree.
fn pane(app: &Handle, req: &Request) -> Res<(u32, String)> {
    let ptys = &app.ptys();
    req.pty
        .and_then(|pty| Some((pty, ptys.pane(pty)?.to_string_lossy().into_owned())))
        .ok_or_else(|| "This terminal isn't one of GitViber's open panes.".into())
}

/// The tab named by `--tab` or GITVIBER_BROWSER_TAB, read only where a command goes to a tab.
fn target(name: Option<String>) -> Res<Option<String>> {
    match name.as_deref() {
        Some("") => Err("--tab needs the tab's name".into()),
        Some(name) => control::tab_name(name).map(Some),
        None => Ok(None),
    }
}

/// `steps` on tab `id` in its turn, as one command; on a tab just loaded again from parking,
/// once its page has, as reading or acting on it before then finds nothing.
fn drive<T>(app: &Handle, id: String, found: Found, steps: impl FnOnce(&Tab) -> Res<T>) -> Res<T> {
    let queue = queue(&id);
    let _turn = take_turn(&queue, STEP)?;
    // What a `wait --download` after it looks back to.
    downloads::command(&id);
    let tab = Tab {
        app: app.clone(),
        id,
        command: NEXT_COMMAND.fetch_add(1, Ordering::Relaxed),
    };
    tab.start()?;
    if found == Found::Restored {
        tab.loaded(LOAD)?;
    }
    steps(&tab)
}

/// `tab …`; `to`: the tab a command would go to, which `tab new` takes as its name and `tab
/// close` closes, unless they name one.
fn tabs(
    app: &Handle,
    pty: u32,
    root: String,
    to: Option<String>,
    op: Tabs,
    cwd: &str,
    reveal: bool,
) -> Res<Reply> {
    match op {
        Tabs::New {
            name,
            url,
            shared,
            session,
            idle,
            snap,
        } => {
            let name = name.map_or_else(|| target(to), |n| Ok(Some(n)))?;
            // Read first: a session that isn't there makes no tab.
            let saved = match session {
                Some(s) => {
                    let (project, global) = shelves(app, &root)?;
                    let (loaded, scope) = sessions::load_any(&project, &global, &s)?;
                    Some((loaded, s, scope))
                }
                None => None,
            };
            let idle = idle.map_or(control::IDLE, |m| Duration::from_secs(u64::from(m) * 60));
            // Loaded with a session, it goes to the session's origin first.
            let first = url.clone().filter(|_| saved.is_none());
            let at = root.clone();
            let (id, name) = main(app, move |app| {
                let new = NewTab {
                    name: name.as_deref(),
                    default: false,
                    shared,
                    idle,
                    show: false,
                };
                super::agent_new_tab(app, pty, &at, new, first.as_deref())
            })?;
            let mut said = vec![name.clone()];
            // What was done so far, then what went wrong.
            let more = |said: &mut Vec<String>, step: Res<String>| -> Res<()> {
                let out = step.map_err(|e| format!("{}\n{e}", said.join("\n")))?;
                said.push(out);
                Ok(())
            };
            if let Some((session, s, scope)) = &saved {
                more(&mut said, load(app, (id.clone(), Found::Made), s, session))?;
                bind_session(&id, s, *scope);
            } else if let Ok((project, global)) = shelves(app, &root) {
                let candidate = sessions::exists_any(&project, &global, &name)
                    .map(|sc| (name.clone(), sc))
                    .or_else(|| {
                        url.as_deref().and_then(|u| {
                            let slug = sessions::auto_session_name("t1", u);
                            (slug != name)
                                .then(|| {
                                    sessions::exists_any(&project, &global, &slug)
                                        .map(|sc| (slug, sc))
                                })
                                .flatten()
                        })
                    });
                if let Some((found_name, scope)) = candidate {
                    let tag = if scope == Scope::Global {
                        " global"
                    } else {
                        ""
                    };
                    said.push(format!(
                        "Saved{tag} session `{found_name}` exists: pass `--session {found_name}` or run `session load {found_name}` to reuse it."
                    ));
                }
            }
            if let Some(url) = url {
                let made = saved.is_none();
                let opened = drive(app, id, Found::Made, |tab| {
                    let ran = tab.run(Command::Open(url), made, cwd, reveal)?;
                    Ok(snapshot_after(ran, snap, |s| tab.snapshot(s, cwd, reveal)))
                });
                more(&mut said, opened.map(|(r, _)| r.out.unwrap_or_default()))?;
            } else if let Some(snap) = snap {
                let snapped = drive(app, id, Found::Made, |tab| tab.snapshot(snap, cwd, reveal));
                more(&mut said, snapped.map(|(r, _)| r.out.unwrap_or_default()))?;
            }
            Ok(Reply::out(said.join("\n")))
        }
        Tabs::Show { name, url } => {
            let name = name.map_or_else(|| target(to), |n| Ok(Some(n)))?;
            let (_, name) = main(app, move |app| {
                // Private like any agent tab: the user's logins stay out of reach of a page an
                // agent chose. Never sleeping or closing unused, as it is theirs.
                let new = NewTab {
                    name: name.as_deref(),
                    default: false,
                    shared: false,
                    idle: Duration::ZERO,
                    show: true,
                };
                super::agent_new_tab(app, pty, &root, new, Some(&url))
            })?;
            Ok(Reply::out(format!(
                "{name}\nOpened for the user, in a private session (not their logins). It's \
                 theirs: no command reaches it but `tab list` until they give it back."
            )))
        }
        Tabs::Handoff {
            name,
            reason,
            wait,
            timeout,
        } => {
            let name = name.map_or_else(|| target(to), |n| Ok(Some(n)))?;
            let (id, tab_name, waiter) = main(app, move |app| {
                super::agent_handoff(app, pty, name.as_deref(), reason, wait)
            })?;
            let Some(waiter) = waiter else {
                return Ok(Reply::out(format!(
                    "Handed tab {tab_name} to the user. Private while theirs — no agent reads, \
                     actions, or network recording until they click \"Done — give back to \
                     agent\" (pass `--wait` to wait for return)."
                )));
            };
            match waiter.wait_timeout(timeout) {
                Some(HandoffDone::Returned) => {
                    let url = main(app, {
                        let id = id.clone();
                        move |_| super::agent_page(&id)
                    })
                    .ok()
                    .map(|(page, _)| page.url)
                    .filter(|u| !u.is_empty());
                    let saved_note = auto_save_tab(app, &id, &root, &tab_name);
                    Ok(Reply::out(match (url, saved_note) {
                        (Some(url), Some((saved_name, scope, summary))) => {
                            let tag = if scope == Scope::Global {
                                " [global]"
                            } else {
                                ""
                            };
                            format!(
                                "Returned by user at {url} — session auto-saved as `{saved_name}`{tag} ({summary})."
                            )
                        }
                        (None, Some((saved_name, scope, summary))) => {
                            let tag = if scope == Scope::Global {
                                " [global]"
                            } else {
                                ""
                            };
                            format!(
                                "Returned by user — session auto-saved as `{saved_name}`{tag} ({summary})."
                            )
                        }
                        (Some(url), None) => format!("Returned by user at {url}."),
                        (None, None) => "Returned by user.".into(),
                    }))
                }
                Some(HandoffDone::Closed) => Err(format!(
                    "Tab {tab_name} was closed by the user before being returned."
                )),
                None => Err(format!(
                    "Timed out after {}s waiting for the user to return tab {tab_name}. The tab \
                     stays with the user until they click \"Done — give back to agent\" (run \
                     `tab show {tab_name} --wait` to keep waiting).",
                    timeout.as_secs()
                )),
            }
        }
        Tabs::List => {
            let tabs = main(app, move |_| super::agent_tabs(pty))?;
            let data = serde_json::to_value(&tabs).map_err(|e| e.to_string())?;
            Ok(Reply::data(tabs_text(&tabs), json!({ "tabs": data })))
        }
        Tabs::Release(named) => {
            let name = named.map_or_else(|| target(to), |n| Ok(Some(n)))?;
            let id = main(app, move |_| super::agent_find_tab(pty, name.as_deref()))?;
            // Only the user's own button hands back a page opened for them.
            let shown = id.clone();
            if let Some(name) = main(app, move |_| super::agent_shown(&shown))? {
                return Err(control::shown_tab(&name));
            }
            let given = main(app, move |app| super::agent_give_back(app, &id))?;
            Ok(Reply::out(match given {
                Some(name) => format!("Gave tab {name} back to the pane's agents"),
                None => "The tab is the agents' already".into(),
            }))
        }
        Tabs::Close(named) => {
            let name = named.map_or_else(|| target(to), |n| Ok(Some(n)))?;
            let id = main(app, move |_| super::agent_find_tab(pty, name.as_deref()))?;
            let shown = id.clone();
            if let Some(name) = main(app, move |_| super::agent_shown(&shown))? {
                return Err(control::shown_tab(&name));
            }
            let users = id.clone();
            if let Some(name) = main(app, move |_| super::agent_users(&users))? {
                return Err(control::users_tab(&name));
            }
            // Auto-save refreshed cookies/storage for session-backed or handed-off tabs before closing.
            let auto_saved = bound_session(&id)
                .and_then(|(session_name, _)| auto_save_tab(app, &id, &root, &session_name));
            // After a command running on it, not through it.
            let queue = queue(&id);
            let _turn = take_turn(&queue, STEP)?;
            let gone = id.clone();
            let closed = main(app, move |app| super::agent_close_tab(app, &gone))?;
            Ok(Reply::out(match auto_saved {
                Some((saved_name, scope, _)) => {
                    let tag = if scope == Scope::Global {
                        " [global]"
                    } else {
                        ""
                    };
                    format!("Closed tab {closed} (session `{saved_name}`{tag} updated)")
                }
                None => format!("Closed tab {closed}"),
            }))
        }
    }
}

/// `session …`, saved with the pane's repository or globally; `to`: the tab the command goes to.
fn sessions(
    app: &Handle,
    pty: u32,
    root: String,
    to: Option<String>,
    op: Sessions,
    cwd: &str,
    stdin_json: Option<&str>,
) -> Res<Reply> {
    let shelves_here = || shelves(app, &root);
    let tab = || {
        let (root, name) = (root.clone(), target(to)?);
        main(app, move |app| {
            super::agent_tab(app, pty, &root, name.as_deref(), None)
        })
    };
    match op {
        Sessions::List => {
            let (project, global) = shelves_here()?;
            Ok(Reply::out(sessions_text(
                &sessions::list_all(&project, &global),
                now(),
            )))
        }
        Sessions::Delete { name, global } => {
            let (project, global_shelf) = shelves_here()?;
            if global {
                global_shelf.delete(&name)?;
                Ok(Reply::out(format!("Deleted global session {name}")))
            } else if project.exists(&name) {
                project.delete(&name)?;
                Ok(Reply::out(format!("Deleted session {name}")))
            } else if global_shelf.exists(&name) {
                Err(format!(
                    "Session {name} is global (shared across all projects): pass `--global` to delete it"
                ))
            } else {
                project.delete(&name)?;
                Ok(Reply::out(format!("Deleted session {name}")))
            }
        }
        Sessions::Scope {
            name,
            global,
            force,
        } => {
            let (project, global_shelf) = shelves_here()?;
            let (from, to_shelf, target_scope) = if global {
                (&project, &global_shelf, Scope::Global)
            } else {
                (&global_shelf, &project, Scope::Project)
            };
            if !from.exists(&name) && to_shelf.exists(&name) {
                let label = if global { "global" } else { "project-scoped" };
                return Ok(Reply::out(format!("Session {name} is already {label}.")));
            }
            let session = from.move_to(&name, to_shelf, force)?;
            let desc = if target_scope == Scope::Global {
                "global (available in all projects and worktrees)"
            } else {
                "project-only (limited to this repository)"
            };
            Ok(Reply::out(format!(
                "Session {name} is now {desc}: {}.",
                summary(&session)
            )))
        }
        Sessions::Import {
            name,
            source,
            origin,
            global,
            force,
            delete_source,
        } => {
            let (project, global_shelf) = shelves_here()?;
            let target_shelf = if global { &global_shelf } else { &project };
            let (raw, source_path) = if source == "-" {
                let text = stdin_json.ok_or_else(|| {
                    "Pipe JSON into `session import <name> -`, or pass a file path.".to_string()
                })?;
                (text.to_string(), None)
            } else {
                let path = std::path::Path::new(&source);
                let resolved = if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    std::path::Path::new(cwd).join(path)
                };
                const MAX_IMPORT_BYTES: u64 = 16 << 20;
                let meta = std::fs::metadata(&resolved)
                    .map_err(|e| format!("Couldn't read {}: {e}", resolved.display()))?;
                if !meta.is_file() {
                    return Err(format!("{} isn't a regular file.", resolved.display()));
                }
                if meta.len() > MAX_IMPORT_BYTES {
                    return Err("Import JSON is larger than 16 MiB.".into());
                }
                let text = std::fs::read_to_string(&resolved)
                    .map_err(|e| format!("Couldn't read {}: {e}", resolved.display()))?;
                (text, Some(resolved))
            };
            let (session, skipped) = sessions::parse_import_json(&raw, origin.as_deref(), now())?;
            target_shelf.save(&name, &session, force)?;
            let mut notes = Vec::new();
            if skipped > 0 {
                notes.push(format!("{skipped} invalid cookie entries skipped"));
            }
            if delete_source {
                if let Some(path) = source_path {
                    match std::fs::remove_file(&path) {
                        Ok(()) => notes.push("deleted plaintext source file".into()),
                        Err(e) => notes.push(format!("couldn't delete source file: {e}")),
                    }
                }
            }
            let suffix = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join("; "))
            };
            let scope_tag = if global { " [global]" } else { "" };
            Ok(Reply::out(format!(
                "Imported session {name}{scope_tag} (encrypted at rest): {}.{suffix}",
                summary(&session)
            )))
        }
        Sessions::Save(s, save) => {
            let (project, global_shelf) = shelves_here()?;
            let (target_shelf, scope) = if save.global {
                (&global_shelf, Scope::Global)
            } else {
                (&project, Scope::Project)
            };
            let (id, found) = tab()?;
            // The user's tab holds the user's sign-ins: not saved for the agents.
            let (session, left_out) = drive(app, id.clone(), found, |tab| {
                tab.strict()?;
                tab.yours()?;
                let res = tab.session(save.indexeddb)?;
                tab.strict()?;
                Ok(res)
            })?;
            target_shelf.save(&s, &session, save.force)?;
            bind_session(&id, &s, scope);
            let scope_tag = if save.global { " [global]" } else { "" };
            Ok(Reply::out(format!(
                "Saved session {s}{scope_tag}: {}.{}",
                summary(&session),
                left_out_text(&left_out)
            )))
        }
        Sessions::Load { name, global } => {
            let (project, global_shelf) = shelves_here()?;
            let (session, scope) = if global {
                (global_shelf.load(&name)?, Scope::Global)
            } else {
                sessions::load_any(&project, &global_shelf, &name)?
            };
            let (id, found) = tab()?;
            let out = drive(app, id.clone(), found, |tab| {
                tab.strict()?;
                tab.yours()?;
                tab.load_session(&name, &session)
            })?;
            bind_session(&id, &name, scope);
            Ok(Reply::out(out))
        }
        Sessions::Clear => {
            let (id, found) = tab()?;
            clear_bound_session(&id);
            drive(app, id, found, |tab| {
                tab.strict()?;
                tab.yours()?;
                tab.clear_session()
            })
            .map(Reply::out)
        }
    }
}

/// Session `name` into the tab, for `session load` and `tab new --session` alike.
fn load(app: &Handle, (id, found): (String, Found), name: &str, session: &Session) -> Res<String> {
    drive(app, id, found, |tab| tab.load_session(name, session))
}

/// Agent tab `id` closed as `tab close` closes it, once the command running on it is done: its
/// page closed itself (window.close()), maybe in that very command.
pub(super) fn close_soon(app: &Handle, id: String) {
    let app = app.clone();
    std::thread::spawn(move || {
        let queue = queue(&id);
        let Ok(_turn) = take_turn(&queue, control::CLI_WAIT) else {
            return;
        };
        let _ = main(&app, move |app| super::agent_close_tab(app, &id));
    });
}

fn shelves(app: &Handle, root: &str) -> Res<(Shelf, Shelf)> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let project = Shelf::of(&data, &sessions::repository(root)?);
    let global = Shelf::global(&data);
    Ok((project, global))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

static NEXT_COMMAND: AtomicU64 = AtomicU64::new(1);

/// What a tab's commands leave for the next, by tab id; gone with the tab (control.rs `gone`).
#[derive(Default)]
struct Memory {
    /// The highest ref the tab handed out, on any of its pages.
    last_ref: u64,
    history: History,
    /// Filled with `fill --secret`, by name: hidden from every reply after.
    secrets: Vec<(String, String)>,
    /// Optional answer text for `window.prompt()` set by `dialogs accept <text>`.
    prompt_text: Option<String>,
    /// Saved session name and scope bound to this tab (loaded, saved, or auto-saved after
    /// handoff), so `tab close` persists refreshed cookies back to the same shelf.
    session: Option<(String, Scope)>,
}

fn bind_session(id: &str, name: &str, scope: Scope) {
    remember(id, |m| {
        m.session = Some((name.to_string(), scope));
    });
}

fn bound_session(id: &str) -> Option<(String, Scope)> {
    remember(id, |m| m.session.clone())
}

fn clear_bound_session(id: &str) {
    remember(id, |m| {
        m.session = None;
    });
}

/// Best-effort automatic session save for a private agent tab (after handoff return or before
/// `tab close`). Never touches `--shared` tabs, blank pages, or IndexedDB (avoids macOS keychain
/// prompts). Returns `(saved_name, scope, summary)` on success.
fn auto_save_tab(
    app: &Handle,
    id: &str,
    root: &str,
    fallback_tab_name: &str,
) -> Option<(String, Scope, String)> {
    let (project, global) = shelves(app, root).ok()?;
    let (session, _) = drive(app, id.to_string(), Found::Open, |tab| {
        tab.strict()?;
        tab.yours()?;
        let own = tab.id.clone();
        main(&tab.app, move |_| super::agent_own_store(&own))?;
        let res = tab.session(false)?;
        tab.strict()?;
        Ok(res)
    })
    .ok()?;
    if session.cookies.is_empty() && session.local.is_empty() && session.session.is_empty() {
        return None;
    }
    let (name, scope) = match bound_session(id) {
        Some((name, Scope::Project)) if !project.exists(&name) && global.exists(&name) => {
            // Promoted to global while the tab was open: update the global copy instead of
            // creating a duplicate project session.
            (name, Scope::Global)
        }
        Some((name, Scope::Global)) if !global.exists(&name) && project.exists(&name) => {
            (name, Scope::Project)
        }
        Some((name, scope)) => (name, scope),
        None => {
            let name = sessions::auto_session_name(fallback_tab_name, &session.origin);
            let scope = if project.exists(&name) {
                Scope::Project
            } else if global.exists(&name) || sessions::global_by_default() {
                Scope::Global
            } else {
                Scope::Project
            };
            (name, scope)
        }
    };
    let target = match scope {
        Scope::Project => &project,
        Scope::Global => &global,
    };
    target.save(&name, &session, true).ok()?;
    bind_session(id, &name, scope);
    Some((name, scope, summary(&session)))
}

/// Spawns a background auto-save when the user returns a non-`--wait` handoff tab via the UI.
pub(crate) fn auto_save_soon(app: Handle, id: String, root: String, tab_name: String) {
    std::thread::spawn(move || {
        let _ = auto_save_tab(&app, &id, &root, &tab_name);
    });
}

/// Opens a saved session from the browser toolbar's Sessions menu in a new isolated tab with all
/// its cookies, storage, and IndexedDB loaded.
pub(crate) fn open_saved_session(
    app: &Handle,
    root: &str,
    name: &str,
    scope: Scope,
) -> Res<String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let session = match scope {
        Scope::Global => Shelf::global(&data).load(name)?,
        Scope::Project => Shelf::of(&data, &sessions::repository(root)?).load(name)?,
    };
    let origin = session.origin.clone();
    let at = root.to_string();
    let id = main(app, move |app| {
        super::agent_open_session_tab(app, &at, &origin)
    })?;
    if let Err(e) = load(app, (id.clone(), Found::Made), name, &session) {
        let gone = id.clone();
        let _ = main(app, move |_| {
            super::close(&gone);
            Ok(())
        });
        return Err(e);
    }
    bind_session(&id, name, scope);
    Ok(format!(
        "Loaded session `{name}` ({} cookies) for {}.",
        session.cookies.len(),
        session.origin
    ))
}

/// The tab's last few commands with the page as each left it, for the nudge out of a loop.
#[derive(Default)]
struct History(VecDeque<(u64, u64)>);

/// How many commands alike in a row are a loop: all History keeps.
const LOOP: usize = 3;

impl History {
    /// `command` (its name and arguments) run, the page then in `state`: whether it's the
    /// LOOPth alike in a row, the page the same after each.
    fn again(&mut self, command: &str, state: &str) -> bool {
        if self.0.len() == LOOP {
            self.0.pop_front();
        }
        self.0.push_back((hash(command), hash(state)));
        let last = self.0.back().copied();
        self.0.len() == LOOP && self.0.iter().all(|c| Some(*c) == last)
    }
}

fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// What a command leaves besides its reply: the page as it left it, for the loop nudge, and
/// whether it went to another document or to another address (`--snapshot`, and a batch stops
/// unless only the #fragment changed).
#[derive(Default)]
struct Meta {
    state: Option<String>,
    new_page: bool,
    moved: bool,
    fragment: bool,
}

/// A step's reply, ending with the page's tree once it went somewhere and `then` asks for it.
fn snapshot_after(
    (mut reply, meta): (Reply, Meta),
    then: Option<control::Snap>,
    snapshot: impl FnOnce(control::Snap) -> Res<(Reply, Meta)>,
) -> (Reply, Meta) {
    if let Some(snap) = then.filter(|_| meta.moved) {
        let tree = match snapshot(snap) {
            Ok((tree, _)) => tree.out.unwrap_or_default(),
            Err(e) => format!("(no snapshot: {e})"),
        };
        let did = reply.out.take().unwrap_or_default();
        reply.out = Some(format!("{did}\n{tree}"));
    }
    (reply, meta)
}

/// How long a batch may run: five minutes, less what the reply takes to reach the CLI.
const BATCH_TIME: Duration = Duration::from_secs(290);

/// The most a step may take on a slow page: a batch doesn't start one that could outlast it.
fn longest(cmd: &Command, then: bool) -> Duration {
    let ran = match cmd {
        Command::Wait(_, timeout) | Command::WaitDownload(timeout) => *timeout + SCRIPT,
        Command::Screenshot(_) => FULL_PAGE,
        Command::Press {
            hold: Some(hold), ..
        } => *hold + SCRIPT + LOAD,
        _ => SCRIPT + LOAD,
    };
    if then {
        ran + SCRIPT
    } else {
        ran
    }
}

/// `batch`'s steps, each run by `step`, in a request that came `started` (output::batch says
/// where it stops). The loop nudge goes by the last step's page; --json gives each step's data
/// (null for one with none) when any has some.
fn batch(
    steps: Vec<(Command, Option<control::Snap>)>,
    run_on: &[Result<(), &str>],
    started: Instant,
    all_ran: &Cell<bool>,
    mut step: impl FnMut(usize, Command, Option<control::Snap>) -> Res<(Reply, Meta)>,
) -> Res<(Reply, Meta)> {
    let mut last = Meta::default();
    let mut data = vec![];
    let total = steps.len();
    let said = output::batch(steps, run_on, |i, (cmd, then)| {
        if started.elapsed() + longest(&cmd, then.is_some()) > BATCH_TIME {
            return output::Ran::Late;
        }
        let (reply, meta) = match step(i, cmd, then) {
            Ok(ran) => ran,
            Err(e) => return output::Ran::Failed(e),
        };
        if let Some(error) = reply.error {
            return output::Ran::Failed(error);
        }
        let stale = if meta.new_page {
            output::Stale::NewPage
        } else if meta.moved && !meta.fragment {
            output::Stale::Moved
        } else {
            output::Stale::No
        };
        data.push(reply.data.unwrap_or(Value::Null));
        last = meta;
        output::Ran::Did(reply.out.unwrap_or_default(), stale)
    })?;
    all_ran.set(data.len() == total);
    let reply = if data.iter().any(|d| !d.is_null()) {
        Reply::data(&said, json!({ "out": said, "steps": data }))
    } else {
        Reply::out(said)
    };
    Ok((reply, last))
}

/// The value of a fill's `--secret <name>`: the one fill's, or its batch's of that name.
fn secret_of(one: Option<&str>, batched: &[(String, String)], name: &str) -> Res<String> {
    let value = one
        .or_else(|| {
            batched
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        })
        .map(String::from)
        .ok_or("No value came with --secret: run it as `gitviber browser`.")?;
    if value.chars().count() < output::SHORTEST_SECRET {
        return Err(format!(
            "${name} is shorter than {} characters, too short to hide in replies: fill it as \
             text if it isn't secret.",
            output::SHORTEST_SECRET
        ));
    }
    Ok(value)
}

/// A reply with no page state to compare.
fn plain(reply: Reply) -> (Reply, Meta) {
    (reply, Meta::default())
}

/// A reply, and the page as the agent read it in it.
fn read(reply: Reply, state: &str) -> (Reply, Meta) {
    let meta = Meta {
        state: Some(state.to_string()),
        ..Meta::default()
    };
    (reply, meta)
}

/// A reply on the page a load just brought.
fn went(reply: Reply) -> (Reply, Meta) {
    let meta = Meta {
        new_page: true,
        moved: true,
        ..Meta::default()
    };
    (reply, meta)
}

/// No nonce, no reply: page text unmarked, or marked by one the page could guess, is worse.
const NO_NONCE: &str = "No randomness to mark the page's text with: nothing of it is shown.";

/// Every tab's secrets: what a reply hides, whichever tab it reads.
fn secrets() -> Vec<(String, String)> {
    memories()
        .values()
        .flat_map(|m| m.secrets.clone())
        .collect()
}

/// Custom answer text configured by `dialogs accept <text>` for `window.prompt()` on tab `id`.
pub(crate) fn dialog_prompt_text(id: &str) -> Option<String> {
    memories().get(id).and_then(|m| m.prompt_text.clone())
}

/// A tab gone: what its commands kept goes too, its secrets with it, and any `tab show --wait`
/// waiting on it wakes with `Closed`.
pub(super) fn forget(id: &str) {
    memories().remove(id);
    notify_handoff(id, HandoffDone::Closed);
}

/// How a `tab show --wait` handoff ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandoffDone {
    Returned,
    Closed,
}

struct HandoffSlot {
    outcome: Mutex<Option<HandoffDone>>,
    cv: Condvar,
}

/// Blocks a `tab show --wait` caller until the user clicks "Done — give back to agent", closes
/// the tab, or the timeout expires. Dropping removes the waiter from the global table.
pub(crate) struct HandoffWaiter {
    id: String,
    slot: Arc<HandoffSlot>,
}

impl HandoffWaiter {
    pub(crate) fn wait_timeout(&self, timeout: Duration) -> Option<HandoffDone> {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .slot
            .outcome
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(done) = *guard {
                return Some(done);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if remaining.is_zero() {
                return None;
            }
            let (next, res) = self
                .slot
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
            if let Some(done) = *guard {
                return Some(done);
            }
            if res.timed_out() {
                return None;
            }
        }
    }
}

impl Drop for HandoffWaiter {
    fn drop(&mut self) {
        let mut table = handoff_waiters();
        if let Some(list) = table.get_mut(&self.id) {
            list.retain(|w| {
                w.upgrade()
                    .is_some_and(|arc| !Arc::ptr_eq(&arc, &self.slot))
            });
            if list.is_empty() {
                table.remove(&self.id);
            }
        }
    }
}

fn handoff_waiters() -> MutexGuard<'static, HashMap<String, Vec<Weak<HandoffSlot>>>> {
    static WAITERS: LazyLock<Mutex<HashMap<String, Vec<Weak<HandoffSlot>>>>> =
        LazyLock::new(Mutex::default);
    WAITERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registers a waiter for tab `id` (called on the main thread inside `agent_handoff` so no
/// give-back or close between handoff and wait can be missed).
pub(crate) fn register_handoff_waiter(id: &str) -> HandoffWaiter {
    let slot = Arc::new(HandoffSlot {
        outcome: Mutex::new(None),
        cv: Condvar::new(),
    });
    let mut table = handoff_waiters();
    let list = table.entry(id.to_string()).or_default();
    list.retain(|w| w.strong_count() > 0);
    list.push(Arc::downgrade(&slot));
    HandoffWaiter {
        id: id.to_string(),
        slot,
    }
}

/// Wakes every `tab show --wait` waiting on tab `id`. Returns true if any waiter was notified.
pub(crate) fn notify_handoff(id: &str, outcome: HandoffDone) -> bool {
    let slots: Vec<Arc<HandoffSlot>> = {
        let mut table = handoff_waiters();
        table
            .remove(id)
            .into_iter()
            .flatten()
            .filter_map(|w| w.upgrade())
            .collect()
    };
    let mut woke = false;
    for slot in slots {
        let mut guard = slot.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(outcome);
            slot.cv.notify_all();
            woke = true;
        }
    }
    woke
}

/// Wakes every `tab show --wait` across all tabs (used on `close_all`).
pub(crate) fn notify_handoff_all(outcome: HandoffDone) {
    let slots: Vec<Arc<HandoffSlot>> = {
        let mut table = handoff_waiters();
        table
            .drain()
            .flat_map(|(_, v)| v)
            .filter_map(|w| w.upgrade())
            .collect()
    };
    for slot in slots {
        let mut guard = slot.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(outcome);
            slot.cv.notify_all();
        }
    }
}

fn memories() -> MutexGuard<'static, HashMap<String, Memory>> {
    static MEMORY: LazyLock<Mutex<HashMap<String, Memory>>> = LazyLock::new(Mutex::default);
    MEMORY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn remember<T>(id: &str, f: impl FnOnce(&mut Memory) -> T) -> T {
    f(memories().entry(id.into()).or_default())
}

/// Each tab's turn: agents in a pane share its tabs, and two commands at once would interleave
/// their steps (a click between another's fill and its Enter). Kept only while a command holds
/// or waits for one, so a closed tab's goes with its last command.
fn queue(id: &str) -> Arc<Mutex<()>> {
    static QUEUES: LazyLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = LazyLock::new(Mutex::default);
    let mut queues = QUEUES.lock().unwrap_or_else(PoisonError::into_inner);
    queues.retain(|_, q| Arc::strong_count(q) > 1);
    queues.entry(id.into()).or_default().clone()
}

fn take_turn(queue: &Mutex<()>, wait: Duration) -> Res<MutexGuard<'_, ()>> {
    let until = Instant::now() + wait;
    loop {
        match queue.try_lock() {
            Ok(turn) => return Ok(turn),
            Err(TryLockError::Poisoned(turn)) => return Ok(turn.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(POLL / 5),
            Err(TryLockError::WouldBlock) => {
                return Err(
                    "Another command is still running on this tab: try again once it's done."
                        .into(),
                )
            }
        }
    }
}

/// `f` on the main thread, its answer back here.
fn main<T: Send + 'static>(
    app: &Handle,
    f: impl FnOnce(&Handle) -> Res<T> + Send + 'static,
) -> Res<T> {
    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(f(&handle));
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(STEP)
        .map_err(|_| "GitViber didn't answer in time.".to_string())?
}

/// `f` on the main thread, its answer whenever it hands it to `done` (a script's, a picture's).
fn later<T: Send + 'static>(
    app: &Handle,
    f: impl FnOnce(&Handle, Box<dyn FnOnce(T)>) -> Res<()> + Send + 'static,
) -> Res<T> {
    later_for(app, SCRIPT, f)
}

/// As `later`, waiting `wait` at most.
fn later_for<T: Send + 'static>(
    app: &Handle,
    wait: Duration,
    f: impl FnOnce(&Handle, Box<dyn FnOnce(T)>) -> Res<()> + Send + 'static,
) -> Res<T> {
    let (tx, rx) = mpsc::channel::<Res<T>>();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let failed = tx.clone();
        let done: Box<dyn FnOnce(T)> = Box::new(move |v| {
            let _ = tx.send(Ok(v));
        });
        if let Err(e) = f(&handle, done) {
            let _ = failed.send(Err(e));
        }
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(wait)
        .map_err(|_| "The page didn't answer in time.".to_string())?
}

/// What's where a pointer command acts (scripts/agent/act.js `aim`).
#[derive(serde::Deserialize)]
struct Spot {
    x: f64,
    y: f64,
    label: String,
    #[serde(default)]
    picker: bool,
    #[serde(default)]
    drag: bool,
    #[serde(default)]
    scrolled: bool,
}

/// A point as a reply shows it: whole CSS px.
fn xy((x, y): (f64, f64)) -> String {
    format!("{},{}", x.round(), y.round())
}

/// The pane's tab for one command, running it from `start` for as long as this lives. Its end
/// is queued after the start on the main thread even when the start timed out here, so the tab
/// can't stay answering its dialogs.
struct Tab {
    app: Handle,
    id: String,
    command: u64,
}

impl Drop for Tab {
    fn drop(&mut self) {
        let (id, command) = (std::mem::take(&mut self.id), self.command);
        let _ = self
            .app
            .run_on_main_thread(move || super::agent_running(&id, command, false));
    }
}

/// Runs one tab step with strict-privacy and user-ownership checks before and after execution:
/// strict private mode (`tab show` / `--show`) blocks both reads and actions, including any
/// in-flight read whose tab was handed off while it ran.
fn guard_step<T>(
    acts: bool,
    check_strict: impl Fn() -> Res<()>,
    check_users: impl Fn() -> Res<Option<String>>,
    run: impl FnOnce() -> Res<T>,
) -> Res<T> {
    check_strict()?;
    if acts {
        if let Some(name) = check_users()? {
            return Err(control::users_tab(&name));
        }
    }
    let ran = run();
    // Strict mode (handoff / --show) entered while running: drop any read or action output.
    check_strict()?;
    // Taken while an action ran: whatever it did or didn't do, the page isn't what it saw.
    if acts {
        if let Some(name) = check_users()? {
            return Err(control::interrupted(&name));
        }
    }
    ran
}

impl Tab {
    fn start(&self) -> Res<()> {
        let (id, command) = (self.id.clone(), self.command);
        main(&self.app, move |_| {
            super::agent_running(&id, command, true);
            Ok(())
        })
    }

    /// Refused, at once, on a tab in strict private mode (`tab show` handoff or `tab new --show`).
    fn strict(&self) -> Res<()> {
        let id = self.id.clone();
        match main(&self.app, move |_| super::agent_shown(&id))? {
            Some(name) => Err(control::shown_tab(&name)),
            None => Ok(()),
        }
    }

    /// The tab's name while the user has it.
    fn users(&self) -> Res<Option<String>> {
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_users(&id))
    }

    /// Refused, at once, on a tab the user has.
    fn yours(&self) -> Res<()> {
        match self.users()? {
            Some(name) => Err(control::users_tab(&name)),
            None => Ok(()),
        }
    }

    /// If the user clicked or typed in this tab (non-strict takeover), pause and wait for them
    /// to click "Give back to agent" instead of immediately failing the agent's workflow.
    fn wait_if_user_took(&self) -> Res<()> {
        let Some(name) = self.users()? else {
            return Ok(());
        };
        // Register the waiter first, then re-check ownership so a give-back in between isn't missed.
        let waiter = register_handoff_waiter(&self.id);
        if self.users()?.is_none() {
            return Ok(());
        }
        match waiter.wait_timeout(USER_PAUSE_WAIT) {
            Some(HandoffDone::Returned) => Ok(()),
            Some(HandoffDone::Closed) | None => Err(control::users_tab(&name)),
        }
    }

    /// A command, refused unconditionally in strict private mode (including queued or in-flight
    /// reads), paused when the user took over a non-strict tab until they click "Give back to
    /// agent" (up to `USER_PAUSE_WAIT`), and failed if ownership changed mid-action; with `then`,
    /// the page's tree after it once it went to another page.
    fn step(
        &self,
        cmd: Command,
        then: Option<control::Snap>,
        made: bool,
        cwd: &str,
        reveal: bool,
    ) -> Res<(Reply, Meta)> {
        let acts = cmd.acts();
        if acts {
            self.strict()?;
            self.wait_if_user_took()?;
        }
        let ran = guard_step(
            acts,
            || self.strict(),
            || self.users(),
            || self.run(cmd, made, cwd, reveal),
        )?;
        let out = snapshot_after(ran, then, |snap| {
            self.strict()?;
            let snapped = self.snapshot(snap, cwd, reveal)?;
            self.strict()?;
            Ok(snapped)
        });
        self.strict()?;
        Ok(out)
    }

    fn run(&self, cmd: Command, made: bool, cwd: &str, reveal: bool) -> Res<(Reply, Meta)> {
        let act = |input: Value| self.acted(|| self.said(input));
        Ok(match cmd {
            Command::Open(url) => {
                if !made {
                    let id = self.id.clone();
                    main(&self.app, move |_| super::navigate(&id, &url))?;
                }
                went(self.arrived("Opened")?)
            }
            Command::Back => went(self.go(Go::Back, "Back at")?),
            Command::Forward => went(self.go(Go::Forward, "Forward at")?),
            Command::Reload => went(self.go(Go::Reload, "Reloaded")?),
            Command::Url => {
                let id = self.id.clone();
                // A page that can't say whether it plays leaves the line out.
                let (page, audio) = main(&self.app, move |_| {
                    let page = super::agent_page(&id)?.0;
                    Ok((page, super::agent_playing(&id).unwrap_or(false)))
                })?;
                plain(Reply::out(url_reply(&page.url, &page.title, audio)))
            }
            Command::Snapshot(snap) => self.snapshot(snap, cwd, reveal)?,
            Command::Find(pattern) => {
                let out = self.said(json!({ "cmd": "find", "pattern": pattern }))?;
                read(Reply::out(&out), &out)
            }
            Command::Get(get) => {
                let input = json!({ "cmd": "get", "what": get.what, "names": get.names, "target": get.target });
                let found = self.script(input)?;
                let out = found["out"].as_str().unwrap_or_default();
                let reply = match found.get("box") {
                    Some(b) => Reply::data(out, json!({ "box": b })),
                    None => Reply::out(out),
                };
                read(reply, out)
            }
            Command::FillSecret(target, name) => {
                let value = remember(&self.id, |m| {
                    let found = m.secrets.iter().find(|(n, _)| *n == name);
                    found.map(|(_, v)| v.clone())
                });
                let value = value.ok_or("No value came with --secret.")?;
                let input =
                    json!({ "cmd": "fill", "target": target, "text": value, "secret": true });
                self.acted(|| Ok(format!("{} (from ${name})", self.said(input)?)))?
            }
            Command::Click(Click {
                target: Target::El(target),
                button,
                force,
                synthetic: true,
                ..
            }) => act(json!({
                "cmd": "click",
                "target": target,
                "force": force,
                "button": button_name(button),
            }))?,
            Command::Click(click) => self.acted(|| self.click(click))?,
            Command::Fill(target, text) => {
                act(json!({ "cmd": "fill", "target": target, "text": text }))?
            }
            Command::Type {
                target,
                text,
                synthetic: true,
            } => act(json!({
                "cmd": "type",
                "target": target,
                "text": text,
                "focused": target.is_none(),
            }))?,
            Command::Type { target, text, .. } => {
                self.acted(|| self.type_in(target.as_deref(), &text))?
            }
            Command::Select(target, values) => {
                act(json!({ "cmd": "select", "target": target, "values": values }))?
            }
            Command::Check(target, on) => {
                act(json!({ "cmd": "check", "target": target, "on": on }))?
            }
            Command::Hover(target) => self.acted(|| self.hover(&target))?,
            Command::Drag(from, to) => self.acted(|| self.drag(&from, &to))?,
            Command::Upload(target, files) => {
                let files = control::upload_paths(Path::new(cwd), &files)?;
                self.acted(|| self.upload(target, files))?
            }
            Command::Press {
                chord,
                synthetic: true,
                ..
            } => act(json!({ "cmd": "press", "key": chord }))?,
            Command::Press { chord, hold, .. } => self.acted(|| self.press(&chord, hold))?,
            Command::Key(down, key) => self.acted(|| self.key(down, &key))?,
            Command::Scroll {
                to: Scroll::To(target),
                ..
            } => act(json!({ "cmd": "scroll", "to": target }))?,
            Command::Scroll {
                to,
                px,
                container: Some(container),
            } => act(json!({
                "cmd": "scroll",
                "to": scroll_dir_name(&to),
                "px": px,
                "container": container,
            }))?,
            Command::Scroll {
                to,
                px,
                container: None,
            } => self.acted(|| self.wheel(to, px))?,
            Command::Wait(what, timeout) => plain(self.wait(what, timeout)?),
            Command::Eval(js) => plain(self.eval(&js)?),
            Command::Screenshot(shot) => plain(self.screenshot(shot, cwd)?),
            Command::Console {
                level,
                filter,
                all,
                clear,
            } => plain(self.console(level.as_deref(), filter.as_deref(), all, clear)?),
            Command::WaitDownload(timeout) => {
                plain(Reply::out(downloads::wait(&self.id, timeout)?))
            }
            Command::Downloads(clear) => {
                let cache = downloads::cache(&self.app)?;
                plain(downloads::listing(
                    &cache,
                    &self.id,
                    clear,
                    SystemTime::now(),
                ))
            }
            Command::Network(ask) => plain(self.network(ask, reveal)?),
            Command::Device(screen) => plain(self.device(screen)?),
            Command::Appearance(dark) => {
                let id = self.id.clone();
                main(&self.app, move |app| {
                    super::agent_appearance(app, &id, dark)
                })?;
                plain(Reply::out(match dark {
                    Some(true) => "The page is shown dark.",
                    Some(false) => "The page is shown light.",
                    None => "The page is shown as the app is.",
                }))
            }
            Command::Dialogs { accept, text } => {
                let prompt = if accept { text } else { None };
                remember(&self.id, |m| m.prompt_text = prompt.clone());
                let id = self.id.clone();
                main(&self.app, move |_| super::agent_dialogs(&id, accept))?;
                plain(Reply::out(match (accept, prompt) {
                    (true, Some(t)) => format!(
                        "The page's dialogs are accepted while commands run on it (prompt answers with {t:?})."
                    ),
                    (true, None) => {
                        "The page's dialogs are accepted while commands run on it.".into()
                    }
                    (false, _) => {
                        "The page's dialogs are dismissed while commands run on it.".into()
                    }
                }))
            }
        })
    }

    /// The page as a tree; with --json the refs gone since too; with -o, in full in a file, as
    /// a reply would give it.
    fn snapshot(&self, snap: control::Snap, cwd: &str, reveal: bool) -> Res<(Reply, Meta)> {
        let file = snap
            .file
            .as_deref()
            .map(|f| control::text_path(Path::new(cwd), f))
            .transpose()?;
        let input = json!({ "cmd": "snapshot", "interactive": snap.interactive, "scope": snap.scope,
            "depth": snap.depth, "urls": snap.urls, "all": snap.all, "boxes": snap.boxes,
            "file": file.is_some(), "phone": self.phone()? });
        let found = self.script(input)?;
        let out = found["out"].as_str().unwrap_or_default();
        let Some(path) = file else {
            let data = json!({ "snapshot": out, "removed": found["removed"] });
            return Ok(read(Reply::data(out, data), out));
        };
        let nonce = output::nonce().ok_or(NO_NONCE)?;
        let origin = control::origin(&self.page()?.0.url);
        let ctx = output::Ctx {
            marked: true,
            origin: Some(&origin),
            nonce: &nonce,
            reveal,
            secrets: &secrets(),
            dialog: None,
            looped: false,
        };
        let text = output::finish(Reply::out(out), &ctx)
            .out
            .unwrap_or_default();
        std::fs::write(&path, format!("{text}\n"))
            .map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
        let lines = out.lines().count();
        let wrote = Reply::out(format!("Wrote {} ({lines} lines)", path.display()));
        Ok(read(wrote, out))
    }

    /// A command's reply as the agent gets it, a failure's too (output::finish): marked as the
    /// page's, cleaned, and with the nudge when it's the same as the last two (`said`: as typed)
    /// with the page no different after each.
    /// What happened to the pane's tabs meanwhile (notes.rs: a popup, a download, a crash)
    /// joins it before it's marked and cleaned.
    fn finish(&self, ran: Res<(Reply, Meta)>, said: &str, reveal: bool, pty: u32) -> Res<Reply> {
        let private = self.strict().is_err();
        let (reply, meta) = ran.unwrap_or_else(|e| plain(Reply::error(e)));
        let state = match &reply.error {
            Some(error) => Some(format!("failed: {error}")),
            None => meta.state,
        };
        let looped =
            !private && state.is_some_and(|s| remember(&self.id, |m| m.history.again(said, &s)));
        let told = if private {
            vec![]
        } else {
            notes::take(pty, Some(&self.id))
        };
        let reply = notes::with(reply, &told);
        let nonce = output::nonce().ok_or(NO_NONCE)?;
        let origin = if private {
            None
        } else {
            self.page().ok().map(|p| control::origin(&p.0.url))
        };
        let ctx = output::Ctx {
            marked: !private,
            origin: origin.as_deref(),
            nonce: &nonce,
            reveal,
            secrets: &secrets(),
            dialog: if private { None } else { self.dialog() },
            looped,
        };
        Ok(output::finish(reply, &ctx))
    }

    /// The alert() or confirm() open on the page, waiting for the user, if one is.
    fn dialog(&self) -> Option<&'static str> {
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_dialog(&id))
            .ok()
            .flatten()
    }

    /// Fails at once while a dialog holds the page's scripts, which would wait for it.
    fn unblocked(&self) -> Res<()> {
        match self.dialog() {
            Some(kind) => Err(output::dialog_open(kind)),
            None => Ok(()),
        }
    }

    /// The page, and whether its console is kept.
    fn page(&self) -> Res<(PageState, bool)> {
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_page(&id))
    }

    /// The agent script on the page, given `input`: its answer, or the error it gave. Each call tells the
    /// page the tab's highest ref so far, and learns it back (prelude.js's `floor`).
    fn script(&self, input: Value) -> Res<Value> {
        self.script_for(input, SCRIPT)
    }

    /// As `script`, waiting `wait` at most.
    fn script_for(&self, mut input: Value, wait: Duration) -> Res<Value> {
        self.unblocked()?;
        input["floor"] = json!(remember(&self.id, |m| m.last_ref));
        let (id, input) = (self.id.clone(), input.to_string());
        let out = later_for(&self.app, wait, move |_, done| {
            super::agent_js(&id, false, AGENT, &input, done)
        })??;
        let value: Value =
            serde_json::from_str(&out).map_err(|_| "The page's answer wasn't readable.")?;
        if let Some(last) = value["last"].as_u64() {
            remember(&self.id, |m| m.last_ref = m.last_ref.max(last));
        }
        match value.get("error").and_then(Value::as_str) {
            Some(error) => Err(error.into()),
            None => Ok(value),
        }
    }

    /// The agent script's `out` for `input`.
    fn said(&self, input: Value) -> Res<String> {
        let found = self.script(input)?;
        Ok(found["out"].as_str().unwrap_or_default().to_string())
    }

    /// An action, whatever acts (the page's events, or native input): what it changes counted
    /// from just before it, what it sets off waited for, then what `act` did and one line of
    /// what changed.
    fn acted(&self, act: impl FnOnce() -> Res<String>) -> Res<(Reply, Meta)> {
        let before = self.page()?.0;
        let id = self.id.clone();
        let request = main(&self.app, move |_| super::network_log(&id, |l| l.newest()))?;
        let at = super::epoch_ms();
        self.script(json!({ "cmd": "watch" }))?;
        let did = act()?;
        let (c, state) = self.changed(&before, at, request)?;
        let meta = Meta {
            state: Some(state),
            new_page: c.new_page,
            moved: c.new_page || c.url != c.url_before,
            fragment: !c.new_page && output::fragment_only(&c.url_before, &c.url),
        };
        Ok((Reply::out(format!("{did}\n{}", output::changed(&c))), meta))
    }

    /// Once an action's loads, requests (past id `request`) and redraws have landed, or SETTLE
    /// has gone (ANSWER for a write, LOAD for a load): what changed since `at` on the page as it
    /// was `before`, and the page as it is now.
    fn changed(&self, before: &PageState, at: f64, request: u32) -> Res<(output::Changes, String)> {
        let start = Instant::now();
        let until = start + SETTLE;
        let mut answered = false;
        std::thread::sleep(Duration::from_millis(25));
        loop {
            let page = self.page()?.0;
            // A load the action started; one going on since before isn't the action's to await.
            if page.loading && (!before.loading || page.url != before.url) {
                self.loaded(LOAD)?;
                break;
            }
            let running: Vec<_> = self
                .requests(request)?
                .into_iter()
                .filter(|r| r.state == "…")
                .collect();
            // Past SETTLE only a write is waited for: a GET may be a long poll that never ends.
            let waits = if Instant::now() < until {
                !running.is_empty()
            } else {
                running.iter().any(writes)
            };
            if !waits || Instant::now() >= start + ANSWER {
                break;
            }
            answered = Instant::now() >= until;
            std::thread::sleep(POLL / 2);
        }
        // A request that ran past SETTLE: the page gets QUIET from here on to draw its answer.
        let least = if answered { QUIET * 3 } else { QUIET };
        let most = until.saturating_duration_since(Instant::now()).max(least);
        let input = json!({ "cmd": "changes", "quiet": QUIET.as_millis() as u64, "most": most.as_millis() as u64, "fresh": answered });
        // Between documents there's no page to ask: it's another one by then. A dialog the user
        // has open holds this one's scripts instead.
        let seen = match self.script(input) {
            Ok(seen) => seen,
            Err(_) if self.dialog().is_some() => json!({}),
            Err(_) => json!({ "gone": true }),
        };
        let count = |k: &str| seen[k].as_u64().unwrap_or(0);
        let id = self.id.clone();
        let logged = main(&self.app, move |_| super::console_entries(&id))?;
        let logged = logged.iter().filter(|e| e.ts >= at);
        let page = self.page()?.0;
        let c = output::Changes {
            added: count("added"),
            removed: count("removed"),
            texts: count("texts"),
            attributes: count("attributes"),
            canvas: output::Canvas::of(&seen["canvas"]),
            dialogs: seen["dialogs"].as_i64().unwrap_or(0),
            new_page: seen["gone"] == true,
            url_before: before.url.clone(),
            errors: logged.clone().filter(|e| e.level == "error").count(),
            answered: logged
                .filter(|e| e.level == "warn")
                .filter_map(|e| output::dialog_note(&e.msg))
                .collect(),
            requests: self.requests(request)?,
            url: page.url.clone(),
            revealed: serde_json::from_value(seen["revealed"].clone()).unwrap_or_default(),
        };
        let state = seen["state"].as_str().unwrap_or(&page.url).to_string();
        Ok((c, state))
    }

    /// The requests past id `after` in the tab's network log.
    fn requests(&self, after: u32) -> Res<Vec<output::Request>> {
        let id = self.id.clone();
        main(&self.app, move |_| {
            super::network_log(&id, |log| {
                let newer = log.entries().into_iter().filter(|e| e.id > after);
                newer.filter_map(output::Request::of).collect()
            })
        })
    }

    /// Key events from the keyboard, as `keys` asks.
    fn keys(&self, keys: Keys) -> Res<()> {
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_keys(&id, keys))
    }

    /// A chord down and up, held `hold` in between if asked, on the element with focus.
    fn press(&self, chord: &str, hold: Option<Duration>) -> Res<String> {
        let on = self.focused(Some(chord))?;
        let half = |half| Keys::Press(chord.into(), half);
        match hold {
            None => self.keys(half(Half::Both))?,
            Some(hold) => {
                self.keys(half(Half::Down))?;
                std::thread::sleep(hold);
                self.keys(half(Half::Up))?;
            }
        }
        let held = hold.map_or_else(String::new, |h| format!(" for {} ms", h.as_millis()));
        Ok(format!("Pressed {chord}{held} on {on}"))
    }

    /// A key held down, or let go.
    fn key(&self, down: bool, key: &str) -> Res<String> {
        let on = self.focused(down.then_some(key))?;
        self.keys(if down {
            Keys::Down(key.into())
        } else {
            Keys::Up(key.into())
        })?;
        Ok(if down {
            format!("Holding {key} down on {on}")
        } else {
            format!("Let go of {key} on {on}")
        })
    }

    /// Focused at the end of its text (or at the current caret without resetting when `target` is
    /// `None` / `--focused`), then `text` put in as an input method puts it.
    fn type_in(&self, target: Option<&str>, text: &str) -> Res<String> {
        let focused = match target {
            Some(target) => self.script(json!({ "cmd": "focus", "target": target }))?,
            None => {
                let info = self.script(json!({ "cmd": "focused" }))?;
                if info["hasFocus"] != true {
                    return Err(
                        "Nothing has focus: click or focus an element first, or pass a target"
                            .into(),
                    );
                }
                if info["readOnly"] == true {
                    let label = info["label"].as_str().unwrap_or("the focused element");
                    return Err(format!("{label} is read-only"));
                }
                info
            }
        };
        if focused["line"] == true && text.contains(['\n', '\r']) {
            return Err(
                "A single-line field takes no line breaks: `press Enter` submits it".into(),
            );
        }
        let (id, typed) = (self.id.clone(), text.to_string());
        main(&self.app, move |_| super::agent_text(&id, &typed))?;
        let label = focused["label"].as_str().unwrap_or_default();
        Ok(format!("Typed into {label}"))
    }

    /// What has the page's focus, as a reply names it. Refused: a key going `down` that opens a
    /// focused <select>'s native menu, which would hold GitViber until it closed.
    fn focused(&self, down: Option<&str>) -> Res<String> {
        let focused = self.script(json!({ "cmd": "focused" }))?;
        let label = focused["label"].as_str().unwrap_or("the page");
        if focused["menu"] == true && down.is_some_and(input::opens_menu) {
            return Err(format!(
                "{label} has focus, and {} would open its native menu: use select",
                down.unwrap_or_default()
            ));
        }
        Ok(label.to_string())
    }

    /// Where a pointer command acts once a person could act there, and what's there (act.js
    /// `aim`, which every action takes its point from).
    fn aim(&self, target: &Target, force: bool) -> Res<Spot> {
        let input = match target {
            Target::El(target) => json!({ "cmd": "aim", "target": target, "force": force }),
            Target::At(x, y) => json!({ "cmd": "aim", "x": x, "y": y, "force": force }),
        };
        serde_json::from_value(self.script(input)?)
            .map_err(|_| "The page's answer wasn't readable.".into())
    }

    /// One native pointer event, at `at` or where the pointer is: where it went, once WebKit
    /// has it.
    fn pointer(&self, what: Pointer, at: Option<(f64, f64)>) -> Res<(f64, f64)> {
        let id = self.id.clone();
        later(&self.app, move |_, done| {
            super::agent_pointer(&id, what, at, done)
        })
    }

    /// Pointer events in turn; one failing while a button is down lets the button go, so the
    /// page isn't left mid-press.
    fn presses(&self, steps: impl IntoIterator<Item = (Pointer, Option<(f64, f64)>)>) -> Res<()> {
        let mut down = None;
        for (what, at) in steps {
            if let Err(e) = self.pointer(what, at) {
                if let Some(up) = down {
                    let _ = self.pointer(up, None);
                }
                return Err(e);
            }
            down = match what {
                Pointer::Down { button, clicks } => Some(Pointer::Up { button, clicks }),
                Pointer::Up { .. } => None,
                _ => down,
            };
        }
        Ok(())
    }

    fn click(&self, click: Click) -> Res<String> {
        let spot = self.aim(&click.target, click.force)?;
        if spot.picker {
            return Err(format!(
                "{} opens a native picker, which would hold GitViber until it closed: select or \
                 fill it instead",
                spot.label
            ));
        }
        let at = Some((spot.x, spot.y));
        let presses = input::clicks(click.count, click.button);
        self.presses(presses.into_iter().map(|p| (p, at)))?;
        let done = match (click.count, click.button) {
            (_, Button::Right) => "Right-clicked",
            (_, Button::Middle) => "Middle-clicked",
            (2, _) => "Double-clicked",
            _ => "Clicked",
        };
        Ok(format!("{done} {} at {}", spot.label, xy((spot.x, spot.y))))
    }

    fn hover(&self, target: &Target) -> Res<String> {
        let spot = self.aim(target, false)?;
        let at = self.pointer(Pointer::Move, Some((spot.x, spot.y)))?;
        Ok(format!("Hovered {} at {}", spot.label, xy(at)))
    }

    /// `files` for the file chooser a click on `target` opens: none after this command gets
    /// them, chosen or not.
    fn upload(&self, target: String, files: Vec<PathBuf>) -> Res<String> {
        let spot = self.aim(&Target::El(target), false)?;
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_upload(&id, files))?;
        let at = Some((spot.x, spot.y));
        let clicked = format!("Clicked {} at {}", spot.label, xy((spot.x, spot.y)));
        let chosen = self
            .presses(input::clicks(1, Button::Left).into_iter().map(|p| (p, at)))
            .and_then(|()| {
                let until = Instant::now() + CHOOSER;
                loop {
                    let id = self.id.clone();
                    if let Some(chosen) = main(&self.app, move |_| super::agent_chosen(&id))? {
                        let n = chosen?;
                        let files = if n == 1 { "file" } else { "files" };
                        return Ok(format!("{clicked}\nUploaded {n} {files}"));
                    }
                    if Instant::now() >= until {
                        return Err(format!(
                            "{clicked}, but no file chooser opened: name the page's <input \
                             type=file>, its label or its upload button"
                        ));
                    }
                    std::thread::sleep(POLL);
                }
            });
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_upload_done(&id))?;
        chosen
    }

    /// Pressed at `from`, moved to `to` with the button held, let go: both ends as they show
    /// together, as moving to one may scroll the other away. Draggable elements dispatch an HTML5
    /// DragEvent + DataTransfer sequence; non-draggable elements (canvas/sliders) use native
    /// pointer drag.
    fn drag(&self, from: &Target, to: &Target) -> Res<String> {
        let mut a = self.aim(from, false)?;
        let b = self.aim(to, false)?;
        if b.scrolled {
            a = self.aim(from, false)?;
            if a.scrolled {
                return Err(format!(
                    "{} and {} don't show together: scroll so both do, or drag to a point",
                    a.label, b.label
                ));
            }
        }
        if a.drag {
            return self.said(json!({
                "cmd": "drag",
                "from": target_json(from),
                "to": target_json(to),
            }));
        }
        let steps = input::drag((a.x, a.y), (b.x, b.y));
        self.presses(steps.into_iter().map(|(p, at)| (p, Some(at))))?;
        Ok(format!(
            "Dragged {} at {} to {} at {}",
            a.label,
            xy((a.x, a.y)),
            b.label,
            xy((b.x, b.y))
        ))
    }

    /// The wheel where the pointer is, by `px` or 80% of the viewport along that axis; by script
    /// where AppKit makes no wheel event.
    fn wheel(&self, dir: Scroll, px: Option<u32>) -> Res<String> {
        let [width, _, _, height, _, _] = self.scrolled()?;
        let horizontal = matches!(dir, Scroll::Left | Scroll::Right);
        let default_px = if horizontal { width } else { height };
        let px = px.unwrap_or((default_px * 0.8).round() as u32);
        let way = scroll_dir_name(&dir);
        let (dx_sign, dy_sign) = match dir {
            Scroll::Up => (0.0, -1.0),
            Scroll::Down => (0.0, 1.0),
            Scroll::Left => (-1.0, 0.0),
            Scroll::Right => (1.0, 0.0),
            Scroll::To(_) => unreachable!("Scroll::To handled before wheel"),
        };
        let mut at = None;
        for turn in input::wheel_dir(px, dx_sign, dy_sign) {
            match self.pointer(turn, at) {
                Ok(here) => at = Some(here),
                Err(e) if e == input::NO_WHEEL && at.is_none() => {
                    return self.said(json!({ "cmd": "scroll", "to": way, "px": px }));
                }
                Err(e) => return Err(e),
            }
        }
        std::thread::sleep(SCROLLING);
        let [_, x, most_x, _, y, most_y] = self.scrolled()?;
        let at = at.map_or_else(String::new, |at| format!(" at {}", xy(at)));
        if horizontal {
            Ok(format!(
                "Scrolled {way} {px} px{at}: the page at x={x} of {most_x}"
            ))
        } else {
            Ok(format!(
                "Scrolled {way} {px} px{at}: the page at {y} of {most_y}"
            ))
        }
    }

    /// The page's width/scrollX/maxX and height/scrollY/maxY (SCROLLED).
    fn scrolled(&self) -> Res<[f64; 6]> {
        let id = self.id.clone();
        let out = later(&self.app, move |_, done| {
            super::agent_js(&id, false, SCROLLED, "", done)
        })??;
        serde_json::from_str(&out).map_err(|_| "The page's answer wasn't readable.".into())
    }

    fn go(&self, to: Go, done: &str) -> Res<Reply> {
        let id = self.id.clone();
        main(&self.app, move |_| super::go(&id, to))?;
        self.arrived(done)
    }

    /// Once the page has loaded, or LOAD has passed: where it is, or why it isn't.
    fn arrived(&self, done: &str) -> Res<Reply> {
        let (page, loading) = self.loaded(LOAD)?;
        if let Some(failed) = page.failed {
            return Err(format!("Couldn't open {}: {}", failed.url, failed.message));
        }
        let still = if loading { " (still loading)" } else { "" };
        Ok(Reply::out(format!(
            "{done} {}{still}",
            titled(&page.url, &page.title, " — ")
        )))
    }

    /// The page once it isn't loading, or as it is when `timeout` is up (true: still loading).
    fn loaded(&self, timeout: Duration) -> Res<(PageState, bool)> {
        // A load just asked for may not have started yet.
        std::thread::sleep(POLL);
        let until = Instant::now() + timeout;
        loop {
            let page = self.page()?.0;
            if !page.loading || Instant::now() >= until {
                let loading = page.loading;
                return Ok((page, loading));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Until `what` is so, or `timeout` is up (one deadline for all its asking): then what was
    /// still not so, as a fact rather than a call to wait longer.
    fn wait(&self, what: Wait, timeout: Duration) -> Res<Reply> {
        if let Wait::Ms(ms) = what {
            std::thread::sleep(Duration::from_millis(ms));
            return Ok(Reply::out(format!("Waited {ms} ms")));
        }
        let wanted = match &what {
            Wait::Css(css) => format!("{css} to show"),
            Wait::Gone(target) => format!("{target} to disappear"),
            Wait::Text(text, None) => format!("{text:?} to show"),
            Wait::Text(text, Some(frame)) => format!("{text:?} to show in frame {frame}"),
            Wait::Load => "the page to load".into(),
            Wait::Url(glob) => format!("the address to match {glob}"),
            Wait::Fn(js) => format!("`{}` to be true", super::cut(js, 80)),
            Wait::Ms(_) => String::new(),
        };
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let still = self.not_yet(&what, left.max(POLL))?;
            let Some(still) = still else {
                return Ok(Reply::out(format!("Done waiting for {wanted}")));
            };
            if Instant::now() >= until {
                return Err(format!(
                    "Timed out after {} waiting for {wanted}: {still}",
                    duration_text(timeout)
                ));
            }
            std::thread::sleep(POLL * 2);
        }
    }

    /// What isn't so yet of `what`, asking the page for `wait` at most; None once it is.
    fn not_yet(&self, what: &Wait, wait: Duration) -> Res<Option<String>> {
        // Between pages there's no page to ask.
        let asked = |input: Value| match self.script_for(input, wait) {
            Ok(v) if v["invalid"] == true => Err(v["note"]
                .as_str()
                .unwrap_or("That isn't a CSS selector.")
                .to_string()),
            Ok(v) => Ok(Some(v)),
            Err(_) => Ok(None),
        };
        let page = || self.page().map(|p| p.0);
        Ok(match what {
            Wait::Load => page()?.loading.then(|| {
                format!(
                    "{} was still loading",
                    page().map(|p| p.url).unwrap_or_default()
                )
            }),
            Wait::Url(glob) => {
                let url = page()?.url;
                (!control::url_matches(glob, &url)).then(|| format!("the page is at {url}"))
            }
            Wait::Css(css) => match asked(json!({ "cmd": "exists", "css": css }))? {
                Some(v) if v["found"] == true => None,
                Some(v) if v["count"].as_u64().unwrap_or(0) > 0 => {
                    Some(format!("{} element(s) match it, none showing", v["count"]))
                }
                Some(v) => Some(v["note"].as_str().unwrap_or("no element matches it").into()),
                None => Some("the page didn't answer".into()),
            },
            Wait::Gone(css) => match asked(json!({ "cmd": "exists", "css": css }))? {
                Some(v) if v["found"] == true => {
                    let count = v["count"].as_u64().unwrap_or(1);
                    Some(format!("{count} matching element(s) still showing"))
                }
                Some(_) => None,
                None => Some("the page didn't answer".into()),
            },
            Wait::Text(text, frame) => {
                match asked(json!({ "cmd": "hasText", "text": text, "frame": frame }))? {
                    Some(v) if v["found"] == true => None,
                    Some(v) if v["note"].is_string() => v["note"].as_str().map(String::from),
                    _ => Some("the page's text doesn't have it".into()),
                }
            }
            Wait::Fn(js) => self.truthy(js, wait)?,
            Wait::Ms(_) => None,
        })
    }

    /// Expression `js` in the page's world: None once it's true, else what it was. A promise
    /// that doesn't settle in `wait` counts as not yet.
    fn truthy(&self, js: &str, wait: Duration) -> Res<Option<String>> {
        self.unblocked()?;
        let ms = wait.min(Duration::from_secs(2)).as_millis();
        let body = format!("const ms = {ms};\nconst ask = async () => ({js}\n);\n{TRUTHY}");
        let id = self.id.clone();
        let out = later_for(&self.app, wait + POLL, move |_, done| {
            super::agent_js(&id, true, &body, "", done)
        })?;
        let out = match out {
            Ok(out) => out,
            Err(e) if e.contains("SyntaxError") => {
                return Err(format!("--fn takes a JavaScript expression: {e}"))
            }
            // Between pages there's no page to ask.
            Err(_) => return Ok(Some("the page didn't answer".into())),
        };
        Ok(match out.split_at_checked(1) {
            Some(("+", _)) => None,
            Some(("-", value)) => Some(format!("it was {}", super::cut(value, 200))),
            Some(("!", thrown)) => Some(format!("it threw {}", super::cut(thrown, 200))),
            _ => Some("it hadn't settled".into()),
        })
    }

    /// `js` in the page's own world: an expression, else statements (with their own return).
    /// Only a form that doesn't compile is tried again, never one that ran: what it throws comes
    /// back as its answer. Not through the page's eval(), which its CSP may forbid.
    fn eval(&self, js: &str) -> Res<Reply> {
        self.unblocked()?;
        let run = |body: String| {
            let id = self.id.clone();
            later(&self.app, move |_, done| {
                super::agent_js(&id, true, &body, "", done)
            })?
        };
        let body = |call: String| {
            format!("let value;\ntry {{ value = await {call}; }} catch (e) {{ return `!${{e}}`; }}\n{SERIALIZE}")
        };
        let expression = body(format!("(async () => ({js}\n))()"));
        let statements = body(format!("(async () => {{\n{js}\n}})()"));
        let out = match run(expression) {
            Err(e) if e.contains("SyntaxError") => run(statements),
            other => other,
        }?;
        match out.split_at_checked(1) {
            Some(("=", value)) => Ok(Reply::out(super::cut(value, EVAL_MAX))),
            Some(("!", thrown)) => Err(format!("The page threw {}", super::cut(thrown, EVAL_MAX))),
            _ => Err("The page's answer wasn't readable.".into()),
        }
    }

    /// The viewport, one element or a clip of it as drawn, at 1 px a CSS px unless scaled, the
    /// refs drawn on it if asked; written where told, else to the app's cache.
    fn screenshot(&self, shot: control::Shot, cwd: &str) -> Res<Reply> {
        if shot.full {
            return self.full_page(shot.scale, shot.path.as_deref(), cwd);
        }
        let path = shot
            .path
            .map(|p| control::picture_path(Path::new(cwd), &p))
            .transpose()?;
        let input =
            json!({ "cmd": "view", "target": shot.target, "clip": shot.clip, "refs": shot.refs });
        let found = self.script(input)?;
        let rect: Bounds = serde_json::from_value(found["rect"].clone())
            .map_err(|_| "The page gave no box to take.")?;
        let labels = found["labels"].as_array().into_iter().flatten();
        let at = |l: &Value, k: &str| l[k].as_f64().unwrap_or(0.0);
        let picture = marks::Picture {
            rect,
            scale: shot.scale,
            labels: labels
                .map(|l| marks::Label {
                    text: l["ref"].as_str().unwrap_or_default().into(),
                    x: at(l, "x"),
                    y: at(l, "y"),
                    w: at(l, "w"),
                    h: at(l, "h"),
                })
                .collect(),
            jpeg: path.as_deref().is_some_and(control::jpeg),
        };
        let taken = self.take(picture)?;
        let ((w, h), scale) = (taken.size, taken.scale);
        let path = match path {
            Some(path) => {
                std::fs::write(&path, &taken.bytes)
                    .map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
                path.display().to_string()
            }
            None => picks::save_png(&self.app, &taken.bytes).ok_or("Couldn't save the picture.")?,
        };
        let shrunk = if scale < shot.scale {
            ", shrunk to stay within 2000 px"
        } else {
            ""
        };
        Ok(Reply::out(format!(
            "{path} ({w}×{h} px, {scale:.2} px a CSS px{shrunk})"
        )))
    }

    /// `picture` of the viewport, taken.
    fn take(&self, picture: marks::Picture) -> Res<marks::Taken> {
        let id = self.id.clone();
        later(&self.app, move |_, done| {
            super::agent_picture(&id, picture, done)
        })?
        .ok_or_else(|| "No picture: WebKit gave none.".into())
    }

    /// The page from top to bottom: a tile of it for each viewport, put together in pictures of
    /// at most 2000 px (several files, numbered, where it is taller), written to `named` or the
    /// app's cache. Its fixed parts are put back before the pictures are made.
    fn full_page(&self, scale: f64, named: Option<&str>, cwd: &str) -> Res<Reply> {
        let begun = self.script(json!({ "cmd": "tile", "step": "begin" }))?;
        let tiled = self.tiles(&begun, scale, named, cwd);
        let _ = self.script(json!({ "cmd": "tile", "step": "end" }));
        let tiled = tiled?;
        let jpeg = tiled.paths[0].as_deref().is_some_and(control::jpeg);
        let (view_h, scale) = (tiled.view_h, tiled.scale);
        let px = |css: f64| ((css * scale).round() as u32).max(1);
        let pieces: Vec<(Vec<marks::Cut>, u32)> = tiled
            .plan
            .pieces
            .iter()
            .map(|&piece| (marks::cuts(&tiled.ys, view_h, piece, scale), px(piece.1)))
            .collect();
        let heights: Vec<u32> = pieces.iter().map(|p| p.1).collect();
        let png = tiled.png;
        let pictures = main(&self.app, move |_| super::agent_stitch(&png, &pieces, jpeg))?;
        let mut lines = Vec::new();
        for ((bytes, path), h) in pictures.into_iter().zip(tiled.paths).zip(heights) {
            let path = match path {
                Some(path) => {
                    std::fs::write(&path, &bytes)
                        .map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
                    path.display().to_string()
                }
                None => picks::save_png(&self.app, &bytes).ok_or("Couldn't save the picture.")?,
            };
            lines.push(format!("{path} ({}×{h} px)", tiled.width));
        }
        let reached = tiled.plan.pieces.last().map_or(0.0, |p| p.0 + p.1);
        let cut = if tiled.plan.cut {
            format!(", cut: the page goes on to {} px", tiled.height)
        } else {
            String::new()
        };
        let stopped = match tiled.stopped {
            Some(at) if at <= tiled.view_h => format!(
                "\nThe page doesn't scroll (the document is {} px tall by its own count): this is the \
                 viewport. A page that scrolls inside an element isn't taken whole",
                tiled.height
            ),
            Some(at) => format!(
                "\nThe page stopped scrolling at {at} of {} px: the rest isn't in the picture",
                tiled.height
            ),
            None => String::new(),
        };
        let shrunk = if scale < tiled.asked {
            ", shrunk to stay within 2000 px"
        } else {
            ""
        };
        lines.push(format!(
            "{reached} CSS px of page, {scale:.2} px a CSS px{shrunk}{cut}{stopped}"
        ));
        Ok(Reply::out(lines.join("\n")))
    }

    /// Each tile of the page: scrolled to, taken as a PNG.
    fn tiles(&self, begun: &Value, scale: f64, named: Option<&str>, cwd: &str) -> Res<Tiled> {
        let num = |key: &str| {
            begun[key]
                .as_f64()
                .filter(|v| *v >= 1.0)
                .ok_or("The page gave no size.")
        };
        let (width, view_h, height) = (num("w")?, num("h")?, num("height")?);
        let mut plan = marks::plan_page(height, (width, view_h), scale);
        // Every file's name is checked before the page is scrolled for any of them.
        let paths_of = |count: usize| {
            (1..=count)
                .map(|i| {
                    named
                        .map(|p| {
                            let p = if count > 1 {
                                control::piece_name(p, i)
                            } else {
                                p.into()
                            };
                            control::picture_path(Path::new(cwd), &p)
                        })
                        .transpose()
                })
                .collect::<Res<Vec<_>>>()
        };
        let mut paths = paths_of(plan.pieces.len())?;
        let (mut ys, mut png, mut taken_scale, mut pixels) = (Vec::new(), Vec::new(), scale, 0);
        let (mut stopped, until) = (None, Instant::now() + FULL_PAGE);
        for (i, &y) in plan.tiles.iter().enumerate() {
            if Instant::now() >= until {
                return Err(format!(
                    "Taking the whole page took over {}: {i} of {} tiles. Try --scale 0.5",
                    duration_text(FULL_PAGE),
                    plan.tiles.len()
                ));
            }
            let last = i + 1 == plan.tiles.len();
            let to = json!({ "cmd": "tile", "step": "to", "y": y, "first": i == 0, "last": last });
            let at = self.script(to)?;
            // The page didn't move: it doesn't scroll (as the document), or no further.
            if i > 0 && at["y"].as_f64().is_some_and(|now| now <= ys[i - 1] + 0.5) {
                stopped = Some(ys[i - 1] + view_h);
                break;
            }
            let rect = Bounds {
                x: 0.0,
                y: 0.0,
                w: width,
                h: view_h,
            };
            let picture = marks::Picture {
                rect,
                scale,
                labels: vec![],
                jpeg: false,
            };
            let taken = self.take(picture)?;
            (taken_scale, pixels) = (taken.scale, taken.size.0);
            ys.push(at["y"].as_f64().unwrap_or(y));
            png.push(taken.bytes);
        }
        if let Some(at) = stopped {
            plan = marks::plan_page(at, (width, view_h), scale);
            paths = paths_of(plan.pieces.len())?;
        }
        Ok(Tiled {
            plan,
            view_h,
            height,
            width: pixels,
            asked: scale,
            scale: taken_scale,
            ys,
            png,
            paths,
            stopped,
        })
    }

    fn console(
        &self,
        level: Option<&str>,
        filter: Option<&str>,
        all: bool,
        clear: bool,
    ) -> Res<Reply> {
        if !self.page()?.1 {
            return Ok(Reply::out(
                "The page's console isn't kept (Settings → Browser → Console).",
            ));
        }
        let id = self.id.clone();
        let entries = main(&self.app, move |_| super::console_entries(&id))?;
        if clear {
            let id = self.id.clone();
            main(&self.app, move |_| super::console_clear(&id))?;
        }
        let text = control::console_text(&entries, level, filter, all);
        let data = control::console_json(&entries, level, filter, all);
        Ok(Reply::data(text, data))
    }

    fn network(&self, ask: network::Ask, reveal: bool) -> Res<Reply> {
        let (id, now) = (self.id.clone(), super::epoch_ms());
        let (text, data) = main(&self.app, move |_| {
            super::network_log(&id, |log| network::answer(log, &ask, now, reveal))
        })??;
        Ok(Reply::data(text, data))
    }

    fn device(&self, screen: Option<AgentScreen>) -> Res<Reply> {
        let shown = screen.as_ref().map_or_else(
            || "itself".into(),
            |s| {
                let turned = if s.turned { ", landscape" } else { "" };
                let touch = if s.touch { ", with touch" } else { "" };
                format!("{} ({}×{}{turned}){touch}", s.name, s.w, s.h)
            },
        );
        let (width, phone) = (
            screen.as_ref().map(|s| s.w),
            screen.as_ref().is_some_and(|s| s.touch),
        );
        let id = self.id.clone();
        main(&self.app, move |app| super::agent_device(app, &id, screen))?;
        // Another user agent loads the page again.
        self.loaded(LOAD)?;
        // What's too wide shows once the page has its new width.
        // A dialog the user has open holds the page's scripts: the device is chosen all the same.
        let warned = self
            .said(json!({ "cmd": "layout", "width": width, "phone": phone }))
            .unwrap_or_default();
        let warned = if warned.is_empty() {
            String::new()
        } else {
            format!("\n{warned}")
        };
        Ok(Reply::out(format!("Showing the page as {shown}{warned}")))
    }

    /// The tab shows its page as a phone or a tablet, whoever chose it.
    fn phone(&self) -> Res<bool> {
        let id = self.id.clone();
        main(&self.app, move |_| {
            Ok(super::page_device(&id).is_some_and(|d| d.touch))
        })
    }

    /// The tab's login: the cookies of its own store, and its page's storage and IndexedDB, and
    /// what of the IndexedDB couldn't be kept.
    fn session(&self, with_indexed: bool) -> Res<(Session, Vec<LeftOut>)> {
        #[derive(serde::Deserialize)]
        struct Storage {
            origin: String,
            local: Vec<(String, String)>,
            session: Vec<(String, String)>,
        }
        let id = self.id.clone();
        let cookies = later(&self.app, move |_, done| super::agent_cookies(&id, done))?;
        let blank = "Open the page whose login to save first: this one keeps no storage.";
        let id = self.id.clone();
        let read = later(&self.app, move |_, done| {
            super::agent_js(&id, false, STORAGE_READ, "", done)
        })?
        .map_err(|_| blank)?;
        let storage: Storage = serde_json::from_str(&read).map_err(|_| blank)?;
        if !on_web(&storage.origin) {
            return Err(blank.into());
        }
        // Reading a database's values is what can make macOS ask for the keychain's password, when
        // a page keeps a CryptoKey in it: only when asked to. Listing their names asks for nothing.
        let ask = if with_indexed {
            json!({ "op": "read", "limit": INDEXED_DB_MAX })
        } else {
            json!({ "op": "list" })
        };
        let id = self.id.clone();
        let read = later(&self.app, move |_, done| {
            super::agent_js(&id, false, INDEXED_DB, &ask.to_string(), done)
        })?;
        let (indexed, left_out) = match (read.and_then(|t| indexed_read(&t)), with_indexed) {
            (Ok(read), true) => (read.databases, read.skipped),
            (Err(why), true) => (vec![], vec![LeftOut::all(&why)]),
            // What `list` named is there and not kept: said once, with how to keep it.
            (Ok(read), false) => (
                vec![],
                LeftOut::unasked(read.skipped.len()).into_iter().collect(),
            ),
            (Err(_), false) => (vec![], vec![]),
        };
        let session = Session {
            origin: storage.origin,
            saved: now(),
            cookies,
            local: storage.local,
            session: storage.session,
            indexed,
        };
        Ok((session, left_out))
    }

    /// Session `s` in place of what the tab's own store had, on the origin it was saved at (a
    /// blank tab goes there first): its cookies set, its storage written, and the page loaded
    /// again to read them. A shared tab, one on another origin, or one still loading is left as
    /// it was; a page that leaves as the session goes in keeps its cookies, not its storage.
    fn load_session(&self, name: &str, s: &Session) -> Res<String> {
        let id = self.id.clone();
        main(&self.app, move |_| super::agent_own_store(&id))?;
        let (mut page, mut loading) = self.loaded(LOAD)?;
        if !on_web(&page.url) {
            let (id, origin) = (self.id.clone(), s.origin.clone());
            main(&self.app, move |_| super::navigate(&id, &origin))?;
            (page, loading) = self.loaded(LOAD)?;
            if let Some(failed) = page.failed {
                return Err(format!("Couldn't open {}: {}", failed.url, failed.message));
            }
        }
        let here = control::origin(&page.url);
        if here != s.origin {
            return Err(format!(
                "Session {name} is for {}; this tab is on {here}.",
                s.origin
            ));
        }
        if loading {
            return Err(
                "The page is still loading: `gitviber browser wait --load`, then load the session."
                    .into(),
            );
        }
        let id = self.id.clone();
        later(&self.app, move |_, done| {
            super::agent_clear_store(&id, done)
        })?;
        let (id, cookies) = (self.id.clone(), s.cookies.clone());
        later(&self.app, move |_, done| {
            super::agent_set_cookies(&id, cookies, done)
        })?;
        let input = json!({ "origin": s.origin, "local": s.local, "session": s.session });
        let id = self.id.clone();
        let moved = later(&self.app, move |_, done| {
            super::agent_js(&id, false, STORAGE_WRITE, &input.to_string(), done)
        })??;
        if !moved.is_empty() {
            return Err(format!(
                "The page went to {moved} as session {name} loaded: its cookies are the \
                 session's, its storage isn't. Load it again."
            ));
        }
        let left_out = if s.indexed.is_empty() {
            vec![]
        } else {
            let ask = json!({ "op": "write", "databases": s.indexed });
            let id = self.id.clone();
            let wrote = later(&self.app, move |_, done| {
                super::agent_js(&id, false, INDEXED_DB, &ask.to_string(), done)
            })?;
            match wrote.and_then(|t| indexed_wrote(&t)) {
                Ok(skipped) => skipped,
                Err(why) => vec![LeftOut::all(&why)],
            }
        };
        self.reload()?;
        Ok(format!(
            "Loaded session {name}: {}.{}",
            summary(s),
            left_out_text(&left_out)
        ))
    }

    /// The tab's own store emptied, and its page loaded again without it.
    fn clear_session(&self) -> Res<String> {
        let id = self.id.clone();
        later(&self.app, move |_, done| {
            super::agent_clear_store(&id, done)
        })?;
        if super::loadable(&self.page()?.0.url) {
            self.reload()?;
        }
        Ok("Cleared the tab's cookies and storage.".into())
    }

    fn reload(&self) -> Res<()> {
        let id = self.id.clone();
        main(&self.app, move |_| super::go(&id, Go::Reload))?;
        self.loaded(LOAD).map(drop)
    }
}

fn button_name(button: Button) -> &'static str {
    match button {
        Button::Left => "left",
        Button::Middle => "middle",
        Button::Right => "right",
    }
}

fn scroll_dir_name(dir: &Scroll) -> &'static str {
    match dir {
        Scroll::Up => "up",
        Scroll::Down => "down",
        Scroll::Left => "left",
        Scroll::Right => "right",
        Scroll::To(_) => "",
    }
}

fn target_json(target: &Target) -> Value {
    match target {
        Target::El(s) => json!({ "target": s }),
        Target::At(x, y) => json!({ "x": x, "y": y }),
    }
}

/// On a web page's origin, where logins and storage are.
fn on_web(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

/// An address with its page's title, when it has one.
fn titled(url: &str, title: &str, between: &str) -> String {
    if title.is_empty() {
        url.into()
    } else {
        format!("{url}{between}{title}")
    }
}

/// `url`: the address and title, and `audio: playing` while the page makes sound.
fn url_reply(url: &str, title: &str, audio: bool) -> String {
    let page = titled(url, title, "\n");
    if audio {
        format!("{page}\naudio: playing")
    } else {
        page
    }
}

/// `tab list`: a line a tab, the default one marked.
fn tabs_text(tabs: &[Listed]) -> String {
    if tabs.is_empty() {
        return "No tabs: the pane's next command opens its default one.".into();
    }
    let lines = tabs.iter().map(|t| {
        let default = if t.default { " (default)" } else { "" };
        let idle = match t.idle_min {
            0 => "never idles".to_string(),
            m => format!("idles after {m}m"),
        };
        let data = if t.shared { "shared" } else { "private" };
        let audio = if t.audio { "  audio: playing" } else { "" };
        let used = ago(Duration::from_secs(t.used_s));
        let page = titled(&t.origin, &t.title, "  ");
        format!(
            "{}{default}  {}  {}  used {used}  {idle}  {data}{audio}  {page}",
            t.name, t.state, t.owner
        )
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// What a session holds, never its values.
fn summary(s: &Session) -> String {
    let mut said = format!(
        "{} cookies, {} localStorage and {} sessionStorage items of {}",
        s.cookies.len(),
        s.local.len(),
        s.session.len(),
        s.origin
    );
    if !s.indexed.is_empty() {
        let records: usize = s.indexed.iter().map(sessions::Database::records).sum();
        said += &format!(
            ", and {} IndexedDB databases ({records} records)",
            s.indexed.len()
        );
    }
    said
}

/// A database of the page's IndexedDB a session couldn't keep or put back, and why.
#[derive(serde::Deserialize)]
struct LeftOut {
    name: String,
    why: String,
}

impl LeftOut {
    /// The databases the page has that this save didn't ask for: none when it has none.
    fn unasked(n: usize) -> Option<Self> {
        (n > 0).then(|| Self {
            name: format!("{n} databases"),
            why: "not saved: `session save --indexeddb` saves them, and a page that keeps a \
                  CryptoKey there can make macOS ask for the login keychain's password"
                .into(),
        })
    }

    /// All of it: the script itself failed.
    fn all(why: &str) -> Self {
        Self {
            name: "IndexedDB".into(),
            why: why.into(),
        }
    }
}

/// What the script read: the databases it kept and those it left out.
#[derive(serde::Deserialize)]
struct IndexedRead {
    databases: Vec<sessions::Database>,
    skipped: Vec<LeftOut>,
}

fn indexed_read(text: &str) -> Res<IndexedRead> {
    serde_json::from_str(text).map_err(|e| format!("its answer didn't read ({e})"))
}

fn indexed_wrote(text: &str) -> Res<Vec<LeftOut>> {
    #[derive(serde::Deserialize)]
    struct Wrote {
        skipped: Vec<LeftOut>,
    }
    serde_json::from_str::<Wrote>(text)
        .map(|w| w.skipped)
        .map_err(|e| format!("its answer didn't read ({e})"))
}

/// A sentence for a reply, after the summary's; none when nothing was left out.
fn left_out_text(left_out: &[LeftOut]) -> String {
    if left_out.is_empty() {
        return String::new();
    }
    let each: Vec<String> = left_out
        .iter()
        .map(|l| format!("{} ({})", l.name, l.why))
        .collect();
    format!(" IndexedDB left out: {}.", each.join(", "))
}

/// `session list` at `now` (seconds since 1970).
fn sessions_text(saved: &[(String, Scope, Session)], now: u64) -> String {
    if saved.is_empty() {
        return "No sessions saved (project or global).".into();
    }
    let lines = saved.iter().map(|(name, scope, s)| {
        let age = Duration::from_secs(now.saturating_sub(s.saved));
        let tag = if *scope == Scope::Global {
            "  [global]"
        } else {
            ""
        };
        format!(
            "{name}{tag}  {}  {} cookies  (saved {})",
            s.origin,
            s.cookies.len(),
            ago(age)
        )
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// A wait's length as said: 10 s, 1.5 s, 300 ms.
fn duration_text(d: Duration) -> String {
    match d.as_millis() {
        ms if ms < 1000 => format!("{ms} ms"),
        ms if ms % 1000 == 0 => format!("{} s", ms / 1000),
        ms => format!("{:.1} s", ms as f64 / 1000.0),
    }
}

pub(super) fn ago(idle: Duration) -> String {
    match idle.as_secs() {
        s @ 0..60 => format!("{s}s ago"),
        s @ 60..3600 => format!("{}m ago", s / 60),
        s => format!("{}h ago", s / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::control::{Snap, TabState};
    use super::*;
    use crate::control::Owner;

    #[test]
    fn the_tab_list_gives_each_tabs_state_owner_use_idle_data_and_page_on_a_line() {
        let tab = |name: &str, state, used_s, idle_min, origin: &str, title: &str| Listed {
            name: name.into(),
            default: name == "t1",
            state,
            used_s,
            idle_min,
            shared: name == "t3",
            audio: name == "t3",
            origin: origin.into(),
            title: title.into(),
            owner: if name == "rv268" {
                Owner::User
            } else {
                Owner::Agent
            },
        };
        let tabs = [
            tab("t1", TabState::Awake, 5, 10, "http://localhost:3000", "App"),
            tab("rv268", TabState::Sleeping, 125, 0, "about:blank", ""),
            tab("t3", TabState::Parked, 7300, 30, "https://example.test", ""),
        ];
        assert_eq!(
            tabs_text(&tabs),
            "t1 (default)  awake  agent  used 5s ago  idles after 10m  private  http://localhost:3000  App\n\
             rv268  sleeping  user  used 2m ago  never idles  private  about:blank\n\
             t3  parked  agent  used 2h ago  idles after 30m  shared  audio: playing  https://example.test"
        );
        assert!(tabs_text(&[]).starts_with("No tabs"));
        // --json: the same fields.
        let json = serde_json::to_value(&tabs[1]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "name": "rv268", "default": false, "state": "sleeping", "used_s": 125,
                "idle_min": 0, "shared": false, "audio": false, "origin": "about:blank", "title": "", "owner": "user" })
        );
    }

    #[test]
    fn the_url_reply_adds_a_line_only_while_the_page_makes_sound() {
        assert_eq!(url_reply("http://a.test/", "A", false), "http://a.test/\nA");
        assert_eq!(url_reply("http://a.test/", "", false), "http://a.test/");
        assert_eq!(
            url_reply("http://a.test/", "A", true),
            "http://a.test/\nA\naudio: playing"
        );
    }

    #[test]
    fn sessions_are_told_by_what_they_hold_never_its_values() {
        let session = Session {
            origin: "https://app.test".into(),
            saved: 1_000,
            cookies: vec![sessions::Cookie {
                name: "sid".into(),
                value: "s3cret".into(),
                domain: "app.test".into(),
                path: "/".into(),
                expires: None,
                secure: true,
                http_only: true,
                same_site: None,
            }],
            local: vec![("token".into(), "t0ken".into())],
            session: vec![],
            indexed: vec![],
        };
        assert_eq!(
            summary(&session),
            "1 cookies, 1 localStorage and 0 sessionStorage items of https://app.test"
        );
        let mut with = session.clone();
        with.indexed = vec![sessions::Database {
            name: "app".into(),
            version: 3,
            stores: vec![json!({"name": "s", "records": [{"key": 1, "value": "t0ken"}]})],
        }];
        let said = summary(&with);
        assert!(
            said.ends_with(", and 1 IndexedDB databases (1 records)"),
            "{said}"
        );
        assert!(!said.contains("t0ken"));
        let text = sessions_text(
            &[
                ("mert".into(), Scope::Project, session.clone()),
                ("gads".into(), Scope::Global, session),
            ],
            1_000 + 3 * 3600,
        );
        assert_eq!(
            text,
            "mert  https://app.test  1 cookies  (saved 3h ago)\ngads  [global]  https://app.test  1 cookies  (saved 3h ago)"
        );
        assert!(!text.contains("s3cret") && !text.contains("t0ken"));
        assert!(sessions_text(&[], 0).starts_with("No sessions"));
    }

    #[test]
    fn a_save_that_did_not_ask_for_indexeddb_says_how_to() {
        assert!(LeftOut::unasked(0).is_none());
        let said = left_out_text(&[LeftOut::unasked(2).unwrap()]);
        assert!(
            said.starts_with(" IndexedDB left out: 2 databases (not saved:"),
            "{said}"
        );
        assert!(said.contains("--indexeddb") && said.contains("keychain"));
        // The script's list asks for no values.
        assert!(INDEXED_DB.contains("\"list\""));
    }

    #[test]
    fn what_the_indexeddb_script_leaves_out_is_named() {
        let text = r#"{"databases":[{"name":"a","version":2,"stores":[]}],"skipped":[{"name":"keys","why":"holds a CryptoKey, which a session can't carry"}]}"#;
        let read = indexed_read(text).unwrap();
        assert_eq!(read.databases.len(), 1);
        assert_eq!(
            left_out_text(&read.skipped),
            " IndexedDB left out: keys (holds a CryptoKey, which a session can't carry)."
        );
        assert_eq!(left_out_text(&[]), "");
        assert!(indexed_read("nope").is_err());
        assert!(indexed_wrote(r#"{"skipped":[]}"#).unwrap().is_empty());
        // The ops and the limit the script reads are those sent.
        for word in ["\"read\"", "ask.limit", "ask.databases"] {
            assert!(INDEXED_DB.contains(word), "{word}");
        }
    }

    #[test]
    fn the_third_command_alike_on_an_unchanged_page_is_a_loop() {
        let mut h = History::default();
        assert!(!h.again("click e5", "page A"));
        assert!(!h.again("click e5", "page A"));
        assert!(h.again("click e5", "page A"));
        assert!(h.again("click e5", "page A"), "and each after it");
        // The page changing, or another command, starts over.
        assert!(!h.again("click e5", "page B"));
        assert!(!h.again("click e6", "page B"));
        assert!(!h.again("click e5", "page B"));
        // A toggle back and forth is no loop.
        let mut t = History::default();
        for state in ["open", "closed", "open", "closed"] {
            assert!(!t.again("click e1", state));
        }
        assert_eq!(t.0.len(), LOOP, "no more kept than read");
    }

    #[test]
    fn a_tabs_memory_and_its_secrets_go_with_it() {
        remember("tab-gone", |m| {
            m.secrets.push(("PW".into(), "hunter22".into()))
        });
        assert!(secrets().iter().any(|(n, _)| n == "PW"));
        // However it went: control.rs's routes call this on each way out.
        forget("tab-gone");
        assert!(!memories().contains_key("tab-gone"));
    }

    #[test]
    fn a_tabs_commands_take_turns_and_one_kept_waiting_too_long_is_told() {
        let queue = queue("tab-1");
        assert!(Arc::ptr_eq(&queue, &super::queue("tab-1")));
        assert!(!Arc::ptr_eq(&queue, &super::queue("tab-2")));
        let first = take_turn(&queue, POLL).unwrap();
        let (q, started) = (queue.clone(), Instant::now());
        let waiting = std::thread::spawn(move || take_turn(&q, POLL * 3).map(drop));
        assert!(waiting
            .join()
            .unwrap()
            .unwrap_err()
            .contains("still running"));
        assert!(started.elapsed() >= POLL * 3);
        // Its turn once the first is done.
        let q = queue.clone();
        let next = std::thread::spawn(move || take_turn(&q, STEP).map(drop));
        std::thread::sleep(POLL);
        drop(first);
        assert!(next.join().unwrap().is_ok());
        // Nobody holding or waiting: the next one asked for lets it go.
        let kept = Arc::downgrade(&queue);
        drop(queue);
        let _ = super::queue("tab-3");
        assert!(kept.upgrade().is_none(), "a closed tab's turn doesn't stay");
    }

    #[test]
    fn a_fills_secret_is_its_own_flags_or_else_its_batchs_of_that_name() {
        let batched = [("PW".to_string(), "hunter2!".to_string())];
        assert_eq!(secret_of(None, &batched, "PW"), Ok("hunter2!".into()));
        assert_eq!(
            secret_of(Some("own-one"), &batched, "PW"),
            Ok("own-one".into())
        );
        assert!(secret_of(None, &batched, "TOKEN")
            .unwrap_err()
            .starts_with("No value came with --secret"));
        let short = [("PIN".to_string(), "123".to_string())];
        assert!(secret_of(None, &short, "PIN")
            .unwrap_err()
            .contains("too short to hide"));
    }

    /// A step's reply, and where it left the page: moved to `url` from `from`, a load if `load`.
    fn landed(out: &str, from: &str, url: &str, load: bool) -> (Reply, Meta) {
        let meta = Meta {
            new_page: load,
            moved: load || from != url,
            fragment: !load && output::fragment_only(from, url),
            ..Meta::default()
        };
        (Reply::out(out), meta)
    }

    #[test]
    fn a_steps_snapshot_comes_only_when_asked_and_once_it_went_somewhere() {
        let at = "http://localhost:3000/";
        let unasked = |_| -> Res<(Reply, Meta)> { panic!("no snapshot taken") };
        let stayed = snapshot_after(
            landed("Clicked", at, at, false),
            Some(Snap::default()),
            unasked,
        );
        assert_eq!(stayed.0.out.as_deref(), Some("Clicked"));
        let went = landed("Clicked", at, "http://localhost:3000/post", false);
        assert_eq!(
            snapshot_after(went, None, unasked).0.out.as_deref(),
            Some("Clicked")
        );
        let tree = |snap: Snap| {
            assert!(snap.interactive);
            Ok(plain(Reply::out("- button \"Post\" [ref=e4]")))
        };
        let asked = || Snap {
            interactive: true,
            ..Snap::default()
        };
        let (reply, meta) = snapshot_after(landed("Opened", at, at, true), Some(asked()), tree);
        assert_eq!(
            reply.out.as_deref(),
            Some("Opened\n- button \"Post\" [ref=e4]")
        );
        assert!(meta.new_page);
        let failed = snapshot_after(landed("Back at", at, at, true), Some(asked()), |_| {
            Err("The page didn't answer in time.".into())
        });
        assert_eq!(
            failed.0.out.as_deref(),
            Some("Back at\n(no snapshot: The page didn't answer in time.)")
        );
    }

    #[test]
    fn a_batch_stops_after_a_load_or_a_move_but_not_a_fragments_and_keeps_inside_the_clis_wait() {
        let at = "http://localhost:3000/list";
        let steps = |n: usize| (0..n).map(|_| (Command::Url, None)).collect::<Vec<_>>();
        let ran = |lands: Vec<(Reply, Meta)>, started: Instant| {
            let mut lands = lands.into_iter();
            let mut seen = vec![];
            let out = batch(steps(3), &[], started, &Cell::new(false), |i, _, _| {
                seen.push(i);
                Ok(lands.next().unwrap())
            });
            (out.map(|(reply, _)| reply), seen)
        };
        let now = Instant::now();
        // A pushState to another list page: refs taken before may name other items.
        let (reply, seen) = ran(
            vec![landed("Clicked", at, &format!("{at}?page=2"), false)],
            now,
        );
        assert_eq!(seen, [0]);
        assert!(reply
            .unwrap()
            .out
            .unwrap()
            .contains("it went to another address"));
        let (reply, seen) = ran(vec![landed("Clicked", at, at, true)], now);
        assert_eq!(seen, [0]);
        assert!(reply
            .unwrap()
            .out
            .unwrap()
            .contains("it loaded another page"));
        // A #fragment alone, or no move: on to the end.
        let (reply, seen) = ran(
            vec![
                landed("Clicked", at, &format!("{at}#faq"), false),
                landed("Filled", at, at, false),
                (
                    Reply::data("1 match", json!({ "count": 1 })),
                    Meta::default(),
                ),
            ],
            now,
        );
        assert_eq!(seen, [0, 1, 2]);
        let reply = reply.unwrap();
        let said = "[1] Clicked\n[2] Filled\n[3] 1 match";
        assert_eq!(reply.out.as_deref(), Some(said));
        assert_eq!(
            reply.data,
            Some(json!({ "out": said, "steps": [null, null, { "count": 1 }] }))
        );
        // A failed step's reply fails the batch.
        let (reply, seen) = ran(vec![(Reply::error("Timed out"), Meta::default())], now);
        assert_eq!(seen, [0]);
        assert!(reply
            .unwrap_err()
            .starts_with("[1] Timed out\nStopped at step 1 of 3"));

        // A step that could run past the CLI's wait doesn't start.
        let late = now
            .checked_sub(BATCH_TIME - longest(&Command::Url, false))
            .unwrap();
        let (reply, seen) = ran(vec![], late);
        assert!(seen.is_empty());
        assert!(reply.unwrap_err().starts_with("Out of time at step 1 of 3"));
        let mut seen = vec![];
        let waits = vec![
            (Command::Url, None),
            (Command::Wait(Wait::Load, control::LONGEST_WAIT), None),
        ];
        let started = now.checked_sub(BATCH_TIME - 2 * SCRIPT - LOAD).unwrap();
        let out = batch(waits, &[], started, &Cell::new(false), |i, _, _| {
            seen.push(i);
            Ok(plain(Reply::out("ok")))
        });
        assert_eq!(seen, [0]);
        assert!(out
            .err()
            .unwrap()
            .contains("Out of time at step 2 of 2: step 2 didn't run"));
        assert!(longest(&Command::Url, true) > longest(&Command::Url, false));
    }

    #[test]
    fn only_a_write_holds_an_actions_reply_past_the_settle() {
        let req = |method: &str| output::Request {
            method: method.into(),
            url: "http://localhost/api".into(),
            state: "…".into(),
            failed: false,
        };
        for m in ["POST", "put", "PATCH", "DELETE"] {
            assert!(writes(&req(m)), "{m}");
        }
        for m in ["GET", "HEAD", "OPTIONS", "WS"] {
            assert!(!writes(&req(m)), "{m}");
        }
    }

    #[test]
    fn handoff_waiter_wakes_on_give_back_close_all_and_timeout() {
        // Give-back wakes multiple concurrent waiters immediately.
        let w1 = register_handoff_waiter("h-ret");
        let w2 = register_handoff_waiter("h-ret");
        let t1 = std::thread::spawn(move || w1.wait_timeout(Duration::from_secs(5)));
        let t2 = std::thread::spawn(move || w2.wait_timeout(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(15));
        notify_handoff("h-ret", HandoffDone::Returned);
        assert_eq!(t1.join().unwrap(), Some(HandoffDone::Returned));
        assert_eq!(t2.join().unwrap(), Some(HandoffDone::Returned));

        // Tab close via `forget(id)` wakes waiter with `Closed`.
        let w_close = register_handoff_waiter("h-close");
        let tc = std::thread::spawn(move || w_close.wait_timeout(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(15));
        forget("h-close");
        assert_eq!(tc.join().unwrap(), Some(HandoffDone::Closed));

        // `notify_handoff_all` (`close_all`) wakes remaining waiters with `Closed`.
        let w_all = register_handoff_waiter("h-all");
        let ta = std::thread::spawn(move || w_all.wait_timeout(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(15));
        notify_handoff_all(HandoffDone::Closed);
        assert_eq!(ta.join().unwrap(), Some(HandoffDone::Closed));

        // Timeout returns `None` and dropping cleans up the waiter table entry.
        let w_to = register_handoff_waiter("h-timeout");
        assert_eq!(w_to.wait_timeout(Duration::from_millis(20)), None);
        drop(w_to);
        assert!(!handoff_waiters().contains_key("h-timeout"));

        // Pane close (`Routes::release`) wakes active handoff waiters with `Closed`.
        let mut routes = control::Routes::default();
        routes
            .add(
                9,
                control::NewTab {
                    name: Some("auth"),
                    default: true,
                    shared: false,
                    idle: control::IDLE,
                    show: false,
                },
                control::Route {
                    id: "h-pane".into(),
                    root: "/tmp".into(),
                },
                |_| true,
            )
            .unwrap();
        routes
            .handoff(9, Some("auth"), Some("Sign in".into()), |_| true)
            .unwrap();
        let w_pane = register_handoff_waiter("h-pane");
        let tp = std::thread::spawn(move || w_pane.wait_timeout(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(15));
        let released = routes.release(9);
        for route in &released {
            notify_handoff(&route.id, HandoffDone::Closed);
        }
        assert_eq!(tp.join().unwrap(), Some(HandoffDone::Closed));
    }

    #[test]
    fn guard_step_blocks_queued_and_in_flight_reads_when_handoff_starts() {
        // Queued read (acts = false) when tab is already in strict handoff: never executes.
        let ran_before = Cell::new(false);
        let err = guard_step(
            false,
            || Err(control::shown_tab("auth")),
            || Ok(Some("auth".into())),
            || {
                ran_before.set(true);
                Ok("secret page")
            },
        )
        .unwrap_err();
        assert!(!ran_before.get(), "queued read must not execute");
        assert!(err.contains("private mode"), "{err}");

        // In-flight read (acts = false) that started before handoff, but tab entered strict
        // private mode mid-read: its output is discarded and strict error returned.
        let strict_now = Cell::new(false);
        let err = guard_step(
            false,
            || {
                if strict_now.get() {
                    Err(control::shown_tab("auth"))
                } else {
                    Ok(())
                }
            },
            || Ok(strict_now.get().then(|| "auth".into())),
            || {
                strict_now.set(true);
                Ok("sensitive login token")
            },
        )
        .unwrap_err();
        assert!(err.contains("private mode"), "{err}");

        // Normal non-strict user takeover still permits reads (acts = false) and refuses actions.
        assert_eq!(
            guard_step(false, || Ok(()), || Ok(Some("t1".into())), || Ok("ok")),
            Ok("ok")
        );
        assert!(guard_step(true, || Ok(()), || Ok(Some("t1".into())), || Ok("ok")).is_err());
    }

    #[test]
    fn dialog_prompt_text_is_stored_per_tab_and_cleared_on_forget() {
        let id = "prompt-text-test";
        assert_eq!(dialog_prompt_text(id), None);
        remember(id, |m| m.prompt_text = Some("confirm-42".into()));
        assert_eq!(dialog_prompt_text(id).as_deref(), Some("confirm-42"));
        remember(id, |m| m.prompt_text = Some(String::new()));
        assert_eq!(dialog_prompt_text(id).as_deref(), Some(""));
        remember(id, |m| m.prompt_text = None);
        assert_eq!(dialog_prompt_text(id), None);
        remember(id, |m| m.prompt_text = Some("cleanup".into()));
        forget(id);
        assert_eq!(dialog_prompt_text(id), None);
    }
}
