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
    }

    #[test]
    fn every_way_of_calling_an_entry_finds_it() {
        assert!(ask("uncheck").unwrap().contains("check | uncheck"));
        assert!(ask("reload").unwrap().contains("back | forward | reload"));
        assert!(ask("get attr").unwrap().contains("get attr <name>"));
        assert!(ask("get text").unwrap().contains("get text|html|value|box"));
        assert!(ask("--json").unwrap().contains("The reply as JSON"));
        // Its notes come along: what each action ends with is said under fill's section.
        assert!(ask("fill")
            .unwrap()
            .contains("Each action waits up to a second"));
        // A wrapped form keeps its second line.
        assert!(ask("wait")
            .unwrap()
            .contains("[--frame <ref|css>] [--timeout <ms>]"));
    }

    #[test]
    fn options_after_a_name_and_bars_in_brackets_dont_lose_the_command() {
        assert!(ask("wait --url").unwrap().contains("  wait <css>"));
        assert!(ask("snapshot -i").unwrap().contains("  snapshot [-i]"));
        // `[--snapshot | -i]` is click's option, not a command of its own.
        assert!(ask("-i").is_err());
        assert!(ask("open")
            .unwrap()
            .contains("open <url> [-i | --snapshot] [-u]"));
        // As it would be run: the words after the name are its arguments.
        assert!(ask("click e5").unwrap().contains("  click <ref|css|x,y>"));
        let get = ask("get text h1").unwrap();
        assert!(get.contains("get text|html|value|box") && !get.contains("  snapshot"));
    }

    #[test]
    fn helps_shape_is_what_the_parser_knows() {
        // An edit of HELP that the parser would misread fails here: one paragraph at indent 2
        // (what every action ends with), and every form starts with a command or a flag.
        let paragraphs: Vec<_> = sections().into_iter().flat_map(|s| s.prose).collect();
        assert_eq!(paragraphs.len(), 1, "{paragraphs:?}");
        assert!(paragraphs[0][0].trim().starts_with("Each action waits"));
        for s in sections() {
            for f in s.entries.iter().flat_map(|e| &e.forms) {
                let first = f.split_whitespace().next().unwrap();
                assert!(
                    first.starts_with("--") || first.chars().all(|c| c.is_ascii_lowercase()),
                    "{f}"
                );
            }
        }
    }

    #[test]
    fn an_unknown_command_lists_them_all() {
        let e = ask("clik").unwrap_err();
        assert!(e.starts_with("No command `clik`"));
        assert!(e.contains("click") && e.contains("snapshot") && e.contains("batch"));
        assert!(e.contains("dblclick") && !e.contains("--tab"));
    }

    #[test]
    fn the_list_has_every_form_and_none_of_the_text() {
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
