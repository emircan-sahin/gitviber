//! A pane's terminal: alacritty's `Term` fed on the shell's reader thread, its writes and resizes
//! on a thread of their own, and what the UI must hear about through `Outbox`.
//!
//! Ownership runs one way so a closed pane gives everything back at once: the pane owns the
//! `Session`, which owns the `Term` (scrollback included); the reader thread holds only a `Weak`
//! to it and stops at its next read once the pane is gone. Nothing holds the pane.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Rgb;
use gitviber_core::{Core, api::app as pty, pty::Exit};

use crate::input::{MAX_OSC52_TEXT, osc52_accepts};
use crate::marks::{self, AtPrompt, Effect, MarkKind, Marks};
use crate::prompt;
use crate::scan::{Found, Scanner, cwd_from_url};

/// Wakes the pane's task on the UI thread; wakes before it ran fold into one.
#[derive(Default)]
pub(crate) struct Signal {
    state: Mutex<SignalState>,
}

#[derive(Default)]
struct SignalState {
    set: bool,
    closed: bool,
    waker: Option<Waker>,
}

impl Signal {
    pub fn notify(&self) {
        let waker = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.set {
                return;
            }
            s.set = true;
            s.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.closed = true;
            s.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// Resolves true at the next notify, false once closed.
    pub fn wait(&self) -> Wait<'_> {
        Wait(self)
    }
}

pub(crate) struct Wait<'a>(&'a Signal);

impl Future for Wait<'_> {
    type Output = bool;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.set {
            s.set = false;
            return Poll::Ready(true);
        }
        if s.closed {
            return Poll::Ready(false);
        }
        s.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// What the UI hears from a session, in order.
#[derive(Debug)]
pub(crate) enum Note {
    Started {
        integrated: bool,
    },
    /// The shell couldn't start; said in the pane.
    Failed,
    Title(Option<String>),
    Bell,
    /// A program's OSC 52 copy.
    Copy(String),
    Prompt,
    Ended(marks::CommandEnd),
    Cwd(String),
    /// A program's notification escape.
    Attention(crate::agent::Note),
    /// The state the program in the pane reported (OSC 7501).
    Status(crate::agent::AgentState),
    Exited {
        exit: Option<Exit>,
        lived: Duration,
    },
}

enum Io {
    Write(String, bool),
    Resize(u16, u16, u16, u16),
}

/// The colors and sizes a program may ask for (OSC 4/10/11/12, CSI 14 t), set from the UI.
#[derive(Clone, Copy)]
pub(crate) struct Answers {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
    pub size: WindowSize,
}

impl Default for Answers {
    fn default() -> Self {
        let grey = Rgb {
            r: 128,
            g: 128,
            b: 128,
        };
        Answers {
            foreground: Rgb {
                r: 236,
                g: 236,
                b: 238,
            },
            background: Rgb {
                r: 23,
                g: 23,
                b: 24,
            },
            cursor: grey,
            ansi: [grey; 16],
            size: WindowSize {
                num_lines: 24,
                num_cols: 80,
                cell_width: 8,
                cell_height: 16,
            },
        }
    }
}

impl Answers {
    /// The background is dark: the color scheme a program is told.
    pub fn dark(&self) -> bool {
        let Rgb { r, g, b } = self.background;
        // Rec. 709 luma.
        0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b) < 128.
    }

    fn color(&self, index: usize) -> Rgb {
        match index {
            0..16 => self.ansi[index],
            16..232 => {
                let i = index - 16;
                let level = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
                Rgb {
                    r: level(i / 36),
                    g: level((i / 6) % 6),
                    b: level(i % 6),
                }
            }
            232..256 => {
                let v = (8 + (index - 232) * 10) as u8;
                Rgb { r: v, g: v, b: v }
            }
            256 => self.foreground,
            257 => self.background,
            _ => self.cursor,
        }
    }
}

/// Shared by the `Term`'s listener, the threads and the UI. Small: it outlives the `Term` only
/// until the threads see the pane is gone.
#[derive(Default)]
pub(crate) struct Outbox {
    io: Mutex<Option<Sender<Io>>>,
    notes: Mutex<Vec<Note>>,
    pub signal: Signal,
    answers: Mutex<Answers>,
    sync_deadline: Mutex<Option<Instant>>,
    closed: AtomicBool,
    /// Output parsed since the UI last looked.
    output: AtomicBool,
}

impl Outbox {
    fn write(&self, data: String, binary: bool) {
        if let Some(tx) = self.io.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(Io::Write(data, binary));
        }
    }

    fn note(&self, note: Note) {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(note);
        self.signal.notify();
    }

    pub fn take_notes(&self) -> Vec<Note> {
        std::mem::take(&mut *self.notes.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn take_sync_deadline(&self) -> Option<Instant> {
        self.sync_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub fn take_output(&self) -> bool {
        self.output.swap(false, Ordering::AcqRel)
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn answers(&self) -> Answers {
        *self.answers.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_answers(&self, f: impl FnOnce(&mut Answers)) {
        f(&mut self.answers.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Takes over the writes to the program, so a test reads them without a PTY: each call
    /// returns what was written since the last one.
    #[cfg(test)]
    pub(crate) fn capture(&self) -> impl Fn() -> Vec<String> + use<> {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.io.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        move || {
            rx.try_iter()
                .filter_map(|io| match io {
                    Io::Write(text, _) => Some(text),
                    Io::Resize(..) => None,
                })
                .collect()
        }
    }
}

pub(crate) struct Listener(Arc<Outbox>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let out = &self.0;
        match event {
            Event::PtyWrite(text) => out.write(text, false),
            Event::Title(title) => out.note(Note::Title(Some(title))),
            Event::ResetTitle => out.note(Note::Title(None)),
            Event::Bell => out.note(Note::Bell),
            Event::ClipboardStore(_, text) if osc52_accepts(&text) => out.note(Note::Copy(text)),
            // A program never reads the clipboard; it's told it's empty at once rather than left
            // waiting out its timeout (neovim's OSC 52 paste).
            Event::ClipboardLoad(_, format) => out.write(format(""), false),
            Event::ColorRequest(index, format) => {
                let color = out
                    .answers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .color(index);
                out.write(format(color), false);
            }
            Event::TextAreaSizeRequest(format) => {
                let size = out.answers.lock().unwrap_or_else(|e| e.into_inner()).size;
                out.write(format(size), false);
            }
            _ => {}
        }
    }
}

/// VTE buffers cursor moves during synchronized updates. Hold the first image and the
/// rest of that frame until the moves can be applied, even across multiple PTY reads.
#[derive(Default)]
struct ImageFrame {
    bytes: Vec<u8>,
    events: Vec<(usize, Found)>,
}

/// The terminal and the parsers that feed it.
pub(crate) struct Emu {
    pub term: Term<Listener>,
    pub parser: crate::vt::Parser,
    pub graphics: crate::graphics::Graphics,
    scanner: Scanner,
    pub marks: Marks,
    found: Vec<(usize, Found)>,
    image_frame: Option<ImageFrame>,
    /// Inside an OSC that was cut: its bytes don't reach the parser.
    skipping: bool,
    counter: marks::ScrollCounter,
    /// The prompt's rows as the shell drew them, over resizes that nothing was written between.
    kept: Option<prompt::Kept>,
    kitty_notes: crate::agent::KittyNotes,
    /// Rows scrolled into the history since the start: what a point found earlier moved up by.
    pub scrolled: u64,
    /// A command started since the last prompt.
    command_ran: bool,
    /// The last command ended on a signal the shell reports (a crash, `kill -9`; not ⌃C or a
    /// closed pipe, which it passes over in silence).
    signaled: bool,
    /// The shell is the pty's foreground job: nothing alive owns the other buffer.
    shell_in_front: Box<dyn Fn() -> bool + Send>,
    outbox: Arc<Outbox>,
    /// The terminal's grid and scrollback, counted in the debug memory readout.
    _live: gitviber_ui::memory::Live,
}

impl Emu {
    fn new(columns: usize, lines: usize, config: Config, outbox: Arc<Outbox>) -> Self {
        let size = alacritty_terminal::term::test::TermSize::new(columns.max(2), lines.max(1));
        Emu {
            term: Term::new(config, &size, Listener(outbox.clone())),
            parser: {
                let outbox = outbox.clone();
                crate::vt::Parser::answering(move |reply| outbox.write(reply, false))
            },
            graphics: crate::graphics::Graphics::default(),
            scanner: Scanner::default(),
            marks: Marks::default(),
            found: Vec::new(),
            image_frame: None,
            skipping: false,
            counter: marks::ScrollCounter::default(),
            kept: None,
            kitty_notes: Default::default(),
            scrolled: 0,
            command_ran: false,
            signaled: false,
            shell_in_front: Box::new(|| false),
            outbox,
            _live: gitviber_ui::memory::Live::new("Terminal"),
        }
    }

    /// Parses `bytes`, acting on the marks and queries between them where each one ends.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.or_reset(|e| e.parse(bytes));
    }

    /// Shows a synchronized frame that never ended.
    pub fn stop_sync(&mut self) {
        self.or_reset(|e| {
            if e.image_frame.is_some() {
                e.finish_image_frame();
            } else {
                e.parser.stop_sync(&mut e.term);
            }
        });
    }

    /// A panic in the emulator ended core's reader thread: the pane froze, its program blocked on
    /// a full PTY. The terminal starts over instead, as at a program's RIS.
    fn or_reset(&mut self, f: impl FnOnce(&mut Self)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).is_err() {
            self.image_frame = None;
            self.scanner = Scanner::default();
            self.skipping = false;
            self.graphics.reset();
            self.parser.renew();
            self.parser.advance(&mut self.term, b"\x1bc");
        }
    }

    fn parse(&mut self, bytes: &[u8]) {
        self.found.clear();
        self.scanner.feed(bytes, &mut self.found);
        if self.found.is_empty() {
            self.frame_bytes(bytes);
            return;
        }
        let mut found = std::mem::take(&mut self.found);
        let mut at = 0;
        for (end, event) in found.drain(..) {
            self.frame_bytes(&bytes[at..end]);
            at = end;
            if event == Found::SyncEnd {
                self.act(&event);
                continue;
            }
            if self.image_frame.is_none()
                && matches!(event, Found::KittyGraphics(_) | Found::ItermImage(_))
                && self.parser.sync_timeout().sync_timeout().is_some()
            {
                self.image_frame = Some(ImageFrame::default());
            }
            if let Some(frame) = &mut self.image_frame {
                frame.events.push((frame.bytes.len(), event));
            } else {
                self.act(&event);
            }
        }
        self.frame_bytes(&bytes[at..]);
        self.found = found;
    }

    fn frame_bytes(&mut self, bytes: &[u8]) {
        if let Some(frame) = &mut self.image_frame {
            // Bound the deferred tail even if a program never sends the closing sequence.
            if frame.bytes.len() + bytes.len() <= 2 * 1024 * 1024 && frame.events.len() < 4096 {
                frame.bytes.extend_from_slice(bytes);
                return;
            }
            self.finish_image_frame();
        }
        self.advance(bytes);
    }

    fn finish_image_frame(&mut self) {
        let Some(frame) = self.image_frame.take() else {
            return;
        };
        // Finish VTE's prefix through the scroll counter before reading the cursor.
        self.advance(b"\x1b[?2026l");
        let mut at = 0;
        for (end, event) in frame.events {
            self.advance(&frame.bytes[at..end]);
            self.act(&event);
            at = end;
        }
        self.advance(&frame.bytes[at..]);
    }

    /// Resizes the grid. A shell waiting at its prompt draws it again on SIGWINCH, so the rows it
    /// draws over keep their shape (prompt.rs); anything else reflows.
    pub fn resize(&mut self, cols: usize, lines: usize) {
        let size = alacritty_terminal::term::test::TermSize::new(cols, lines);
        let at = self.at_prompt();
        let kept = self.kept.take();
        let Some(at) = at else {
            self.term.resize(size);
            return;
        };
        let cursor = self.term.grid().cursor.point.line;
        if cols == self.term.columns() {
            // Rows don't reflow: everything moves as the cursor does.
            self.term.resize(size);
            let by = self.term.grid().cursor.point.line - cursor;
            self.marks.moved(AtPrompt {
                prompt: at.prompt + by,
                input: at.input + by,
            });
            self.kept = kept;
            return;
        }
        let kept = kept.unwrap_or_else(|| prompt::Kept::take(&self.term, at.input));
        let (kept_at, lines_above) = kept.start(&mut self.term, at.prompt);
        let input = kept.resize(&mut self.term, size, kept_at);
        self.marks.moved(AtPrompt {
            prompt: prompt::lines_up(&self.term, input, lines_above),
            input,
        });
        self.kept = Some(kept);
    }

    /// A shell's prompt on the history's screen, waiting: its rows are the shell's to draw.
    fn at_prompt(&self) -> Option<AtPrompt> {
        if self.term.mode().contains(TermMode::ALT_SCREEN) || self.image_frame.is_some() {
            return None;
        }
        self.marks
            .at_prompt(&self.term)
            .filter(|_| (self.shell_in_front)())
    }

    fn advance(&mut self, bytes: &[u8]) {
        if self.skipping || bytes.is_empty() {
            return;
        }
        self.kept = None;
        let rows = self
            .counter
            .advance(&mut self.parser, &mut self.term, bytes);
        let (reset_all, cleared_main, cleared_alt) = self.parser.take_clear_events();
        if reset_all {
            self.graphics.reset();
        } else {
            if cleared_main {
                self.graphics.clear_screen(false);
            }
            if cleared_alt {
                self.graphics.clear_screen(true);
            }
        }
        self.scrolled += rows as u64;
        if rows > 0 {
            let history = self.term.history_size() as i64;
            let oldest = (self.scrolled as i64).saturating_sub(history);
            self.graphics.prune_scrollback(oldest);
        }
        if self.marks.waiting_for_output() {
            self.marks.scrolled(rows as i32);
        }
    }

    /// A fresh parser gives back the one that held a big OSC, unless a synchronized frame is in it.
    fn renew_parser(&mut self) {
        if self.parser.sync_timeout().sync_timeout().is_none() {
            self.parser.renew();
        }
    }

    fn act(&mut self, found: &Found) {
        match found {
            Found::SyncEnd => self.finish_image_frame(),
            Found::CutOsc => {
                self.parser.advance(&mut self.term, b"\x18");
                self.skipping = true;
            }
            Found::OscSkipped { esc } => {
                self.skipping = false;
                self.renew_parser();
                if *esc {
                    self.parser.advance(&mut self.term, b"\x1b");
                }
            }
            Found::BigOscEnded => self.renew_parser(),
            Found::Notify(code, data) => {
                let note = match code {
                    9 => crate::agent::osc9_note(data),
                    777 => crate::agent::osc777_note(data),
                    _ => self.kitty_notes.read(data),
                };
                if let Some(note) = note {
                    self.outbox.note(Note::Attention(note));
                }
            }
            // XTVERSION names this app: answered as xterm.js, Claude Code took the pane for VS Code's
            // terminal and its wheel and glyph atlas workarounds.
            Found::XtVersion => self.outbox.write("\x1bP>|GitViber\x1b\\".into(), false),
            // Answered here, ahead of the DA1 that follows the probe: a later reply is taken as none.
            Found::ProgramStatus(data) if data.starts_with('?') => {
                self.outbox.write("\x1b]7501;?\x1b\\".into(), false)
            }
            Found::ProgramStatus(data) => {
                if let Some(state) = crate::agent::program_status(data) {
                    self.outbox.note(Note::Status(state));
                }
            }
            Found::ColorScheme => {
                let dark = self.outbox.answers().dark();
                self.outbox.write(scheme_report(dark), false);
            }
            Found::CellSizePixels => {
                let size = self.outbox.answers().size;
                self.outbox.write(
                    format!("\x1b[6;{};{}t", size.cell_height, size.cell_width),
                    false,
                );
            }
            Found::KittyGraphics(payload) => {
                let ctx = self.graphics_cursor();
                let out = self.graphics.handle_kitty(payload, ctx);
                if let Some(reply) = out.reply {
                    self.outbox.write(reply, false);
                }
                if let Some((cols, rows)) = out.advance_cursor {
                    self.advance_after_image(ctx.col, cols, rows, ctx.screen_cols);
                }
            }
            Found::ItermImage(payload) => {
                let ctx = self.graphics_cursor();
                let out = self.graphics.handle_iterm(payload, ctx);
                if let Some((cols, rows)) = out.advance_cursor {
                    self.advance_after_image(ctx.col, cols, rows, ctx.screen_cols);
                }
            }
            Found::Cwd(url) => {
                if let Some(dir) = cwd_from_url(url) {
                    self.outbox.note(Note::Cwd(dir));
                }
            }
            Found::Mark(data) => self.mark(marks::parse_mark(data)),
            Found::CutMark(data) => self.mark(marks::parse_cut_mark(data)),
        }
    }

    fn mark(&mut self, mark: Option<marks::Mark>) {
        let Some(mark) = mark else {
            return;
        };
        // A prompt after a command in the other buffer, with the shell in front (not a shell under
        // tmux): the program that used it died there (a crash, `kill -9`) and left it on.
        if mark.kind == MarkKind::A
            && self.command_ran
            && self.mode().contains(TermMode::ALT_SCREEN)
            && (self.shell_in_front)()
        {
            let why = self.signaled.then(|| self.shell_line()).flatten();
            // Its kitty keys first: left on this buffer's stack, the next program to enter it
            // would read keys as CSI u.
            self.parser.advance(&mut self.term, marks::KEYS_OFF);
            self.parser.advance(&mut self.term, marks::ALT_SCREEN_OFF);
            if let Some(why) = why {
                self.parser
                    .advance(&mut self.term, format!("{why}\r\n").as_bytes());
            }
        }
        // As if the program had turned them off itself.
        if marks::mouse_left_on(mark.kind, *self.term.mode()) {
            self.parser.advance(&mut self.term, marks::MODES_OFF);
        }
        match mark.kind {
            MarkKind::C => self.command_ran = true,
            MarkKind::D => {
                self.signaled = mark
                    .exit
                    .is_some_and(|code| code > 128 && code != 130 && code != 141)
            }
            MarkKind::A => {
                let ran = std::mem::take(&mut self.command_ran);
                self.signaled = false;
                if marks::keys_left_on(*self.term.mode(), ran) {
                    self.parser.advance(&mut self.term, marks::KEYS_OFF);
                }
                // Left on, a light/dark switch would type its report at the shell's prompt.
                if ran && self.parser.scheme_notify() && !self.mode().contains(TermMode::ALT_SCREEN)
                {
                    self.parser
                        .advance(&mut self.term, marks::SCHEME_NOTIFY_OFF);
                }
                // A program that hid the cursor and died: the shell draws its prompt with it shown.
                let mode = self.mode();
                if ran
                    && !mode.contains(TermMode::SHOW_CURSOR)
                    && !mode.contains(TermMode::ALT_SCREEN)
                {
                    self.parser.advance(&mut self.term, marks::CURSOR_ON);
                }
            }
            _ => {}
        }
        match self.marks.on(&mark, &mut self.term, Instant::now()) {
            Some(Effect::Prompt) => self.outbox.note(Note::Prompt),
            Some(Effect::Ended(end)) => {
                self.outbox.note(Note::Ended(end));
                self.outbox.note(Note::Prompt);
            }
            None => {}
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    fn graphics_cursor(&self) -> crate::graphics::CursorCtx {
        use alacritty_terminal::grid::Dimensions as _;
        let grid = self.term.grid();
        let alt_screen = self.term.mode().contains(TermMode::ALT_SCREEN);
        let cursor = grid.cursor.point;
        let anchor_line = if alt_screen {
            i64::from(cursor.line.0)
        } else {
            self.scrolled as i64 + i64::from(cursor.line.0)
        };
        let sz = self.outbox.answers().size;
        crate::graphics::CursorCtx {
            alt_screen,
            anchor_line,
            col: cursor.column.0,
            screen_cols: grid.columns(),
            screen_rows: grid.screen_lines(),
            cell_px: (sz.cell_width.max(1), sz.cell_height.max(1)),
        }
    }

    /// Moves the cursor past a placed inline image (`C=0` in Kitty, or iTerm2 inline images) so
    /// subsequent output lands below/beside it without overlapping.
    fn advance_after_image(
        &mut self,
        start_col: usize,
        cols: usize,
        rows: usize,
        screen_cols: usize,
    ) {
        if rows > 1 {
            let down = "\n".repeat(rows - 1);
            self.advance(down.as_bytes());
        }
        let target_col = start_col.saturating_add(cols);
        if target_col >= screen_cols {
            self.advance(b"\r\n");
        } else {
            let seq = format!("\x1b[{}G", target_col + 1);
            self.advance(seq.as_bytes());
        }
    }

    /// The line the shell printed on reaping the program ("zsh: killed  htop"): the cursor's row,
    /// or the one above once the shell ended it.
    fn shell_line(&self) -> Option<String> {
        use alacritty_terminal::grid::Dimensions as _;
        use alacritty_terminal::index::{Column, Line};
        let grid = self.term.grid();
        let at = grid.cursor.point;
        let line = if at.column.0 == 0 {
            at.line - 1
        } else {
            at.line
        };
        if line < Line(0) {
            return None;
        }
        let row = &grid[line];
        let text: String = (0..grid.columns())
            .map(|c| &row[Column(c)])
            .filter(|cell| {
                !cell
                    .flags
                    .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER)
            })
            .map(|cell| cell.c)
            .filter(|&c| !marks::is_mark_char(c))
            .collect();
        let text = text.trim_end();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// The color scheme report (DSR 997): sent to `CSI ? 996 n`, and unasked on a change under mode 2031.
pub(crate) fn scheme_report(dark: bool) -> String {
    format!("\x1b[?997;{}n", if dark { 1 } else { 2 })
}

/// How a pane's shell starts.
pub(crate) struct Spawn {
    pub cwd: String,
    /// Where the shell starts when it isn't `cwd`: a split from a shell that `cd`ed.
    pub folder: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
    pub integration: bool,
}

/// alacritty's settings for a pane with `scrollback` lines of history. The kitty keyboard protocol
/// is for programs that turn it on; zsh and bash don't, so they get the keys as before.
pub(crate) fn term_config(
    scrollback: usize,
    cursor: crate::config::CursorStyle,
    blink: bool,
) -> Config {
    use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
    let shape = match cursor {
        crate::config::CursorStyle::Block => CursorShape::Block,
        crate::config::CursorStyle::Bar => CursorShape::Beam,
        crate::config::CursorStyle::Underline => CursorShape::Underline,
    };
    Config {
        scrolling_history: scrollback,
        kitty_keyboard: true,
        // Reads reach the listener only to be answered empty.
        osc52: alacritty_terminal::term::Osc52::CopyPaste,
        default_cursor_style: CursorStyle {
            shape,
            blinking: blink,
        },
        ..Config::default()
    }
}

pub(crate) struct Session {
    pub emu: Arc<FairMutex<Emu>>,
    pub outbox: Arc<Outbox>,
    pty: Arc<OnceLock<u32>>,
    core: Arc<Core>,
    rx: Mutex<Option<Receiver<Io>>>,
}

impl Session {
    /// The terminal, at a placeholder size until the pane is laid out and `spawn` starts the shell.
    pub fn new(core: Arc<Core>, config: Config) -> Session {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let pty = Arc::new(OnceLock::<u32>::new());
        let mut first = Emu::new(80, 24, config, outbox.clone());
        first.shell_in_front = {
            let (core, pty) = (core.clone(), pty.clone());
            Box::new(move || {
                pty.get()
                    .is_some_and(|&id| pty::pty_busy(&core, Some(vec![id])) == 0)
            })
        };
        let emu = Arc::new(FairMutex::new(first));
        Session {
            emu,
            outbox,
            pty,
            core,
            rx: Mutex::new(Some(rx)),
        }
    }

    /// Starts the shell; once only.
    pub fn spawn(&self, spawn: Spawn) {
        let Some(rx) = self.rx.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        let (core, weak, outbox, pty) = (
            self.core.clone(),
            Arc::downgrade(&self.emu),
            self.outbox.clone(),
            self.pty.clone(),
        );
        let started = std::thread::Builder::new()
            .name("terminal-io".into())
            .spawn(move || io_thread(core, spawn, weak, outbox, pty, rx));
        if let Err(e) = started {
            self.emu
                .lock()
                .feed(format!("\x1b[31m{e}\x1b[0m\r\n").as_bytes());
        }
    }

    pub fn pty(&self) -> Option<u32> {
        self.pty.get().copied()
    }

    pub fn write(&self, text: impl Into<String>) {
        self.outbox.write(text.into(), false);
    }

    /// Mouse reports in the default encoding: a char per byte, past 127 beyond column 95.
    pub fn write_binary(&self, data: String) {
        self.outbox.write(data, true);
    }

    pub fn resize_pty(&self, cols: u16, rows: u16, pixel_width: u16, pixel_height: u16) {
        if let Some(tx) = self
            .outbox
            .io
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(Io::Resize(cols, rows, pixel_width, pixel_height));
        }
    }

    /// What was written for a shell that never started.
    #[cfg(test)]
    pub fn written(&self) -> Vec<String> {
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        rx.iter()
            .flat_map(|rx| rx.try_iter())
            .filter_map(|io| match io {
                Io::Write(text, _) => Some(text),
                Io::Resize(..) => None,
            })
            .collect()
    }

    /// Resizes queued for a shell that never started.
    #[cfg(test)]
    pub fn resized(&self) -> Vec<(u16, u16)> {
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        rx.iter()
            .flat_map(|rx| rx.try_iter())
            .filter_map(|io| match io {
                Io::Resize(cols, rows, ..) => Some((cols, rows)),
                Io::Write(..) => None,
            })
            .collect()
    }

    /// The folder the shell is in now, asked of its process.
    pub fn cwd(&self) -> Option<String> {
        pty::pty_cwd(&self.core, self.pty()?)
    }

    /// Whether a command is running (one that killing the pane would stop).
    pub fn busy(&self) -> bool {
        self.pty()
            .is_some_and(|id| pty::pty_busy(&self.core, Some(vec![id])) > 0)
    }

    pub fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// Ends the shell and lets the threads go; the `Term` goes with the `Session`.
    pub fn close(&self) {
        self.outbox.closed.store(true, Ordering::Release);
        self.outbox
            .io
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.rx.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.outbox.signal.close();
        if let Some(id) = self.pty() {
            pty::pty_kill(&self.core, id);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

/// Hands the allocator's free pages back to the OS: a closed terminal's scrollback is thousands
/// of small rows, which malloc keeps for reuse, so the app's footprint stayed up after a close.
pub(crate) fn release_freed_memory() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: a null zone means every zone; it only returns free pages.
        unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: glibc's own; it only returns free memory.
        unsafe { malloc_trim(0) };
    }
}

/// Starts the shell, then sends it what's typed and its sizes, in order. Writes block while the
/// program isn't reading, so they're kept off the UI thread and the reader's.
fn io_thread(
    core: Arc<Core>,
    spawn: Spawn,
    emu: Weak<FairMutex<Emu>>,
    outbox: Arc<Outbox>,
    pty_id: Arc<OnceLock<u32>>,
    rx: Receiver<Io>,
) {
    let began = Instant::now();
    let output = {
        let emu = emu.clone();
        let outbox = outbox.clone();
        let pty_id = pty_id.clone();
        let core = core.clone();
        // Bytes handed over that core hasn't heard were parsed: the previous reads', since core
        // counts a read only after this returns.
        let mut unacked = 0usize;
        move |bytes: &[u8]| -> bool {
            let Some(emu) = emu.upgrade() else {
                return false;
            };
            if outbox.closed() {
                return false;
            }
            if unacked > 0
                && let Some(&id) = pty_id.get()
            {
                pty::pty_ack(&core, id, unacked);
                unacked = 0;
            }
            let deadline = {
                let mut e = emu.lock_unfair();
                e.feed(bytes);
                e.parser.sync_timeout().sync_timeout()
            };
            drop(emu);
            unacked += bytes.len();
            if deadline.is_some() {
                *outbox
                    .sync_deadline
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = deadline;
            }
            outbox.output.store(true, Ordering::Release);
            outbox.signal.notify();
            true
        }
    };
    let exit = {
        let outbox = outbox.clone();
        move |exit: Option<Exit>| {
            outbox.note(Note::Exited {
                exit,
                lived: began.elapsed(),
            })
        }
    };
    let spawned = pty::pty_spawn(
        &core,
        spawn.cwd,
        spawn.cols.max(2),
        spawn.rows.max(1),
        spawn.pixel_width,
        spawn.pixel_height,
        spawn.integration,
        spawn.folder.filter(|f| Path::new(f).is_dir()),
        output,
        exit,
    );
    let id = match spawned {
        Ok(s) => {
            let _ = pty_id.set(s.id);
            outbox.note(Note::Started {
                integrated: s.integrated,
            });
            s.id
        }
        Err(e) => {
            if let Some(emu) = emu.upgrade() {
                emu.lock()
                    .feed(format!("\x1b[31m{e}\x1b[0m\r\n").as_bytes());
            }
            outbox.note(Note::Failed);
            return;
        }
    };
    // Closed while it was starting.
    if outbox.closed() {
        pty::pty_kill(&core, id);
        return;
    }
    drop(emu);
    while let Ok(io) = rx.recv() {
        match io {
            Io::Write(mut data, binary) => {
                // What queued up behind a blocked write goes as one.
                while data.len() < MAX_OSC52_TEXT {
                    match rx.try_recv() {
                        Ok(Io::Write(more, b)) if b == binary => data.push_str(&more),
                        Ok(other) => {
                            let _ = pty::pty_write(&core, id, std::mem::take(&mut data), binary);
                            if let Io::Resize(c, r, pw, ph) = other {
                                let _ = pty::pty_resize(&core, id, c, r, pw, ph);
                            } else if let Io::Write(d, b) = other {
                                let _ = pty::pty_write(&core, id, d, b);
                            }
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if !data.is_empty()
                    && pty::pty_write(&core, id, data, binary).is_err()
                    && outbox.closed()
                {
                    return;
                }
            }
            Io::Resize(cols, rows, pw, ph) => {
                let _ = pty::pty_resize(&core, id, cols.max(2), rows.max(1), pw, ph);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        term_config(100, crate::config::CursorStyle::Block, false)
    }

    #[test]
    fn wakes_before_the_task_ran_fold_into_one_and_close_ends_the_wait() {
        let signal = Signal::default();
        signal.notify();
        signal.notify();
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut wait = signal.wait();
        assert_eq!(Pin::new(&mut wait).poll(&mut cx), Poll::Ready(true));
        let mut wait = signal.wait();
        assert_eq!(Pin::new(&mut wait).poll(&mut cx), Poll::Pending);
        signal.close();
        assert_eq!(Pin::new(&mut wait).poll(&mut cx), Poll::Ready(false));
    }

    /// A terminal `cols` by 8 with the shell in front, fed `bytes`.
    fn at_shell(cols: usize, bytes: &str) -> Emu {
        let mut emu = Emu::new(cols, 8, test_config(), Arc::new(Outbox::default()));
        emu.shell_in_front = Box::new(|| true);
        emu.feed(bytes.as_bytes());
        emu
    }

    /// Every row, the history's included, each wrapped line joined, blank ones left out.
    fn text(emu: &Emu) -> Vec<String> {
        use alacritty_terminal::index::{Column, Point};
        let term = &emu.term;
        let from = Point::new(term.topmost_line(), Column(0));
        let to = Point::new(term.bottommost_line(), term.last_column());
        marks::strip_marks(term.bounds_to_string(from, to))
            .lines()
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    #[test]
    fn placeholders_move_with_their_text_and_read_as_nothing() {
        use alacritty_terminal::grid::Dimensions as _;
        use alacritty_terminal::index::{Column, Line, Point};
        let found = |emu: &Emu| -> Vec<(i32, usize, usize, u32, u32)> {
            let term = &emu.term;
            (term.topmost_line().0..=term.bottommost_line().0)
                .flat_map(|l| {
                    crate::placeholder::runs(&term.grid()[Line(l)], term.columns())
                        .into_iter()
                        .map(move |r| (l, r.col, r.len, r.image_row, r.image_col))
                })
                .collect()
        };
        // Two rows of four cells beside text, each cell saying its row and column.
        let marks = ['\u{305}', '\u{30d}', '\u{30e}', '\u{310}'];
        let row = |r: usize| -> String {
            let cells: String = (0..4)
                .map(|c| format!("\u{10eeee}{}{}", marks[r], marks[c]))
                .collect();
            format!("| \x1b[38;5;9m{cells}\x1b[39m name\r\n")
        };
        let mut emu = at_shell(40, &format!("{}{}", row(0), row(1)));
        assert_eq!(found(&emu), [(0, 2, 4, 0, 0), (1, 2, 4, 1, 0)]);
        assert_eq!(text(&emu), ["|  name", "|  name"]);
        let term = &emu.term;
        let all = term.bounds_to_string(
            Point::new(Line(0), Column(0)),
            Point::new(Line(1), term.last_column()),
        );
        assert!(!marks::strip_marks(all).contains(['\u{10eeee}', '\u{305}']));

        // Scrolled into the history, they're where their text went.
        emu.feed("x\r\n".repeat(8).as_bytes());
        assert_eq!(found(&emu), [(-3, 2, 4, 0, 0), (-2, 2, 4, 1, 0)]);
        // Reflowed narrower, each row wraps and keeps showing its own part.
        emu.resize(4, 8);
        let parts: Vec<_> = found(&emu)
            .into_iter()
            .map(|(_, col, len, r, c)| (col, len, r, c))
            .collect();
        assert_eq!(
            parts,
            [(2, 2, 0, 0), (0, 2, 0, 2), (2, 2, 1, 0), (0, 2, 1, 2)]
        );
        // Written over, they're gone.
        let mut emu = at_shell(40, &format!("{}\x1b[1;4Hxy", row(0)));
        assert_eq!(found(&emu), [(0, 2, 1, 0, 0), (0, 5, 1, 0, 3)]);
        emu.feed(b"\x1b[2J");
        assert!(found(&emu).iter().all(|r| r.0 < 0));
    }

    #[test]
    fn a_prompt_keeps_its_rows_so_the_shell_redraws_over_it_and_nothing_else() {
        let prompt = format!("{}$", "p".repeat(50));
        let mut emu = at_shell(40, &format!("echo two\r\ntwo\r\n\x1b]133;A\x07{prompt} "));
        // zsh after SIGWINCH: up the one row its prompt took, clear, draw.
        emu.resize(120, 8);
        emu.feed(format!("\r\r\x1b[A\x1b[J\x1b]133;A\x07{prompt} ").as_bytes());
        assert_eq!(text(&emu), ["echo two", "two", &prompt]);
    }

    #[test]
    fn widths_the_shell_never_heard_of_leave_the_prompt_as_it_drew_it() {
        // A wide character straddles the 20th column.
        let prompt = format!("{}界{}$", "p".repeat(19), "q".repeat(30));
        let mut emu = at_shell(40, &format!("out\r\n\x1b]133;A\x07{prompt} typed"));
        let before = (text(&emu), emu.term.grid().cursor.point);
        for cols in [120, 20, 7, 40] {
            emu.resize(cols, 8);
        }
        assert_eq!((text(&emu), emu.term.grid().cursor.point), before);
    }

    #[test]
    fn narrowing_keeps_on_screen_what_has_room_there_and_no_more() {
        let first = "a".repeat(30);
        // Rows that split above the prompt stay on a screen with room below.
        let mut emu = at_shell(40, &format!("{first}\r\n\x1b]133;A\x07$ "));
        emu.resize(20, 8);
        assert_eq!(emu.term.history_size(), 0);
        assert_eq!(text(&emu), [first.as_str(), "$"]);
        // What a ⌃L sent to the history stays there.
        let mut emu = at_shell(40, &format!("{first}\r\n\x1b[H\x1b[2J\x1b]133;A\x07$ "));
        let history = emu.term.history_size();
        emu.resize(20, 8);
        assert_eq!(emu.term.grid().cursor.point.line.0, 0);
        assert!(emu.term.history_size() >= history);
    }

    #[test]
    fn what_a_shell_will_not_draw_again_reflows() {
        let long = "x".repeat(50);
        let marked = |options: &str| format!("\x1b]133;A{options}\x07{long}");
        for bytes in [
            long.clone(),
            marked(";redraw=0"),
            format!("{}\x1b]133;C\x07", marked("")),
        ] {
            let mut emu = at_shell(40, &bytes);
            emu.resize(20, 8);
            assert_eq!(text(&emu), [long.as_str()], "{bytes:?}");
        }
        // A command running without marks.
        let mut emu = at_shell(40, &marked(""));
        emu.shell_in_front = Box::new(|| false);
        emu.resize(20, 8);
        assert_eq!(text(&emu), [long.as_str()]);
        // bash draws only the line it types on: the prompt's lines above it reflow.
        let mut emu = at_shell(40, &format!("{}\r\n> ", marked(";redraw=last")));
        emu.resize(20, 8);
        assert_eq!(text(&emu), [long.as_str(), ">"]);
    }

    #[test]
    fn xtversion_names_the_app_and_marks_land_between_the_bytes() {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap() = Some(tx);
        let mut emu = Emu::new(20, 5, test_config(), outbox.clone());
        emu.feed(b"\x1b[>q\x1b]133;A\x07$ ls\r\n\x1b]133;C;cmdline=ls\x07a\r\n\x1b]133;D;0\x07");
        let Ok(Io::Write(reply, false)) = rx.try_recv() else {
            panic!()
        };
        assert_eq!(reply, "\x1bP>|GitViber\x1b\\");
        let notes = outbox.take_notes();
        assert!(
            matches!(&notes[..], [Note::Prompt, Note::Ended(e), Note::Prompt] if e.exit == Some(0))
        );
        assert_eq!(emu.marks.last_output(&emu.term).as_deref(), Some("a"));
    }

    fn writes(rx: &Receiver<Io>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|io| match io {
                Io::Write(text, _) => Some(text),
                Io::Resize(..) => None,
            })
            .collect()
    }

    /// The probe's answer goes out before alacritty's DA1 reply: one after it counts as none.
    #[test]
    fn the_status_probe_is_answered_before_the_da1_after_it_and_reports_are_noted() {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap() = Some(tx);
        let mut emu = Emu::new(20, 5, test_config(), outbox.clone());
        emu.feed(b"\x1b[>0q\x1b]7501;?\x1b\\\x1b[c");
        let w = writes(&rx);
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(w[1], "\x1b]7501;?\x1b\\");
        assert!(w[2].starts_with("\x1b[?"), "{w:?}");
        emu.feed(b"\x1b]7501;state=blocked:app=claude-code:kind=question\x07");
        emu.feed(b"\x1b]7501;state=working:app=claude-code:id=1\x07");
        let notes = outbox.take_notes();
        assert!(
            matches!(
                &notes[..],
                [Note::Status(crate::agent::AgentState::Waiting)]
            ),
            "{notes:?}"
        );
    }

    #[test]
    fn the_color_scheme_query_is_answered_from_the_background() {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap() = Some(tx);
        let mut emu = Emu::new(20, 5, test_config(), outbox.clone());
        emu.feed(b"\x1b[?996n");
        outbox.set_answers(|a| {
            a.background = Rgb {
                r: 250,
                g: 250,
                b: 248,
            }
        });
        emu.feed(b"\x1b[?996n");
        assert_eq!(writes(&rx), ["\x1b[?997;1n", "\x1b[?997;2n"]);
    }

    #[test]
    fn a_prompt_turns_off_the_mouse_a_dead_program_left_on() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"\x1b[?1002h\x1b[?1006h");
        assert!(emu.mode().intersects(TermMode::MOUSE_MODE));
        emu.feed(b"\x1b]133;A\x07");
        assert!(
            !emu.mode()
                .intersects(TermMode::MOUSE_MODE | TermMode::SGR_MOUSE)
        );
    }

    /// A program that died with the kitty keys and focus reports on (kill -9, a crash) leaves a
    /// shell that can't read ⌃C and types [I and [O; its prompt turns them off. A shell's own,
    /// on while it draws its prompt again, stay.
    #[test]
    fn a_prompt_after_a_command_turns_off_the_keys_it_left_on() {
        let keys = TermMode::KITTY_KEYBOARD_PROTOCOL | TermMode::FOCUS_IN_OUT;
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"\x1b]133;A\x07$ \x1b]133;C\x07");
        emu.feed(b"\x1b[>1u\x1b[>11u\x1b[?1004h");
        assert!(emu.mode().contains(TermMode::REPORT_EVENT_TYPES));
        emu.feed(b"\x1b]133;D;137\x07\x1b]133;A\x07$ ");
        assert!(!emu.mode().intersects(keys), "{:?}", emu.mode());
        // Nothing left pushed to come back.
        emu.feed(b"\x1b[<u");
        assert!(!emu.mode().intersects(keys));
        emu.feed(b"\x1b[=5u\x1b[?1004h\x1b]133;A\x07$ ");
        assert!(
            emu.mode()
                .contains(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::FOCUS_IN_OUT)
        );
        // Inside a full-screen program, its own.
        emu.feed(b"\x1b]133;C\x07\x1b[?1049h\x1b[>1u\x1b]133;A\x07");
        assert!(emu.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    }

    /// Killed in the other buffer with the mouse on and the cursor hidden: with the shell in front
    /// its prompt is back in the history's buffer, the cursor shown, the mouse off. Under tmux (the
    /// shell not in front) the buffer is tmux's own.
    #[test]
    fn a_prompt_after_a_program_died_full_screen_puts_the_terminal_back() {
        let crashed = b"\x1b]133;A\x07$ \x1b]133;C\x07\x1b[?1049h\x1b[?1003h\x1b[?1006h\x1b[?25l";
        let left = TermMode::ALT_SCREEN | TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(crashed);
        emu.feed(b"\x1b]133;A\x07$ ");
        assert!(emu.mode().contains(left));
        assert!(!emu.mode().contains(TermMode::SHOW_CURSOR));

        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.shell_in_front = Box::new(|| true);
        emu.feed(crashed);
        emu.feed(b"\x1b]133;A\x07$ ");
        assert!(
            !emu.mode().intersects(left | TermMode::MOUSE_MODE),
            "{:?}",
            emu.mode()
        );
        assert!(emu.mode().contains(TermMode::SHOW_CURSOR));
        // The new prompt is drawn in the history's buffer, on the row the program started from.
        let row: String = (0..3)
            .map(|c| {
                emu.term.grid()[alacritty_terminal::index::Line(0)]
                    [alacritty_terminal::index::Column(c)]
                .c
            })
            .collect();
        assert_eq!(row, "$ $");
    }

    fn row_text(emu: &Emu, line: i32) -> String {
        use alacritty_terminal::grid::Dimensions as _;
        let row = &emu.term.grid()[alacritty_terminal::index::Line(line)];
        (0..emu.term.grid().columns())
            .map(|c| row[alacritty_terminal::index::Column(c)].c)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    /// Killed full screen with the kitty keys pushed: the next program in that buffer that doesn't
    /// use them (less, htop) still reads Esc and ⌃C as plain keys.
    #[test]
    fn a_program_killed_full_screen_leaves_no_keys_to_the_next_one() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.shell_in_front = Box::new(|| true);
        emu.feed(b"\x1b]133;A\x07$ \x1b]133;C\x07\x1b[?1049h\x1b[>1u");
        emu.feed(b"\x1b]133;D;137\x07\x1b]133;A\x07$ \x1b]133;C\x07\x1b[?1049h");
        assert!(
            !emu.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL),
            "{:?}",
            emu.mode()
        );
    }

    /// The shell's word on why the program ended, printed in the other buffer, stays in view.
    /// Nothing is carried over for a program that ended on ⌃C, which the shell doesn't report.
    #[test]
    fn the_shells_crash_line_survives_the_way_back_from_full_screen() {
        for (code, kept) in [(137, true), (130, false)] {
            let outbox = Arc::new(Outbox::default());
            let mut emu = Emu::new(30, 6, test_config(), outbox);
            emu.shell_in_front = Box::new(|| true);
            emu.feed(b"\x1b]133;A\x07$ htop\r\n\x1b]133;C\x07\x1b[?1049h\x1b[3;1Hprogram row");
            emu.feed(b"\r\nzsh: killed     htop\r\n");
            emu.feed(format!("\x1b]133;D;{code}\x07\x1b]133;A\x07$ ").as_bytes());
            assert!(!emu.mode().contains(TermMode::ALT_SCREEN));
            let rows: Vec<String> = (0..3).map(|l| row_text(&emu, l)).collect();
            if kept {
                assert_eq!(rows, ["$ htop", "zsh: killed     htop", "$"]);
            } else {
                assert_eq!(rows, ["$ htop", "$", ""]);
            }
        }
    }

    /// A program that asked for color scheme reports and died leaves the shell's prompt without
    /// them; a prompt drawn again without a command keeps the shell's own.
    #[test]
    fn a_prompt_after_a_command_turns_off_scheme_reports() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"\x1b[?2031h\x1b]133;A\x07$ ");
        assert!(emu.parser.scheme_notify());
        emu.feed(b"\x1b]133;C\x07\x1b[?2031h\x1b]133;D;139\x07\x1b]133;A\x07$ ");
        assert!(!emu.parser.scheme_notify());
    }

    /// A prompt that isn't after a command (a redraw) leaves a shell's own hidden cursor alone.
    #[test]
    fn the_cursor_comes_back_only_at_a_prompt_after_a_command() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"\x1b[?25l\x1b]133;A\x07");
        assert!(!emu.mode().contains(TermMode::SHOW_CURSOR));
        emu.feed(b"$ \x1b]133;C\x07\x1b[?25l\x1b]133;D;137\x07\x1b]133;A\x07");
        assert!(emu.mode().contains(TermMode::SHOW_CURSOR));
    }

    #[test]
    fn a_synchronized_frame_shows_once_it_ends() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"\x1b[?2026hframe");
        assert!(emu.parser.sync_timeout().sync_timeout().is_some());
        assert_eq!(
            emu.term.grid()[alacritty_terminal::index::Line(0)]
                [alacritty_terminal::index::Column(0)]
            .c,
            ' '
        );
        emu.feed(b" one\x1b[?2026l");
        assert!(emu.parser.sync_timeout().sync_timeout().is_none());
        assert_eq!(
            emu.term.grid()[alacritty_terminal::index::Line(0)]
                [alacritty_terminal::index::Column(0)]
            .c,
            'f'
        );
    }

    #[test]
    fn an_endless_osc_is_cut_and_the_screen_goes_on_after_it() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"\x1b]52;c;");
        for _ in 0..3 {
            emu.feed(&vec![b'A'; 1 << 20]);
        }
        emu.feed(b"\x07ok");
        let row: String = (0..2)
            .map(|c| {
                emu.term.grid()[alacritty_terminal::index::Line(0)]
                    [alacritty_terminal::index::Column(c)]
                .c
            })
            .collect();
        assert_eq!(row, "ok");
    }

    /// A mark past what the scanner keeps is cut, not dropped: the command still ends, named, so
    /// its time and notification come.
    #[test]
    fn a_command_line_of_any_size_or_content_from_either_shell() {
        let outbox = Arc::new(Outbox::default());
        let mut emu = Emu::new(20, 5, test_config(), outbox.clone());
        let marks = [
            format!("C;cmdline_url={}", "%41".repeat(100_000)),
            format!("C;cmdline={}", "ş".repeat(5000)),
            "C;cmdline_url=%ZZ".into(),
            "C;cmdline=a;cmdline_url=b%20c".into(),
        ];
        for m in &marks {
            emu.feed(
                format!("\x1b]133;A\x07$ x\r\n\x1b]133;{m}\x07out\r\n\x1b]133;D;0\x07").as_bytes(),
            );
        }
        let ends: Vec<Option<String>> = outbox
            .take_notes()
            .into_iter()
            .filter_map(|n| match n {
                Note::Ended(e) if e.exit == Some(0) => Some(e.command),
                _ => None,
            })
            .collect();
        assert_eq!(
            ends,
            [
                Some(format!("{}…", "A".repeat(79))),
                Some(format!("{}…", "ş".repeat(79))),
                None,
                Some("a;cmdline_url=b%20c".into()),
            ]
        );
        assert_eq!(emu.marks.last_output(&emu.term).as_deref(), Some("out"));
    }

    /// OSC 52 copies text whichever clipboard it names; a read (`?`) is answered empty, at once:
    /// what the user copied elsewhere isn't the program's.
    #[test]
    fn osc_52_copies_text_and_answers_a_read_empty() {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap() = Some(tx);
        let mut emu = Emu::new(20, 5, test_config(), outbox.clone());
        let copied = |emu: &mut Emu, osc: &str| {
            emu.feed(format!("\x1b]52;{osc}\x07").as_bytes());
            outbox
                .take_notes()
                .into_iter()
                .filter_map(|n| match n {
                    Note::Copy(text) => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(copied(&mut emu, "c;aMOpbGxvIOKchQo="), ["héllo ✅\n"]);
        assert_eq!(copied(&mut emu, ";dG11eA=="), ["tmux"]);
        assert_eq!(copied(&mut emu, "s;c2Vs"), ["sel"]);
        for nothing in ["c;?", "c;", "c", "c;not base64!", "c;//4="] {
            assert!(copied(&mut emu, nothing).is_empty(), "{nothing}");
        }
        assert_eq!(writes(&rx), ["\x1b]52;c;\x07"]);
    }

    fn screen(emu: &Emu) -> String {
        use alacritty_terminal::grid::Dimensions as _;
        use alacritty_terminal::index::{Column, Line};
        let grid = emu.term.grid();
        (0..grid.screen_lines() as i32)
            .map(|l| {
                let row: String = (0..grid.columns())
                    .map(|c| grid[Line(l)][Column(c)].c)
                    .collect();
                row.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// alacritty 0.26 panicked at the 4097th push, on core's reader thread: no more output was
    /// read, so the pane froze with its shell blocked on a full PTY.
    #[test]
    fn a_shell_pushing_the_kitty_keys_ten_thousand_times_keeps_its_pane() {
        // SAFETY: nextest gives each test its own process; nothing else reads it meanwhile.
        unsafe { std::env::set_var("SHELL", "/bin/sh") };
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let session = Session::new(core, test_config());
        session.spawn(Spawn {
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            folder: None,
            cols: 60,
            rows: 8,
            pixel_width: 480,
            pixel_height: 128,
            integration: false,
        });
        session.write(
            "echo kept-$((2*3)); i=0; while [ $i -lt 10000 ]; do printf '\\033[>1u'; i=$((i+1)); done; echo done-$((6*7))\r",
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while !screen(&session.emu.lock()).contains("done-42") {
            assert!(Instant::now() < deadline, "{}", screen(&session.emu.lock()));
            std::thread::sleep(Duration::from_millis(20));
        }
        // Not by starting over (or_reset): what was on the screen before the pushes stays.
        assert!(screen(&session.emu.lock()).contains("kept-6"));
        assert!(
            session
                .emu
                .lock()
                .mode()
                .contains(TermMode::DISAMBIGUATE_ESC_CODES)
        );
        session.close();
    }

    #[test]
    fn a_panic_in_the_emulator_starts_the_terminal_over() {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap() = Some(tx);
        let mut emu = Emu::new(20, 5, test_config(), outbox);
        emu.feed(b"before\x1b[?1049h\x1b[?2026hframe");
        emu.or_reset(|_| panic!("an emulator bug"));
        assert!(emu.parser.sync_timeout().sync_timeout().is_none());
        assert!(!emu.mode().contains(TermMode::ALT_SCREEN));
        emu.feed(b"after");
        assert_eq!(screen(&emu), "after\n\n\n\n");
        emu.feed(b"\x1b[?2031$p");
        assert!(writes(&rx).iter().any(|r| r == "\x1b[?2031;2$y"));
    }

    #[test]
    fn synchronized_images_follow_cursor_moves_before_the_prompt() {
        let mut emu = Emu::new(80, 24, test_config(), Arc::new(Outbox::default()));
        emu.feed(b"\x1b[21;3Hprompt\x1b[?2026h\x1b[5;3H");
        emu.feed(b"\x1b_Ga=T,f=24,s=1,v=1,i=5,c=4,r=2,C=1,q=2;AAAA\x1b\\");
        assert!(emu.graphics.placements().is_empty());
        emu.feed(b"\x1b[9;7H\x1b_Ga=p,i=5,c=4,r=2,C=1,q=2;\x1b\\\x1b[21;3H\x1b[?20");
        emu.feed(b"26l");
        let positions: Vec<_> = emu
            .graphics
            .placements()
            .iter()
            .map(|p| (p.anchor_line, p.col))
            .collect();
        assert_eq!(positions, [(4, 2), (8, 6)]);
        assert_eq!(emu.term.grid().cursor.point.line.0, 20);
    }

    #[test]
    fn scrolling_a_preview_replaces_it_without_covering_the_prompt() {
        let mut emu = Emu::new(80, 24, test_config(), Arc::new(Outbox::default()));
        emu.feed(b"\x1b[21;3Hprompt\x1b[?2026h\x1b[12;3H");
        emu.feed(b"\x1b_Ga=T,f=24,s=1,v=1,i=5,c=43,r=9,C=1,q=2;AAAA\x1b\\");
        emu.feed(b"\x1b[21;3H\x1b[?2026l");
        for row in [9, 6, 3, 6] {
            emu.feed(format!("\x1b[?2026h\x1b[{row};3H").as_bytes());
            emu.feed(b"\x1b_Ga=d,d=i,i=5,q=2;\x1b\\");
            emu.feed(b"\x1b_Ga=p,i=5,c=43,r=9,C=1,q=2;\x1b\\");
            emu.feed(b"\x1b[21;3H\x1b[?2026l");
            let placements = emu.graphics.placements();
            assert_eq!(placements.len(), 1);
            assert_eq!(placements[0].anchor_line, row - 1);
            assert_eq!(emu.term.grid().cursor.point.line.0, 20);
        }
        emu.feed(b"\x1b[?2026h\x1b_Ga=d,d=I,i=5,q=2;\x1b\\\x1b[?2026l");
        assert!(emu.graphics.placements().is_empty());
    }

    #[test]
    fn image_frame_timeout_keeps_scroll_and_clear_in_order() {
        let mut emu = Emu::new(40, 5, test_config(), Arc::new(Outbox::default()));
        emu.feed(b"old\x1b[?2026h\x1b[2J\x1b[5;1H\r\n\x1b[3;2H");
        emu.feed(b"\x1b_Ga=T,f=24,s=1,v=1,i=5,c=4,r=2,C=1,q=2;AAAA\x1b\\");
        emu.feed(b"\x1b[5;1H\r\nprompt");
        emu.stop_sync();
        assert!(emu.image_frame.is_none());
        assert!(emu.parser.sync_timeout().sync_timeout().is_none());
        // ED 2 pushes "old" into history, followed by one linefeed on either side of the image.
        assert_eq!(emu.scrolled, 3);
        let image = &emu.graphics.placements()[0];
        assert_eq!(image.anchor_line - emu.scrolled as i64, 1);
        assert!(screen(&emu).contains("prompt"));
    }

    #[test]
    fn kitty_graphics_and_cell_size_queries_answer_in_order_and_track_screens() {
        let outbox = Arc::new(Outbox::default());
        let (tx, rx) = channel();
        *outbox.io.lock().unwrap() = Some(tx);
        outbox.set_answers(|a| {
            a.size.cell_width = 18;
            a.size.cell_height = 36;
        });
        let mut emu = Emu::new(40, 10, test_config(), outbox.clone());
        // CSI 16 t + Kitty graphics probe
        emu.feed(b"\x1b[16t\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
        assert_eq!(writes(&rx), ["\x1b[6;36;18t", "\x1b_Gi=31;OK\x1b\\"]);

        // Place an image on alt screen (as Codex sidebar does), then clear and leave alt screen.
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 255, 0, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &png);
        let alt_cmd =
            format!("\x1b[?1049h\x1b[3;5H\x1b_Ga=T,t=d,f=100,i=5,c=4,r=2,C=1,q=2;{b64}\x1b\\");
        emu.feed(alt_cmd.as_bytes());
        assert_eq!(emu.graphics.placements().len(), 1);
        let p = &emu.graphics.placements()[0];
        assert!(p.alt_screen);
        assert_eq!((p.anchor_line, p.col, p.cols, p.rows), (2, 4, 4, 2));

        // Leaving alt screen clears alt-screen placements cleanly.
        emu.feed(b"\x1b[?1049l");
        assert!(emu.graphics.placements().is_empty());
        assert!(!emu.graphics.take_retired().is_empty());
    }
}
