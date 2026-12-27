//! Resizing while a shell waits at its prompt. On SIGWINCH it goes up as many rows as its prompt
//! took at the width it last drew, clears from there and draws again. Reflowing those rows would
//! change that count, and the shell would clear output above its prompt or leave pieces of it
//! behind. So the rows it draws again are not reflowed, only cut at the new width until it has,
//! as kitty and Ghostty do.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::test::TermSize;

use crate::marks::wraps;

/// The rows from the one the shell draws from down, as it drew them. A drag passes several widths
/// before the shell hears of one, and may come back to the one it knows: each is made from these.
pub struct Kept {
    rows: Vec<Row<Cell>>,
    /// The cursor's row in `rows`, its column, and whether the next character wraps.
    dy: usize,
    column: usize,
    wrap_next: bool,
}

impl Kept {
    pub fn take<T>(term: &Term<T>, from: Line) -> Kept {
        let grid = term.grid();
        let cursor = grid.cursor.point;
        let bottom = term.bottommost_line().0;
        let last = (cursor.line.0 + 1..=bottom)
            .rev()
            .find(|&l| !grid[Line(l)].is_clear())
            .unwrap_or(cursor.line.0);
        Kept {
            rows: (from.0..=last).map(|l| grid[Line(l)].clone()).collect(),
            dy: (cursor.line - from).0 as usize,
            column: cursor.column.0,
            wrap_next: grid.cursor.input_needs_wrap,
        }
    }

    /// Where the rows start on the screen now, and the logical lines from `prompt`'s row to there.
    /// The row above no longer wraps into them: they are not reflowed with it.
    pub fn start<T>(&self, term: &mut Term<T>, prompt: Line) -> (Line, usize) {
        let from = Line((term.grid().cursor.point.line.0 - self.dy as i32).max(0));
        if from > term.topmost_line() {
            let last = term.last_column();
            term.grid_mut()[Line(from.0 - 1)][last]
                .flags
                .remove(Flags::WRAPLINE);
        }
        let lines = (prompt.max(term.topmost_line()).0..from.0)
            .filter(|&l| !wraps(term, Line(l)))
            .count();
        (from, lines)
    }

    /// Resizes `term`, with the rows from `from` down replaced by these, cut or padded to the new
    /// width. Returns the row they start on.
    pub fn resize<T: EventListener>(&self, term: &mut Term<T>, size: TermSize, from: Line) -> Line {
        // Blank while the rows above reflow, the cursor on the first of them.
        for l in from.0..=term.bottommost_line().0 {
            term.grid_mut()[Line(l)].reset(&Cell::default());
        }
        let cursor = &mut term.grid_mut().cursor;
        cursor.point = Point::new(from, Column(0));
        cursor.input_needs_wrap = false;
        // The first line that starts on the screen, as logical lines above `from`.
        let first =
            (0..from.0).find(|&l| Line(l) == term.topmost_line() || !wraps(term, Line(l - 1)));
        let on_screen = first.map_or(0, |first| {
            (first..from.0).filter(|&l| !wraps(term, Line(l))).count()
        });
        term.resize(size);
        let lines = term.screen_lines() as i32;
        let (used, dy) = (self.rows.len() as i32, self.dy as i32);
        // Rows that reflowed into more can push that line into the history though the screen has
        // room below: as many rows come back (alacritty pulls them as rows are added), unless the
        // view is up there.
        let at = term.grid().cursor.point.line;
        let pushed = -lines_up(term, at, on_screen).0;
        let back = pushed.min(lines - at.0 - used);
        if back > 0 && term.grid().display_offset() == 0 {
            let columns = term.columns();
            term.resize(TermSize::new(columns, (lines - back) as usize));
            term.resize(TermSize::new(columns, lines as usize));
        }
        let mut top = term.grid().cursor.point.line.0;
        // Up until they all fit, the cursor's row staying on the screen.
        let up = (top + used - lines).min(top + dy).max(0);
        if up > 0 {
            term.grid_mut()
                .scroll_up(&(Line(0)..Line(lines)), up as usize);
            top -= up;
        }
        let width = term.columns();
        let history = term.history_size() as i32;
        for (line, row) in (top..lines).zip(&self.rows) {
            if line < -history {
                continue;
            }
            let into = &mut term.grid_mut()[Line(line)];
            for c in 0..width.min(row.len()) {
                into[Column(c)] = row[Column(c)].clone();
            }
            let wrapped = row
                .last()
                .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
            if width < row.len() {
                // Half a wide character.
                let end = &mut into[Column(width - 1)];
                if end
                    .flags
                    .intersects(Flags::WIDE_CHAR | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    *end = Cell::default();
                }
            } else if width > row.len() {
                into[Column(row.len() - 1)].flags.remove(Flags::WRAPLINE);
            }
            if wrapped {
                into[Column(width - 1)].flags.insert(Flags::WRAPLINE);
            }
        }
        let cursor = &mut term.grid_mut().cursor;
        cursor.point = Point::new(
            Line((top + dy).clamp(0, lines - 1)),
            Column(self.column.min(width - 1)),
        );
        cursor.input_needs_wrap = self.wrap_next && self.column == width - 1;
        Line(top)
    }
}

/// The first row of the logical line `lines` above `from`'s.
pub fn lines_up<T>(term: &Term<T>, from: Line, lines: usize) -> Line {
    let top = term.topmost_line();
    let mut row = from.max(top);
    for _ in 0..lines {
        if row <= top {
            break;
        }
        row -= 1;
        while row > top && wraps(term, row - 1) {
            row -= 1;
        }
    }
    row
}
