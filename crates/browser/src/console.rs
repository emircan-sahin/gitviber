//! What a page logs as errors and warnings (scripts/console.js), kept per view for the browser
//! tab's console badge and panel: the latest few hundred, with a mark where each load began.

use super::cut;
use super::output;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Entries a view keeps; older ones go.
const KEEP: usize = 500;
/// What console.js cuts a message and stack to, in characters, and the backend holds it to
/// whatever arrives.
const MAX_TEXT: usize = 2048;
/// A line console.js sends is three such texts and a little: past this it's no line of its, and
/// isn't parsed at all.
const MAX_LINE: usize = 3 * 4 * MAX_TEXT + 1024;

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Entry {
    /// "error", "warn", or "load" for the mark a new page left.
    pub level: String,
    pub msg: String,
    #[serde(default)]
    pub stack: String,
    pub url: String,
    /// Milliseconds since the epoch.
    pub ts: f64,
    /// The origin of the frame that logged it, when not the page itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
}

impl Entry {
    /// A copy of this entry with credentials, tokens, auth headers, and secret URL params hidden.
    pub fn redacted(&self) -> Self {
        Self {
            level: self.level.clone(),
            msg: output::redact(&self.msg),
            stack: output::redact(&self.stack),
            url: output::redact(&self.url),
            ts: self.ts,
            frame: self.frame.as_deref().map(output::redact),
        }
    }
}

/// Redact credentials and tokens across a slice of console entries before formatting or display.
pub fn redact_entries(entries: &[Entry]) -> Vec<Entry> {
    entries.iter().map(Entry::redacted).collect()
}

/// What the badge shows: since the panel was last cleared.
#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub errors: u32,
    pub warnings: u32,
}

#[derive(Default)]
pub struct Log {
    entries: VecDeque<Entry>,
    counts: Counts,
}

impl Log {
    fn push(&mut self, entry: Entry) {
        if self.entries.len() == KEEP {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// One line of console.js's JSON; anything else (a page posting its own) is no entry.
    pub fn add(&mut self, json: &str) -> bool {
        if json.len() > MAX_LINE {
            return false;
        }
        let Ok(mut entry) = serde_json::from_str::<Entry>(json) else {
            return false;
        };
        match entry.level.as_str() {
            "error" => self.counts.errors = self.counts.errors.saturating_add(1),
            "warn" => self.counts.warnings = self.counts.warnings.saturating_add(1),
            _ => return false,
        }
        entry.msg = cut(&entry.msg, MAX_TEXT);
        entry.stack = cut(&entry.stack, MAX_TEXT);
        entry.url = cut(&entry.url, MAX_TEXT);
        entry.frame = entry.frame.map(|f| cut(&f, MAX_TEXT));
        self.push(entry);
        true
    }

    /// A warning of the app's own about the page (a dialog an agent's tab answered by itself).
    pub fn note(&mut self, msg: &str, url: &str, ts: f64) {
        self.counts.warnings = self.counts.warnings.saturating_add(1);
        self.push(Entry {
            level: "warn".into(),
            msg: cut(msg, MAX_TEXT),
            stack: String::new(),
            url: cut(url, MAX_TEXT),
            ts,
            frame: None,
        });
    }

    /// A new page loaded: what came before belongs to the last one.
    pub fn loaded(&mut self, url: &str, ts: f64) {
        self.push(Entry {
            level: "load".into(),
            msg: String::new(),
            stack: String::new(),
            url: cut(url, MAX_TEXT),
            ts,
            frame: None,
        });
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.iter().cloned().collect()
    }

    /// The log's entries with credentials, tokens, auth headers, and secret URL params hidden.
    pub fn entries_redacted(&self) -> Vec<Entry> {
        self.entries.iter().map(Entry::redacted).collect()
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: &str, msg: &str) -> String {
        serde_json::json!({ "level": level, "msg": msg, "stack": "at f (app.js:1:2)", "url": "http://localhost:5173/", "ts": 1.0 }).to_string()
    }

    #[test]
    fn errors_and_warnings_count_and_the_oldest_go_past_the_limit() {
        let mut log = Log::default();
        assert!(log.add(&line("error", "boom")));
        assert!(log.add(&line("warn", "careful")));
        log.loaded("http://localhost:5173/next", 2.0);
        assert_eq!(
            log.counts(),
            Counts {
                errors: 1,
                warnings: 1
            }
        );
        assert_eq!(
            log.entries()
                .iter()
                .map(|e| e.level.as_str())
                .collect::<Vec<_>>(),
            ["error", "warn", "load"]
        );
        for i in 0..KEEP {
            log.add(&line("error", &i.to_string()));
        }
        let entries = log.entries();
        assert_eq!(entries.len(), KEEP);
        assert_eq!(entries[0].msg, "0", "the first three went");
        assert_eq!(log.counts().errors, 1 + KEEP as u32);
        log.clear();
        assert!(log.entries().is_empty());
        assert_eq!(log.counts(), Counts::default());
    }

    #[test]
    fn what_isnt_console_js_is_no_entry_and_long_text_is_cut() {
        let mut log = Log::default();
        for no in [
            "",
            "nonsense",
            "{}",
            r#"{"level":"info","msg":"x","url":"u","ts":1}"#,
            r#"{"level":"load","msg":"","url":"u","ts":1}"#,
        ] {
            assert!(!log.add(no), "{no}");
        }
        // A missing stack is an empty one.
        assert!(log.add(r#"{"level":"error","msg":"x","url":"u","ts":1}"#));
        let long = "é".repeat(MAX_TEXT + 5);
        assert!(log.add(&line("warn", &long)));
        let msg = &log.entries()[1].msg;
        assert!(msg.chars().count() == MAX_TEXT && msg.chars().all(|c| c == 'é'));
        assert_eq!(
            log.counts(),
            Counts {
                errors: 1,
                warnings: 1
            }
        );
    }

    #[test]
    fn the_ring_keeps_load_marks_in_line_and_the_newest_five_hundred_of_anything() {
        let mut log = Log::default();
        for i in 0..2 * KEEP {
            if i % 7 == 0 {
                log.loaded(&format!("http://localhost:5173/{i}"), i as f64);
            } else {
                assert!(log.add(&line(
                    if i % 2 == 0 { "error" } else { "warn" },
                    &i.to_string()
                )));
            }
        }
        let entries = log.entries();
        assert_eq!(entries.len(), KEEP);
        // Oldest first, without a gap: each entry is the next number, by its message or its mark.
        let order: Vec<usize> = entries
            .iter()
            .map(|e| {
                let n = if e.level == "load" {
                    e.url.rsplit('/').next().unwrap()
                } else {
                    &e.msg
                };
                n.parse().unwrap()
            })
            .collect();
        assert!(order.windows(2).all(|w| w[1] == w[0] + 1), "{order:?}");
        assert_eq!(*order.last().unwrap(), 2 * KEEP - 1);
        let counted = log.counts();
        assert_eq!(
            counted.errors + counted.warnings,
            (2 * KEEP - (2 * KEEP).div_ceil(7)) as u32
        );
        // A mark's url is cut like a line's.
        log.loaded(&"x".repeat(5 * MAX_TEXT), 0.0);
        assert_eq!(log.entries().last().unwrap().url.chars().count(), MAX_TEXT);
    }

    #[test]
    fn whatever_a_page_posts_is_at_most_one_bounded_entry() {
        let mut log = Log::default();
        for no in [
            r#"{"level":"ERROR","msg":"x","url":"u","ts":1}"#,
            r#"{"level":"error","msg":1,"url":"u","ts":1}"#,
            r#"{"level":"error","msg":"x","url":"u","ts":"1"}"#,
            r#"{"level":"error","msg":"x","ts":1}"#,
            r#"{"level":"error","msg":"x","url":"u","ts":1e400}"#,
            r#"["error","x"]"#,
            "null",
            r#"{"level":"error","msg":"x","url":"u","ts":1"#,
        ] {
            assert!(!log.add(no), "{no}");
        }
        assert_eq!(log.counts(), Counts::default());
        // Extra fields are ignored; a page's own huge line is held to the limit, on a char edge.
        let emoji = "😀".repeat(MAX_TEXT);
        let big = serde_json::json!({ "level": "error", "msg": emoji, "stack": emoji, "url": emoji, "ts": 1.0, "extra": [1, 2] }).to_string();
        assert!(log.add(&big));
        let e = &log.entries()[0];
        for text in [&e.msg, &e.stack, &e.url] {
            assert!(text.chars().count() == MAX_TEXT && text.chars().all(|c| c == '😀'));
        }
        // Random bytes never panic.
        let mut seed: u64 = 3;
        for _ in 0..5000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let n = (seed >> 58) as usize;
            let junk: String = (0..n)
                .map(|k| char::from(b"{}\":,levrmsgu1 \\"[((seed >> (k % 50)) as usize + k) % 16]))
                .collect();
            let _ = log.add(&junk);
        }
    }

    #[test]
    fn an_oversized_line_is_refused_unread_and_counts_never_wrap() {
        let mut log = Log::default();
        let huge = format!(
            r#"{{"level":"error","msg":"{}","url":"u","ts":1}}"#,
            "x".repeat(MAX_LINE)
        );
        assert!(!log.add(&huge));
        log.counts.errors = u32::MAX;
        assert!(log.add(&line("error", "one more")));
        assert_eq!(log.counts().errors, u32::MAX);
    }

    #[test]
    fn redacted_entries_hide_tokens_headers_and_passwords_across_all_fields() {
        let jwt =
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456ghi789";
        let mut log = Log::default();
        assert!(log.add(
            &serde_json::json!({
                "level": "error",
                "msg": format!(
                    "Auth failed:\nAuthorization: Bearer {jwt}\nCookie: sid=c00kie_secret\npassword=hunter22&api_key=sk_live_51AbCdEfGhIjKlMnOp"
                ),
                "stack": "at fetch (https://u:pw123@app.test/app.js?access_token=stktok:1:2)",
                "url": "https://app.test/cb?id_token=urltok123",
                "frame": "https://frame.test/?refresh_token=frametok456",
                "ts": 1.0
            })
            .to_string()
        ));
        assert!(log.add(&line(
            "warn",
            "Basic dXNlcjpwYXNz rejected; Basic settings still active; Tokens: 42"
        )));
        let cleaned = log.entries_redacted();
        assert_eq!(cleaned.len(), 2);
        let first = &cleaned[0];
        for secret in [
            jwt,
            "c00kie_secret",
            "hunter22",
            "sk_live_51AbCdEfGhIjKlMnOp",
            "pw123",
            "stktok",
            "urltok123",
            "frametok456",
        ] {
            assert!(
                !first.msg.contains(secret)
                    && !first.stack.contains(secret)
                    && !first.url.contains(secret)
                    && !first.frame.as_deref().unwrap_or_default().contains(secret),
                "leaked {secret}: {first:?}"
            );
        }
        assert_eq!(
            cleaned[1].msg,
            "Basic [redacted] rejected; Basic settings still active; Tokens: 42"
        );
        // Original log retains raw entries for explicit --reveal.
        assert!(log.entries()[0].msg.contains("hunter22"));
        assert_eq!(redact_entries(&log.entries()), cleaned);
    }

    #[test]
    fn console_pipeline_redacts_both_text_and_json_unless_revealed() {
        use crate::control::{console_json, console_text, Reply};
        use crate::output::{finish, Ctx};

        let jwt =
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456ghi789";
        let mut log = Log::default();
        assert!(log.add(&line("error", &format!("Authorization: Bearer {jwt}"))));
        assert!(log.add(&line("error", "Set-Cookie: sid=sess_secret_99; HttpOnly")));
        assert!(log.add(&line(
            "warn",
            "Login failed password=my_pw_123 X-Api-Key: key_secret_456"
        )));
        assert!(log.add(&line("warn", "We use cookies; Tokens: 42; Basic settings")));
        let entries = log.entries();
        let make_reply = || {
            Reply::data(
                console_text(&entries, None, None, true),
                console_json(&entries, None, None, true),
            )
        };
        let secrets = [("ENV_PW".to_string(), "my_pw_123".to_string())];
        let hidden = finish(
            make_reply(),
            &Ctx {
                marked: true,
                origin: Some("http://localhost:5173"),
                nonce: "0123456789abcdef",
                reveal: false,
                secrets: &secrets,
                dialog: None,
                looped: false,
            },
        );
        let text = hidden.out.unwrap();
        let data = hidden.data.unwrap().to_string();
        for secret in [jwt, "sess_secret_99", "my_pw_123", "key_secret_456"] {
            assert!(
                !text.contains(secret) && !data.contains(secret),
                "leaked {secret}\ntext: {text}\ndata: {data}"
            );
        }
        assert!(text.contains("We use cookies; Tokens: 42; Basic settings"));

        // With reveal=true, credentials show while filled --secret still stays hidden.
        let revealed = finish(
            make_reply(),
            &Ctx {
                marked: true,
                origin: Some("http://localhost:5173"),
                nonce: "0123456789abcdef",
                reveal: true,
                secrets: &secrets,
                dialog: None,
                looped: false,
            },
        );
        let rev_text = revealed.out.unwrap();
        assert!(rev_text.contains(jwt) && rev_text.contains("sess_secret_99"));
        assert!(!rev_text.contains("my_pw_123") && rev_text.contains("[secret $ENV_PW]"));
    }
}
