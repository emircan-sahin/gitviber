//! Resizing at a prompt (prompt.rs), against the shells installed here: each runs on a real pty as
//! a pane starts it, and must leave every line of its history there once, over many widths.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use gitviber_core::Core;

use crate::marks::{is_mark_char, wraps};
use crate::session::{Session, Spawn, term_config};

const WIDE: u16 = 120;
/// Splits, zooms and drags: a third of the window, all of it, and in between.
const WIDTHS: [u16; 12] = [40, 120, 60, 30, 90, 40, 120, 35, 100, 50, 80, 120];
/// Long enough to wrap in a third of the window.
const PROMPT: &str = "PROMPT-abcdefghij-klmnopqrst-uvwxyz-0123456789-ABCDEFGHIJ$ ";
const TOP: &str = "TOP-abcdefghij-klmnopqrst-uvwxyz-0123456789-ABCDEFGHIJ";

/// The installed one of `paths`, if any.
fn installed(paths: &[&'static str]) -> Option<&'static str> {
    paths.iter().copied().find(|p| Path::new(p).exists())
}

/// The text of the logical line from `row`, without the right prompt, and the row after it.
fn logical<T>(term: &Term<T>, mut row: Line) -> (String, Line) {
    let mut text = String::new();
    loop {
        for c in 0..term.columns() {
            let cell = &term.grid()[row][Column(c)];
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) && !is_mark_char(cell.c) {
                text.push(cell.c);
            }
        }
        row += 1;
        if row > term.bottommost_line() || !wraps(term, row - 1) {
            break;
        }
    }
    let text = text.trim_end();
    let text = text.strip_suffix("RP").unwrap_or(text).trim_end();
    (text.to_string(), row)
}

struct Shell {
    session: Session,
    cols: u16,
    rows: u16,
    /// The lines above the one typed at, in each prompt.
    above: Vec<String>,
    /// What the typed line starts with.
    last: String,
    /// The lines the history should hold.
    history: Vec<String>,
}

impl Shell {
    /// `rc`: the startup file in the shell's own HOME, printing `above` then `last`.
    fn start(shell: &str, file: &str, rc: &str, above: &[&str], last: &str) -> Shell {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let home = gitviber_core::paths::own_home(home).unwrap();
        let rc_file = home.join(file);
        std::fs::create_dir_all(rc_file.parent().unwrap()).unwrap();
        std::fs::write(&rc_file, rc).unwrap();
        // SAFETY: nextest gives each test its own process, and no other thread runs yet.
        unsafe {
            std::env::set_var("SHELL", shell);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let config = term_config(10_000, crate::config::CursorStyle::Block, false);
        let session = Session::new(core, config);
        session.emu.lock().resize(WIDE.into(), 24);
        session.spawn(Spawn {
            cwd: home.to_string_lossy().into_owned(),
            folder: None,
            cols: WIDE,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
            integration: true,
        });
        let shell = Shell {
            session,
            cols: WIDE,
            rows: 24,
            above: above.iter().map(|s| s.to_string()).collect(),
            last: last.trim_end().to_string(),
            history: Vec::new(),
        };
        // Drawn, and marked: from zle it's drawn again with the mark.
        shell.wait("the first prompt", || {
            let marked = {
                let emu = shell.session.emu.lock();
                emu.marks.at_prompt(&emu.term).is_some()
            };
            marked && shell.at_cursor() == shell.last
        });
        shell
    }

    /// The logical line the cursor is on. One lock: output may be arriving.
    fn at_cursor(&self) -> String {
        let emu = self.session.emu.lock();
        let mut row = emu.term.grid().cursor.point.line;
        while row > emu.term.topmost_line() && wraps(&emu.term, row - 1) {
            row -= 1;
        }
        logical(&emu.term, row).0
    }

    /// Every line written, the history's included, blank ones left out.
    fn lines(&self) -> Vec<String> {
        let emu = self.session.emu.lock();
        let mut row = emu.term.topmost_line();
        let mut lines = Vec::new();
        while row <= emu.term.bottommost_line() {
            let (text, next) = logical(&emu.term, row);
            if !text.is_empty() {
                lines.push(text);
            }
            row = next;
        }
        lines
    }

    fn wait(&self, what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(
                Instant::now() < until,
                "no {what} at {}x{}:\n{}",
                self.cols,
                self.rows,
                self.lines().join("\n")
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The pane's own two steps: the grid at once, the shell told once the size holds still.
    fn grid(&mut self, cols: u16, rows: u16) {
        self.session.emu.lock().resize(cols.into(), rows.into());
    }

    fn tell(&mut self, cols: u16, rows: u16, typed: &str) {
        let mut tail = self.above.clone();
        let typed = format!("{}{typed}", self.typed_prefix());
        tail.push(typed.trim_end().to_string());
        self.winch(cols, rows, &tail);
    }

    /// Tells the shell the size and, when it changed, waits for it to draw its prompt again, to
    /// the cursor's line `tail` ends with: the next resize must not find that redraw on the way.
    fn winch(&mut self, cols: u16, rows: u16, tail: &[String]) {
        let mut drawn = (cols, rows) == (self.cols, self.rows);
        if !drawn {
            self.session.outbox.take_output();
            self.session.resize_pty(cols, rows, 0, 0);
            (self.cols, self.rows) = (cols, rows);
        }
        self.wait("redraw", || {
            drawn |= self.session.outbox.take_output();
            drawn && self.at_cursor() == tail[tail.len() - 1] && self.lines().ends_with(tail)
        });
    }

    fn resize(&mut self, cols: u16, rows: u16, typed: &str) {
        self.grid(cols, rows);
        self.tell(cols, rows, typed);
    }

    /// `last` with its space, which the logical line lost when nothing follows it.
    fn typed_prefix(&self) -> String {
        format!("{} ", self.last)
    }

    fn type_in(&mut self, typed: &str) {
        self.session.write(typed);
        let expect = format!("{}{typed}", self.typed_prefix());
        self.wait("echo of the keys", || self.at_cursor() == expect);
    }

    /// Runs `echo line-{i}` and waits for the next prompt.
    fn echo(&mut self, i: usize) {
        self.session.write(format!("echo line-{i}\r"));
        let out = format!("line-{i}");
        self.wait("output and prompt", || {
            self.at_cursor() == self.last && self.lines().contains(&out)
        });
        self.history.extend(self.above.iter().cloned());
        self.history
            .push(format!("{}echo line-{i}", self.typed_prefix()));
        self.history.push(out);
    }

    /// Every line there once, in order, and one whole prompt with `typed` at the end.
    fn check(&self, typed: &str) {
        let mut expect = self.history.clone();
        expect.extend(self.above.iter().cloned());
        let typed_at = format!("{}{typed}", self.typed_prefix());
        expect.push(typed_at.trim_end().to_string());
        assert_eq!(self.lines(), expect);
    }

    /// The whole run: a short screen, then a long one with a history, typed text left unrun,
    /// drags, height changes and a view scrolled up.
    fn run(&mut self) {
        self.echo(1);
        self.echo(2);
        // Split, zoom, unzoom, close the neighbour.
        for cols in WIDTHS {
            self.resize(cols, 24, "");
            self.check("");
            // All of it in view: there's room.
            assert_eq!(self.session.emu.lock().term.history_size(), 0, "at {cols}");
        }
        self.type_in("echo typed");
        for cols in WIDTHS {
            self.resize(cols, 24, "echo typed");
        }
        self.check("echo typed");
        // Widths in quick succession: the shell hears only of the last one, or of none when the
        // drag comes back.
        for drag in [[100, 45, 70, 33], [90, 40, 60, 33], [50, 120, 70, 120]] {
            for cols in drag {
                self.grid(cols, 24);
            }
            self.tell(drag[3], 24, "echo typed");
            self.check("echo typed");
        }
        self.session.write("\x15");
        self.wait("an empty line", || self.at_cursor() == self.last);
        for i in 3..=30 {
            self.echo(i);
        }
        for (cols, rows) in [(40, 24), (120, 10), (35, 10), (35, 30), (120, 24)] {
            self.resize(cols, rows, "");
        }
        self.check("");
        for cols in WIDTHS {
            self.session
                .emu
                .lock()
                .term
                .scroll_display(Scroll::Delta(7));
            self.resize(cols, 24, "");
        }
        self.session.emu.lock().term.scroll_display(Scroll::Bottom);
        self.check("");
        self.type_in("echo typed");
        for cols in WIDTHS {
            self.resize(cols, 24, "echo typed");
        }
        self.check("echo typed");
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.session.close();
    }
}

fn zsh() -> Option<&'static str> {
    installed(&["/bin/zsh", "/usr/bin/zsh"])
}

#[test]
fn zsh_keeps_every_line_over_width_changes() {
    let Some(zsh) = zsh() else { return };
    let rc = format!("PS1='{}'\nHISTFILE=\n", PROMPT.replace('$', "%#"));
    let last = PROMPT.replace('$', "%");
    Shell::start(zsh, ".zshrc", &rc, &[], &last).run();
}

#[test]
fn zsh_keeps_a_two_line_and_a_right_prompt_whole() {
    let Some(zsh) = zsh() else { return };
    let rc = format!("PS1=$'{TOP}\\n> '\nRPROMPT=RP\nHISTFILE=\n");
    Shell::start(zsh, ".zshrc", &rc, &[TOP], "> ").run();
}

/// A theme's own precmd hooks: the first prompt is marked from zle, once drawn.
#[test]
fn zsh_first_prompt_marked_after_it_was_drawn_survives_a_split() {
    let Some(zsh) = zsh() else { return };
    let rc = format!(
        "PS1=$'{TOP}\\n> '\nHISTFILE=\nautoload -Uz add-zsh-hook\n\
         theirs() {{}}\nadd-zsh-hook precmd theirs\n"
    );
    let mut shell = Shell::start(zsh, ".zshrc", &rc, &[TOP], "> ");
    for cols in WIDTHS {
        shell.resize(cols, 24, "");
        shell.check("");
    }
}

#[test]
fn zsh_continuation_lines_keep_the_lines_above_them() {
    let Some(zsh) = zsh() else { return };
    let rc = format!("PS1='{}'\nPS2='> '\nHISTFILE=\n", PROMPT.replace('$', "%#"));
    let last = PROMPT.replace('$', "%");
    let mut shell = Shell::start(zsh, ".zshrc", &rc, &[], &last);
    shell.echo(1);
    let long = "echo a-rather-long-first-line-of-a-command \\";
    shell.type_in(long);
    shell.session.write("\rsecond");
    shell.wait("the continuation line", || shell.at_cursor() == "> second");
    let expect: Vec<String> = [
        &shell.history[..],
        &[
            format!("{}{long}", shell.typed_prefix()),
            "> second".to_string(),
        ],
    ]
    .concat();
    for cols in WIDTHS {
        shell.grid(cols, 24);
        shell.winch(cols, 24, &expect[expect.len() - 2..]);
        assert_eq!(shell.lines(), expect, "at {cols}");
    }
}

/// bash 4.4+, which has the integration; macOS's own 3.2 has no marks.
fn bash() -> Option<&'static str> {
    let paths: &[_] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]
    } else {
        &["/bin/bash", "/usr/bin/bash"]
    };
    installed(paths)
}

#[test]
fn bash_keeps_every_line_over_width_changes() {
    let Some(bash) = bash() else { return };
    let rc = format!("PS1='{PROMPT}'\nHISTFILE=\n");
    Shell::start(bash, ".bash_profile", &rc, &[], PROMPT).run();
}

#[test]
fn bash_keeps_the_lines_of_a_prompt_it_draws_once() {
    let Some(bash) = bash() else { return };
    let rc = format!("PS1='{TOP}\\n> '\nHISTFILE=\n");
    Shell::start(bash, ".bash_profile", &rc, &[TOP], "> ").run();
}

/// fish 4 marks its own prompts.
#[test]
fn fish_keeps_every_line_over_width_changes() {
    let fish = installed(&[
        "/opt/homebrew/bin/fish",
        "/usr/local/bin/fish",
        "/usr/bin/fish",
    ]);
    let Some(fish) = fish else { return };
    let rc = format!(
        "set -g fish_greeting\nset -g fish_autosuggestion_enabled 0\n\
         function fish_prompt\n  echo -n '{PROMPT}'\nend\n"
    );
    Shell::start(fish, ".config/fish/config.fish", &rc, &[], PROMPT).run();
}
