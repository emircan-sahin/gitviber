//! `gitviber browser …`: resources/gitviber runs this binary with `--browser`, which sends one
//! request to the running app (server.rs), prints the reply and exits with its status. Never
//! starts the app itself.

use super::control::{self, Reply, Request, CLI_WAIT, HELP, NOT_HERE, OFF, OFF_TEXT};
use std::path::Path;

/// When the binary was run as the CLI: its exit status. None for a normal launch.
pub fn helper() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--browser") {
        return None;
    }
    Some(run(args.collect()))
}

#[derive(Debug, PartialEq)]
pub struct Cli {
    pub json: bool,
    pub reveal: bool,
    /// `--tab <name>`; an empty one when no name came after it.
    pub tab: Option<String>,
    pub cmd: Option<String>,
    pub args: Vec<String>,
}

/// `--json` and `--tab <name>` anywhere before a `--`; after one, everything is an argument,
/// even `--json`.
pub fn parse_cli(args: Vec<String>) -> Cli {
    let (mut json, mut reveal) = (false, false);
    let mut tab = None;
    let mut rest = vec![];
    let mut it = args.into_iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--reveal" => reveal = true,
            // A flag or `--` after it isn't its name.
            "--tab" => tab = Some(it.next_if(|n| !n.starts_with('-')).unwrap_or_default()),
            "--" => break,
            _ => rest.push(arg),
        }
    }
    rest.extend(it);
    let mut rest = rest.into_iter();
    Cli {
        json,
        reveal,
        tab,
        cmd: rest.next(),
        args: rest.collect(),
    }
}

enum Failure {
    /// No socket: the app hasn't made it yet (it does once Settings load), so control reads as off.
    Off,
    /// A socket nobody listens on: GitViber quit, or crashed.
    NotRunning,
    /// Connected, but no reply came that reads as one: GitViber went away mid-command.
    NoAnswer,
}

fn run(args: Vec<String>) -> i32 {
    let cli = parse_cli(args);
    let Some(cmd) = cli
        .cmd
        .filter(|c| !matches!(c.as_str(), "help" | "--help" | "-h"))
    else {
        if cli.args.is_empty() {
            print!("{HELP}");
            return 0;
        }
        if cli.args == ["agent"] {
            print!("{}", super::skill::rules());
            return 0;
        }
        return match super::help::of(&cli.args) {
            Ok(part) => {
                print!("{part}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    };
    if cli.tab.as_deref() == Some("") {
        eprintln!("--tab needs the tab's name: --tab <name>");
        return 1;
    }
    // Answered here: the list is this binary's own, and needs no tab.
    if cmd == "device" && cli.args == ["--list"] {
        return print(&Reply::out(control::device_list()), cli.json);
    }
    let found = batch_args(&cmd, cli.args, piped).and_then(|args| {
        let one = if cmd == "session" && session_import_stdin(&args) {
            Some(piped_import()?)
        } else {
            secret(&cmd, &args)?
        };
        Ok((secrets(&cmd, &args)?, one, args))
    });
    let (secrets, secret, args) = match found {
        Ok(found) => found,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let (Ok(socket), Ok(token)) = (
        std::env::var(control::SOCKET_ENV),
        std::env::var(control::TOKEN_ENV),
    ) else {
        eprintln!("gitviber browser works in GitViber's own terminals.");
        return NOT_HERE;
    };
    let request = Request {
        token,
        pty: std::env::var(control::PTY_ENV)
            .ok()
            .and_then(|p| p.parse().ok()),
        tab: cli.tab.or_else(|| {
            std::env::var(control::TAB_ENV)
                .ok()
                .filter(|t| !t.is_empty())
        }),
        cwd: std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default(),
        cmd,
        args,
        reveal: cli.reveal,
        secret,
        secrets,
    };
    match ask(Path::new(&socket), &request) {
        Ok(reply) => print(&reply, cli.json),
        Err(Failure::Off) => {
            eprintln!("{OFF_TEXT}");
            OFF
        }
        Err(Failure::NotRunning) => {
            eprintln!("GitViber isn't running.");
            NOT_HERE
        }
        Err(Failure::NoAnswer) => {
            eprintln!("GitViber didn't answer.");
            1
        }
    }
}

/// `fill <target> --secret <NAME>`: $NAME's value, read here so the agent never types it.
fn secret(cmd: &str, args: &[String]) -> Result<Option<String>, String> {
    if cmd != "fill" {
        return Ok(None);
    }
    control::fill_secret(args)?.map(env_secret).transpose()
}

/// `batch`'s fill steps with `--secret <NAME>`: each name with its value.
fn secrets(cmd: &str, args: &[String]) -> Result<Vec<(String, String)>, String> {
    if cmd != "batch" {
        return Ok(vec![]);
    }
    let mut found: Vec<(String, String)> = vec![];
    for words in control::batch_lines(args)? {
        let Some(("fill", rest)) = words.split_first().map(|(c, r)| (c.as_str(), r)) else {
            continue;
        };
        if let Some(name) = control::fill_secret(rest)? {
            if !found.iter().any(|(n, _)| n == name) {
                found.push((name.into(), env_secret(name)?));
            }
        }
    }
    Ok(found)
}

fn env_secret(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("${name} isn't set in this shell: export it first"))
}

/// True when `session import <name> - ...` asks to read cookies JSON from stdin.
fn session_import_stdin(args: &[String]) -> bool {
    matches!(
        control::parse_pane("session", args),
        Some(Ok(control::Pane::Session(control::Sessions::Import {
            source,
            ..
        }))) if source == "-"
    )
}

/// Reads piped cookie JSON from stdin (capped at 16 MiB).
fn piped_import() -> Result<String, String> {
    use std::io::{IsTerminal, Read};
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err("Pipe JSON into `session import <name> -`, or pass a file path.".into());
    }
    const MAX: u64 = 16 << 20;
    let mut text = String::new();
    stdin
        .take(MAX + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("Couldn't read stdin: {e}"))?;
    if text.len() as u64 > MAX {
        return Err("Import JSON is larger than 16 MiB.".into());
    }
    Ok(text)
}

/// A command's arguments; `batch -`'s, its lines from `stdin`. A batch with none fails at once:
/// read from a stdin nobody closes, it would never start.
fn batch_args(
    cmd: &str,
    args: Vec<String>,
    stdin: impl FnOnce() -> Result<String, String>,
) -> Result<Vec<String>, String> {
    match (cmd, args.as_slice()) {
        ("batch", []) => Err(control::BATCH_USAGE.into()),
        ("batch", [dash]) if dash == "-" => Ok(vec![stdin()?]),
        _ => Ok(args),
    }
}

/// `batch -`'s lines, piped in.
fn piped() -> Result<String, String> {
    use std::io::{IsTerminal, Read};
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(control::BATCH_USAGE.into());
    }
    let mut lines = String::new();
    stdin
        .read_to_string(&mut lines)
        .map_err(|e| format!("Couldn't read the commands from stdin: {e}"))?;
    Ok(lines)
}

fn print(reply: &Reply, json: bool) -> i32 {
    if json {
        println!("{}", json_text(reply));
    } else if let Some(error) = &reply.error {
        eprintln!("{error}");
    } else if let Some(out) = reply.out.as_deref().filter(|o| !o.is_empty()) {
        println!("{out}");
    }
    reply.exit_code()
}

/// `--json`'s line: a reply's data stands in for its text.
fn json_text(reply: &Reply) -> String {
    let mut value = serde_json::to_value(reply).unwrap_or_default();
    if let (Some(map), Some(_)) = (value.as_object_mut(), &reply.data) {
        map.remove("out");
    }
    value.to_string()
}

#[cfg(unix)]
fn ask(socket: &Path, request: &Request) -> Result<Reply, Failure> {
    use gitviber_core::local_socket::{ask_line, AskError};
    // A wait or a slow page takes a while; a stuck app doesn't keep the agent forever.
    ask_line(socket, request, Some(CLI_WAIT)).map_err(|e| match e {
        AskError::Connect(std::io::ErrorKind::NotFound) => Failure::Off,
        AskError::Connect(_) => Failure::NotRunning,
        AskError::NoAnswer => Failure::NoAnswer,
    })
}

#[cfg(not(unix))]
fn ask(_: &Path, _: &Request) -> Result<Reply, Failure> {
    Err(Failure::Off)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(s: &str) -> Cli {
        parse_cli(s.split_whitespace().map(String::from).collect())
    }

    #[test]
    fn json_anywhere_before_a_double_dash() {
        assert_eq!(
            cli("--json snapshot -i"),
            Cli {
                json: true,
                reveal: false,
                tab: None,
                cmd: Some("snapshot".into()),
                args: vec!["-i".into()]
            }
        );
        assert!(cli("url --json").json);
        assert!(cli("--reveal network").reveal && cli("network 3 --reveal").reveal);
        assert!(!cli("fill e1 -- --reveal").reveal);
        let text = cli("fill e3 -- --json --");
        assert!(!text.json);
        assert_eq!(text.cmd.as_deref(), Some("fill"));
        assert_eq!(text.args, ["e3", "--json", "--"]);
        assert_eq!(cli("").cmd, None);
        let tabbed = cli("click --tab rv268 e5");
        assert_eq!(tabbed.tab.as_deref(), Some("rv268"));
        assert_eq!(tabbed.args, ["e5"]);
        assert_eq!(cli("url --tab").tab.as_deref(), Some(""));
        assert_eq!(cli("fill e3 -- --tab x").tab, None);
        // Neither `--` nor a flag is a name.
        let bare = cli("fill --tab -- e3 --tab");
        assert_eq!(
            (bare.tab.as_deref(), bare.args),
            (Some(""), vec!["e3".into(), "--tab".into()])
        );
        let flagged = cli("snapshot --tab --json");
        assert_eq!((flagged.tab.as_deref(), flagged.json), (Some(""), true));
    }

    #[test]
    fn a_secret_comes_from_the_environment_and_only_for_fill() {
        let words = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let home = std::env::var("HOME").ok();
        assert_eq!(secret("fill", &words("e1 --secret HOME")), Ok(home));
        assert!(secret("fill", &words("e1 --secret GITVIBER_NO_SUCH_VAR"))
            .unwrap_err()
            .contains("$GITVIBER_NO_SUCH_VAR isn't set"));
        assert_eq!(secret("type", &words("e1 --secret HOME")), Ok(None));
        assert_eq!(secret("fill", &words("e1 hello")), Ok(None));
        assert!(secret("fill", &words("e1 --secret")).is_err());
    }

    #[test]
    fn a_batch_reads_stdin_only_when_told_by_a_dash() {
        let words = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let stdin = || Ok("url\nclick e1".to_string());
        let unread = || -> Result<String, String> { panic!("stdin read") };
        assert_eq!(
            batch_args("batch", words("-"), stdin),
            Ok(vec!["url\nclick e1".into()])
        );
        assert_eq!(
            batch_args("batch", vec![], unread),
            Err(control::BATCH_USAGE.into())
        );
        assert_eq!(
            batch_args("batch", words("url -"), unread),
            Ok(words("url -"))
        );
        assert_eq!(batch_args("fill", words("-"), unread), Ok(words("-")));
        assert_eq!(
            batch_args("batch", words("-"), || Err("closed".into())),
            Err("closed".into())
        );
    }

    #[test]
    fn a_batchs_secrets_come_from_the_environment_once_each() {
        let home = std::env::var("HOME").unwrap();
        let lines = ["fill e1 --secret HOME\ntype e2 --secret USER".to_string()];
        let both = [
            lines[0].clone(),
            "gitviber browser fill e3 --secret HOME".into(),
        ];
        assert_eq!(secrets("batch", &both), Ok(vec![("HOME".into(), home)]));
        assert_eq!(secret("batch", &lines), Ok(None));
        assert_eq!(secrets("fill", &["e1 --secret HOME".into()]), Ok(vec![]));
        let unset = secrets("batch", &["fill e1 --secret GITVIBER_NO_SUCH_VAR".into()]);
        assert!(unset
            .unwrap_err()
            .contains("$GITVIBER_NO_SUCH_VAR isn't set"));
    }

    #[test]
    fn json_gives_the_fields_in_place_of_the_text_where_there_are_some() {
        let text: serde_json::Value =
            serde_json::from_str(&json_text(&Reply::out("done"))).unwrap();
        assert_eq!(text, serde_json::json!({ "ok": true, "out": "done" }));
        let tabs = Reply::data("t1  awake", serde_json::json!({ "tabs": [] }));
        let fields: serde_json::Value = serde_json::from_str(&json_text(&tabs)).unwrap();
        assert_eq!(
            fields,
            serde_json::json!({ "ok": true, "data": { "tabs": [] } })
        );
    }

    #[test]
    fn replies_print_where_they_belong_with_their_status() {
        assert_eq!(print(&Reply::out("done"), false), 0);
        assert_eq!(print(&Reply::error("no"), false), 1);
        let off = Reply {
            code: Some(OFF),
            ..Reply::error(OFF_TEXT)
        };
        assert_eq!(print(&off, true), 2);
    }

    #[cfg(unix)]
    #[test]
    fn one_request_line_out_one_reply_line_back_and_no_socket_is_off() {
        use std::io::{BufRead, BufReader, Write};
        let dir = std::env::temp_dir().join(format!("gitviber-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("b.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            (&stream)
                .write_all(b"{\"ok\":true,\"out\":\"http://localhost:5173/\"}\n")
                .unwrap();
            serde_json::from_str::<Request>(&line).unwrap()
        });
        let request = Request {
            token: "t".into(),
            pty: Some(4),
            tab: Some("t2".into()),
            cwd: "/tmp/app".into(),
            cmd: "url".into(),
            args: vec![],
            reveal: false,
            secret: None,
            secrets: vec![],
        };
        let reply = ask(&socket, &request).ok().unwrap();
        assert_eq!(reply, Reply::out("http://localhost:5173/"));
        assert_eq!(server.join().unwrap(), request);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(ask(&socket, &request), Err(Failure::Off)));
    }

    #[test]
    fn help_needs_no_app_and_outside_its_terminals_the_cli_says_so() {
        let words = |s: &[&str]| s.iter().map(|w| (*w).to_string()).collect::<Vec<_>>();
        for help in [
            vec![],
            words(&["help"]),
            words(&["--help"]),
            words(&["-h"]),
            words(&["--json"]),
        ] {
            assert_eq!(run(help.clone()), 0, "{help:?}");
        }
        assert_eq!(
            run(words(&["url", "--tab"])),
            1,
            "a --tab with no name never asks"
        );
        // Only where no GitViber terminal set these up (as here, not inside one): never a request.
        if std::env::var_os(control::SOCKET_ENV).is_none() {
            assert_eq!(run(words(&["url"])), NOT_HERE);
        }
        // A double dash before the command still finds it; one after it keeps the rest as text.
        let cli = parse_cli(words(&["--", "fill", "#q", "--json"]));
        assert_eq!((cli.json, cli.cmd.as_deref()), (false, Some("fill")));
        assert_eq!(cli.args, ["#q", "--json"]);
        let unicode = parse_cli(words(&["type", "e1", "çğış 😀", "--json"]));
        assert!(unicode.json && unicode.args == ["e1", "çğış 😀"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_reply_that_isnt_one_or_a_server_that_hangs_up_is_no_answer() {
        use std::io::{BufRead, BufReader, Write};
        let dir = std::env::temp_dir().join(format!("gitviber-cli-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("b.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            for reply in [&b"not json\n"[..], b""] {
                let (stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                (&stream).write_all(reply).unwrap();
            }
        });
        let request = Request {
            token: "t".into(),
            pty: None,
            tab: None,
            cwd: String::new(),
            cmd: "url".into(),
            args: vec![],
            reveal: false,
            secret: None,
            secrets: vec![],
        };
        assert!(matches!(ask(&socket, &request), Err(Failure::NoAnswer)));
        assert!(matches!(ask(&socket, &request), Err(Failure::NoAnswer)));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
