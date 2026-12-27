//! HELP in parts: `help <command>` prints one command's entries, and the skill holds the list of
//! every command's form in place of HELP whole (18 KB an agent rereads each turn).

use super::control::HELP;

/// A heading at the left edge and what follows it up to the next heading.
#[derive(Default)]
struct Section<'a> {
    heading: Vec<&'a str>,
    entries: Vec<Entry<'a>>,
    prose: Vec<Vec<&'a str>>,
}

/// Forms that share the text under them (`get text|html…`, `get attr …`, `get styles …`).
#[derive(Default)]
struct Entry<'a> {
    forms: Vec<String>,
    lines: Vec<&'a str>,
    has_text: bool,
}

/// The column an entry's text starts at; a line indented less carries on the form above it.
const TEXT: usize = 31;

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn sections() -> Vec<Section<'static>> {
    let mut out: Vec<Section> = vec![Section::default()];
    let (mut blank, mut in_prose) = (true, false);
    for line in HELP.lines() {
        if line.trim().is_empty() {
            (blank, in_prose) = (true, false);
            continue;
        }
        if indent(line) == 0 && blank {
            out.push(Section::default());
        }
        let after_blank = std::mem::replace(&mut blank, false);
        let section = out.last_mut().unwrap();
        let text = line.trim();
        match indent(line) {
            0 => section.heading.push(line),
            // A paragraph starts with a capital after a blank line; a command's form never does.
            2 if in_prose || (after_blank && text.starts_with(char::is_uppercase)) => {
                match section.prose.last_mut() {
                    Some(p) if in_prose => p.push(line),
                    _ => section.prose.push(vec![line]),
                }
                in_prose = true;
            }
            2 => {
                let (form, rest) = text.split_once("  ").unwrap_or((text, ""));
                match section.entries.last_mut() {
                    Some(e) if !e.has_text => e.forms.push(form.to_string()),
                    _ => section.entries.push(Entry {
                        forms: vec![form.to_string()],
                        ..Entry::default()
                    }),
                }
                let entry = section.entries.last_mut().unwrap();
                entry.lines.push(line);
                entry.has_text = !rest.trim().is_empty();
            }
            n => {
                if let Some(entry) = section.entries.last_mut() {
                    entry.lines.push(line);
                    let wraps = n < TEXT && !entry.has_text;
                    match entry.forms.last_mut() {
                        Some(form) if wraps => *form = format!("{form} {text}"),
                        _ => entry.has_text = true,
                    }
                }
            }
        }
    }
    out
}

/// Each way an entry is called (`check | uncheck <ref|css>`: check, uncheck), as its leading words
/// before any argument, a word's own `|` naming each choice (`get text|html`).
fn names(entry: &Entry) -> Vec<Vec<String>> {
    entry
        .forms
        .iter()
        .flat_map(|f| choices(f))
        .map(|alt| {
            alt.split_whitespace()
                .take_while(|w| !w.starts_with(['<', '[']))
                .map(String::from)
                .collect()
        })
        .collect()
}

/// A form's choices apart at each ` | ` outside brackets: `[--snapshot | -i]` is one option.
fn choices(form: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (vec![], 0i32, 0);
    for (i, c) in form.char_indices() {
        match c {
            '[' | '<' => depth += 1,
            ']' | '>' => depth -= 1,
            '|' if depth == 0 && form[..i].ends_with(' ') && form[i + 1..].starts_with(' ') => {
                out.push(form[start..i - 1].trim());
                start = i + 2;
            }
            _ => {}
        }
    }
    out.push(form[start..].trim());
    out
}

fn calls(entry: &Entry, asked: &[String]) -> bool {
    names(entry).iter().any(|name| {
        asked.len() <= name.len()
            && asked
                .iter()
                .zip(name)
                .all(|(a, w)| w.split('|').any(|choice| choice == a))
    })
}

/// `help <command…>`: the entries it names, under their section's heading and with its notes;
/// flags after the command's name are its options (`help wait --url`), not more of its name.
pub fn of(asked: &[String]) -> Result<String, String> {
    let named: Vec<String> = match asked.split_first() {
        Some((first, rest)) if !first.starts_with('-') => std::iter::once(first)
            .chain(rest.iter().take_while(|w| !w.starts_with('-')))
            .cloned()
            .collect(),
        _ => asked.to_vec(),
    };
    let parts_of = |asked: &[String]| -> Vec<String> {
        sections()
            .iter()
            .filter_map(|s| {
                let found: Vec<_> = s.entries.iter().filter(|e| calls(e, asked)).collect();
                (!found.is_empty()).then(|| {
                    let blocks = std::iter::once(&s.heading)
                        .chain(found.into_iter().map(|e| &e.lines))
                        .chain(&s.prose)
                        .map(|b| b.join("\n"));
                    blocks.collect::<Vec<_>>().join("\n")
                })
            })
            .collect()
    };
    // A command as it would be run (`help click e5`, `help get text h1`): its name, the words
    // after it its arguments.
    let parts = (1..=named.len())
        .rev()
        .map(|n| parts_of(&named[..n]))
        .find(|p| !p.is_empty())
        .unwrap_or_default();
    let asked = named.as_slice();
    if parts.is_empty() {
        let mut all: Vec<String> = sections()
            .iter()
            .flat_map(|s| s.entries.iter().flat_map(|e| names(e)))
            .filter_map(|n| n.first().cloned())
            .filter(|n| !n.starts_with('-'))
            .collect();
        all.dedup();
        return Err(format!(
            "No command `{}` in the help. Commands: {}",
            asked.join(" "),
            all.join(", ")
        ));
    }
    Ok(parts.join("\n\n") + "\n")
}

/// Every command's form under its section's name, for the skill.
pub fn list() -> String {
    sections()
        .iter()
        .filter(|s| !s.entries.is_empty())
        .map(|s| {
            let name = s
                .heading
                .first()
                .map_or("", |h| h.split(':').next().unwrap_or(h));
            let forms = s
                .entries
                .iter()
                .flat_map(|e| &e.forms)
                .map(|f| format!("  {f}"));
            std::iter::once(name.to_string())
                .chain(forms)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(s: &str) -> Result<String, String> {
        of(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_command_prints_its_entries_alone_under_their_heading() {
        let click = ask("click").unwrap();
        assert!(click.starts_with("Acting with the mouse and keyboard"));
        assert!(click.contains("  click <ref|css|x,y>") && click.contains("Click an element"));
        assert!(!click.contains("dblclick") && !click.contains("  hover"));
        assert!(click.len() < 3000, "{} chars", click.len());
        let tab = ask("tab").unwrap();
        for t in [
            "tab new [name] [url]",
            "tab new [name] <url> --show",
            "tab show [name] [--reason <text>] [--wait] [--timeout <sec>]",
            "tab list",
            "tab close",
        ] {
            assert!(tab.contains(t), "{t}");
        }
        assert!(ask("tab show").unwrap().contains("tab show [name]"));
        assert!(!ask("tab show").unwrap().contains("tab list"));
        assert!(!ask("tab close").unwrap().contains("tab list"));
        {
            let e = ask("clik").unwrap_err();
            assert!(e.starts_with("No command `clik`"));
            assert!(e.contains("click") && e.contains("snapshot") && e.contains("batch"));
            assert!(e.contains("dblclick") && !e.contains("--tab"));
        }
        {
            let list = list();
            for s in sections() {
                for f in s.entries.iter().flat_map(|e| &e.forms) {
                    assert!(list.lines().any(|l| l == format!("  {f}")), "{f}");
                }
            }
            for f in [
                "  snapshot [-i]",
                "  batch <command>... | batch -",
                "  check | uncheck <ref|css>",
                "  --tab <name>",
                "  scroll <up|down|left|right|ref|css> [px] [--in <ref|css>]",
                "  type [--focused] [--synthetic] [<ref|css>] <text>",
                "  dialogs accept [text] | dialogs dismiss",
            ] {
                assert!(list.contains(f), "{f}");
            }
            assert!(ask("click").unwrap().contains("--force"));
            assert!(ask("click").unwrap().contains("--middle"));
            assert!(ask("wait").unwrap().contains("--gone"));
            assert!(ask("dialogs accept").unwrap().contains("window.prompt()"));
            assert!(list.contains("\nActing with the mouse and keyboard\n"));
            assert!(!list.contains("Each action waits") && !list.contains("Click an element"));
            assert!(
                list.len() < HELP.len() / 5,
                "{} of {}",
                list.len(),
                HELP.len()
            );
        }
    }
}
