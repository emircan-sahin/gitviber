//! One terminal pane: its session, keys, text input, mouse, selection, find and cursor blink.
//! Painting is `element::TerminalElement`'s.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Boundary;
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::search::RegexSearch;
use gitviber_core::clipboard::{Clip, Paste};
use gitviber_core::{Core, api::app as pty};
use gpui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, Entity, EntityInputHandler, EventEmitter,
    ExternalPaths, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    PinchEvent, Pixels, Point, PromptLevel, Render, ScrollDelta, ScrollWheelEvent, Size,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UTF16Selection, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::menu::ContextMenuExt as _;

use crate::config::{OptionAsMeta, TerminalConfig, TerminalTheme, to_rgb};
use crate::element::{RowCache, TerminalElement};
use crate::find::{self, FindOptions};
use crate::input::{self, GridSize, plan_fit};
use crate::keys;
use crate::layout::PaneId;
use crate::marks::{CommandEnd, end_title, strip_marks};
use crate::mouse::{self, Button, Kind, Mods};
use crate::session::{Emu, Note, Session, Signal, Spawn, term_config};
use crate::{
    Copy, CopyLastOutput, Paste as PasteAction, ScrollPageDown, ScrollPageUp, ScrollToBottom,
    ScrollToTop, SelectAll, SelectLastOutput,
};
use gitviber_ui::actions::terminal::{
    Clear as ClearTerminal, Hints as ShowHints, NextCommand, PrevCommand,
};

mod linking;
pub(crate) use linking::{LinkCtx, primary};

/// How long a pane's size holds still before its program hears of it: a divider drag changes the
/// rows each frame, and Claude Code redrew on each SIGWINCH, leaving copies of its screen in the
/// history.
const PTY_RESIZE_WAIT: Duration = Duration::from_millis(50);
/// Columns held back from a long history come due after this.
const HOLD_COLS: Duration = Duration::from_millis(100);
const BLINK: Duration = Duration::from_millis(530);
/// Blinking stops after this long without keys or output, so an idle pane wakes nothing.
const BLINK_IDLE: Duration = Duration::from_secs(30);
/// A shell gone sooner (a broken rc file) leaves its pane up to be read.
const QUICK_EXIT: Duration = Duration::from_secs(1);
/// How long a command waits for the first prompt: past it, typing ahead is no worse.
const RUN_WAIT: Duration = Duration::from_secs(5);
/// The copy key in the kitty protocol: ⌘C (super is 8, so 9) on a Mac, Ctrl+Shift+C elsewhere.
const COPY_KEY: &str = if cfg!(target_os = "macos") {
    "\x1b[99;9u"
} else {
    "\x1b[99;6u"
};
/// How often a pane without the keys redraws while output streams: about 30 frames a second.
const BACKGROUND_FRAME: Duration = Duration::from_millis(33);

/// The wait for the next tick of one clock all background panes share: apart, each pane's frame
/// fell in a window frame of its own, and N streaming panes redrew the window N times as often.
fn until_background_frame(now: Instant) -> Duration {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let epoch = *EPOCH.get_or_init(|| now);
    let frame = BACKGROUND_FRAME.as_nanos();
    let into = now.saturating_duration_since(epoch).as_nanos() % frame;
    Duration::from_nanos((frame - into) as u64)
}
/// Find refreshes its matches at most this often while output arrives.
const FIND_REFRESH: Duration = Duration::from_millis(250);
/// Pinch zoom per font step.
const PINCH_STEP: f32 = 0.08;

/// How far up a view `frac` of a row short of its offset draws the rows: whole device pixels, so
/// no edge blurs.
pub(crate) fn row_shift(frac: f32, cell_h: Pixels, scale: f32) -> Pixels {
    px((frac * f32::from(cell_h) * scale).round() / scale)
}

/// The pane's padding: the left one holds the command marks.
pub(crate) const PAD_LEFT: f32 = 12.;
pub(crate) const PAD_TOP: f32 = 12.;
pub(crate) const PAD_RIGHT: f32 = 12.;
pub(crate) const PAD_BOTTOM: f32 = 12.;

#[derive(Clone, Debug, PartialEq)]
pub enum PaneEvent {
    TitleChanged,
    /// The shell ended. `quick`: within a second of starting, and its pane stays up to be read.
    Exited {
        quick: bool,
    },
    /// The pane took the keys.
    Focused,
    Bell,
    /// A marked command ended: where long-command notifications hook in.
    CommandEnded(CommandEnd),
    /// The shell prompted: a `cd` has settled, and an agent that ran there is gone.
    Prompt,
    /// A program's notification escape (OSC 9, 777, 99): Claude Code's, Codex's.
    Attention(crate::agent::Note),
    /// The state the program in it reported (OSC 7501).
    AgentStatus(crate::agent::AgentState),
    /// A pinch over it asked the font a step bigger (1) or smaller (-1).
    FontStep(i32),
    /// ⌘-click on a link, or its hint typed.
    OpenLink(crate::links::Target),
    /// The first output since the session save last took the pane's history (`take_dirty`).
    Output,
    /// A link's text went to the clipboard (Shift on its hint).
    Copied(String),
    FindChanged,
}

/// Where the grid is on screen, from the last prepaint.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    pub bounds: Bounds<Pixels>,
    pub origin: Point<Pixels>,
    pub cell: Size<Pixels>,
    /// Cell size in device pixels (for `TIOCGWINSZ`, `CSI 14 t`, `CSI 16 t`, and inline images).
    pub cell_px: (u16, u16),
    pub cols: usize,
    pub rows: usize,
}

enum Drag {
    /// The program reads the mouse: the press went to it, so does the rest.
    Report {
        button: Button,
        last: (usize, usize),
    },
    Select {
        ty: SelectionType,
        anchor: (GridPoint, Side),
        moved: bool,
    },
}

/// What find shows for the pane it searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindResult {
    /// 1-based; 0 when none is current.
    pub index: usize,
    pub total: usize,
    /// More matched than are marked.
    pub more: bool,
}

pub(crate) struct FindState {
    query: String,
    options: FindOptions,
    regex: RegexSearch,
    pub window: find::Window,
    /// In `window.matches`.
    pub current: Option<usize>,
    /// `Emu::scrolled` when they were found: their points have moved up by what scrolled since.
    pub scanned_at: u64,
    /// Bumped by a new query or a step, so a refresh found for an older one is dropped.
    generation: u64,
}

/// `p` moved up by `rows` scrolled.
pub(crate) fn shifted(p: GridPoint, rows: u64) -> GridPoint {
    GridPoint::new(
        Line(p.line.0.saturating_sub(rows.min(i32::MAX as u64) as i32)),
        p.column,
    )
}

pub struct TerminalPane {
    pub(crate) id: PaneId,
    pub(crate) session: Session,
    focus: FocusHandle,
    pub(crate) config: TerminalConfig,
    pub(crate) theme: TerminalTheme,
    /// Where it opened, which decides the worktree it belongs to; `dir` is where its shell went.
    cwd: PathBuf,
    dir: PathBuf,
    folder: Option<PathBuf>,
    title: Option<String>,
    started: bool,
    exited: bool,
    integrated: bool,
    /// Typed into the shell at its first prompt.
    pub(crate) run: Option<String>,
    pub(crate) metrics: Option<Metrics>,
    size: GridSize,
    proposed: Option<GridSize>,
    pty_size: Option<GridSize>,
    holding: bool,
    hold_task: Option<Task<()>>,
    resize_task: Option<Task<()>>,
    pub(crate) ime: Option<String>,
    drag: Option<Drag>,
    wheel_pending: f32,
    /// How far short of `display_offset` a swipe left the scrollback, in rows (`0..1`): the view
    /// is drawn that much higher. Zero at the bottom and on the alternate screen.
    pub(crate) scroll_frac: f32,
    pinch: f32,
    last_hover_cell: Option<(usize, usize)>,
    pub(crate) focused: bool,
    window_active: bool,
    /// The focus its program last heard of (or would have, with 1004 off).
    focus_reported: bool,
    pub(crate) blink_visible: bool,
    blink_task: Option<Task<()>>,
    active_at: Instant,
    /// Typed or pasted into: a launch's terminal in the home folder is replaced only while not.
    used: bool,
    pub(crate) find: Option<FindState>,
    find_task: Option<Task<()>>,
    pub(crate) cache: Rc<RefCell<RowCache>>,
    pub(crate) hovered_mark: Option<(u32, Bounds<Pixels>)>,
    pub(crate) dim: f32,
    links: Option<Rc<LinkCtx>>,
    pub(crate) hover: Option<linking::Hover>,
    hover_ask: Option<u64>,
    link_task: Option<Task<()>>,
    link_pos: Option<Point<Pixels>>,
    link_primary: bool,
    link_preview: Entity<gitviber_files::HoverPreview>,
    pub(crate) hints: Option<linking::HintsShown>,
    hint_task: Option<Task<()>>,
    /// Output (or a resize) since the session save last took its history, and when it last came.
    dirty: bool,
    pub(crate) last_output: Instant,
    _wake: Task<()>,
    /// Ends a background pane's wait for its frame: it's looked at now.
    looked: Arc<Signal>,
    sync_task: Option<Task<()>>,
    run_task: Option<Task<()>>,
    bound_window: gpui::WindowId,
    window_subs: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
    _live: gitviber_ui::memory::Live,
}

impl EventEmitter<PaneEvent> for TerminalPane {}

impl Focusable for TerminalPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// NX_DEVICELALTKEYMASK, NX_DEVICERALTKEYMASK.
const LEFT_OPTION: u64 = 0x20;
const RIGHT_OPTION: u64 = 0x40;

#[cfg(target_os = "macos")]
fn option_down(side: u64) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceFlagsState(state: i32) -> u64;
    }
    // kCGEventSourceStateHIDSystemState.
    // SAFETY: a pure query of the current modifier flags.
    unsafe { CGEventSourceFlagsState(1) & side != 0 }
}

#[cfg(not(target_os = "macos"))]
fn option_down(_: u64) -> bool {
    false
}

impl TerminalPane {
    /// A pane whose shell starts in `folder` (or `cwd`) once it's laid out; `run` is typed at its
    /// first prompt.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: PaneId,
        core: Arc<Core>,
        cwd: PathBuf,
        folder: Option<PathBuf>,
        run: Option<String>,
        config: TerminalConfig,
        theme: TerminalTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = Session::new(
            core,
            term_config(config.scrollback, config.cursor, config.cursor_blink),
        );
        let looked = Arc::new(Signal::default());
        let wake = Self::spawn_wake(session.outbox.clone(), looked.clone(), window, cx);
        let focus = cx.focus_handle();
        let subscriptions = vec![cx.on_release(|this: &mut Self, cx| this.drop_graphics(cx))];
        let mut pane = TerminalPane {
            id,
            session,
            focus,
            dir: folder.clone().unwrap_or_else(|| cwd.clone()),
            cwd,
            folder,
            title: None,
            started: false,
            exited: false,
            integrated: false,
            run,
            metrics: None,
            size: GridSize { cols: 80, rows: 24 },
            proposed: None,
            pty_size: None,
            holding: false,
            hold_task: None,
            resize_task: None,
            ime: None,
            drag: None,
            wheel_pending: 0.,
            scroll_frac: 0.,
            pinch: 0.,
            last_hover_cell: None,
            focused: false,
            window_active: window.is_window_active(),
            focus_reported: false,
            blink_visible: true,
            blink_task: None,
            active_at: Instant::now(),
            used: false,
            find: None,
            find_task: None,
            cache: Rc::default(),
            hovered_mark: None,
            dim: 0.,
            links: None,
            hover: None,
            hover_ask: None,
            link_task: None,
            link_pos: None,
            link_primary: false,
            link_preview: cx.new(gitviber_files::HoverPreview::new),
            hints: None,
            hint_task: None,
            dirty: false,
            last_output: Instant::now(),
            _wake: wake,
            looked,
            sync_task: None,
            run_task: None,
            bound_window: window.window_handle().window_id(),
            window_subs: Vec::new(),
            _subscriptions: subscriptions,
            _live: gitviber_ui::memory::Live::new("TerminalPane"),
            config: config.clone(),
            theme,
        };
        pane.install_window_subs(window, cx);
        pane.apply_theme_answers();
        pane
    }

    #[cfg(test)]
    pub(crate) fn bound_window(&self) -> gpui::WindowId {
        self.bound_window
    }

    /// Re-binds window-scoped focus/blur/activation subscriptions and the PTY wake task when a
    /// live pane moves between windows (Pop-Out / Dock-Back), so clicks, unread clears, DECSET
    /// 1004, IME coordinates, and PTY output stay alive after the old window closes.
    pub(crate) fn rebind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        if self.bound_window == id {
            return;
        }
        self.bound_window = id;
        self.window_active = window.is_window_active();
        self._wake = Self::spawn_wake(self.session.outbox.clone(), self.looked.clone(), window, cx);
        self.install_window_subs(window, cx);
    }

    fn spawn_wake(
        outbox: Arc<crate::session::Outbox>,
        looked: Arc<Signal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            while outbox.signal.wait().await {
                let Ok(behind) = this.update(cx, |pane, _| !pane.looked_at()) else {
                    break;
                };
                // A pane the user isn't on draws on the shared background clock: several
                // agents streaming kept the window repainting at the display's rate. Output in
                // between waits in the session; being looked at ends the wait.
                if behind {
                    let executor = cx.background_executor();
                    let timer = executor.timer(until_background_frame(executor.now()));
                    futures::future::select(pin!(timer), pin!(looked.wait())).await;
                }
                let Ok(()) = this.update_in(cx, |pane, window, cx| {
                    pane.on_wake(cx);
                    // The program may have moved the cursor under a word being composed: the
                    // input method's candidate window follows it.
                    if pane.ime.is_some() {
                        window.invalidate_character_coordinates();
                    }
                }) else {
                    break;
                };
            }
        })
    }

    fn install_window_subs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_subs = vec![
            cx.on_focus(&self.focus, window, |this, window, cx| {
                this.on_focus_change(true, window, cx)
            }),
            cx.on_blur(&self.focus, window, |this, window, cx| {
                this.on_focus_change(false, window, cx)
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_activated(window.is_window_active(), cx)
            }),
        ];
    }

    /// Drawn without a shell: what it writes stays to be read.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn without_shell(&mut self) {
        self.started = true;
    }

    pub fn id(&self) -> PaneId {
        self.id
    }

    /// Where it opened: the worktree (or folder) it belongs to.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Where the shell was last seen.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the shell `pty` is now, asked of its process; another shell in the pane since was
    /// somewhere else.
    pub(crate) fn shell_is_in(&mut self, pty: u32, dir: PathBuf) {
        if self.pty_id() == Some(pty) {
            self.dir = dir;
        }
    }

    /// What the shell or program set as the window title (OSC 0/2).
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// As a program's escape sequence would set it.
    #[cfg(test)]
    pub(crate) fn set_title_for_test(&mut self, title: &str) {
        self.title = Some(title.into());
    }

    pub fn has_exited(&self) -> bool {
        self.exited
    }

    /// The user typed or pasted into it.
    pub fn was_used(&self) -> bool {
        self.used
    }

    /// The user is on it: it has the keys in the window in front.
    pub fn looked_at(&self) -> bool {
        self.focused && self.window_active
    }

    pub(crate) fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        self.last_output = Instant::now();
        if !self.dirty {
            self.dirty = true;
            cx.emit(PaneEvent::Output);
        }
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The session save took its history: the next output says so again.
    pub(crate) fn take_dirty(&mut self) {
        self.dirty = false;
    }

    /// The session's pty id once the shell is up (GITVIBER_PTY in it).
    pub fn pty_id(&self) -> Option<u32> {
        self.session.pty()
    }

    /// A row's text, `line` 0 the top of the screen and negative into the history; None past the
    /// grid. The seam links and agent detection read rows through.
    pub fn row_text(&self, line: i32) -> Option<String> {
        let emu = self.session.emu.lock();
        let term = &emu.term;
        if line < term.topmost_line().0 || line > term.bottommost_line().0 {
            return None;
        }
        let text = term.bounds_to_string(
            GridPoint::new(Line(line), Column(0)),
            GridPoint::new(Line(line), term.last_column()),
        );
        Some(strip_marks(text).trim_end_matches('\n').to_string())
    }

    /// The rows on screen now, as `row_text` numbers them.
    pub fn visible_lines(&self) -> std::ops::Range<i32> {
        let emu = self.session.emu.lock();
        let top = -(emu.term.grid().display_offset() as i32);
        top..top + emu.term.screen_lines() as i32
    }

    /// What the screen shows, as a screen reader reads it: a wrapped line whole, no trailing
    /// blanks.
    pub fn screen_text(&self) -> String {
        let emu = self.session.emu.lock();
        let term = &emu.term;
        let top = -(term.grid().display_offset() as i32);
        let text = term.bounds_to_string(
            GridPoint::new(Line(top), Column(0)),
            GridPoint::new(
                Line(top + term.screen_lines() as i32 - 1),
                term.last_column(),
            ),
        );
        let text = strip_marks(text);
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        lines.join("\n").trim_end().to_string()
    }

    pub(crate) fn set_config(&mut self, config: TerminalConfig, cx: &mut Context<Self>) {
        if (config.scrollback, config.cursor, config.cursor_blink)
            != (
                self.config.scrollback,
                self.config.cursor,
                self.config.cursor_blink,
            )
        {
            self.session.emu.lock().term.set_options(term_config(
                config.scrollback,
                config.cursor,
                config.cursor_blink,
            ));
        }
        if config.font_family != self.config.font_family
            || config.font_size != self.config.font_size
            || config.line_height != self.config.line_height
            || config.font_weight != self.config.font_weight
            || config.bold_is_bright != self.config.bold_is_bright
        {
            self.cache.borrow_mut().clear();
        }
        if config.smooth_scroll != self.config.smooth_scroll {
            self.scroll_frac = 0.;
            self.wheel_pending = 0.;
        }
        self.config = config;
        self.restart_blink(cx);
        cx.notify();
    }

    pub(crate) fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        if theme != self.theme {
            self.theme = theme;
            self.cache.borrow_mut().clear();
            let was_dark = self.session.outbox.answers().dark();
            self.apply_theme_answers();
            let dark = self.session.outbox.answers().dark();
            if dark != was_dark && self.session.emu.lock().parser.scheme_notify() {
                self.session.write(crate::session::scheme_report(dark));
            }
            cx.notify();
        }
    }

    fn apply_theme_answers(&self) {
        let t = &self.theme;
        self.session.outbox.set_answers(|a| {
            a.foreground = to_rgb(t.foreground);
            a.background = to_rgb(t.background);
            a.cursor = to_rgb(t.cursor);
            for (i, c) in t.ansi.iter().enumerate() {
                a.ansi[i] = to_rgb(*c);
            }
        });
    }

    pub(crate) fn focus_handle_ref(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn on_focus_change(&mut self, focused: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.focused = focused;
        if self.looked_at() {
            self.looked.notify();
        }
        if focused {
            cx.emit(PaneEvent::Focused);
        } else {
            // A word being composed stays in the pane it was typed in: committed as it stands,
            // and the input method told to drop it, or it would go on composing into whatever
            // has the keys now.
            if let Some(text) = self.ime.take() {
                self.commit_text(&text, cx);
                discard_marked_text();
            }
            self.end_hints(cx);
        }
        self.report_focus(cx);
        self.restart_blink(cx);
        cx.notify();
    }

    fn window_activated(&mut self, active: bool, cx: &mut Context<Self>) {
        self.window_active = active;
        self.report_focus(cx);
        self.restart_blink(cx);
        // Back in the window, the pane with the keys is looked at again.
        if self.looked_at() {
            self.looked.notify();
            cx.emit(PaneEvent::Focused);
        }
        if !self.window_active {
            self.links_window_left(cx);
        }
    }

    /// Focus reports (1004): Claude Code listens for the pane, or the window, losing the keys.
    /// One per real change: the window going to the back reached the pane twice (the window,
    /// then GPUI's blur), and every pane without the keys got a focus out too.
    fn report_focus(&mut self, _: &mut Context<Self>) {
        let focused = self.looked_at();
        if focused == self.focus_reported {
            return;
        }
        self.focus_reported = focused;
        // Written under the lock: a report sent while 1004 was on reaches the program ahead of
        // the answer to anything it asked after turning it off.
        let emu = self.session.emu.lock();
        if emu.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.session
                .write(if focused { "\x1b[I" } else { "\x1b[O" });
        }
    }

    /// Blinks only while it has the keys in the active window, and not for long idle.
    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_visible = true;
        self.active_at = Instant::now();
        if !(self.config.cursor_blink && self.focused && self.window_active) {
            self.blink_task = None;
            return;
        }
        if self.blink_task.is_some() {
            return;
        }
        self.blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let go_on = this.update(cx, |pane, cx| {
                    if pane.active_at.elapsed() > BLINK_IDLE || !pane.focused || !pane.window_active
                    {
                        pane.blink_visible = true;
                        pane.blink_task = None;
                        cx.notify();
                        return false;
                    }
                    pane.blink_visible = !pane.blink_visible;
                    cx.notify();
                    true
                });
                if !go_on.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        self.active_at = Instant::now();
        self.used = true;
        if !self.blink_visible {
            self.blink_visible = true;
        }
        if self.blink_task.is_none() {
            self.restart_blink(cx);
        }
        // Typing goes back to the prompt, as other terminals do.
        let mut emu = self.session.emu.lock();
        if emu.term.grid().display_offset() != 0 {
            emu.term.scroll_display(Scroll::Bottom);
        }
        self.scroll_frac = 0.;
    }

    fn on_wake(&mut self, cx: &mut Context<Self>) {
        let notes = self.session.outbox.take_notes();
        // A program's state as it stands: a `cat` of a log of reports would go through each.
        let status = notes.iter().rposition(|n| matches!(n, Note::Status(_)));
        for (i, note) in notes.into_iter().enumerate() {
            match note {
                Note::Started { integrated } => {
                    self.integrated = integrated;
                    self.type_run(false, cx);
                }
                Note::Failed => {}
                Note::Title(title) => {
                    let title = title.filter(|t| !t.trim().is_empty());
                    // Set again unchanged, as some programs do with each frame, it redraws
                    // nothing.
                    if title != self.title {
                        self.title = title;
                        cx.emit(PaneEvent::TitleChanged);
                    }
                }
                Note::Bell => cx.emit(PaneEvent::Bell),
                // Taken from the pane in use alone, where a yank or a tmux copy happens: output in
                // the background can't replace the clipboard.
                Note::Copy(text) => {
                    if self.focused && self.window_active {
                        let _ = pty::terminal_copy(self.session.core(), text);
                    }
                }
                Note::Prompt => {
                    if let Some(dir) = self.session.cwd() {
                        self.dir = dir.into();
                    }
                    self.type_run(true, cx);
                    cx.emit(PaneEvent::Prompt);
                }
                Note::Ended(end) => cx.emit(PaneEvent::CommandEnded(end)),
                Note::Attention(note) => cx.emit(PaneEvent::Attention(note)),
                Note::Status(state) if Some(i) == status => cx.emit(PaneEvent::AgentStatus(state)),
                Note::Status(_) => {}
                Note::Cwd(dir) => self.dir = dir.into(),
                Note::Exited { exit, lived } => {
                    self.exited = true;
                    let quick = lived < QUICK_EXIT;
                    if quick {
                        let how = match exit {
                            Some(e) if e.signal.is_some() => {
                                format!(": {}", e.signal.unwrap_or_default())
                            }
                            Some(e) if e.code.is_some() => {
                                format!(" with code {}", e.code.unwrap_or_default())
                            }
                            _ => String::new(),
                        };
                        self.session
                            .emu
                            .lock()
                            .feed(format!("\r\n\x1b[2m[shell exited{how}]\x1b[0m\r\n").as_bytes());
                    }
                    cx.emit(PaneEvent::Exited { quick });
                }
            }
        }
        if let Some(deadline) = self.session.outbox.take_sync_deadline() {
            self.sync_task = Some(cx.spawn(async move |this, cx| {
                let wait = deadline.saturating_duration_since(Instant::now());
                cx.background_executor()
                    .timer(wait + Duration::from_millis(1))
                    .await;
                let _ = this.update(cx, |pane, cx| {
                    let mut emu = pane.session.emu.lock();
                    let emu = &mut *emu;
                    // A frame never ended (BSU without ESU): show what came.
                    if emu
                        .parser
                        .sync_timeout()
                        .sync_timeout()
                        .is_some_and(|t| t <= Instant::now())
                    {
                        emu.stop_sync();
                    }
                    cx.notify();
                });
            }));
        }
        if self.session.outbox.take_output() {
            if self.find.is_some() {
                self.refresh_find_soon(cx);
            }
            self.links_after_output(cx);
            self.mark_dirty(cx);
        }
        cx.notify();
    }

    /// The command for the first prompt: at it where the integration says when that is (an rc
    /// file that reads the terminal or clears it can't take it), else typed ahead.
    fn type_run(&mut self, at_prompt: bool, cx: &mut Context<Self>) {
        if self.run.is_none() {
            return;
        }
        if !at_prompt {
            if !self.integrated {
                let run = self.run.take().unwrap_or_default();
                self.session.write(run);
            } else {
                self.run_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RUN_WAIT).await;
                    let _ = this.update(cx, |pane, cx| pane.type_run(true, cx));
                }));
            }
            return;
        }
        // Whatever was typed before the prompt is on its line: ⌃U clears it first, where ⌃C
        // would draw a new prompt.
        let run = self.run.take().unwrap_or_default();
        self.session.write(format!("\x15{run}"));
        self.run_task = None;
    }

    /// Releases any cached inline-image GPU textures from GPUI's atlas when the pane closes.
    fn drop_graphics(&mut self, cx: &mut App) {
        let retired = self.session.emu.lock().graphics.clear_all();
        for image in retired {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    /// Fits the grid to the room the element measured; starts the shell at its first size.
    pub(crate) fn fit(&mut self, metrics: Metrics, cx: &mut Context<Self>) {
        let first_metrics = self.metrics.is_none_or(|m| {
            m.cell != metrics.cell
                || m.cell_px != metrics.cell_px
                || m.cols != metrics.cols
                || m.rows != metrics.rows
        });
        self.metrics = Some(metrics);
        let proposed = GridSize {
            cols: metrics.cols.min(u16::MAX as usize) as u16,
            rows: metrics.rows.min(u16::MAX as usize) as u16,
        };
        self.proposed = Some(proposed);
        if first_metrics {
            let (cell_w_px, cell_h_px) = metrics.cell_px;
            self.session.outbox.set_answers(|a| {
                a.size = alacritty_terminal::event::WindowSize {
                    num_lines: proposed.rows,
                    num_cols: proposed.cols,
                    cell_width: cell_w_px,
                    cell_height: cell_h_px,
                };
            });
        }
        let history = if self.started {
            self.session.emu.lock().term.history_size()
        } else {
            0
        };
        let (w, h) = (
            f32::from(metrics.bounds.size.width),
            f32::from(metrics.bounds.size.height),
        );
        self.apply_fit(w, h, history, cx);
        if !self.started {
            self.started = true;
            let (pw, ph) = self.pixel_dimensions(self.size);
            self.session.spawn(Spawn {
                cwd: self.cwd.to_string_lossy().into_owned(),
                folder: self
                    .folder
                    .as_ref()
                    .map(|f| f.to_string_lossy().into_owned()),
                cols: self.size.cols,
                rows: self.size.rows,
                pixel_width: pw,
                pixel_height: ph,
                integration: self.config.shell_integration,
            });
            self.pty_size = Some(self.size);
        }
    }

    fn pixel_dimensions(&self, size: GridSize) -> (u16, u16) {
        let (cw, ch) = self.metrics.map_or((8, 16), |m| m.cell_px);
        (size.cols.saturating_mul(cw), size.rows.saturating_mul(ch))
    }

    fn apply_fit(&mut self, width: f32, height: f32, history: usize, cx: &mut Context<Self>) {
        let Some((size, cols_later)) = plan_fit(width, height, self.proposed, self.size, history)
        else {
            return;
        };
        let was_holding = self.holding;
        self.holding = cols_later;
        if cols_later {
            if self.hold_task.is_none() {
                self.hold_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HOLD_COLS).await;
                    let _ = this.update(cx, |pane, cx| {
                        pane.hold_task = None;
                        if let Some(m) = pane.metrics {
                            let (w, h) = (
                                f32::from(m.bounds.size.width),
                                f32::from(m.bounds.size.height),
                            );
                            pane.apply_fit(w, h, 0, cx);
                            cx.notify();
                        }
                    });
                }));
            }
        } else {
            self.hold_task = None;
        }
        let size_changed = size != self.size;
        if size_changed {
            self.session
                .emu
                .lock()
                .resize(size.cols as usize, size.rows as usize);
            self.size = size;
            self.cache.borrow_mut().clear();
            // The rows reflowed: labels and the hovered link were for the old ones.
            self.end_hints(cx);
            self.clear_hover(cx);
            if self.started {
                self.mark_dirty(cx);
            }
        }
        if !self.started {
            return;
        }
        if self.holding || Some(self.size) == self.pty_size {
            self.resize_task = None;
        } else if size_changed || was_holding || self.resize_task.is_none() {
            // Reset the debounce only on a real size change (or once held columns settle),
            // never on unrelated output/selection repaints: a streaming TUI repainting faster
            // than PTY_RESIZE_WAIT otherwise cancelled resize_task every frame and starved the
            // PTY of SIGWINCH indefinitely.
            self.resize_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PTY_RESIZE_WAIT).await;
                let _ = this.update(cx, |pane, _| pane.send_size());
            }));
        }
    }

    /// Tells the program its size once a resize settled, held columns included: one SIGWINCH.
    fn send_size(&mut self) {
        self.resize_task = None;
        if self.holding || Some(self.size) == self.pty_size {
            return;
        }
        self.pty_size = Some(self.size);
        let (pw, ph) = self.pixel_dimensions(self.size);
        self.session
            .resize_pty(self.size.cols, self.size.rows, pw, ph);
    }

    pub(crate) fn mode(&self) -> TermMode {
        self.session.emu.lock().mode()
    }

    fn alt_is_meta(&self) -> bool {
        match self.config.option_as_meta {
            OptionAsMeta::Off => false,
            OptionAsMeta::Both => true,
            OptionAsMeta::Left => option_down(LEFT_OPTION),
            OptionAsMeta::Right => option_down(RIGHT_OPTION),
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.is_some() || self.exited || self.hint_key(e, cx) {
            return;
        }
        let k = &e.keystroke;
        let m = k.modifiers;
        let mode = self.mode();
        // Linux terminals copy and paste with Ctrl+Shift+C/V: Ctrl+C and Ctrl+V are the shell's.
        if !cfg!(target_os = "macos") && m.control && m.shift && !m.alt && !m.platform {
            match k.key.as_str() {
                "c" => return self.copy_selection(cx, true),
                "v" => {
                    cx.stop_propagation();
                    return self.paste(window, cx);
                }
                _ => {}
            }
        }
        if !cfg!(target_os = "macos") && m.shift && !m.control && !m.alt && k.key == "insert" {
            cx.stop_propagation();
            return self.paste(window, cx);
        }
        // Shift+PgUp/PgDn page the history; a full-screen program keeps them.
        if m.shift && !m.control && !m.alt && !m.platform && !mode.contains(TermMode::ALT_SCREEN) {
            let scroll = match k.key.as_str() {
                "pageup" => Some(Scroll::PageUp),
                "pagedown" => Some(Scroll::PageDown),
                _ => None,
            };
            if let Some(s) = scroll {
                self.scroll_rows(|emu| emu.term.scroll_display(s));
                cx.stop_propagation();
                cx.notify();
                self.rehover(cx);
                return;
            }
        }
        let key = keys::Key {
            key: &k.key,
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            cmd: m.platform,
        };
        let modes = keys::Modes {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            kitty: mode.contains(TermMode::DISAMBIGUATE_ESC_CODES),
            kitty_all: mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC),
            alt_is_meta: m.alt && self.alt_is_meta(),
            mac: cfg!(target_os = "macos"),
        };
        match keys::encode(&key, &modes) {
            keys::Action::Send(bytes) => {
                self.session.write(bytes);
                self.typed(cx);
                cx.stop_propagation();
                cx.notify();
            }
            // A held key's repeats go to the IME's press-and-hold on macOS: one letter, then the
            // accent picker, where less, vim and htop want it repeated.
            keys::Action::Text if e.is_held && !m.control && !m.platform => {
                if let Some(text) = k
                    .key_char
                    .as_ref()
                    .filter(|t| !t.chars().any(char::is_control))
                {
                    self.session.write(text.clone());
                    self.typed(cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            keys::Action::Text | keys::Action::Pass => {}
        }
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>, stop: bool) {
        let text = self.session.emu.lock().term.selection_to_string();
        match text.map(strip_marks).filter(|t| !t.is_empty()) {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                if stop {
                    cx.stop_propagation();
                }
            }
            // A full-screen program with its own selection (it reads the mouse) and the kitty keys
            // gets the copy key, as it binds it.
            None if self.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES)
                && self.mode().intersects(TermMode::MOUSE_MODE) =>
            {
                self.session.write(COPY_KEY);
                cx.stop_propagation();
            }
            None => cx.propagate(),
        }
    }

    fn on_copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(cx, false);
    }

    fn on_paste(&mut self, _: &PasteAction, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(window, cx);
    }

    /// The native clipboard (core's): a copied image or Finder file pastes its path.
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        match pty::terminal_paste(self.session.core()) {
            Clip::Ready(got) => self.pasted(Ok(got), window, cx),
            // Encoded and written off the UI thread (Image::save).
            Clip::Image(image) => {
                let saved = cx.background_spawn(async move { image.save() });
                cx.spawn_in(window, async move |this, cx| {
                    let got = saved.await;
                    let _ = this.update_in(cx, |pane, window, cx| pane.pasted(got, window, cx));
                })
                .detach();
            }
        }
    }

    /// With nothing from core (no GTK on Linux, an image that didn't save): GPUI's own text.
    fn pasted(&mut self, got: Result<Paste, String>, window: &mut Window, cx: &mut Context<Self>) {
        let got = match got {
            Ok(Paste::Empty) | Err(_) => match cx.read_from_clipboard().and_then(|c| c.text()) {
                Some(text) => Paste::Text { text },
                None => return,
            },
            Ok(p) => p,
        };
        match got {
            Paste::Text { text } => self.paste_text(text, window, cx),
            Paste::Files { paths } => self.paste_paths(&paths, cx),
            Paste::Image { path } => self.paste_paths(&[path], cx),
            Paste::Empty => {}
        }
    }

    /// Several lines into a program without bracketed paste run one by one as they arrive: asked
    /// first.
    pub fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.exited || text.is_empty() {
            return;
        }
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        let lines = input::pasted_lines(&text);
        if lines > 1 && !bracketed {
            let answer = window.prompt(
                PromptLevel::Warning,
                &format!("Paste {lines} lines"),
                Some(&format!(
                    "The program in this terminal takes a paste as typed keys, so each of the {lines} lines runs as it arrives."
                )),
                &["Paste", "Cancel"],
                cx,
            );
            cx.spawn(async move |this, cx| {
                if answer.await.ok() == Some(0) {
                    let _ = this.update(cx, |pane, cx| {
                        let bracketed = pane.mode().contains(TermMode::BRACKETED_PASTE);
                        pane.session.write(input::paste_bytes(&text, bracketed));
                        pane.typed(cx);
                        cx.notify();
                    });
                }
            })
            .detach();
            return;
        }
        self.session.write(input::paste_bytes(&text, bracketed));
        self.typed(cx);
        cx.notify();
    }

    /// Paths as the AI CLIs take them: each its own (bracketed) paste, never typed as keys.
    pub fn paste_paths(&mut self, paths: &[String], cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        for text in input::path_pastes(paths) {
            self.session.write(input::paste_bytes(&text, bracketed));
        }
        self.typed(cx);
        cx.notify();
    }

    fn on_drop(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<String> = paths
            .paths()
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let kept = pty::keep_dropped(self.session.core(), paths);
        self.paste_paths(&kept, cx);
        self.focus(window, cx);
    }

    fn on_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let mut emu = self.session.emu.lock();
        let term = &mut emu.term;
        let mut s = Selection::new(
            SelectionType::Lines,
            GridPoint::new(term.topmost_line(), Column(0)),
            Side::Left,
        );
        s.update(
            GridPoint::new(term.bottommost_line(), term.last_column()),
            Side::Right,
        );
        term.selection = Some(s);
        drop(emu);
        cx.notify();
    }

    /// Clears the history and the screen above the prompt. A running program (Claude Code, vim)
    /// is left alone: it redraws relative to the rows it drew.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.mode().contains(TermMode::ALT_SCREEN) || self.session.busy() {
            return;
        }
        let mut emu = self.session.emu.lock();
        let line = emu.term.grid().cursor.point.line.0.max(0);
        let seq = if line > 0 {
            format!("\x1b[{line}S\x1b[{line}A\x1b[3J")
        } else {
            "\x1b[3J".into()
        };
        emu.feed(seq.as_bytes());
        emu.term.selection = None;
        drop(emu);
        self.cache.borrow_mut().clear();
        cx.notify();
    }

    fn on_clear(&mut self, _: &ClearTerminal, _: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
    }

    /// ⌘↑ / ⌘↓ between the marked prompts; a full-screen program's, or a shell's with no marks,
    /// keep the keys.
    fn jump(&mut self, dir: i32, cx: &mut Context<Self>) {
        let emu = self.session.emu.lock();
        if emu.term.mode().contains(TermMode::ALT_SCREEN) || !emu.marks.has_commands() {
            cx.propagate();
            return;
        }
        drop(emu);
        self.scroll_rows(|emu| emu.marks.jump(&mut emu.term, dir));
        cx.notify();
        self.rehover(cx);
    }

    fn scroll_history(&mut self, scroll: Scroll, cx: &mut Context<Self>) {
        self.end_hints(cx);
        if self.mode().contains(TermMode::ALT_SCREEN) {
            cx.propagate();
            return;
        }
        self.scroll_rows(|emu| emu.term.scroll_display(scroll));
        cx.notify();
        self.rehover(cx);
    }

    /// Scrolls the history by rows, `f` under the lock, and lands on a row: a swipe's part of a
    /// row kept through it left the top row cut in half.
    fn scroll_rows<R>(&mut self, f: impl FnOnce(&mut Emu) -> R) -> R {
        let out = f(&mut self.session.emu.lock());
        self.scroll_frac = 0.;
        out
    }

    /// The last command's output, from the integration's marks; None without one.
    pub fn last_output(&self) -> Option<String> {
        let emu = self.session.emu.lock();
        emu.marks.last_output(&emu.term)
    }

    pub fn has_last_output(&self) -> bool {
        let emu = self.session.emu.lock();
        emu.marks.has_output(&emu.term)
    }

    pub fn has_selection(&self) -> bool {
        self.session
            .emu
            .lock()
            .term
            .selection
            .as_ref()
            .is_some_and(|s| !s.is_empty())
    }

    pub fn copy_last_output(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.last_output().filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn select_last_output(&mut self, cx: &mut Context<Self>) {
        self.scroll_rows(|emu| emu.marks.select_last_output(&mut emu.term));
        cx.notify();
    }

    /// A program reading the mouse gets clicks, unless ⌥ (⇧ off macOS) forces a selection past it.
    fn program_takes_mouse(&self, m: &Modifiers, mode: TermMode) -> bool {
        let force = if cfg!(target_os = "macos") {
            m.alt
        } else {
            m.shift
        };
        mode.intersects(TermMode::MOUSE_MODE) && !force
    }

    /// The view between rows only where a swipe left it in the history: typing, a clear or a
    /// program's alternate screen puts it back on a row. Before each frame.
    pub(crate) fn settle_scroll(&mut self) {
        let emu = self.session.emu.lock();
        if emu.term.grid().display_offset() == 0 || emu.mode().contains(TermMode::ALT_SCREEN) {
            self.scroll_frac = 0.;
        }
    }

    /// The cell under `pos`, its side, and whether it's inside the grid. Between rows the view
    /// shows a row more: the one below, as row `rows`.
    fn cell_at(&self, pos: Point<Pixels>) -> Option<(usize, usize, Side, bool)> {
        let m = self.metrics?;
        let (cw, ch) = (f32::from(m.cell.width), f32::from(m.cell.height));
        let x = f32::from(pos.x - m.origin.x) / cw;
        let y = f32::from(pos.y - m.origin.y) / ch;
        // The grid's size, not the box's: columns held back while a pane narrows leave the grid
        // smaller than the box, and a hover past its edge indexed out of the row.
        let (cols, rows) = (
            m.cols.min(self.size.cols as usize),
            m.rows.min(self.size.rows as usize),
        );
        let shown = rows + (self.scroll_frac > 0.) as usize;
        let inside = x >= 0. && y >= 0. && (x as usize) < cols && (y as usize) < rows;
        let col = (x.max(0.) as usize).min(cols.saturating_sub(1));
        let row = ((y + self.scroll_frac).max(0.) as usize).min(shown.saturating_sub(1));
        let side = if x.fract() < 0.5 || x < 0. {
            Side::Left
        } else {
            Side::Right
        };
        Some((col, row, side, inside))
    }

    fn mods(m: &Modifiers) -> Mods {
        Mods {
            shift: m.shift,
            alt: m.alt,
            ctrl: m.control,
        }
    }

    fn send_report(
        &self,
        button: Button,
        kind: Kind,
        col: usize,
        row: usize,
        m: &Modifiers,
        mode: TermMode,
    ) {
        let row = row.min((self.size.rows as usize).saturating_sub(1));
        if let Some((data, binary)) = mouse::report(button, kind, col, row, Self::mods(m), mode) {
            if binary {
                self.session.write_binary(data);
            } else {
                self.session.write(data);
            }
        }
    }

    pub(crate) fn mouse_down(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((col, row, side, _)) = self.cell_at(e.position) else {
            return;
        };
        self.end_hints(cx);
        self.focus(window, cx);
        let offset = self.session.emu.lock().term.grid().display_offset() as i32;
        // The link under the click, which the underline may lag behind.
        if e.button == MouseButton::Left
            && primary(&e.modifiers)
            && let Some(link) = self
                .hovered_link()
                .filter(|l| l.covers(row as i32 - offset, col))
        {
            let target = link.target.clone();
            self.link_preview.update(cx, |p, cx| p.clear(cx));
            cx.emit(PaneEvent::OpenLink(target));
            cx.stop_propagation();
            return;
        }
        let mode = self.mode();
        let button = match e.button {
            MouseButton::Left => Button::Left,
            MouseButton::Middle => Button::Middle,
            MouseButton::Right => Button::Right,
            _ => return,
        };
        if self.program_takes_mouse(&e.modifiers, mode) {
            self.send_report(button, Kind::Press, col, row, &e.modifiers, mode);
            self.drag = Some(Drag::Report {
                button,
                last: (col, row),
            });
            cx.stop_propagation();
            return;
        }
        if button != Button::Left {
            return;
        }
        let mut emu = self.session.emu.lock();
        let offset = emu.term.grid().display_offset() as i32;
        let point = GridPoint::new(Line(row as i32 - offset), Column(col));
        if e.modifiers.shift && e.click_count == 1 && emu.term.selection.is_some() {
            if let Some(s) = emu.term.selection.as_mut() {
                s.update(point, side);
            }
            drop(emu);
            cx.notify();
            return;
        }
        let ty = match e.click_count {
            2 => SelectionType::Semantic,
            n if n >= 3 => SelectionType::Lines,
            // ⌥-drag selects a block where no program reads the mouse.
            _ if cfg!(target_os = "macos")
                && e.modifiers.alt
                && !mode.intersects(TermMode::MOUSE_MODE) =>
            {
                SelectionType::Block
            }
            _ => SelectionType::Simple,
        };
        emu.term.selection = Some(Selection::new(ty, point, side));
        drop(emu);
        self.drag = Some(Drag::Select {
            ty,
            anchor: (point, side),
            moved: e.click_count > 1,
        });
        cx.notify();
    }

    /// A press in it is being dragged: the rest of the drag is its own, wherever it goes.
    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn mouse_move(
        &mut self,
        e: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((col, row, side, inside)) = self.cell_at(e.position) else {
            return;
        };
        let mode = self.mode();
        match self.drag.as_mut() {
            Some(Drag::Report { button, last }) => {
                // A program re-sending its mouse modes mid-drag (Claude Code does on resize and
                // focus) still gets the rest of it.
                let (button, changed) = (*button, *last != (col, row));
                *last = (col, row);
                if changed && mouse::wants(Kind::Motion, button, mode) {
                    self.send_report(button, Kind::Motion, col, row, &e.modifiers, mode);
                }
            }
            Some(Drag::Select { ty, anchor, moved }) => {
                *moved = true;
                let (ty, anchor) = (*ty, *anchor);
                let mut emu = self.session.emu.lock();
                // Past the top or bottom: the history scrolls under the drag.
                if let Some(m) = self.metrics {
                    let y = e.position.y;
                    if y < m.origin.y {
                        emu.term.scroll_display(Scroll::Delta(1));
                    } else if y > m.origin.y + m.cell.height * m.rows as f32 {
                        emu.term.scroll_display(Scroll::Delta(-1));
                    }
                }
                let offset = emu.term.grid().display_offset() as i32;
                let point = GridPoint::new(Line(row as i32 - offset), Column(col));
                // Output that cleared the selected rows dropped it; the drag goes on from its start.
                let s = emu
                    .term
                    .selection
                    .get_or_insert_with(|| Selection::new(ty, anchor.0, anchor.1));
                s.update(point, side);
                drop(emu);
                cx.notify();
            }
            None => {
                if inside
                    && mode.contains(TermMode::MOUSE_MOTION)
                    && self.last_hover_cell != Some((col, row))
                {
                    self.send_report(Button::None, Kind::Motion, col, row, &e.modifiers, mode);
                }
                self.last_hover_cell = inside.then_some((col, row));
                self.update_hovered_mark(e.position, cx);
                self.hover_links(Some(e.position), primary(&e.modifiers), cx);
            }
        }
    }

    fn update_hovered_mark(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let hovered = self.mark_at(pos);
        if hovered != self.hovered_mark {
            self.hovered_mark = hovered;
            cx.notify();
        }
    }

    /// The command mark in the left padding under `pos`.
    fn mark_at(&self, pos: Point<Pixels>) -> Option<(u32, Bounds<Pixels>)> {
        let m = self.metrics?;
        if pos.x > m.origin.x || pos.x < m.bounds.origin.x {
            return None;
        }
        let y = f32::from(pos.y - m.origin.y) / f32::from(m.cell.height);
        if y < 0. || y as usize >= m.rows {
            return None;
        }
        let row = (y + self.scroll_frac).floor();
        let emu = self.session.emu.lock();
        let line = Line(row as i32 - emu.term.grid().display_offset() as i32);
        let id = crate::marks::mark_on(&emu.term, line)?;
        emu.marks.command(id)?.end.as_ref()?;
        let top = m.origin.y + m.cell.height * (row - self.scroll_frac);
        Some((
            id,
            Bounds::new(
                gpui::point(m.bounds.origin.x, top),
                gpui::size(px(PAD_LEFT), m.cell.height),
            ),
        ))
    }

    /// The hover over a command mark: how long it took and how it ended.
    pub(crate) fn mark_title(&self, id: u32) -> Option<String> {
        let emu = self.session.emu.lock();
        let ended = emu.marks.command(id)?.end.as_ref()?;
        Some(end_title(&ended.end))
    }

    pub(crate) fn mouse_up(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Report { button, .. } => {
                let Some((col, row, ..)) = self.cell_at(e.position) else {
                    return;
                };
                let mode = self.mode();
                if mode.intersects(TermMode::MOUSE_MODE) {
                    self.send_report(button, Kind::Release, col, row, &e.modifiers, mode);
                }
            }
            Drag::Select { moved, .. } => {
                let mut emu = self.session.emu.lock();
                // A click without a drag selects nothing.
                if !moved || emu.term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                    emu.term.selection = None;
                }
                drop(emu);
                cx.notify();
            }
        }
    }

    pub(crate) fn scroll_wheel(
        &mut self,
        e: &ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.metrics else { return };
        self.end_hints(cx);
        // Ctrl+wheel sizes the font, as a pinch does.
        if e.modifiers.control {
            let dy = match e.delta {
                ScrollDelta::Pixels(p) => f32::from(p.y),
                ScrollDelta::Lines(l) => l.y * 16.,
            };
            self.pinch += dy / 300.;
            self.pinch_step(cx);
            return;
        }
        let line_h = f32::from(m.cell.height);
        let mode = self.mode();
        // The history itself follows a swipe pixel by pixel: stepped by rows, most events of a
        // slow swipe moved nothing and the view jumped a row every few frames.
        if let ScrollDelta::Pixels(p) = e.delta
            && self.config.smooth_scroll
            && !self.program_takes_mouse(&e.modifiers, mode)
            && !mode.contains(TermMode::ALT_SCREEN)
        {
            self.wheel_pending = 0.;
            let mut emu = self.session.emu.lock();
            let offset = emu.term.grid().display_offset();
            let history = emu.term.history_size();
            let (to, frac) =
                input::smooth_scroll(offset, self.scroll_frac, f32::from(p.y), line_h, history);
            if (to, frac) != (offset, self.scroll_frac) {
                if to != offset {
                    emu.term
                        .scroll_display(Scroll::Delta(to as i32 - offset as i32));
                }
                drop(emu);
                self.scroll_frac = frac;
                cx.notify();
                self.rehover(cx);
            }
            cx.stop_propagation();
            return;
        }
        let rows = match e.delta {
            // A swipe moves a row for each row's height of pixels, the rest kept for the next one.
            ScrollDelta::Pixels(p)
                if cfg!(target_os = "macos") || !mode.intersects(TermMode::MOUSE_MODE) =>
            {
                let (rows, pending) =
                    input::wheel_rows(self.wheel_pending, f32::from(p.y), line_h, m.rows as i32);
                self.wheel_pending = pending;
                rows
            }
            // A mouse wheel's notch arrives as 50-100 px off macOS: a report a notch.
            // Guard `dy == 0.0` because `(0.0_f32).signum() == 1.0`.
            ScrollDelta::Pixels(p) => {
                let dy = f32::from(p.y);
                if dy == 0.0 { 0 } else { dy.signum() as i32 }
            }
            #[cfg(target_os = "macos")]
            ScrollDelta::Lines(l) => {
                self.wheel_pending = 0.;
                input::mac_wheel_rows(l.y, m.rows as i32)
            }
            #[cfg(not(target_os = "macos"))]
            ScrollDelta::Lines(l) => {
                let n = l.y.round() as i32;
                if n == 0 && l.y != 0. {
                    l.y.signum() as i32
                } else {
                    n
                }
            }
        };
        if rows == 0 {
            cx.stop_propagation();
            return;
        }
        let up = rows > 0;
        let n = rows.unsigned_abs() as usize;
        if self.program_takes_mouse(&e.modifiers, mode) {
            // Claude Code's fullscreen view, vim, htop: a report for each row the swipe moved.
            if let Some((col, row, ..)) = self.cell_at(e.position) {
                let button = if up {
                    Button::WheelUp
                } else {
                    Button::WheelDown
                };
                for _ in 0..n {
                    self.send_report(button, Kind::Press, col, row, &e.modifiers, mode);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let key = match (up, mode.contains(TermMode::APP_CURSOR)) {
                (true, false) => "\x1b[A",
                (false, false) => "\x1b[B",
                (true, true) => "\x1bOA",
                (false, true) => "\x1bOB",
            };
            self.session.write(key.repeat(n));
        } else {
            self.scroll_rows(|emu| emu.term.scroll_display(Scroll::Delta(rows)));
            cx.notify();
            self.rehover(cx);
        }
        cx.stop_propagation();
    }

    pub(crate) fn pinched(&mut self, e: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        match e.phase {
            gpui_kit::TouchPhase::Started => self.pinch = 0.,
            gpui_kit::TouchPhase::Cancelled => {
                self.pinch = 0.;
                return;
            }
            gpui_kit::TouchPhase::Moved | gpui_kit::TouchPhase::Ended => {}
        }
        self.pinch += e.delta;
        self.pinch_step(cx);
        if matches!(e.phase, gpui_kit::TouchPhase::Ended) {
            self.pinch = 0.;
        }
    }

    fn pinch_step(&mut self, cx: &mut Context<Self>) {
        if self.pinch.abs() >= PINCH_STEP {
            cx.emit(PaneEvent::FontStep(if self.pinch > 0. { 1 } else { -1 }));
            self.pinch = 0.;
        }
    }

    /// Searches the pane: `step` 0 as the query is typed (staying on the match while it still
    /// matches), 1 or -1 for the next or previous. An empty query clears it; a regex that doesn't
    /// parse is returned as the error.
    pub fn find(
        &mut self,
        query: &str,
        options: FindOptions,
        step: i32,
        cx: &mut Context<Self>,
    ) -> Result<FindResult, String> {
        if query.is_empty() {
            self.clear_find(cx);
            return Ok(FindResult::default());
        }
        let new = self
            .find
            .as_ref()
            .is_none_or(|f| f.query != query || f.options != options);
        if new {
            let mut regex = find::compile(query, options).inspect_err(|_| self.clear_find(cx))?;
            let emu = self.session.emu.lock();
            // Stay on the match on show while it still matches; else from the top of the view.
            let was = self.find.as_ref().and_then(|f| {
                let m = f.window.matches.get(f.current?)?;
                Some(shifted(*m.start(), emu.scrolled - f.scanned_at))
            });
            let center = was
                .filter(|p| p.line >= emu.term.topmost_line())
                .unwrap_or_else(|| view_top(&emu.term));
            let window = find::find_around(&emu.term, &mut regex, options, center);
            let generation = self.find.as_ref().map_or(0, |f| f.generation + 1);
            self.find = Some(FindState {
                query: query.into(),
                options,
                regex,
                current: window.at.or(window.matches.len().checked_sub(1)),
                window,
                scanned_at: emu.scrolled,
                generation,
            });
        }
        if step != 0 {
            self.step_find(step);
        }
        let emu = self.session.emu.lock();
        let target = self.find.as_ref().and_then(|f| {
            let m = f.window.matches.get(f.current?)?;
            Some(shifted(*m.start(), emu.scrolled - f.scanned_at))
        });
        let target = target.filter(|p| p.line >= emu.term.topmost_line());
        drop(emu);
        if let Some(point) = target {
            self.scroll_rows(|emu| emu.term.scroll_to_point(point));
        }
        cx.notify();
        Ok(self.find_result())
    }

    /// The next or previous match; past the ones marked, those around the next are found.
    fn step_find(&mut self, step: i32) {
        let emu = self.session.emu.lock();
        let Some(f) = self.find.as_mut() else { return };
        f.generation += 1;
        let n = f.window.matches.len();
        if f.window.total == 0 || n == 0 {
            return;
        }
        let Some(i) = f.current else {
            f.current = Some(if step > 0 { 0 } else { n - 1 });
            return;
        };
        let j = i as i64 + step as i64;
        if (0..n as i64).contains(&j) {
            f.current = Some(j as usize);
            return;
        }
        let term = &emu.term;
        let delta = emu.scrolled - f.scanned_at;
        let past_end = GridPoint::new(term.bottommost_line() + 1, Column(0));
        let top = GridPoint::new(term.topmost_line(), Column(0));
        let (center, back) = if j >= n as i64 {
            if f.window.first + n >= f.window.total {
                (top, false)
            } else {
                let last = shifted(*f.window.matches[n - 1].start(), delta);
                (last.add(term, Boundary::None, 1), false)
            }
        } else if f.window.first == 0 {
            (past_end, false)
        } else {
            (shifted(*f.window.matches[0].start(), delta).max(top), true)
        };
        let window = find::find_around(term, &mut f.regex, f.options, center);
        let last = window.matches.len().checked_sub(1);
        f.current = match (window.at, back) {
            (Some(at), true) => at.checked_sub(1).or(last),
            (Some(at), false) => Some(at),
            (None, _) => last,
        };
        f.window = window;
        f.scanned_at = emu.scrolled;
    }

    pub fn find_result(&self) -> FindResult {
        match &self.find {
            Some(f) => FindResult {
                index: f.current.map_or(0, |i| f.window.first + i + 1),
                total: f.window.total,
                more: false,
            },
            None => FindResult::default(),
        }
    }

    /// Finds again once output has come, off the UI thread: the current match stays current.
    fn refresh_find_soon(&mut self, cx: &mut Context<Self>) {
        if self.find_task.is_some() {
            return;
        }
        let emu = Arc::downgrade(&self.session.emu);
        self.find_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIND_REFRESH).await;
            let Ok(Some((mut regex, options, was, scanned_at, generation))) =
                this.update(cx, |p, _| {
                    let f = p.find.as_ref()?;
                    let was = f
                        .current
                        .and_then(|i| f.window.matches.get(i))
                        .map(|m| *m.start());
                    Some((f.regex.clone(), f.options, was, f.scanned_at, f.generation))
                })
            else {
                return;
            };
            let found = cx
                .background_spawn(async move {
                    let emu = emu.upgrade()?;
                    let emu = emu.lock();
                    let was = was.map(|p| shifted(p, emu.scrolled - scanned_at));
                    let center = was
                        .filter(|p| p.line >= emu.term.topmost_line())
                        .unwrap_or_else(|| view_top(&emu.term));
                    Some((
                        find::find_around(&emu.term, &mut regex, options, center),
                        emu.scrolled,
                    ))
                })
                .await;
            let _ = this.update(cx, |p, cx| {
                p.find_task = None;
                let Some((window, scanned_at)) = found else {
                    return;
                };
                let Some(f) = p.find.as_mut().filter(|f| f.generation == generation) else {
                    return;
                };
                f.current = window.at.or(window.matches.len().checked_sub(1));
                f.window = window;
                f.scanned_at = scanned_at;
                cx.emit(PaneEvent::FindChanged);
                cx.notify();
            });
        }));
    }

    /// Find's marks go.
    pub fn clear_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.find_task = None;
            cx.notify();
        }
    }

    /// The ports the programs under its shell listen on, as the browser crate reads them: a walk
    /// of the process tree and its sockets, on a background thread.
    fn served_ports(this: &gpui::WeakEntity<Self>, cx: &App) -> Option<Task<Vec<u16>>> {
        let read = cx.try_global::<crate::Ports>()?.0.clone();
        let p = this.upgrade()?;
        let p = p.read(cx);
        let shell = p.session.core().ptys.shell(p.pty_id()?)?;
        Some(cx.background_spawn(async move { read(&[shell]) }))
    }

    /// The right-click menu's items; `ports` last, as they come in after it opened.
    fn menu_items(
        menu: gpui_kit::component::menu::PopupMenu,
        this: &gpui::WeakEntity<Self>,
        ports: &[u16],
        cx: &App,
    ) -> gpui_kit::component::menu::PopupMenu {
        let (selection, paste, output) = this
            .upgrade()
            .map(|p| {
                let p = p.read(cx);
                (p.has_selection(), !p.exited, p.has_last_output())
            })
            .unwrap_or_default();
        let mut menu = menu
            .menu_with_disabled("Copy", Box::new(Copy), !selection)
            .menu_with_disabled("Paste", Box::new(PasteAction), !paste)
            .separator()
            .menu_with_disabled(
                "Copy Last Command Output",
                Box::new(CopyLastOutput),
                !output,
            )
            .menu_with_disabled(
                "Select Last Command Output",
                Box::new(SelectLastOutput),
                !output,
            );
        if !ports.is_empty() {
            menu = menu.separator();
        }
        for &port in ports {
            let weak = this.clone();
            menu = menu.item(
                gpui_kit::component::menu::PopupMenuItem::new(format!("Open localhost:{port}"))
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Globe,
                    ))
                    .on_click(move |_, _, cx| {
                        let url = format!("http://localhost:{port}");
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(PaneEvent::OpenLink(crate::links::Target::Url(url)))
                        });
                    }),
            );
        }
        menu
    }
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rebind_window(window, cx);
        let primary = self.theme.primary;
        // Only while VoiceOver listens: the text is read from the grid each frame. It hears what
        // the screen shows when it reads the pane; new output isn't announced (GPUI has no live
        // regions).
        let a11y = (self.config.screen_reader && window.is_a11y_active()).then(|| {
            let name = self.title().map(String::from).unwrap_or_else(|| {
                let dir = self.dir();
                dir.file_name()
                    .map_or_else(|| dir.to_string_lossy(), |n| n.to_string_lossy())
                    .into_owned()
            });
            (format!("Terminal, {name}"), self.screen_text())
        });
        let weak = cx.entity().downgrade();
        let focus = self.focus.clone();
        let hovered = self
            .hovered_mark
            .and_then(|(id, b)| Some((self.mark_title(id)?, b)));
        let elevated = self.theme.elevated;
        let border = self.theme.border_strong;
        let fg = self.theme.chrome_foreground;
        let overlays = self.link_overlays(window.scale_factor(), cx);
        div()
            .id(("terminal-pane", self.id))
            .track_focus(&self.focus)
            .key_context(crate::PANE_CONTEXT)
            .size_full()
            .relative()
            .opacity(1. - self.dim)
            .when_some(a11y, |d, (label, text)| {
                d.role(gpui::Role::Terminal)
                    .aria_label(label)
                    .aria_value(text)
            })
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_clear))
            .on_action(cx.listener(|this, _: &ShowHints, window, cx| this.toggle_hints(window, cx)))
            .on_action(cx.listener(|this, _: &PrevCommand, _, cx| this.jump(-1, cx)))
            .on_action(cx.listener(|this, _: &NextCommand, _, cx| this.jump(1, cx)))
            .on_action(
                cx.listener(|this, _: &ScrollToTop, _, cx| this.scroll_history(Scroll::Top, cx)),
            )
            .on_action(cx.listener(|this, _: &ScrollToBottom, _, cx| {
                this.scroll_history(Scroll::Bottom, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ScrollPageUp, _, cx| {
                    this.scroll_history(Scroll::PageUp, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ScrollPageDown, _, cx| {
                this.scroll_history(Scroll::PageDown, cx)
            }))
            .on_action(cx.listener(|this, _: &CopyLastOutput, _, cx| this.copy_last_output(cx)))
            .on_action(cx.listener(|this, _: &SelectLastOutput, _, cx| this.select_last_output(cx)))
            .on_drop(cx.listener(Self::on_drop))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .border_2()
                    .border_color(primary)
                    .bg(primary.opacity(0.08))
            })
            .child(TerminalElement::new(cx.entity()))
            .when_some(hovered, |d, (title, b)| {
                let m = self.metrics;
                let left = m.map_or(px(0.), |m| b.origin.x - m.bounds.origin.x + px(PAD_LEFT));
                let top = m.map_or(px(0.), |m| b.origin.y - m.bounds.origin.y);
                d.child(
                    div()
                        .absolute()
                        .left(left)
                        .top(top - px(2.))
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(border)
                        .bg(elevated)
                        .text_color(fg)
                        .text_size(px(11.5))
                        .child(title),
                )
            })
            .children(overlays)
            .context_menu(move |menu, window, cx| {
                // What its programs serve (a dev server), read as the menu opens and added once
                // known.
                if let Some(ports) = Self::served_ports(&weak, cx) {
                    let weak = weak.clone();
                    cx.spawn_in(window, async move |menu, cx| {
                        let ports = ports.await;
                        if ports.is_empty() {
                            return;
                        }
                        let _ = menu.update_in(cx, |menu, window, cx| {
                            menu.rebuild(window, cx, |menu, _, cx| {
                                Self::menu_items(menu, &weak, &ports, cx)
                            })
                        });
                    })
                    .detach();
                }
                Self::menu_items(menu.action_context(focus.clone()), &weak, &[], cx)
            })
    }
}

impl TerminalPane {
    /// The hints' labels, each at its link's first cell (the part typed dimmed), and what ⌘-click
    /// on the hovered link does.
    fn link_overlays(&self, scale: f32, cx: &App) -> Vec<gpui::AnyElement> {
        let Some(m) = self.metrics else { return vec![] };
        let (offset, alt) = {
            let emu = self.session.emu.lock();
            let alt = emu.mode().contains(TermMode::ALT_SCREEN);
            (emu.term.grid().display_offset() as i32, alt)
        };
        let (cw, ch) = (m.cell.width, m.cell.height);
        // Where the element draws the rows: up by whole device pixels, a row more below.
        let frac = if offset > 0 && !alt {
            self.scroll_frac
        } else {
            0.
        };
        let shift = row_shift(frac, ch, scale);
        let shown = m.rows as i32 + (shift > px(0.)) as i32;
        // From the grid's top left.
        let at = |line: i32, col: usize| {
            let r = line + offset;
            (0..shown)
                .contains(&r)
                .then(|| (cw * col as f32, ch * r as f32 - shift))
        };
        let t = &self.theme;
        let mut out = vec![];
        let mut labels = vec![];
        if let Some(h) = &self.hints {
            for (i, link) in h.links.iter().enumerate() {
                let Some((x, y)) = h
                    .hints
                    .shown(i)
                    .then(|| at(link.start.0, link.start.1))
                    .flatten()
                else {
                    continue;
                };
                let label = &h.hints.labels[i];
                labels.push(
                    div()
                        .absolute()
                        .left(x)
                        .top(y)
                        .h(ch)
                        .px(px(3.))
                        .flex()
                        .items_center()
                        .rounded(px(3.))
                        .bg(t.primary)
                        .text_color(t.primary_foreground)
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_size((ch * 0.6).round())
                        .shadow_sm()
                        .child(div().opacity(0.45).child(h.hints.typed.clone()))
                        .child(label[h.hints.typed.len().min(label.len())..].to_string())
                        .into_any_element(),
                );
            }
        }
        // Cut at the grid's edges, as the rows under them are.
        if !labels.is_empty() {
            out.push(
                div()
                    .absolute()
                    .left(px(PAD_LEFT))
                    .top(px(PAD_TOP))
                    .right_0()
                    .h(ch * m.rows as f32)
                    .overflow_hidden()
                    .children(labels)
                    .into_any_element(),
            );
        }
        if let Some(overlay) = gitviber_files::HoverPreview::overlay(&self.link_preview, cx) {
            out.push(overlay);
        } else if let Some(link) = self.hovered_link()
            && let Some((x, y)) = at(link.start.0, link.start.1)
        {
            let (x, y) = (px(PAD_LEFT) + x, px(PAD_TOP) + y);
            let tip = div()
                .absolute()
                .left(x)
                .px_2()
                .py_0p5()
                .rounded_sm()
                .border_1()
                .border_color(t.border_strong)
                .bg(t.elevated)
                .text_color(t.chrome_foreground)
                .text_size(px(11.5))
                .whitespace_nowrap()
                .children(
                    link.hint(gitviber_ui::Settings::get(cx).browser_open_links)
                        .lines()
                        .map(|l| div().child(l.to_string()))
                        .collect::<Vec<_>>(),
                );
            // Above the link, or under it on the top rows.
            let lines = if link.uri.is_some() { 2. } else { 1. };
            let room = px(22.) * lines;
            out.push(
                if y > room {
                    tip.top(y - room)
                } else {
                    tip.top(y + ch * (link.end.0 - link.start.0 + 1) as f32 + px(2.))
                }
                .into_any_element(),
            );
        }
        out
    }

    /// What an IME commits, or plain typing, to the program.
    fn commit_text(&mut self, text: &str, cx: &mut Context<Self>) {
        cx.notify();
        if self.exited || text.is_empty() {
            return;
        }
        // Return and Tab arrive as text when an IME passes them on.
        self.session.write(text.replace('\n', "\r"));
        self.typed(cx);
    }
}

/// The input method's word in progress, dropped: the next key starts a new one wherever the keys
/// are. All panes share the window's one text input client, so macOS never does this itself.
#[cfg(target_os = "macos")]
fn discard_marked_text() {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    // SAFETY: plain AppKit messages on the main thread, where the UI runs; nil answers nil.
    unsafe {
        let Some(class) = AnyClass::get(c"NSTextInputContext") else {
            return;
        };
        let context: *mut AnyObject = msg_send![class, currentInputContext];
        if !context.is_null() {
            let _: () = msg_send![context, discardMarkedText];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn discard_marked_text() {}

/// Text input: what an IME composes shows at the cursor, what it commits (and plain typing) goes to
/// the program.
impl EntityInputHandler for TerminalPane {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.ime.as_deref()?;
        let utf16: Vec<u16> = marked.encode_utf16().collect();
        let range = range.start.min(utf16.len())..range.end.min(utf16.len());
        *adjusted = Some(range.clone());
        String::from_utf16(&utf16[range]).ok()
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self.ime.as_deref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.ime.as_deref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.ime = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime = None;
        self.commit_text(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime = (!text.is_empty()).then(|| text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The candidates window opens at the cursor.
        let m = self.metrics?;
        let emu = self.session.emu.lock();
        let cursor = emu.term.grid().cursor.point;
        let row = cursor.line.0 + emu.term.grid().display_offset() as i32;
        let origin = m.origin
            + gpui::point(
                m.cell.width * cursor.column.0 as f32,
                m.cell.height * (row as f32 - self.scroll_frac),
            );
        Some(Bounds::new(origin, m.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// The top row of the view, as a point find starts from.
fn view_top<T>(term: &alacritty_terminal::Term<T>) -> GridPoint {
    GridPoint::new(Line(-(term.grid().display_offset() as i32)), Column(0))
}

/// A new pane entity, for the panel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn new_pane(
    id: PaneId,
    core: Arc<Core>,
    cwd: PathBuf,
    folder: Option<PathBuf>,
    run: Option<String>,
    config: TerminalConfig,
    theme: TerminalTheme,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TerminalPane> {
    cx.new(|cx| TerminalPane::new(id, core, cwd, folder, run, config, theme, window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    struct Host;
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// Panes woken at different moments wait for the same tick, never longer than a frame.
    #[test]
    fn background_panes_share_one_frame_clock() {
        let now = Instant::now();
        let first = until_background_frame(now);
        for later in [now + first / 3, now + first * 2 / 3] {
            assert_eq!(later + until_background_frame(later), now + first);
        }
        let wait = until_background_frame(now + first);
        assert!(
            wait > Duration::ZERO && wait <= BACKGROUND_FRAME,
            "{wait:?}"
        );
    }

    /// The pointer maps onto the grid even while the grid is behind the box (columns held as
    /// a pane narrows, or not yet grown): a hover there indexed past the row and aborted the app.
    #[gpui::test]
    fn the_pointer_stays_on_the_grid_when_the_box_is_bigger(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let pane = cx.update(|window, cx| {
            new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        pane.update(cx, |p, _| {
            let cell = gpui::size(px(10.), px(20.));
            p.metrics = Some(Metrics {
                bounds: Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(1000.), px(600.))),
                origin: gpui::point(px(0.), px(0.)),
                cell,
                cell_px: (20, 40),
                cols: 100,
                rows: 30,
            });
            assert_eq!((p.size.cols, p.size.rows), (80, 24));
            let at = |col: f32, row: f32| gpui::point(px(col * 10. + 5.), px(row * 20. + 5.));
            let (col, row, _, inside) = p.cell_at(at(90., 27.)).unwrap();
            assert_eq!((col, row, inside), (79, 23, false));
            let (col, row, _, inside) = p.cell_at(at(70., 10.)).unwrap();
            assert_eq!((col, row, inside), (70, 10, true));

            // Half a row short of a whole offset, each row is drawn half a row higher, and the
            // row below the screen shows under its bottom edge.
            p.scroll_frac = 0.5;
            let y = |px_y: f32| gpui::point(px(25.), px(px_y));
            assert_eq!(p.cell_at(y(5.)).map(|c| (c.1, c.3)), Some((0, true)));
            assert_eq!(p.cell_at(y(15.)).map(|c| (c.1, c.3)), Some((1, true)));
            assert_eq!(p.cell_at(y(475.)).map(|c| (c.1, c.3)), Some((24, true)));
            // The padding above the grid isn't in it, and nothing lies past the extra row.
            assert_eq!(p.cell_at(y(-5.)).map(|c| (c.1, c.3)), Some((0, false)));
            assert_eq!(p.cell_at(y(590.)).map(|c| (c.1, c.3)), Some((24, false)));
        });
    }

    /// A slow swipe through the history moves it by its pixels, not a row at a time; what's
    /// drawn at the pointer is what a drag selects; typing goes back to the prompt on a row, and
    /// a program's alternate screen is never drawn between rows.
    #[gpui::test]
    fn a_swipe_scrolls_the_history_between_rows(cx: &mut TestAppContext) {
        use gpui::TouchPhase;
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (one, cx) = cx.add_window_view(|window, cx| {
            let pane = new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            );
            pane.update(cx, |p, _| p.started = true);
            One(pane)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pane = one.read_with(cx, |o, _| o.0.clone());
        let text: String = (0..300).map(|i| format!("line {i}\r\n")).collect();
        pane.update(cx, |p, _| p.session.emu.lock().feed(text.as_bytes()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let m = pane.read_with(cx, |p, _| p.metrics.expect("laid out"));
        let row_h = f32::from(m.cell.height);
        let none = gpui::Modifiers::none();
        let middle = m.bounds.center();
        cx.simulate_mouse_move(middle, None, none);
        let view = |cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, _| {
                let offset = p.session.emu.lock().term.grid().display_offset();
                (offset, p.scroll_frac)
            })
        };
        let swipe = |dy: f32, cx: &mut VisualTestContext| {
            cx.simulate_event(ScrollWheelEvent {
                position: middle,
                delta: ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
                modifiers: gpui::Modifiers::none(),
                touch_phase: TouchPhase::Moved,
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };

        // Each fifth of a row moves the view.
        let mut seen = vec![view(cx)];
        for _ in 0..5 {
            swipe(row_h / 5., cx);
            seen.push(view(cx));
        }
        seen.dedup();
        assert_eq!(seen.len(), 6, "{seen:?}");
        assert_eq!(view(cx).0, 1);
        assert!(view(cx).1 < 1e-3, "{:?}", view(cx));
        swipe(row_h * 1.5, cx);
        let (offset, frac) = view(cx);
        assert_eq!(offset, 3);
        assert!((frac - 0.5).abs() < 1e-3, "{frac}");

        // A quarter row down the grid is the bottom half of the screen's first row, drawn half a
        // row up: the history's line two above the screen, as offset 3 puts its top at -3.
        let at = |rows: f32| m.origin + gpui::point(px(4.), px(rows * row_h));
        cx.simulate_mouse_down(at(0.75), MouseButton::Left, none);
        cx.simulate_mouse_move(
            at(0.85) + gpui::point(px(60.), px(0.)),
            MouseButton::Left,
            none,
        );
        cx.simulate_mouse_up(at(0.85), MouseButton::Left, none);
        let (selected, expected) = pane.read_with(cx, |p, _| {
            let emu = p.session.emu.lock();
            let range = emu
                .term
                .selection
                .as_ref()
                .and_then(|s| s.to_range(&emu.term));
            drop(emu);
            (range.map(|r| r.start.line.0), p.row_text(-2))
        });
        assert_eq!(selected, Some(-2));
        assert!(expected.is_some_and(|t| t.starts_with("line ")));

        pane.update_in(cx, |p, window, cx| p.focus(window, cx));
        cx.simulate_keystrokes("a");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(view(cx), (0, 0.));

        pane.update(cx, |p, cx| {
            let mut config = p.config.clone();
            config.smooth_scroll = false;
            p.set_config(config, cx);
        });
        swipe(row_h * 0.6, cx);
        assert_eq!(view(cx), (0, 0.));
        swipe(row_h * 0.6, cx);
        assert_eq!(view(cx), (1, 0.));
        pane.update(cx, |p, cx| p.set_config(TerminalConfig::default(), cx));
        swipe(row_h * 2.5, cx);
        assert!(view(cx).1 > 0.);
        pane.update(cx, |p, _| p.session.emu.lock().feed(b"\x1b[?1049h"));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(view(cx).1, 0.);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A pane three rows up a history of finished commands, half a row short of that: where a
    /// swipe leaves it.
    fn between_rows(cx: &mut TestAppContext) -> (Entity<TerminalPane>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (one, cx) = cx.add_window_view(|window, cx| {
            let pane = new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            );
            pane.update(cx, |p, _| p.started = true);
            One(pane)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pane = one.read_with(cx, |o, _| o.0.clone());
        let mut text = String::new();
        for i in 0..40 {
            text += &format!("\x1b]133;A\x07$ cmd{i}\r\n\x1b]133;C;cmdline=cmd{i}\x07");
            text += &(0..8)
                .map(|n| format!("out {i}.{n}\r\n"))
                .collect::<String>();
            text += "\x1b]133;D;0\x07";
        }
        text += "\x1b]133;A\x07$ ";
        pane.update(cx, |p, _| {
            let mut emu = p.session.emu.lock();
            emu.feed(text.as_bytes());
            emu.term.scroll_display(Scroll::Delta(3));
            drop(emu);
            p.scroll_frac = 0.5;
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (pane, cx)
    }

    /// Up the history, and on a row: a scroll by rows that kept a swipe's half row left the top
    /// row cut in half.
    fn on_a_row(pane: &Entity<TerminalPane>, cx: &mut VisualTestContext) {
        let (offset, frac) = pane.read_with(cx, |p, _| {
            let offset = p.session.emu.lock().term.grid().display_offset();
            (offset, p.scroll_frac)
        });
        assert!(offset > 0, "{offset}");
        assert_eq!(frac, 0.);
    }

    #[gpui::test]
    fn paging_the_history_lands_on_a_row(cx: &mut TestAppContext) {
        let (pane, cx) = between_rows(cx);
        pane.update(cx, |p, cx| p.scroll_history(Scroll::PageUp, cx));
        on_a_row(&pane, cx);
    }

    #[gpui::test]
    fn shift_page_up_lands_on_a_row(cx: &mut TestAppContext) {
        let (pane, cx) = between_rows(cx);
        pane.update_in(cx, |p, window, cx| p.focus(window, cx));
        cx.simulate_keystrokes("shift-pageup");
        on_a_row(&pane, cx);
    }

    #[gpui::test]
    fn the_command_jump_lands_on_a_row(cx: &mut TestAppContext) {
        let (pane, cx) = between_rows(cx);
        pane.update(cx, |p, cx| p.jump(-1, cx));
        on_a_row(&pane, cx);
    }

    #[gpui::test]
    fn selecting_the_last_output_lands_on_a_row(cx: &mut TestAppContext) {
        let (pane, cx) = between_rows(cx);
        pane.update(cx, |p, cx| p.select_last_output(cx));
        assert!(pane.read_with(cx, |p, _| p.has_selection()));
        on_a_row(&pane, cx);
    }

    #[gpui::test]
    fn a_find_jump_lands_on_a_row(cx: &mut TestAppContext) {
        let (pane, cx) = between_rows(cx);
        pane.update(cx, |p, cx| p.find("out 2.3", FindOptions::default(), 0, cx))
            .unwrap();
        on_a_row(&pane, cx);
    }

    #[gpui::test]
    fn a_mouse_wheel_lands_on_a_row(cx: &mut TestAppContext) {
        let (pane, cx) = between_rows(cx);
        let middle = pane.read_with(cx, |p, _| p.metrics.expect("laid out").bounds.center());
        cx.simulate_event(ScrollWheelEvent {
            position: middle,
            delta: ScrollDelta::Lines(gpui::point(0., 3.)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        on_a_row(&pane, cx);
    }

    /// Focus reports go out on real changes only. GPUI tells a pane of its window going to the
    /// back, then blurs it (and the reverse on the way forward): the pane with the keys reports
    /// once each way, the others not at all. A pane never drawn starts no shell, so what it
    /// writes stays to be read.
    #[gpui::test]
    fn focus_reports_follow_real_changes_only(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let new = |id, cx: &mut VisualTestContext| {
            let core = core.clone();
            cx.update(|window, cx| {
                let pane = new_pane(
                    id,
                    core,
                    std::env::temp_dir(),
                    None,
                    None,
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                );
                pane.update(cx, |p, _| p.session.emu.lock().feed(b"\x1b[?1004h"));
                pane
            })
        };
        let (keys, other) = (new(1, cx), new(2, cx));
        let step = |pane: &Entity<TerminalPane>,
                    f: &dyn Fn(&mut TerminalPane, &mut Window, &mut Context<TerminalPane>),
                    cx: &mut VisualTestContext| {
            pane.update_in(cx, |p, window, cx| f(p, window, cx));
        };
        let written = |pane: &Entity<TerminalPane>, cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, _| p.session.written())
        };
        for p in [&keys, &other] {
            step(p, &|p, _, cx| p.window_activated(true, cx), cx);
        }
        step(&keys, &|p, w, cx| p.on_focus_change(true, w, cx), cx);
        for active in [false, true, false, true] {
            for p in [&keys, &other] {
                step(p, &|p, _, cx| p.window_activated(active, cx), cx);
            }
            step(&keys, &|p, w, cx| p.on_focus_change(active, w, cx), cx);
        }
        assert_eq!(
            written(&keys, cx),
            ["\x1b[I", "\x1b[O", "\x1b[I", "\x1b[O", "\x1b[I"]
        );
        assert!(written(&other, cx).is_empty());

        // Off, the changes go unheard; on again, the next one is.
        keys.update(cx, |p, _| p.session.emu.lock().feed(b"\x1b[?1004l"));
        step(&keys, &|p, w, cx| p.on_focus_change(false, w, cx), cx);
        keys.update(cx, |p, _| p.session.emu.lock().feed(b"\x1b[?1004h"));
        step(&keys, &|p, w, cx| p.on_focus_change(false, w, cx), cx);
        step(&keys, &|p, w, cx| p.on_focus_change(true, w, cx), cx);
        assert_eq!(written(&keys, cx), ["\x1b[I"]);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A word being composed when the pane loses the keys is committed to it, not left for the
    /// input method to finish in whatever has them next.
    #[gpui::test]
    fn a_composed_word_stays_in_its_pane(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let pane = cx.update(|window, cx| {
            new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        pane.update_in(cx, |p, window, cx| {
            p.on_focus_change(true, window, cx);
            p.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
        });
        assert!(pane.read_with(cx, |p, _| p.session.written()).is_empty());
        pane.update_in(cx, |p, window, cx| p.on_focus_change(false, window, cx));
        assert_eq!(pane.read_with(cx, |p, _| p.session.written()), ["にほ"]);
        assert_eq!(pane.read_with(cx, |p, _| p.ime.clone()), None);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// With nothing selected in the grid, the copy key reaches a full-screen program that keeps
    /// its own selection (the mouse and the kitty keys on); a shell's prompt doesn't get it.
    #[gpui::test]
    fn copy_reaches_a_program_with_its_own_selection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let pane = cx.update(|window, cx| {
            new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        let copy = |cx: &mut VisualTestContext| {
            pane.update_in(cx, |p, window, cx| p.on_copy(&Copy, window, cx));
            pane.read_with(cx, |p, _| p.session.written())
        };
        pane.update(cx, |p, _| p.session.emu.lock().feed(b"\x1b[>1u"));
        assert!(copy(cx).is_empty());
        pane.update(cx, |p, _| {
            p.session.emu.lock().feed(b"\x1b[?1002h\x1b[?1006h")
        });
        assert_eq!(copy(cx), [COPY_KEY]);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    struct One(Entity<TerminalPane>);
    impl Render for One {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// What a pane's programs serve, for its right-click menu, is a walk of the process tree and
    /// its sockets: never read while the menu opens on the UI thread, only by a background task.
    #[gpui::test]
    fn a_panes_ports_are_read_in_the_background(cx: &mut TestAppContext) {
        // Its shell's reads wake it from another thread, as in the app.
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
            let reads = reads.clone();
            crate::set_ports_reader(cx, move |_: &[u32]| {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                vec![3000]
            });
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (one, cx) = cx.add_window_view(|window, cx| {
            One(new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            ))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pane = one.read_with(cx, |o, _| o.0.clone());
        let deadline = Instant::now() + Duration::from_secs(10);
        while pane.read_with(cx, |p, _| p.pty_id()).is_none() {
            assert!(Instant::now() < deadline, "no shell");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
        }
        let weak = pane.downgrade();
        let ports = cx.update(|_, cx| TerminalPane::served_ports(&weak, cx));
        let ports = ports.expect("a shell to ask");
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        let got = Rc::new(RefCell::new(None));
        let into = got.clone();
        cx.update(|_, cx| cx.spawn(async move |_| *into.borrow_mut() = Some(ports.await)))
            .detach();
        cx.run_until_parked();
        assert_eq!(got.borrow().as_deref(), Some(&[3000][..]));
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        pane.update(cx, |p, _| p.session.close());
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A trackpad swipe right after typing, the pointer still: a program reading the wheel gets a
    /// report for each row's height swiped, fingers and momentum alike. Typing puts the window in
    /// keyboard mode, where nothing counts as hovered; a swipe moves no pointer to end it.
    /// macOS only: elsewhere a pixel delta in mouse mode is a wheel notch, one report each.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_swipe_after_typing_reports_every_row(cx: &mut TestAppContext) {
        use gpui::TouchPhase;
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (one, cx) = cx.add_window_view(|window, cx| {
            let pane = new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            );
            pane.update(cx, |p, _| {
                p.started = true;
                p.session.emu.lock().feed(b"\x1b[?1000h\x1b[?1006h");
            });
            One(pane)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pane = one.read_with(cx, |o, _| o.0.clone());
        let (middle, row_h) = pane.read_with(cx, |p, _| {
            let m = p.metrics.expect("laid out");
            (m.bounds.center(), f32::from(m.cell.height))
        });
        cx.simulate_mouse_move(middle, None, gpui::Modifiers::none());
        pane.update_in(cx, |p, window, cx| p.focus(window, cx));
        cx.simulate_keystrokes("a");
        let _ = pane.read_with(cx, |p, _| p.session.written());

        // Two fingers down, many small moves, a lift, then the momentum's decaying tail.
        let mut swipe = vec![(TouchPhase::Started, 0.)];
        swipe.extend(std::iter::repeat_n((TouchPhase::Moved, -3.5), 60));
        swipe.push((TouchPhase::Ended, 0.));
        swipe.extend((1..=20).map(|i| (TouchPhase::Moved, -(21 - i) as f32 * 0.6)));
        let pixels: f32 = swipe.iter().map(|(_, y)| y).sum();
        for (touch_phase, y) in swipe {
            cx.simulate_event(ScrollWheelEvent {
                position: middle,
                delta: ScrollDelta::Pixels(gpui::point(px(0.), px(y))),
                modifiers: gpui::Modifiers::none(),
                touch_phase,
            });
        }
        let written = pane.read_with(cx, |p, _| p.session.written());
        let rows = (-pixels / row_h).trunc() as usize;
        assert!(rows > 10, "{rows}");
        assert_eq!(written.len(), rows, "{written:?}");
        assert!(written.iter().all(|r| r.starts_with("\x1b[<65;")));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    struct Two(Entity<TerminalPane>, Entity<TerminalPane>);
    impl Render for Two {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .child(div().w_1_2().h_full().child(self.0.clone()))
                .child(div().w_1_2().h_full().child(self.1.clone()))
        }
    }

    /// A drag that began in another pane passes over one whose program reads every motion
    /// (1003): no button of its own is down, so it hears nothing of it. The pane where the press
    /// was gets the drag, wherever it goes.
    #[gpui::test]
    fn a_drag_belongs_to_the_pane_it_began_in(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let mut pane = |id| {
                let pane = new_pane(
                    id,
                    core.clone(),
                    std::env::temp_dir(),
                    None,
                    None,
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                );
                pane.update(cx, |p, _| {
                    // Drawn without a shell: what it writes stays to be read.
                    p.started = true;
                    p.session.emu.lock().feed(b"\x1b[?1003h\x1b[?1006h");
                });
                pane
            };
            Two(pane(1), pane(2))
        });
        let (a, b) = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let two = window.root::<Two>().flatten().expect("the root");
            let two = two.read(cx);
            (two.0.clone(), two.1.clone())
        });
        let middle = |pane: &Entity<TerminalPane>, cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, _| p.metrics.expect("laid out").bounds.center())
        };
        let written = |pane: &Entity<TerminalPane>, cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, _| p.session.written())
        };
        let (in_a, in_b) = (middle(&a, cx), middle(&b, cx));
        let none = gpui::Modifiers::none();

        cx.simulate_mouse_move(in_b, None, none);
        assert_eq!(written(&b, cx).len(), 1, "a move over it with no button");
        cx.simulate_mouse_move(in_a, None, none);
        let _ = written(&a, cx);
        cx.simulate_mouse_down(in_a, MouseButton::Left, none);
        for x in [0., 40., 80.] {
            cx.simulate_mouse_move(in_b + gpui::point(px(x), px(0.)), MouseButton::Left, none);
        }
        cx.simulate_mouse_up(in_b, MouseButton::Left, none);
        assert_eq!(written(&b, cx), Vec::<String>::new());
        // Its press, the drag to its edge (where the rest of it stays), the release.
        let to_a = written(&a, cx);
        assert_eq!(to_a.len(), 3, "{to_a:?}");
        assert!(to_a[0].starts_with("\x1b[<0;") && to_a[0].ends_with('M'));
        assert!(to_a[1].starts_with("\x1b[<32;"));
        assert!(to_a[2].ends_with('m'));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    /// A streaming TUI (Claude Code's spinner, output, or selection drag) repaints the pane
    /// faster than `PTY_RESIZE_WAIT`. Unrelated repaints must not reset the resize debounce and
    /// starve the PTY of SIGWINCH, while an actual ongoing drag still debounces to one resize.
    #[gpui::test]
    fn streaming_repaints_do_not_starve_pty_resize(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let (one, cx) = cx.add_window_view(|window, cx| {
            let pane = new_pane(
                1,
                core,
                std::env::temp_dir(),
                None,
                None,
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            );
            pane.update(cx, |p, _| {
                p.started = true;
                p.pty_size = Some(p.size);
            });
            One(pane)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pane = one.read_with(cx, |o, _| o.0.clone());
        let initial = pane.read_with(cx, |p, _| p.size);
        let metrics = pane.read_with(cx, |p, _| p.metrics.expect("laid out"));
        let narrower = Metrics {
            cols: initial.cols.saturating_sub(15) as usize,
            rows: initial.rows.saturating_sub(4) as usize,
            ..metrics
        };

        // First resize, then repaint every 20 ms (< PTY_RESIZE_WAIT = 50 ms) with unchanged size.
        pane.update(cx, |p, cx| p.fit(narrower, cx));
        for _ in 0..5 {
            cx.background_executor
                .advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            pane.update(cx, |p, cx| p.fit(narrower, cx));
        }
        let sent = pane.read_with(cx, |p, _| p.session.resized());
        assert_eq!(
            sent,
            vec![(narrower.cols as u16, narrower.rows as u16)],
            "unrelated repaints must not starve SIGWINCH"
        );

        // An actual drag changing size every 20 ms still debounces to one SIGWINCH at the end.
        let mut last = narrower;
        for step in 1..=4 {
            last = Metrics {
                cols: narrower.cols - step,
                rows: narrower.rows,
                ..narrower
            };
            pane.update(cx, |p, cx| p.fit(last, cx));
            cx.background_executor
                .advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
        assert!(
            pane.read_with(cx, |p, _| p.session.resized()).is_empty(),
            "still debouncing while size keeps changing"
        );
        cx.background_executor.advance_clock(PTY_RESIZE_WAIT);
        cx.run_until_parked();
        assert_eq!(
            pane.read_with(cx, |p, _| p.session.resized()),
            vec![(last.cols as u16, last.rows as u16)],
            "one SIGWINCH after drag settles"
        );

        // With >REWRAP_LINES of history, held columns settle after HOLD_COLS and then deliver
        // SIGWINCH even while repaints keep arriving every 20 ms.
        pane.update(cx, |p, _| {
            let mut emu = p.session.emu.lock();
            for i in 0..(crate::input::REWRAP_LINES + 50) {
                emu.feed(format!("line {i}\r\n").as_bytes());
            }
        });
        let held = Metrics {
            cols: last.cols - 8,
            rows: last.rows,
            ..last
        };
        pane.update(cx, |p, cx| p.fit(held, cx));
        for _ in 0..10 {
            cx.background_executor
                .advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            pane.update(cx, |p, cx| p.fit(held, cx));
        }
        assert_eq!(
            pane.read_with(cx, |p, _| p.session.resized()),
            vec![(held.cols as u16, held.rows as u16)],
            "held-column resize must deliver SIGWINCH under continuous repaints"
        );

        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}
