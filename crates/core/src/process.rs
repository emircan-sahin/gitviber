//! Running the programs GitViber shells out to: with the user's PATH, drained and timed out.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// Apps launched from Finder get a bare PATH, which hides Homebrew git, the credential
/// helpers / ssh next to it, and whatever hooks call (node from nvm and the like). The login
/// shell's PATH fills that in once it has answered (shell.rs); until then, Homebrew's.
/// Merged once per login-PATH change: every git call asks.
pub(crate) fn search_path() -> OsString {
    static CACHE: RwLock<Option<(u64, OsString)>> = RwLock::new(None);
    let generation = crate::shell::generation();
    if let Some((g, path)) = CACHE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if *g == generation {
            return path.clone();
        }
    }
    let current = std::env::var_os("PATH").unwrap_or_default();
    let path = merge_paths(crate::shell::login_path().as_deref(), &current);
    *CACHE.write().unwrap_or_else(|e| e.into_inner()) = Some((generation, path.clone()));
    path
}

/// The login shell's entries first (its order decides which node a hook gets), then
/// Homebrew's, then the app's own; each directory once.
pub(crate) fn merge_paths(login: Option<&OsStr>, current: &OsStr) -> OsString {
    let homebrew: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin"]
    } else {
        &[]
    };
    let mut seen = HashSet::new();
    let dirs: Vec<PathBuf> = login
        .into_iter()
        .flat_map(std::env::split_paths)
        .chain(homebrew.iter().map(PathBuf::from))
        .chain(std::env::split_paths(current))
        .filter(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()))
        .collect();
    std::env::join_paths(dirs).unwrap_or_else(|_| current.to_os_string())
}

/// Where exec would find `program` on `search_path()`. Given a bare name and a PATH of its own,
/// std forks and execs, and a fork costs more the bigger the app (+10 ms a git call with a 400 MB
/// heap); given a path, it posix_spawns. Not found, the name stays bare and fails as before. Only for real binaries: a script without a
/// `#!` line runs (through sh) only when exec looks it up by name. Relative PATH entries are
/// skipped: exec would look in them from the child's folder, the repo.
pub(crate) fn resolve(program: &str) -> PathBuf {
    #[cfg(unix)]
    if !program.contains('/') {
        use std::os::unix::fs::PermissionsExt;
        let runnable = |p: &PathBuf| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        let found = std::env::split_paths(&search_path())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(program))
            .find(runnable);
        if let Some(path) = found {
            return path;
        }
    }
    PathBuf::from(program)
}

/// `resolve("git")`, looked up once per search path: every git call asks.
pub(crate) fn git() -> PathBuf {
    static CACHE: RwLock<Option<(u64, PathBuf)>> = RwLock::new(None);
    let generation = crate::shell::generation();
    if let Some((g, git)) = CACHE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if *g == generation {
            return git.clone();
        }
    }
    let git = resolve("git");
    // Not found isn't kept: a git installed meanwhile is found on the next call.
    if git.is_absolute() {
        *CACHE.write().unwrap_or_else(|e| e.into_inner()) = Some((generation, git.clone()));
    }
    git
}

/// macOS has no pipe2: std marks a new pipe close-on-exec a step after making it, and a child
/// spawned on another thread in between inherits it. A `git patch-id` got the pipe a concurrent
/// spawn reads until its child execs, and waited for input from the thread stuck there, forever.
/// So making such fds and spawning share one lock (Go's ForkLock), never held while a child runs.
pub(crate) fn spawning<T>(f: impl FnOnce() -> T) -> T {
    static LOCK: Mutex<()> = Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

pub(crate) fn spawn(cmd: &mut Command) -> io::Result<Child> {
    spawning(|| cmd.spawn())
}

/// Runs a prepared command, killing it after `timeout`. Input is written and output drained
/// on threads, so a chatty process can't block on a full pipe while we wait or write.
pub(crate) fn exec(
    mut cmd: Command,
    label: &str,
    ok_codes: &[i32],
    input: Option<&[u8]>,
    timeout: Option<Duration>,
) -> Result<Vec<u8>, String> {
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    // What it starts (a submodule's status, an fsmonitor hook) holds the pipes open too: on a
    // timeout the whole group goes, or it lingered and kept a drain thread waiting.
    if timeout.is_some() {
        in_own_group(&mut cmd);
    }
    let mut child = spawn(&mut cmd).map_err(|e| format!("could not run {label}: {e}"))?;
    // `check-ignore --stdin` answers while it reads: writing all of a large input before
    // draining filled both pipes and hung the app and git for good.
    let write = match (input, child.stdin.take()) {
        (Some(data), Some(mut stdin)) => {
            let data = data.to_vec();
            Some(std::thread::spawn(move || stdin.write_all(&data)))
        }
        _ => None,
    };
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    if timeout.is_some_and(|t| !exits_within(&mut child, t)) {
        kill_group(&mut child, Duration::ZERO);
        return Err(format!("{label} timed out"));
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let (stdout, stderr) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    // A process can exit before reading its input (a failing pre-commit hook stops
    // `commit -F -`); its status and stderr say why, not the broken pipe.
    if let Some(Ok(Err(e))) = write.map(|w| w.join()) {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            return Err(e.to_string());
        }
    }
    let code = status.code().unwrap_or(-1);
    if status.success() || ok_codes.contains(&code) {
        Ok(stdout)
    } else {
        Err(failure_message(label, code, &stdout, &stderr))
    }
}

/// Runs a prepared command whose stdout is capped at `max_bytes`: if it writes more than
/// `max_bytes`, the process group is stopped immediately and `Ok(None)` is returned instead of
/// buffering a huge object in memory.
pub(crate) fn exec_capped(
    mut cmd: Command,
    label: &str,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> Result<Option<Vec<u8>>, String> {
    // Always in its own process group so an early stop kills any filter subprocess too.
    in_own_group(&mut cmd);
    let mut child = spawn(&mut cmd).map_err(|e| format!("could not run {label}: {e}"))?;
    let deadline = timeout.map(|t| Instant::now() + t);
    let (tx, rx) = std::sync::mpsc::channel();
    let limit = max_bytes as u64 + 1;
    let stdout_pipe = child.stdout.take();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout_pipe {
            let _ = s.take(limit).read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    let err = {
        let stderr = child.stderr.take();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stderr {
                let _ = s.read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = match deadline {
        Some(dl) => match rx.recv_timeout(dl.saturating_duration_since(Instant::now())) {
            Ok(buf) => buf,
            Err(_) => {
                kill_group(&mut child, Duration::ZERO);
                return Err(format!("{label} timed out"));
            }
        },
        None => rx.recv().unwrap_or_default(),
    };
    if stdout.len() > max_bytes {
        kill_group(&mut child, Duration::ZERO);
        let _ = err.join();
        return Ok(None);
    }
    if let Some(dl) = deadline {
        let rem = dl.saturating_duration_since(Instant::now());
        if rem.is_zero() || !exits_within(&mut child, rem) {
            kill_group(&mut child, Duration::ZERO);
            return Err(format!("{label} timed out"));
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr = err.join().unwrap_or_default();
    let code = status.code().unwrap_or(-1);
    if status.success() {
        Ok(Some(stdout))
    } else {
        Err(failure_message(label, code, &stdout, &stderr))
    }
}

fn failure_message(label: &str, code: i32, stdout: &[u8], stderr: &[u8]) -> String {
    // Some failures (e.g. "nothing to commit") are explained only on stdout.
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    let e = Some(text(stderr))
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| text(stdout));
    if e.is_empty() {
        format!("{label} failed ({code})")
    } else {
        e
    }
}

/// Whether the child exits within `timeout`. Waited for on a thread that doesn't reap it: a
/// reaped leader's pid (the group's id) can go to another process before `kill_group`'s SIGKILL.
#[cfg(unix)]
fn exits_within(child: &mut Child, timeout: Duration) -> bool {
    let pid = child.id() as libc::id_t;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOWAIT;
        while unsafe { libc::waitid(libc::P_PID, pid, &mut info, flags) } != 0
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
        let _ = tx.send(());
    });
    rx.recv_timeout(timeout).is_ok()
}

// No supported platform; kept compiling.
#[cfg(not(unix))]
fn exits_within(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Gives the command a process group of its own, so `kill_group` also stops what it started.
pub fn in_own_group(cmd: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Stops a child started `in_own_group`, and everything in its group. With a `grace`, SIGTERM
/// first so it can clean up, then SIGKILL for whatever is still there after it.
pub fn kill_group(child: &mut Child, grace: Duration) {
    // Not the `kill` command: procps's (Ubuntu) reads `-KILL -12345` as `-1`, every process
    // of the user, which took down the CI runner.
    #[cfg(unix)]
    let group = child.id() as libc::pid_t;
    // 0 is our own group, 1 init's; neither is ever the child's.
    #[cfg(unix)]
    let signal = |sig| {
        if group > 1 && group != unsafe { libc::getpgrp() } {
            unsafe { libc::killpg(group, sig) };
        }
    };
    if !grace.is_zero() {
        #[cfg(unix)]
        signal(libc::SIGTERM);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline && !exited(child) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(unix)]
    signal(libc::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether the child has exited, without reaping it. try_wait would reap it, and a reaped
/// leader's pid (the group's id) can go to another process before the SIGKILL that follows.
pub fn exited(child: &mut Child) -> bool {
    #[cfg(unix)]
    {
        // Zeroed: with WNOHANG and nothing to report, the kernel may leave it untouched.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let r = unsafe { libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags) };
        r != 0 || info.si_signo != 0
    }
    #[cfg(not(unix))]
    !matches!(child.try_wait(), Ok(None))
}

/// Splits a command line into argv with shell-style quoting and nothing else a shell does: no
/// variables, globs or pipes, so a user's template can't do more than run one program.
/// '…' is literal; in "…" a `\` escapes only `"`, `\`, `$` and `` ` `` (as in sh), elsewhere
/// the next character. Nothing to run is an empty list; each caller says what to set up.
pub fn split_command(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    // None between arguments, so `""` still makes an (empty) argument.
    let mut arg: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, c) if c.is_whitespace() => args.extend(arg.take()),
            (None, '\'' | '"') => {
                quote = Some(c);
                arg.get_or_insert_with(String::new);
            }
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => arg.get_or_insert_with(String::new).push(c),
            (Some('"'), '\\') if !matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                arg.get_or_insert_with(String::new).push('\\')
            }
            (_, '\\') => {
                let next = chars.next().ok_or("The command ends with a backslash.")?;
                arg.get_or_insert_with(String::new).push(next);
            }
            (_, c) => arg.get_or_insert_with(String::new).push(c),
        }
    }
    if let Some(q) = quote {
        return Err(format!("The command has an unclosed {q} quote."));
    }
    args.extend(arg);
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn exited_leaves_the_child_to_be_reaped() {
        let mut child = spawn(Command::new("sh").args(["-c", "exit 3"])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !exited(&mut child) {
            assert!(Instant::now() < deadline, "sh never exited");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Still there to reap: its pid wasn't freed for another process to take.
        assert_eq!(child.try_wait().unwrap().and_then(|s| s.code()), Some(3));
    }

    /// Spawned by the path `resolve` found (posix_spawn), the program still runs; one found
    /// nowhere stays bare and fails as it did by name.
    #[cfg(unix)]
    #[test]
    fn a_program_spawned_by_its_resolved_path_runs() {
        let sh = resolve("sh");
        assert!(sh.is_absolute() && sh.is_file(), "{sh:?}");
        let out = Command::new(&sh)
            .env("PATH", search_path())
            .args(["-c", "echo found"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "found");
        let missing = resolve("gitviber-no-such-program");
        assert_eq!(missing, PathBuf::from("gitviber-no-such-program"));
        let err = Command::new(&missing)
            .env("PATH", search_path())
            .output()
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    fn split(s: &str) -> Vec<String> {
        split_command(s).unwrap()
    }

    #[test]
    fn splits_like_a_shell_without_one() {
        assert_eq!(split("claude -p"), ["claude", "-p"]);
        assert_eq!(split("  nvim-qt   {path} "), ["nvim-qt", "{path}"]);
        assert_eq!(
            split(r#"/Users/me/My\ Tools/llm --system 'be brief' -m "gpt 4""#),
            [
                "/Users/me/My Tools/llm",
                "--system",
                "be brief",
                "-m",
                "gpt 4"
            ]
        );
        assert_eq!(
            split(r#"'/Apps/My Editor' --opt="a b" c\ d '$HOME' """#),
            ["/Apps/My Editor", "--opt=a b", "c d", "$HOME", ""]
        );
        assert_eq!(split(r#"say "it's""#), ["say", "it's"]);
        assert_eq!(split(r#"a "" b''c"#), ["a", "", "bc"]);
        // In "…" a backslash escapes only what sh lets it; before anything else it stays.
        assert_eq!(
            split(r#"a "x \"y\" \n \\ \$HOME" 'no \ $HOME'"#),
            ["a", r#"x "y" \n \ $HOME"#, r"no \ $HOME"]
        );
        // Shell syntax is just text: nothing is piped or substituted.
        assert_eq!(
            split("a | b $(rm -rf x)"),
            ["a", "|", "b", "$(rm", "-rf", "x)"]
        );
        assert!(split("   ").is_empty());
    }

    #[test]
    fn rejects_what_a_shell_would_not_run() {
        assert!(split_command("code 'oops").is_err());
        assert!(split_command("claude -p \"oops").is_err());
        assert!(split_command("claude -p \"oops\\\"").is_err());
        assert!(split_command("code \\").is_err());
    }

    #[test]
    fn input_larger_than_a_pipe_echoes_back() {
        // Far past the 64 KB pipe buffers: written whole before draining, this never returned.
        let data = vec![b'x'; 4 << 20];
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut cmd = Command::new("cat");
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            let _ = tx.send(exec(cmd, "cat", &[], Some(&data), None).map(|o| o.len()));
        });
        let got = rx.recv_timeout(Duration::from_secs(30));
        assert_eq!(
            got,
            Ok(Ok(4 << 20)),
            "all of it came back, and the call returned"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_reader_spawned_beside_its_writer_gets_its_end_of_input() {
        // patch_ids' shape: the pipe's reader spawned on one thread while another spawns its
        // writer. Unlocked, the reader could get the pipe the writer's spawn waits on, and both
        // waited for good. Its own PATH makes std fork, with that pipe, instead of posix_spawn.
        let pair = || {
            let (reader, writer) = spawning(std::io::pipe).unwrap();
            let mut cat = Command::new("cat");
            cat.env("PATH", search_path())
                .stdin(reader)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            std::thread::scope(|s| {
                let out = s.spawn(move || exec(cat, "cat", &[], None, None));
                let mut writes = Command::new("true");
                writes.env("PATH", search_path()).stdout(writer);
                spawn(&mut writes).unwrap().wait().unwrap();
                drop(writes);
                assert_eq!(out.join().unwrap(), Ok(Vec::new()));
            });
        };
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..8 {
            let tx = tx.clone();
            std::thread::spawn(move || {
                (0..100).for_each(|_| pair());
                let _ = tx.send(());
            });
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        let done = (0..8).all(|_| {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_ok()
        });
        assert!(
            done,
            "a spawn and the reader beside it waited for each other"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_timeout_stops_what_the_process_started() {
        let dir = std::env::temp_dir().join(format!("gitviber-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("pid");
        // A child holding the pipes after its parent is gone, like an fsmonitor hook under git.
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            &format!("sleep 30 & echo $$ $! > {}; wait", pidfile.display()),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let started = Instant::now();
        let err = exec(cmd, "sh", &[], None, Some(Duration::from_millis(500))).unwrap_err();
        assert_eq!(err, "sh timed out");
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "returned after {took:?}");
        let pids = std::fs::read_to_string(&pidfile).unwrap();
        for pid in pids.split_whitespace() {
            let pid: libc::pid_t = pid.parse().unwrap();
            // The child is reaped; what it started, orphaned, lingers as a zombie until
            // launchd reaps it.
            let gone = (0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                (unsafe { libc::kill(pid, 0) }) != 0
            });
            assert!(gone, "{pid} still runs");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn simultaneous_large_stdout_and_stderr_do_not_deadlock() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "dd if=/dev/zero bs=1024 count=256 2>/dev/null & dd if=/dev/zero bs=1024 count=256 2>/dev/null >&2 & wait",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let out = exec(cmd, "sh", &[], None, Some(Duration::from_secs(10))).unwrap();
        assert_eq!(out.len(), 256 * 1024);
    }

    #[cfg(unix)]
    #[test]
    fn closed_stdin_returns_child_stderr_not_broken_pipe() {
        let big = vec![b'a'; 2 << 20];
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'hook refused' >&2; exit 1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let err = exec(cmd, "sh", &[], Some(&big), Some(Duration::from_secs(10))).unwrap_err();
        assert_eq!(err, "hook refused");
    }

    #[cfg(unix)]
    #[test]
    fn exec_capped_stops_a_large_stream_immediately() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "dd if=/dev/zero bs=65536 count=100 2>/dev/null"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let res = exec_capped(cmd, "sh", 64 * 1024, Some(Duration::from_secs(10))).unwrap();
        assert_eq!(res, None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn login_path_goes_first_and_each_dir_once() {
        let merged = merge_paths(
            Some(OsStr::new("/nvm/bin:/opt/homebrew/bin:/usr/bin")),
            OsStr::new("/usr/bin:/bin::/usr/bin"),
        );
        assert_eq!(
            merged,
            "/nvm/bin:/opt/homebrew/bin:/usr/bin:/usr/local/bin:/bin"
        );
        assert_eq!(
            merge_paths(None, OsStr::new("/usr/bin:/bin")),
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
        );
    }
}
