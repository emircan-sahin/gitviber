//! Unicode placeholders of the Kitty graphics protocol: a program writes cells of U+10EEEE whose
//! colours name a picture and whose combining marks name the row and column of it, so the picture
//! lives in the text: it scrolls, reflows and is overwritten with it.
//!
//! <https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders>

use alacritty_terminal::grid::Row;
use alacritty_terminal::index::Column;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::vte::ansi::{Color, Rgb};
use gpui::{Bounds, Pixels, Point, Size, point, px, size};

use crate::marks::is_mark_char;

pub const PLACEHOLDER: char = '\u{10EEEE}';

/// A mark stands for its place in this list, kitty's `gen/rowcolumn-diacritics.txt`.
const DIACRITICS: [char; 297] = [
    '\u{0305}',
    '\u{030D}',
    '\u{030E}',
    '\u{0310}',
    '\u{0312}',
    '\u{033D}',
    '\u{033E}',
    '\u{033F}',
    '\u{0346}',
    '\u{034A}',
    '\u{034B}',
    '\u{034C}',
    '\u{0350}',
    '\u{0351}',
    '\u{0352}',
    '\u{0357}',
    '\u{035B}',
    '\u{0363}',
    '\u{0364}',
    '\u{0365}',
    '\u{0366}',
    '\u{0367}',
    '\u{0368}',
    '\u{0369}',
    '\u{036A}',
    '\u{036B}',
    '\u{036C}',
    '\u{036D}',
    '\u{036E}',
    '\u{036F}',
    '\u{0483}',
    '\u{0484}',
    '\u{0485}',
    '\u{0486}',
    '\u{0487}',
    '\u{0592}',
    '\u{0593}',
    '\u{0594}',
    '\u{0595}',
    '\u{0597}',
    '\u{0598}',
    '\u{0599}',
    '\u{059C}',
    '\u{059D}',
    '\u{059E}',
    '\u{059F}',
    '\u{05A0}',
    '\u{05A1}',
    '\u{05A8}',
    '\u{05A9}',
    '\u{05AB}',
    '\u{05AC}',
    '\u{05AF}',
    '\u{05C4}',
    '\u{0610}',
    '\u{0611}',
    '\u{0612}',
    '\u{0613}',
    '\u{0614}',
    '\u{0615}',
    '\u{0616}',
    '\u{0617}',
    '\u{0657}',
    '\u{0658}',
    '\u{0659}',
    '\u{065A}',
    '\u{065B}',
    '\u{065D}',
    '\u{065E}',
    '\u{06D6}',
    '\u{06D7}',
    '\u{06D8}',
    '\u{06D9}',
    '\u{06DA}',
    '\u{06DB}',
    '\u{06DC}',
    '\u{06DF}',
    '\u{06E0}',
    '\u{06E1}',
    '\u{06E2}',
    '\u{06E4}',
    '\u{06E7}',
    '\u{06E8}',
    '\u{06EB}',
    '\u{06EC}',
    '\u{0730}',
    '\u{0732}',
    '\u{0733}',
    '\u{0735}',
    '\u{0736}',
    '\u{073A}',
    '\u{073D}',
    '\u{073F}',
    '\u{0740}',
    '\u{0741}',
    '\u{0743}',
    '\u{0745}',
    '\u{0747}',
    '\u{0749}',
    '\u{074A}',
    '\u{07EB}',
    '\u{07EC}',
    '\u{07ED}',
    '\u{07EE}',
    '\u{07EF}',
    '\u{07F0}',
    '\u{07F1}',
    '\u{07F3}',
    '\u{0816}',
    '\u{0817}',
    '\u{0818}',
    '\u{0819}',
    '\u{081B}',
    '\u{081C}',
    '\u{081D}',
    '\u{081E}',
    '\u{081F}',
    '\u{0820}',
    '\u{0821}',
    '\u{0822}',
    '\u{0823}',
    '\u{0825}',
    '\u{0826}',
    '\u{0827}',
    '\u{0829}',
    '\u{082A}',
    '\u{082B}',
    '\u{082C}',
    '\u{082D}',
    '\u{0951}',
    '\u{0953}',
    '\u{0954}',
    '\u{0F82}',
    '\u{0F83}',
    '\u{0F86}',
    '\u{0F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

/// The number a combining mark stands for.
pub fn diacritic(c: char) -> Option<u32> {
    DIACRITICS.binary_search(&c).ok().map(|n| n as u32)
}

/// Placeholder cells side by side that show one row of one image, drawn as one slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub col: usize,
    pub len: usize,
    pub image_id: u32,
    /// 0: any virtual placement of the image.
    pub placement_id: u32,
    /// The row of the image's cell box it shows, and the column its first cell does.
    pub image_row: u32,
    pub image_col: u32,
}

/// A colour read as an id, as the program sent it: no theme, contrast, dim or selection.
fn color_id(color: Color) -> u32 {
    match color {
        Color::Spec(Rgb { r, g, b }) => u32::from_be_bytes([0, r, g, b]),
        Color::Indexed(i) => i.into(),
        // SGR 30-37 and 90-97 are palette entries too; the default colour is none.
        Color::Named(n) if (n as usize) < 16 => n as u32,
        Color::Named(_) => 0,
    }
}

/// The runs in a row. A cell that leaves out marks takes them from the cell on its left, if that
/// one has its colours and nothing it does say differs.
pub fn runs(row: &Row<Cell>, cols: usize) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut left: Option<Run> = None;
    for col in 0..cols {
        let cell = &row[Column(col)];
        if cell.c != PLACEHOLDER {
            runs.extend(left.take());
            continue;
        }
        // A command's mark may share the cell, on the first column.
        let mut marks = cell
            .zerowidth()
            .unwrap_or_default()
            .iter()
            .filter(|c| !is_mark_char(**c))
            .map(|&c| diacritic(c));
        let image_row = marks.next().flatten();
        let image_col = marks.next().flatten();
        let high = marks.next().flatten().and_then(|n| u8::try_from(n).ok());
        let low = color_id(cell.fg);
        let placement_id = cell.underline_color().map_or(0, color_id);
        if let Some(run) = &mut left
            && run.image_id & 0xff_ffff == low
            && run.placement_id == placement_id
            && image_row.is_none_or(|r| r == run.image_row)
            && image_col.is_none_or(|c| c == run.image_col + run.len as u32)
            && high.is_none_or(|h| u32::from(h) == run.image_id >> 24)
        {
            run.len += 1;
            continue;
        }
        runs.extend(left.replace(Run {
            col,
            len: 1,
            image_id: low | u32::from(high.unwrap_or(0)) << 24,
            placement_id,
            image_row: image_row.unwrap_or(0),
            image_col: image_col.unwrap_or(0),
        }));
    }
    runs.extend(left);
    runs
}

/// Where a run whose first cell is at `at` draws its picture: the whole image's bounds, its
/// shape kept and centred in the placement's box of `cells` (columns, rows), and the run's own
/// cells inside the box, which are all of it that shows.
pub fn slice(
    run: &Run,
    cells: (usize, usize),
    image: (u32, u32),
    at: Point<Pixels>,
    cell: Size<Pixels>,
    scale: f32,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let (cols, rows) = (cells.0 as u32, cells.1 as u32);
    if run.image_row >= rows || run.image_col >= cols {
        return None;
    }
    let len = run.len.min((cols - run.image_col) as usize);
    let (cell_w, cell_h) = (f32::from(cell.width), f32::from(cell.height));
    let (box_w, box_h) = (cell_w * cols as f32, cell_h * rows as f32);
    let (w, h) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let fit = (box_w / w).min(box_h / h);
    let (w, h) = (w * fit, h * fit);
    // Whole device pixels from the box's corner: every row's slice then samples the same
    // picture at the same place, with no seam between them.
    let snap = |v: f32| (v * scale).round() / scale;
    let whole = Bounds::new(
        point(
            at.x - px(cell_w * run.image_col as f32) + px(snap((box_w - w) / 2.)),
            at.y - px(cell_h * run.image_row as f32) + px(snap((box_h - h) / 2.)),
        ),
        size(px(snap(w)), px(snap(h))),
    );
    Some((
        whole,
        Bounds::new(at, size(px(cell_w * len as f32), cell.height)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Line;
    use alacritty_terminal::term::{Config, Term, test::TermSize};
    use unicode_width::UnicodeWidthChar as _;

    /// The first row of a terminal that was sent `text`.
    fn row_runs(text: &str) -> Vec<Run> {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 2), VoidListener);
        crate::vt::Parser::new().advance(&mut term, text.as_bytes());
        runs(&term.grid()[Line(0)], 20)
    }

    /// A placeholder cell with these numbers as its marks.
    fn cell(marks: &[usize]) -> String {
        std::iter::once(PLACEHOLDER)
            .chain(marks.iter().map(|&n| DIACRITICS[n]))
            .collect()
    }

    fn run(col: usize, len: usize, image_id: u32, image_row: u32, image_col: u32) -> Run {
        Run {
            col,
            len,
            image_id,
            placement_id: 0,
            image_row,
            image_col,
        }
    }

    #[test]
    fn the_marks_are_kittys_297_and_stay_on_their_cell() {
        assert_eq!(DIACRITICS.len(), 297);
        assert_eq!((DIACRITICS[0], DIACRITICS[296]), ('\u{305}', '\u{1D244}'));
        assert!(DIACRITICS.is_sorted_by(|a, b| a < b));
        for (n, &c) in DIACRITICS.iter().enumerate() {
            assert_eq!(c.width(), Some(0), "{c:?} would take a cell of its own");
            assert_eq!(diacritic(c), Some(n as u32));
        }
        assert_eq!(diacritic('a'), None);
    }

    #[test]
    fn the_id_is_the_colour_as_sent_and_the_third_mark() {
        let one = |sgr: &str, marks: &[usize]| row_runs(&format!("{sgr}{}", cell(marks)))[0];
        assert_eq!(one("\x1b[38;2;1;2;3m", &[0, 0]).image_id, 0x010203);
        assert_eq!(one("\x1b[38;5;42m", &[0, 0]).image_id, 42);
        assert_eq!(one("\x1b[31m", &[0, 0]).image_id, 1);
        assert_eq!(one("\x1b[97m", &[0, 0]).image_id, 15);
        assert_eq!(one("", &[0, 0]).image_id, 0);
        assert_eq!(one("\x1b[38;5;42m", &[1, 2, 2]).image_id, 42 + (2 << 24));
        // Bold, dim and inverse change what a cell looks like, not what it names.
        assert_eq!(one("\x1b[1;2;7;31m", &[0, 0]).image_id, 1);
        let placed = one("\x1b[38;5;42;58;2;0;1;2m", &[3, 4]);
        assert_eq!(
            (placed.placement_id, placed.image_row, placed.image_col),
            (0x0102, 3, 4)
        );
        assert_eq!(one("\x1b[58;5;7m", &[0]).placement_id, 7);
    }

    #[test]
    fn a_cell_takes_the_marks_it_leaves_out_from_the_left() {
        let green = "\x1b[38;5;42m";
        // Only the first cell of a row says which.
        let text = format!("{green}{}{}{} x", cell(&[1, 0, 2]), cell(&[]), cell(&[1]));
        assert_eq!(row_runs(&text), [run(0, 3, 42 + (2 << 24), 1, 0)]);
        // Row and column given: the third mark comes along when the column follows on.
        let text = format!(
            "{green}{}{}{}",
            cell(&[0, 3, 2]),
            cell(&[0, 4]),
            cell(&[0, 9])
        );
        assert_eq!(
            row_runs(&text),
            [run(0, 2, 42 + (2 << 24), 0, 3), run(2, 1, 42, 0, 9)]
        );
        // Another row, another colour or a gap starts over at column 0.
        let text = format!(
            "{green}{}{}\x1b[38;5;43m{}{green} {}",
            cell(&[0, 0]),
            cell(&[1]),
            cell(&[]),
            cell(&[])
        );
        assert_eq!(
            row_runs(&text),
            [
                run(0, 1, 42, 0, 0),
                run(1, 1, 42, 1, 0),
                run(2, 1, 43, 0, 0),
                run(4, 1, 42, 0, 0)
            ]
        );
        // Another underline colour is another placement.
        let text = format!("{green}{}\x1b[58;5;1m{}", cell(&[0, 0]), cell(&[]));
        assert_eq!(row_runs(&text).len(), 2);
    }

    #[test]
    fn a_commands_mark_on_the_cell_isnt_read_as_a_row() {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 2), VoidListener);
        crate::vt::Parser::new()
            .advance(&mut term, format!("\x1b[38;5;5m{PLACEHOLDER}").as_bytes());
        // As the shell integration marks a row, here ahead of the cell's own mark.
        let first = &mut term.grid_mut()[Line(0)][Column(0)];
        first.push_zerowidth('\u{100007}');
        first.push_zerowidth(DIACRITICS[2]);
        assert_eq!(runs(&term.grid()[Line(0)], 20), [run(0, 1, 5, 2, 0)]);
    }

    #[test]
    fn the_picture_keeps_its_shape_centred_in_the_box() {
        let cell = size(px(10.), px(20.));
        let at = point(px(100.), px(200.));
        // A square image in 6 columns by 2 rows (60 x 40): 40 x 40, 10 from each side. The
        // second row's cells from the third column on show a part of it.
        let (whole, cells) = slice(&run(0, 9, 1, 1, 2), (6, 2), (8, 8), at, cell, 2.).unwrap();
        assert_eq!(
            whole,
            Bounds::new(point(px(90.), px(180.)), size(px(40.), px(40.)))
        );
        assert_eq!(cells, Bounds::new(at, size(px(40.), px(20.))));
        // A wide one is centred the other way.
        let (whole, _) = slice(&run(0, 6, 1, 0, 0), (6, 2), (120, 20), at, cell, 2.).unwrap();
        assert_eq!(
            whole,
            Bounds::new(point(px(100.), px(215.)), size(px(60.), px(10.)))
        );
        // Cells outside the box show nothing.
        assert!(slice(&run(0, 1, 1, 2, 0), (6, 2), (8, 8), at, cell, 2.).is_none());
        assert!(slice(&run(0, 1, 1, 0, 6), (6, 2), (8, 8), at, cell, 2.).is_none());
    }

    #[test]
    fn text_read_out_of_the_grid_leaves_them_out() {
        let text = format!("a{}{} b\u{301}", cell(&[0, 0, 1]), cell(&[]));
        assert_eq!(crate::marks::strip_marks(text), "a b\u{301}");
    }
}
