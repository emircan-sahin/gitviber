//! The socket `gitviber browser` talks to (client.rs): in a folder only this user can enter,
//! answering only requests with a token from this launch, which each of the app's terminals is
//! given for its own pane. While Settings → Browser doesn't let agents use the browser, it answers
//! only a page shown to the user (`tab new --show`).

use super::control::{self, Reply, Request};
use crate::Handle;
use std::path::PathBuf;
use std::sync::OnceLock;

/// This launch's secret, each pane's token made from it (control.rs `pane_token`): 32 random
/// bytes, hex. Empty when none could be had, which no request matches.
pub fn token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| gitviber_core::local_socket::random_hex(32).unwrap_or_default())
}

/// Where the socket is: the same each launch, so a terminal from before a restart of the setting
/// still reaches it. Debug builds and isolated `GITVIBER_CONFIG_DIR` runs get a hashed suffix so
/// concurrent worktrees never unlink each other's browser IPC socket.
#[cfg(unix)]
pub fn socket_path() -> PathBuf {
    let uid = unsafe { libc::getuid() };
    let name = if let Some(root) = gitviber_core::paths::isolated_root() {
        let root = root.as_os_str().as_encoded_bytes();
        format!("browser-{:016x}.sock", fnv1a_64(root))
    } else if cfg!(debug_assertions) {
        let tag = std::env::current_exe()
            .ok()
            .and_then(|p| {
                p.parent()
                    .map(|d| fnv1a_64(d.as_os_str().as_encoded_bytes()))
            })
            .unwrap_or(0);
        format!("browser-dev-{tag:016x}.sock")
    } else {
        "browser.sock".to_string()
    };
    std::env::temp_dir()
        .join(format!("gitviber-{uid}"))
        .join(name)
}

#[cfg(unix)]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// What a terminal's shell gets, to run `gitviber browser` with and to say which pane it is.
pub fn env(pty: u32) -> Vec<(&'static str, String)> {
    let mut env = vec![(control::PTY_ENV, pty.to_string())];
    if let Ok(exe) = std::env::current_exe() {
        env.push((control::EXE_ENV, exe.to_string_lossy().into_owned()));
    }
    #[cfg(unix)]
    {
        env.push((
            control::SOCKET_ENV,
            socket_path().to_string_lossy().into_owned(),
        ));
        env.push((control::TOKEN_ENV, control::pane_token(token(), pty)));
    }
    env
}

/// Authenticates `req` against `ours` (constant-time) and enforces the `on` control switch.
/// Returns `Some(Reply)` when the request must be rejected immediately, `None` when it may run.
fn authorize(req: &Request, ours: &str, on: bool) -> Option<Reply> {
    let pane = req.pty.map(|pty| control::pane_token(ours, pty));
    if ours.is_empty() || !pane.is_some_and(|pane| control::same_token(&req.token, &pane)) {
        return Some(Reply::error(
            "This terminal is from another launch of GitViber: open a new one to use the browser.",
        ));
    }
    if !on && !control::allowed_when_off(&req.cmd, &req.args) {
        return Some(Reply {
            code: Some(control::OFF),
            ..Reply::error(control::OFF_TEXT)
        });
    }
    None
}

/// The answer to a request: none without its pane's token from this launch; while control is
/// off, only to one that shows the user a page.
fn answer(app: &Handle, req: Request, on: bool) -> Reply {
    if let Some(rejected) = authorize(&req, token(), on) {
        return rejected;
    }
    super::agent::run(app, req)
}

#[cfg(unix)]
pub use unix::set_enabled;

#[cfg(not(unix))]
pub fn set_enabled(_: &Handle, _: bool) {}

#[cfg(unix)]
mod unix {
    use super::*;
    use gitviber_core::local_socket::{private_dir, serve_line};
    use std::io::{ErrorKind, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    /// A command and its arguments: a page of text to fill in, at most.
    const MAX_REQUEST: u64 = 1024 * 1024;
    /// Concurrent IPC worker threads allowed at once: high enough for many panes running `wait`
    /// concurrently, bounded so a slow-client burst cannot exhaust OS threads.
    const MAX_CONCURRENT: usize = 64;
    /// Read timeout for a single request line on the socket.
    const READ_TIMEOUT: Duration = Duration::from_secs(5);
    /// Backoff when `accept()` fails with a resource error (e.g. EMFILE) to avoid a 100% CPU spin.
    const ACCEPT_BACKOFF: Duration = Duration::from_millis(20);

    struct Permit {
        inflight: Arc<AtomicUsize>,
    }

    impl Permit {
        fn try_acquire(inflight: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
            inflight
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    (cur < max).then_some(cur + 1)
                })
                .ok()?;
            Some(Self {
                inflight: inflight.clone(),
            })
        }
    }

    impl Drop for Permit {
        fn drop(&mut self) {
            self.inflight.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Delivers a busy/rejection reply cleanly without spawning a worker thread or triggering
    /// `EPIPE`/`ECONNRESET` on Linux Unix sockets when the peer is still writing its request.
    fn reject_busy(stream: &UnixStream, message: &str) {
        const DRAIN_CAP: usize = 64 * 1024;
        let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
        if let Ok(line) = serde_json::to_string(&Reply::error(message)) {
            let _ = (&*stream).write_all((line + "\n").as_bytes());
        }
        // Keep the read half open while signaling write EOF so a client calling `write_all`
        // before `read_line` completes both without `EPIPE` or `ECONNRESET`, then drain briefly
        // until the peer closes (microseconds for normal clients, bounded for slow ones).
        let _ = stream.shutdown(Shutdown::Write);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
        let mut buf = [0u8; 4096];
        let mut drained = 0usize;
        while drained < DRAIN_CAP {
            match (&*stream).read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    }

    fn bind_private_socket(path: &std::path::Path) -> Option<UnixListener> {
        private_dir(path.parent()?)?;
        // One left by a launch that crashed.
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).ok()?;
        if std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).is_err() {
            let _ = std::fs::remove_file(path);
            return None;
        }
        Some(listener)
    }

    fn serve_listener<F>(
        listener: UnixListener,
        max_concurrent: usize,
        read_timeout: Duration,
        inflight: Arc<AtomicUsize>,
        handler: Arc<F>,
    ) where
        F: Fn(Option<Request>) -> Reply + Send + Sync + 'static,
    {
        for next in listener.incoming() {
            let stream = match next {
                Ok(stream) => stream,
                Err(e) => {
                    match e.kind() {
                        ErrorKind::Interrupted
                        | ErrorKind::WouldBlock
                        | ErrorKind::ConnectionAborted => {}
                        _ => std::thread::sleep(ACCEPT_BACKOFF),
                    }
                    continue;
                }
            };
            let Some(permit) = Permit::try_acquire(&inflight, max_concurrent) else {
                reject_busy(&stream, "Too many concurrent browser requests.");
                continue;
            };
            let handler = handler.clone();
            // If thread creation fails, `permit` and `stream` drop with the closure, releasing
            // the slot and closing the peer connection cleanly instead of panicking.
            let _ = std::thread::Builder::new()
                .name("browser-ipc".into())
                .spawn(move || {
                    let _permit = permit;
                    serve_line(&stream, MAX_REQUEST, read_timeout, |req| handler(req));
                });
        }
    }

    struct Listening {
        /// Settings → Browser lets agents use the browser.
        on: Arc<AtomicBool>,
    }

    static LISTENING: Mutex<Option<Listening>> = Mutex::new(None);

    /// Settings → Browser's switch: the socket is made once and stays, so the CLI can still show
    /// the user a page while agents may not use the browser; the switch says what it answers.
    pub fn set_enabled(app: &Handle, on: bool) {
        let mut listening = LISTENING.lock().unwrap_or_else(PoisonError::into_inner);
        if listening.is_none() {
            *listening = listen(app.clone());
        }
        if let Some(l) = listening.as_ref() {
            l.on.store(on, Ordering::SeqCst);
        }
    }

    fn listen(app: Handle) -> Option<Listening> {
        let path = socket_path();
        let listener = bind_private_socket(&path)?;
        let on = Arc::new(AtomicBool::new(false));
        let control = on.clone();
        let handler = Arc::new(move |req: Option<Request>| match req {
            Some(req) => answer(&app, req, control.load(Ordering::SeqCst)),
            None => Reply::error("Not a request."),
        });
        let inflight = Arc::new(AtomicUsize::new(0));
        let spawned = std::thread::Builder::new()
            .name("browser-ipc-accept".into())
            .spawn(move || {
                serve_listener(listener, MAX_CONCURRENT, READ_TIMEOUT, inflight, handler)
            });
        if spawned.is_err() {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        Some(Listening { on })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        fn mode(path: &std::path::Path) -> u32 {
            std::fs::symlink_metadata(path).unwrap().mode() & 0o777
        }

        #[test]
        fn the_sockets_folder_is_this_users_alone_or_there_is_none() {
            let base =
                std::env::temp_dir().join(format!("gitviber-server-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(&base).unwrap();
            // Made private.
            let fresh = base.join("fresh");
            assert_eq!(private_dir(&fresh), Some(()));
            assert_eq!(mode(&fresh), 0o700);
            // Found open to others: closed again.
            let open = base.join("open");
            std::fs::create_dir(&open).unwrap();
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
            assert_eq!(private_dir(&open), Some(()));
            assert_eq!(mode(&open), 0o700);
            // A file, or a link to a folder someone placed there: no socket, and the link's target
            // keeps its mode.
            let file = base.join("file");
            std::fs::write(&file, b"x").unwrap();
            assert_eq!(private_dir(&file), None);
            let target = base.join("target");
            std::fs::create_dir(&target).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
            let link = base.join("link");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert_eq!(private_dir(&link), None);
            assert_eq!(mode(&target), 0o755);
            // A folder that can't be made (its parent is a file): none.
            assert_eq!(private_dir(&file.join("below")), None);
            let _ = std::fs::remove_dir_all(&base);
        }

        #[test]
        fn the_socket_and_the_token_are_this_launchs_and_each_pane_gets_them() {
            let token = super::super::token();
            assert_eq!(token.len(), 64);
            assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(super::super::token(), token, "one a launch");
            let path = super::super::socket_path();
            let uid = unsafe { libc::getuid() };
            assert!(path.parent().unwrap().ends_with(format!("gitviber-{uid}")));
            let env = super::super::env(7);
            let get = |k: &str| {
                env.iter()
                    .find(|(key, _)| *key == k)
                    .map(|(_, v)| v.as_str())
            };
            assert_eq!(get(super::super::control::PTY_ENV), Some("7"));
            let pane = super::super::control::pane_token(token, 7);
            assert_eq!(get(super::super::control::TOKEN_ENV), Some(pane.as_str()));
            assert_eq!(get(super::super::control::SOCKET_ENV), path.to_str());
            assert!(get(super::super::control::EXE_ENV).is_some());
        }

        fn make_request(pty: Option<u32>, token: &str, cmd: &str, args: &[&str]) -> Request {
            Request {
                cmd: cmd.into(),
                args: args.iter().map(|s| (*s).into()).collect(),
                tab: None,
                pty,
                cwd: String::new(),
                token: token.into(),
                reveal: false,
                secret: None,
                secrets: Vec::new(),
            }
        }

        #[test]
        fn authorize_enforces_pane_token_and_off_switch() {
            let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
            let valid = control::pane_token(secret, 42);
            let other_pane = control::pane_token(secret, 43);

            // Empty launch secret rejects everything.
            let req = make_request(Some(42), &valid, "url", &[]);
            assert!(authorize(&req, "", true).is_some());

            // Missing pty, wrong token, or another pane's token are rejected.
            assert!(authorize(&make_request(None, &valid, "url", &[]), secret, true).is_some());
            assert!(authorize(&make_request(Some(42), "", "url", &[]), secret, true).is_some());
            assert!(authorize(
                &make_request(Some(42), &other_pane, "url", &[]),
                secret,
                true
            )
            .is_some());

            // Valid pane token when enabled passes authorization.
            assert!(authorize(&req, secret, true).is_none());

            // When disabled, normal commands return OFF code, while `tab new --show` is allowed.
            let off_reply = authorize(&req, secret, false).unwrap();
            assert_eq!(off_reply.code, Some(control::OFF));
            assert!(!off_reply.ok);
            let show_req = make_request(
                Some(42),
                &valid,
                "tab",
                &["new", "--show", "https://example.test"],
            );
            assert!(authorize(&show_req, secret, false).is_none());
        }

        #[test]
        fn permit_bounds_concurrency_and_releases_on_drop_and_panic() {
            let inflight = Arc::new(AtomicUsize::new(0));
            let p1 = Permit::try_acquire(&inflight, 2).unwrap();
            let p2 = Permit::try_acquire(&inflight, 2).unwrap();
            assert!(Permit::try_acquire(&inflight, 2).is_none());
            assert_eq!(inflight.load(Ordering::Acquire), 2);
            drop(p1);
            assert_eq!(inflight.load(Ordering::Acquire), 1);

            let inflight_panic = inflight.clone();
            let res = std::panic::catch_unwind(move || {
                let _p = Permit::try_acquire(&inflight_panic, 2).unwrap();
                panic!("boom");
            });
            assert!(res.is_err());
            assert_eq!(inflight.load(Ordering::Acquire), 1);
            drop(p2);
            assert_eq!(inflight.load(Ordering::Acquire), 0);
        }

        #[test]
        fn unix_socket_enforces_mode_handles_bad_clients_and_caps_concurrency() {
            use gitviber_core::local_socket::ask_line;
            use std::io::{BufRead, BufReader, Write};

            let dir = crate::files::ScratchDir::new("server-e2e").unwrap();
            let sock = dir.path().join("priv").join("test.sock");
            let listener = bind_private_socket(&sock).unwrap();
            assert_eq!(mode(&sock), 0o600);
            assert_eq!(mode(sock.parent().unwrap()), 0o700);

            let gate = Arc::new((Mutex::new((0usize, false)), std::sync::Condvar::new()));
            let gate_h = gate.clone();
            let handler = Arc::new(move |req: Option<Request>| match req {
                Some(r) if r.cmd == "hold" => {
                    let (lock, cv) = &*gate_h;
                    let mut state = lock.lock().unwrap();
                    state.0 += 1;
                    cv.notify_all();
                    while !state.1 {
                        state = cv.wait(state).unwrap();
                    }
                    Reply::out("released")
                }
                Some(r) => Reply::out(format!("echo:{}", r.cmd)),
                None => Reply::error("Not a request."),
            });
            let inflight = Arc::new(AtomicUsize::new(0));
            let inflight_srv = inflight.clone();
            std::thread::spawn(move || {
                serve_listener(
                    listener,
                    2,
                    Duration::from_millis(200),
                    inflight_srv,
                    handler,
                );
            });

            // 1. Valid concurrent requests within the cap succeed.
            let handles: Vec<_> = (0..2)
                .map(|i| {
                    let sock = sock.clone();
                    std::thread::spawn(move || {
                        let req = make_request(Some(1), "tok", &format!("ping-{i}"), &[]);
                        let rep: Reply = ask_line(&sock, &req, Some(Duration::from_secs(2)))
                            .ok()
                            .unwrap();
                        assert!(rep.ok && rep.out.as_deref() == Some(&format!("echo:ping-{i}")));
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }

            // 2. Empty EOF connection returns "Not a request." cleanly.
            {
                let stream = UnixStream::connect(&sock).unwrap();
                stream.shutdown(std::net::Shutdown::Write).unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let rep: Reply = serde_json::from_str(&line).unwrap();
                assert!(!rep.ok && rep.error.as_deref() == Some("Not a request."));
            }

            // 3. Invalid JSON & oversized payload return "Not a request." without crashing server.
            {
                let mut stream = UnixStream::connect(&sock).unwrap();
                stream.write_all(b"{not json\n").unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let rep: Reply = serde_json::from_str(&line).unwrap();
                assert!(!rep.ok && rep.error.as_deref() == Some("Not a request."));
            }
            {
                let mut stream = UnixStream::connect(&sock).unwrap();
                let huge = format!(
                    "{{\"cmd\":\"{}\"}}\n",
                    "a".repeat(MAX_REQUEST as usize + 64)
                );
                let _ = stream.write_all(huge.as_bytes());
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let rep: Reply = serde_json::from_str(&line).unwrap();
                assert!(!rep.ok && rep.error.as_deref() == Some("Not a request."));
            }

            // 4. Slow client that sends no newline times out cleanly.
            {
                let mut stream = UnixStream::connect(&sock).unwrap();
                stream.write_all(b"{\"partial\":").unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let rep: Reply = serde_json::from_str(&line).unwrap();
                assert!(!rep.ok && rep.error.as_deref() == Some("Not a request."));
            }

            // Wait for Step 4's worker permit to drop before filling all `max_concurrent` slots.
            let pre_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while inflight.load(Ordering::Acquire) != 0 && std::time::Instant::now() < pre_deadline
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(inflight.load(Ordering::Acquire), 0);

            // 5. Concurrency cap (max_concurrent = 2): third concurrent request gets busy reply,
            // and once the held slots finish, new requests work again.
            let mut holders = Vec::new();
            for _ in 0..2 {
                let sock = sock.clone();
                holders.push(std::thread::spawn(move || {
                    let req = make_request(Some(1), "tok", "hold", &[]);
                    let rep: Reply = ask_line(&sock, &req, Some(Duration::from_secs(5)))
                        .ok()
                        .unwrap();
                    assert!(rep.ok && rep.out.as_deref() == Some("released"));
                }));
            }
            // Wait deterministically until both holder threads are inside the handler.
            {
                let (lock, cv) = &*gate;
                let mut state = lock.lock().unwrap();
                while state.0 < 2 {
                    state = cv.wait(state).unwrap();
                }
            }
            // Stress-test the busy rejection path 20 times to ensure zero EPIPE/ECONNRESET races.
            for _ in 0..20 {
                let busy: Reply = ask_line(
                    &sock,
                    &make_request(Some(1), "tok", "url", &[]),
                    Some(Duration::from_secs(2)),
                )
                .ok()
                .unwrap();
                assert!(
                    !busy.ok
                        && busy
                            .error
                            .as_deref()
                            .is_some_and(|e| e.contains("Too many concurrent"))
                );
            }

            // Release holders and verify recovery.
            {
                let (lock, cv) = &*gate;
                let mut state = lock.lock().unwrap();
                state.1 = true;
                cv.notify_all();
            }
            for h in holders {
                h.join().unwrap();
            }
            // Wait deterministically for worker permits to drop after replying.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while inflight.load(Ordering::Acquire) != 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(inflight.load(Ordering::Acquire), 0);
            let after: Reply = ask_line(
                &sock,
                &make_request(Some(1), "tok", "ok", &[]),
                Some(Duration::from_secs(2)),
            )
            .ok()
            .unwrap();
            assert!(after.ok && after.out.as_deref() == Some("echo:ok"));
        }
    }
}
