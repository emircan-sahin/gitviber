//! The Guided Review agent: the CLI command Settings names, the model and effort flags a known
//! one takes, and the flags that make it start fast.

use std::collections::BTreeMap;

use gitviber_core::suggest::{Agent, Reads};

/// How a known CLI takes a model and an effort, and the flags that make it start fast: the one
/// table Settings and the commit box read too.
pub use gitviber_ui::settings::{AGENT_PRESETS as PRESETS, AgentPreset as Preset};

pub type Models = BTreeMap<String, String>;

pub fn preset_of(command: &str) -> Option<&'static Preset> {
    Preset::of(command)
}

/// The model a preset runs with: the user's id, or the default until they type one.
pub fn model_of(p: &Preset, models: &Models) -> String {
    p.model_in(models)
}

/// The effort a preset runs with: the user's, or its default until they pick one.
pub fn effort_of(p: &Preset, efforts: &Models) -> String {
    p.effort_in(efforts)
}

/// The model and effort a review runs with, each said once: an id saved with its level in it
/// ("gemini-4-neon-high") is the model and that effort.
pub fn runs_with(p: &Preset, agent: &ReviewAgent) -> (String, String) {
    p.model_effort(
        &model_of(p, &agent.models),
        agent.efforts.get(p.key).map(String::as_str),
    )
}

/// The command as run: a preset's with its lean (`reads`: a guided review's), model and effort
/// flags; a custom one carries its own.
pub fn command_line(
    command: &str,
    models: &Models,
    efforts: &Models,
    reads: bool,
    lean: bool,
) -> String {
    gitviber_ui::settings::command_line(command, models, efforts, reads, lean)
}

/// What a guided review runs: its own command, models and efforts, or Commit Messages' where it
/// has none.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewAgent {
    pub command: String,
    pub models: Models,
    pub efforts: Models,
    pub language: String,
}

impl ReviewAgent {
    pub fn from_settings(s: &gitviber_ui::Settings) -> Self {
        let mut models = s.suggest_models.clone();
        models.extend(s.review_models.clone());
        let mut efforts = s.suggest_efforts.clone();
        efforts.extend(s.review_efforts.clone());
        ReviewAgent {
            command: s
                .review_command
                .clone()
                .unwrap_or_else(|| s.suggest_command.clone()),
            models,
            efforts,
            language: s.review_language.clone(),
        }
    }

    /// The line a run starts with; `lean` false for a Claude Code too old for the lean flags.
    pub fn line(&self, lean: bool) -> String {
        command_line(&self.command, &self.models, &self.efforts, true, lean)
    }

    pub fn program(&self) -> String {
        program_of(&self.command)
    }

    pub fn is_claude_preset(&self) -> bool {
        preset_of(&self.command).is_some_and(|p| p.key == "claude")
    }

    /// Claude Code checks its answer against the run's schema; Claude Code, Codex, Antigravity CLI
    /// and opencode are let read the patch file. Others get the shape in the prompt: codex exec's
    /// --output-schema takes a file and OpenAI's strict mode, which wants every field required, so
    /// it isn't used.
    pub fn agent(&self, lean: bool, schema: &serde_json::Value) -> Agent {
        let exact = preset_of(&self.command);
        let key = exact.map(|p| p.key).or_else(|| {
            let prog = program_of(&self.command);
            PRESETS
                .iter()
                .find(|p| p.key.eq_ignore_ascii_case(&prog))
                .map(|p| p.key)
        });
        match key {
            // --json-schema is as new as the lean flags: an older Claude Code goes without both.
            Some("claude") => Agent {
                args: if lean && exact.is_some() {
                    vec!["--json-schema".into(), schema.to_string()]
                } else {
                    vec![]
                },
                reads: Some(Reads::Claude),
            },
            Some("codex") => Agent {
                args: vec![],
                reads: Some(Reads::Codex),
            },
            Some("agy") => Agent {
                args: vec![],
                reads: Some(Reads::Agy),
            },
            Some("opencode") => Agent {
                args: vec![],
                reads: Some(Reads::Opencode),
            },
            _ => Agent::default(),
        }
    }
}

/// Claude Code's own names for its newest models of each size; Settings takes any id.
const CLAUDE_MODELS: [&str; 3] = ["opus", "sonnet", "haiku"];

/// The models to pick from for a preset: `now` (the one it runs with), the preset's default, and
/// for Claude Code its models of each size; each once, "" (the CLI's own) kept as it is.
pub fn model_choices(p: &Preset, now: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![now.to_string(), p.model.to_string()];
    if p.key == "claude" {
        out.extend(CLAUDE_MODELS.iter().map(|m| m.to_string()));
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| seen.insert(m.clone()));
    out
}

/// A Claude Code too old for a flag says so as commander does.
pub fn is_unknown_option(error: &str) -> bool {
    error.contains("unknown option '--")
}

/// The command's executable path as configured (`~/` expanded, shell quotes unwrapped).
pub fn executable_of(command: &str) -> String {
    let first = gitviber_core::process::split_command(command)
        .ok()
        .and_then(|argv| argv.into_iter().next())
        .or_else(|| command.split_whitespace().next().map(str::to_string))
        .unwrap_or_default();
    gitviber_core::suggest::expand_home(&first)
}

/// The program a template runs, by name ("claude" from "~/.local/bin/claude -p").
pub fn program_of(command: &str) -> String {
    let exe = executable_of(command);
    std::path::Path::new(&exe)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(exe)
}

/// The agent CLI's name for the user: Claude Code, or the program the command runs.
pub fn agent_name(command: &str) -> String {
    let program = program_of(command);
    if program.eq_ignore_ascii_case("claude") {
        "Claude Code".into()
    } else if program.is_empty() {
        "your agent".into()
    } else {
        program
    }
}

/// The model and effort a command line names, for "written by claude (x, medium)".
pub fn run_details(line: &str) -> Vec<String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let value = |flags: &[&str]| -> String {
        for (i, w) in words.iter().enumerate() {
            if flags.contains(w)
                && let Some(next) = words.get(i + 1)
                && !next.starts_with('-')
            {
                return next.to_string();
            }
            if let Some(f) = flags
                .iter()
                .find(|f| f.starts_with("--") && w.starts_with(&format!("{f}=")))
            {
                return w[f.len() + 1..].to_string();
            }
            if let Some(level) = w.strip_prefix("model_reasoning_effort=")
                && flags.contains(&"--effort")
            {
                return level.to_string();
            }
        }
        String::new()
    };
    [
        value(&["--model", "-m"]),
        value(&["--effort", "--thinking", "--variant"]),
    ]
    .into_iter()
    .filter(|v| !v.is_empty())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pairs: &[(&str, &str)]) -> Models {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_reviews_command_line() {
        let none = Models::new();
        assert_eq!(
            command_line("claude -p", &none, &none, true, true),
            "claude -p --strict-mcp-config --no-session-persistence --disable-slash-commands --tools Read,Grep,Glob --model sonnet --effort medium"
        );
        assert_eq!(
            command_line(
                "claude -p",
                &m(&[("claude", "opus")]),
                &m(&[("claude", "high")]),
                true,
                false
            ),
            "claude -p --model opus --effort high"
        );
        assert_eq!(
            command_line("codex exec", &none, &m(&[("codex", "high")]), true, true),
            "codex exec -m gpt-6-luna -c model_reasoning_effort=high"
        );
        assert_eq!(
            command_line("opencode run --agent plan", &none, &none, true, true),
            "opencode run --agent plan -m anthropic/claude-sonnet-5"
        );
        assert_eq!(
            command_line("/opt/claude -p", &none, &none, true, true),
            "/opt/claude -p"
        );
    }

    #[test]
    fn details_of_a_line() {
        assert_eq!(
            run_details("claude -p --model opus --effort high"),
            ["opus", "high"]
        );
        assert_eq!(
            run_details("codex exec -m x -c model_reasoning_effort=low"),
            ["x", "low"]
        );
        assert_eq!(run_details("claude --model=haiku"), ["haiku"]);
        assert!(run_details("my-agent").is_empty());
    }

    #[test]
    fn model_choices_keep_the_current_first_and_each_once() {
        let claude = preset_of("claude -p").unwrap();
        assert_eq!(model_choices(claude, "opus"), ["opus", "sonnet", "haiku"]);
        assert_eq!(
            model_choices(claude, "claude-x-1"),
            ["claude-x-1", "sonnet", "opus", "haiku"]
        );
        let codex = preset_of("codex exec").unwrap();
        assert_eq!(model_choices(codex, "gpt-6-luna"), ["gpt-6-luna"]);
    }

    #[test]
    fn a_model_saved_with_its_level_shows_as_both() {
        let agy = preset_of("agy -p").unwrap();
        let models = |id: &str| [("agy".to_string(), id.to_string())].into();
        let mut agent = ReviewAgent {
            models: models("gemini-4-neon-high"),
            ..ReviewAgent::from_settings(&gitviber_ui::Settings::default())
        };
        agent.efforts.clear();
        assert_eq!(
            runs_with(agy, &agent),
            ("gemini-4-neon".into(), "high".into())
        );
        agent.efforts.insert("agy".into(), "low".into());
        assert_eq!(
            runs_with(agy, &agent),
            ("gemini-4-neon".into(), "low".into())
        );
    }

    #[test]
    fn names_and_programs() {
        assert_eq!(program_of(" ~/.local/bin/claude -p"), "claude");
        assert_eq!(agent_name("claude -p"), "Claude Code");
        assert_eq!(agent_name("codex exec"), "codex");
        assert_eq!(agent_name(""), "your agent");
        assert!(is_unknown_option(
            "error: unknown option '--strict-mcp-config'"
        ));
    }

    /// suggest.test.ts: a guided review runs Commit Messages' agent, model and effort, each
    /// per preset, unless it has its own.
    #[test]
    fn a_review_takes_its_own_model_and_effort_per_preset() {
        let line = |own: gitviber_ui::Settings| {
            let s = gitviber_ui::Settings {
                suggest_command: "codex exec".into(),
                suggest_models: m(&[("codex", "gpt-x"), ("claude", "opus")]),
                suggest_efforts: m(&[("codex", "high")]),
                ..own
            };
            ReviewAgent::from_settings(&s).line(true)
        };
        let own = gitviber_ui::Settings::default;
        let reads = "--strict-mcp-config --no-session-persistence --disable-slash-commands --tools Read,Grep,Glob";
        assert_eq!(
            line(own()),
            "codex exec -m gpt-x -c model_reasoning_effort=high"
        );
        // Its own effort with Commit Messages' model, and the other way round.
        let efforts = |e| gitviber_ui::Settings {
            review_efforts: m(e),
            ..own()
        };
        assert_eq!(
            line(efforts(&[("codex", "xhigh")])),
            "codex exec -m gpt-x -c model_reasoning_effort=xhigh"
        );
        assert_eq!(
            line(gitviber_ui::Settings {
                review_models: m(&[("codex", "gpt-y")]),
                ..own()
            }),
            "codex exec -m gpt-y -c model_reasoning_effort=high"
        );
        // Its own effort "", the CLI's default, passes none.
        assert_eq!(line(efforts(&[("codex", "")])), "codex exec -m gpt-x");
        // Its own command takes Commit Messages' model for that preset and the preset's effort.
        let claude = || gitviber_ui::Settings {
            review_command: Some("claude -p".into()),
            ..own()
        };
        assert_eq!(
            line(claude()),
            format!("claude -p {reads} --model opus --effort medium")
        );
        assert_eq!(
            line(gitviber_ui::Settings {
                review_models: m(&[("claude", "sonnet")]),
                review_efforts: m(&[("claude", "max")]),
                ..claude()
            }),
            format!("claude -p {reads} --model sonnet --effort max")
        );
        // A custom one carries its own: no preset's model reaches it.
        assert_eq!(
            line(gitviber_ui::Settings {
                review_command: Some("my-agent --fast".into()),
                review_models: m(&[("codex", "z")]),
                ..own()
            }),
            "my-agent --fast"
        );
        // The header's model and effort are the ones that ran.
        assert_eq!(
            run_details(&line(efforts(&[("codex", "low")]))),
            ["gpt-x", "low"]
        );
    }

    /// Left from when its own command was Claude Code, a review's Claude model and effort don't
    /// reach Commit Messages' codex; and its own command "" is its own.
    #[test]
    fn another_presets_choice_stays_with_it() {
        let s = gitviber_ui::Settings {
            suggest_command: "codex exec".into(),
            review_models: m(&[("claude", "opus")]),
            review_efforts: m(&[("claude", "max")]),
            ..Default::default()
        };
        let none = Models::new();
        assert_eq!(
            ReviewAgent::from_settings(&s).line(true),
            command_line("codex exec", &none, &none, true, true)
        );
        let own = gitviber_ui::Settings {
            review_command: Some(String::new()),
            ..s
        };
        assert_eq!(ReviewAgent::from_settings(&own).command, "");
    }

    #[test]
    fn the_review_agent_falls_back_to_commit_messages() {
        let mut s = gitviber_ui::Settings {
            suggest_command: "codex exec".into(),
            suggest_models: m(&[("codex", "a"), ("claude", "b")]),
            review_models: m(&[("claude", "c")]),
            ..Default::default()
        };
        let a = ReviewAgent::from_settings(&s);
        assert_eq!(a.command, "codex exec");
        assert_eq!(a.models, m(&[("codex", "a"), ("claude", "c")]));
        s.review_command = Some("claude -p".into());
        let a = ReviewAgent::from_settings(&s);
        assert!(a.is_claude_preset());
        let schema = serde_json::json!({"type": "object"});
        assert_eq!(a.agent(true, &schema).args[0], "--json-schema");
        assert!(a.agent(false, &schema).args.is_empty());

        for (cmd, expected) in [
            ("codex exec", Some(Reads::Codex)),
            ("'/opt/my tools/codex' exec", Some(Reads::Codex)),
            ("agy -p", Some(Reads::Agy)),
            ("opencode run --agent plan", Some(Reads::Opencode)),
        ] {
            let s = gitviber_ui::Settings {
                review_command: Some(cmd.into()),
                ..Default::default()
            };
            assert_eq!(
                ReviewAgent::from_settings(&s).agent(true, &schema).reads,
                expected,
                "reads for {cmd}"
            );
        }
    }
}
