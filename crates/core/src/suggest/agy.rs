//! Antigravity CLI (`agy`) print runs. Its `-p` takes the next argument as the prompt and it reads
//! nothing from stdin beside it, so a diff would have to go through argv: instead the prompt and
//! the input go as one stream-json message on stdin, and the answer comes back as stream-json.

use super::Output;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Print runs may read but not change anything. `--mode plan` can't promise that (it does nothing
/// with slash commands off) and a print run otherwise follows the user's own mode and allow rules;
/// deny rules hold over both, `--dangerously-skip-permissions` and subagents included.
const READ_ONLY: &str = r#"{"toolPermission":"strict","permissions":{"deny":["write_file(*)","command(*)","mcp(*)","execute_url(*)","read_url(*)"]}}"#;

/// Past this a line is no event of an answer.
const MAX_LINE: usize = 4 * 1024 * 1024;

pub(super) fn is_agy(program: &str) -> bool {
    std::path::Path::new(program)
        .file_name()
        .is_some_and(|n| n == "agy")
}

fn has(argv: &[String], flag: &str) -> bool {
    argv.iter().any(|a| {
        a.strip_prefix(flag)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

/// `argv` with its print flag taken out and the stream-json flags put in, and the prompt the flag
/// carried ("" for none). None for a line that isn't a print run, or already speaks stream-json:
/// it runs as typed.
pub(super) fn stream_argv(argv: &[String]) -> Option<(Vec<String>, String)> {
    if has(argv, "--input-format") {
        return None;
    }
    let mut out = Vec::with_capacity(argv.len() + 8);
    let mut prompt = None;
    let mut words = argv.iter().peekable();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-p" | "--print" | "--prompt" => {
                let value = words.next_if(|w| !w.starts_with('-'));
                prompt = Some(value.cloned().unwrap_or_default());
            }
            "--output-format" => {
                words.next();
            }
            w if w.starts_with("--output-format=") => {}
            w => match ["-p=", "--print=", "--prompt="]
                .iter()
                .find_map(|flag| w.strip_prefix(flag))
            {
                Some(value) => prompt = Some(value.to_string()),
                None => out.push(word.clone()),
            },
        }
    }
    let prompt = prompt?;
    // A shared server runs with its own settings, so the read-only ones might not reach it.
    if !has(&out, "--server") && !has(&out, "--no-server") {
        out.push("--no-server".into());
    }
    if !has(&out, "--disable-slash-commands") {
        out.push("--disable-slash-commands".into());
    }
    // A command of the user's own that sets its permissions keeps them.
    if !has(&out, "--settings") && !has(&out, "--dangerously-skip-permissions") {
        out.extend(["--settings".into(), READ_ONLY.into()]);
    }
    for word in [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
    ] {
        out.push(word.into());
    }
    Some((out, prompt))
}

/// The line agy reads the turn from.
pub(super) fn message(content: &str) -> String {
    format!(
        "{}\n",
        json!({ "event": "user", "message": { "content": content } })
    )
}

/// The answer a run ended with, or agy's own error; None when it printed no result.
pub(super) fn result(stdout: &str) -> Option<Result<String, String>> {
    let result = stdout.lines().rev().find_map(|line| {
        let mut event: Value = serde_json::from_str(line).ok()?;
        (event["event"] == "result").then(|| event["result"].take())
    })?;
    let text = |key: &str| result[key].as_str().unwrap_or_default();
    let status = text("status");
    if status != "SUCCESS" {
        let why = text("error");
        return Some(Err(if why.is_empty() {
            format!("agy: the run ended {}.", status.to_lowercase())
        } else {
            format!("agy: {why}")
        }));
    }
    let answer = text("response");
    match result["denied_actions"][0]["action"].as_str() {
        Some(action) if answer.trim().is_empty() => Some(Err(format!(
            "agy gave no answer after being refused {action}: GitViber runs it read-only."
        ))),
        _ => Some(Ok(answer.to_string())),
    }
}

/// `output` hearing the answer's text and the tools used, not the events carrying them.
pub(super) fn readable(output: Output) -> Output {
    let pending = Mutex::new(Vec::<u8>::new());
    Arc::new(move |chunk: &[u8]| {
        let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.extend_from_slice(chunk);
        let Some(end) = pending.iter().rposition(|&b| b == b'\n') else {
            if pending.len() > MAX_LINE {
                pending.clear();
            }
            return;
        };
        let lines: Vec<u8> = pending.drain(..=end).collect();
        for line in lines.split(|&b| b == b'\n') {
            let Ok(event) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let step = &event["step_update"];
            if let Some(delta) = step["text_delta"].as_str() {
                output(delta.as_bytes());
            } else if let (Some("ACTIVE"), Some(tool)) =
                (step["state"].as_str(), step["tool_name"].as_str())
            {
                output(format!("{tool}\n").as_bytes());
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn adapted(line: &str) -> Option<(String, String)> {
        stream_argv(&words(line))
            .map(|(argv, prompt)| (argv.join(" ").replace(READ_ONLY, "RO"), prompt))
    }

    const TAIL: &str = "--input-format stream-json --output-format stream-json";

    #[test]
    fn a_print_run_becomes_a_stream_run_that_changes_nothing() {
        // As the preset types it, flags after a `-p` with no prompt.
        assert_eq!(
            adapted("agy -p --model m"),
            Some((
                format!("agy --model m --no-server --disable-slash-commands --settings RO {TAIL}"),
                String::new()
            ))
        );
        // Flags first, as `command_line` writes it.
        assert_eq!(
            adapted("/usr/local/bin/agy --disable-slash-commands -p"),
            Some((
                format!(
                    "/usr/local/bin/agy --disable-slash-commands --no-server --settings RO {TAIL}"
                ),
                String::new()
            ))
        );
        for line in ["agy --print hello", "agy -p=hello", "agy --prompt hello"] {
            assert_eq!(adapted(line).unwrap().1, "hello", "{line}");
        }
        assert_eq!(
            adapted("agy --output-format json -p hi").unwrap().0,
            format!("agy --no-server --disable-slash-commands --settings RO {TAIL}")
        );
        // The user's own permissions stand.
        for line in [
            "agy -p --dangerously-skip-permissions",
            "agy -p --settings {}",
        ] {
            assert!(!adapted(line).unwrap().0.contains("RO"), "{line}");
        }
        assert_eq!(adapted("agy --model m"), None);
        assert_eq!(adapted("agy -p --input-format stream-json"), None);
        for deny in ["write_file", "command", "mcp"] {
            assert!(READ_ONLY.contains(&format!("\"{deny}(*)\"")));
        }
        assert!(serde_json::from_str::<Value>(READ_ONLY).is_ok());
    }

    #[test]
    fn the_result_is_the_answer_or_agys_own_error() {
        let run = |r: Value| {
            let line = json!({ "event": "result", "result": r });
            result(&format!("{{\"event\":\"init\"}}\n{line}\n"))
        };
        assert_eq!(
            run(json!({ "status": "SUCCESS", "response": "OK\n" })),
            Some(Ok("OK\n".into()))
        );
        assert_eq!(
            run(json!({ "status": "ERROR", "response": "", "error": "no such model" })),
            Some(Err("agy: no such model".into()))
        );
        let refused = run(json!({ "status": "SUCCESS", "response": "",
            "denied_actions": [{ "action": "write_file" }] }));
        assert!(refused.unwrap().unwrap_err().contains("write_file"));
        // A refusal it got past still answers.
        assert_eq!(
            run(json!({ "status": "SUCCESS", "response": "done",
                "denied_actions": [{ "action": "command" }] })),
            Some(Ok("done".into()))
        );
        assert_eq!(result("flag needs an argument: -p\n"), None);
    }

    #[test]
    fn the_live_view_reads_text_not_events() {
        let heard = Arc::new(Mutex::new(String::new()));
        let sink = heard.clone();
        let output = readable(Arc::new(move |b: &[u8]| {
            sink.lock().unwrap().push_str(&String::from_utf8_lossy(b))
        }));
        let events = concat!(
            r#"{"event":"init","init":{}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"state":"ACTIVE","tool_name":"read_file"}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"state":"DONE","tool_name":"read_file"}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"text_delta":"Hello"}}"#,
            "\n",
            r#"{"event":"result","result":{"response":"Hello"}}"#,
            "\n",
        );
        // Cut anywhere, a line is read once it's whole.
        for chunk in events.as_bytes().chunks(7) {
            output(chunk);
        }
        assert_eq!(*heard.lock().unwrap(), "read_file\nHello");
    }
}
