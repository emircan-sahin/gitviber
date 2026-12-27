//! Paints a pane's grid: only the rows on screen, text shaped a line per run of ASCII (any other
//! glyph alone) and reused across frames while a row's cells stay the same, box drawing as
//! rectangles, then the selection, find's matches, the cursor, the command marks and an IME's
//! composition on top.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line, Point as GridPoint};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle as MouseCursor, DispatchPhase, Element,
    ElementId, ElementInputHandler, Entity, Font, FontFeatures, FontStyle, FontWeight,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent, Pixels, RenderImage,
    Rgba, ScrollWheelEvent, ShapedLine, SharedString, Style, TextAlign, TextRun, Window, fill,
    outline, point, px, relative, size,
};

use crate::boxdraw::{self, Glyph};
use crate::config::TerminalTheme;
use crate::marks::{is_mark_char, mark_on};
use crate::pane::{Metrics, PAD_BOTTOM, PAD_LEFT, PAD_RIGHT, PAD_TOP, TerminalPane};
use crate::placeholder::{self, PLACEHOLDER};

type RowKey = (u64, Option<(usize, usize)>);

/// Rows shaped in the last frame, by their cells' hash: a row that only moved (scrolling) or
/// didn't change is painted from here. Holds a screenful; cleared on a resize, font or theme change.
#[derive(Default)]
pub(crate) struct RowCache {
    rows: HashMap<RowKey, Rc<RowShape>>,
    key: u64,
}

impl RowCache {
    pub fn clear(&mut self) {
        self.rows = HashMap::new();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Deco {
    Under,
    Double,
    Curl,
    Dotted,
    Dashed,
    Strike,
}

#[derive(Default)]
pub(crate) struct RowShape {
    texts: Vec<(usize, ShapedLine)>,
    backgrounds: Vec<(usize, usize, Hsla)>,
    decorations: Vec<(usize, usize, Deco, Hsla)>,
    boxes: Vec<(usize, usize, Glyph, Hsla)>,
}

pub(crate) struct TerminalElement {
    pane: Entity<TerminalPane>,
}

impl TerminalElement {
    pub fn new(pane: Entity<TerminalPane>) -> Self {
        TerminalElement { pane }
    }
}

impl IntoElement for TerminalElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

struct CursorPaint {
    bounds: Bounds<Pixels>,
    shape: CursorShape,
    text: Option<ShapedLine>,
}

pub(crate) struct Frame {
    hitbox: Hitbox,
    metrics: Metrics,
    background: Hsla,
    /// How far an unfocused pane's content fades into that background (`TerminalPane::dim`).
    dim: f32,
    rows: Vec<(Pixels, Rc<RowShape>)>,
    /// Inline graphics (Kitty / iTerm2) painted behind text (`z < 0`) and above text (`z >= 0`).
    behind_images: Vec<(Bounds<Pixels>, Arc<RenderImage>)>,
    front_images: Vec<(Bounds<Pixels>, Arc<RenderImage>)>,
    /// Pictures at Unicode placeholders: the whole image's bounds, and the cells it shows in.
    placeholders: Vec<(Bounds<Pixels>, Bounds<Pixels>, Arc<RenderImage>)>,
    highlights: Vec<(Bounds<Pixels>, Hsla)>,
    cursor: Option<CursorPaint>,
    cursor_color: Hsla,
    marks: Vec<(Bounds<Pixels>, Hsla)>,
    preedit: Option<(Bounds<Pixels>, ShapedLine)>,
    scrollbar: Option<(Bounds<Pixels>, Hsla)>,
    takes_mouse: bool,
    /// The hovered link's underline, a row at a time; it takes the pointer.
    link: Vec<Bounds<Pixels>>,
    link_color: Hsla,
    font_size: f32,
    baseline: Pixels,
    descent: Pixels,
    x_height: Pixels,
    /// Where the rows show: between rows, the grid's own height, so the rows slide under its edges.
    clip: Bounds<Pixels>,
}

/// FNV-1a over a row's cells: what decides whether its shape can be reused. Also whether it has
/// picture placeholders, seen on the same pass so other rows cost nothing more.
fn hash_row(row: &Row<Cell>, cols: usize) -> (u64, bool) {
    let mut pictured = false;
    let mut h: u64 = 0xcbf29ce484222325;
    let mut mix = |v: u64| h = (h ^ v).wrapping_mul(0x100000001b3);
    for col in 0..cols {
        let cell = &row[Column(col)];
        pictured |= cell.c == PLACEHOLDER;
        mix(cell.c as u64);
        mix(color_key(cell.fg) as u64 | (color_key(cell.bg) as u64) << 32);
        mix(cell.flags.bits() as u64);
        if let Some(extra) = cell.zerowidth() {
            for c in extra {
                mix(*c as u64);
            }
        }
        if let Some(c) = cell.underline_color() {
            mix(color_key(c) as u64 ^ 0x5555);
        }
    }
    (h, pictured)
}

fn color_key(c: Color) -> u32 {
    match c {
        Color::Named(n) => 0x1000_0000 | n as u32,
        Color::Spec(Rgb { r, g, b }) => 0x2000_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32,
        Color::Indexed(i) => 0x3000_0000 | i as u32,
    }
}

fn rgb(c: Rgb) -> Hsla {
    Rgba {
        r: c.r as f32 / 255.,
        g: c.g as f32 / 255.,
        b: c.b as f32 / 255.,
        a: 1.,
    }
    .into()
}

/// xterm's 256 colors past the 16: the 6×6×6 cube, then the greys.
fn indexed(i: u8, theme: &TerminalTheme) -> Hsla {
    match i {
        0..16 => theme.ansi[i as usize],
        16..232 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            rgb(Rgb {
                r: level(i / 36),
                g: level((i / 6) % 6),
                b: level(i % 6),
            })
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            rgb(Rgb { r: v, g: v, b: v })
        }
    }
}

struct Palette<'a> {
    theme: &'a TerminalTheme,
    /// A program's own colors, copied: rows are shaped after the terminal's lock is let go.
    colors: Colors,
    bold_is_bright: bool,
    selected: Option<(usize, usize)>,
}

impl Palette<'_> {
    fn named(&self, n: NamedColor) -> Hsla {
        if let Some(c) = self.colors[n] {
            return rgb(c);
        }
        let t = self.theme;
        match n {
            NamedColor::Foreground | NamedColor::BrightForeground => t.foreground,
            NamedColor::Background => t.background,
            NamedColor::Cursor => t.cursor,
            NamedColor::DimForeground => t.foreground.opacity(0.5),
            n if (n as usize) < 16 => self.index(n as u8),
            // DimBlack..DimWhite.
            n => self
                .index(
                    (n as usize)
                        .saturating_sub(NamedColor::DimBlack as usize)
                        .min(7) as u8,
                )
                .opacity(0.5),
        }
    }

    fn index(&self, i: u8) -> Hsla {
        match self.colors[i as usize] {
            Some(c) => rgb(c),
            None => indexed(i, self.theme),
        }
    }

    fn color(&self, c: Color, bright: bool) -> Hsla {
        match c {
            Color::Named(n) if bright && (n as usize) < 8 => self.index(n as u8 + 8),
            Color::Named(n) => self.named(n),
            Color::Indexed(i) if bright && i < 8 => self.index(i + 8),
            Color::Indexed(i) => self.index(i),
            Color::Spec(c) => rgb(c),
        }
    }

    /// A cell's text and background colors after bold, dim, inverse and hidden.
    fn cell(&self, cell: &Cell, col: usize) -> (Hsla, Hsla, bool) {
        let bold = cell.flags.contains(Flags::BOLD);
        let mut fg = self.color(cell.fg, bold && self.bold_is_bright);
        let mut bg = self.color(cell.bg, false);
        let mut default_bg = cell.bg == Color::Named(NamedColor::Background);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
            default_bg = false;
        }
        if let Some(color) = self.theme.selection_text
            && self.selected.is_some_and(|(a, b)| (a..=b).contains(&col))
        {
            fg = color;
        } else {
            // On a light background dim text is lifted before it's dimmed, or dim white is no
            // text at all, and blocks and powerline arrows keep their colors: they are pictures
            // that have to meet their neighbors'.
            let light = luminance(self.theme.background) > 0.5;
            let dim = cell.flags.contains(Flags::DIM);
            // Text in the terminal's own default color, which no program chose. Inverse text
            // takes its color from the background.
            let own = cell.fg == Color::Named(NamedColor::Foreground)
                && !cell.flags.contains(Flags::INVERSE)
                && self.colors[NamedColor::Foreground].is_none();
            let picture = matches!(cell.c, '\u{2580}'..='\u{259f}' | '\u{e0b0}'..='\u{e0d7}');
            // Box drawing is a frame, not text: its faint greys stay faint.
            if matches!(cell.c, '\u{2500}'..='\u{257f}') {
                if light || !dim {
                    fg = lift_contrast(fg, bg, self.theme.minimum_contrast);
                }
            } else if (light && !picture) || (!light && !dim) {
                fg = readable(fg, own, bg, self.theme);
            }
            if dim {
                fg = fg.opacity(0.5);
            }
        }
        (fg, bg, default_bg)
    }
}

fn luminance(c: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = c.to_rgb();
    let lin = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Under this contrast nobody writing for a light terminal prints text.
const FAINT_CONTRAST: f32 = 1.7;
/// The same for the terminal's default text on a dark cell, a program's own (a diff's added
/// line): it is dark now, where the program counted on a light one.
const FAINT_ON_DARK: f32 = 3.;
/// A color whose sRGB channels are closer together than this reads as a grey.
const GREY_SPREAD: f32 = 0.22;

/// A program's text color as drawn on `bg`: kept at the theme's minimum contrast. In a light app
/// a grey that all but vanishes on a light background was picked for a dark terminal, so its
/// lightness is mirrored first: white, the main text there, comes out darkest.
pub fn text_color(fg: Hsla, bg: Hsla, theme: &TerminalTheme) -> Hsla {
    readable(fg, false, bg, theme)
}

/// [`text_color`], for a cell that may hold the terminal's `own` default text color. On a dark
/// cell that one is mirrored too; a program's own greys there were chosen for it.
fn readable(mut fg: Hsla, own: bool, bg: Hsla, theme: &TerminalTheme) -> Hsla {
    if theme.light_app {
        fg = mirror_faint_grey(fg, own, bg);
    }
    lift_contrast(fg, bg, theme.minimum_contrast)
}

/// `fg` with its perceived lightness (CIE L*) turned to 100 - L*, if it is a grey too faint on
/// `bg`; its tint stays.
fn mirror_faint_grey(fg: Hsla, own: bool, bg: Hsla) -> Hsla {
    let c = fg.to_rgb();
    let spread = c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b);
    if fg.a < 1. || spread >= GREY_SPREAD {
        return fg;
    }
    let (y, behind) = (luminance(fg), luminance(bg));
    let faint = match behind < 0.18 {
        true if own => FAINT_ON_DARK,
        true => return fg,
        false => FAINT_CONTRAST,
    };
    if ratio(y, behind) >= faint {
        return fg;
    }
    let lightness = if y > 0.008856 {
        116. * y.cbrt() - 16.
    } else {
        903.3 * y
    };
    let mirrored = 100. - lightness;
    let to = if mirrored > 8. {
        ((mirrored + 16.) / 116.).powi(3)
    } else {
        mirrored / 903.3
    };
    let encode = |v: f32| {
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    };
    let shift = encode(to) - encode(y);
    let moved = |v: f32| (v + shift).clamp(0., 1.);
    Rgba {
        r: moved(c.r),
        g: moved(c.g),
        b: moved(c.b),
        a: c.a,
    }
    .into()
}

/// `fg` moved toward white or black by the smallest lightness shift that reaches `min` contrast.
pub fn lift_contrast(fg: Hsla, bg: Hsla, min: f32) -> Hsla {
    if min <= 1. || fg.a < 1. {
        return fg;
    }
    let lb = luminance(bg);
    if ratio(luminance(fg), lb) >= min {
        return fg;
    }
    let toward = if ratio(1., lb) >= ratio(0., lb) {
        1.
    } else {
        0.
    };
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut best = fg;
    for _ in 0..12 {
        let mid = (lo + hi) * 0.5;
        let mut cand = fg;
        cand.l = fg.l + (toward - fg.l) * mid;
        if ratio(luminance(cand), lb) >= min {
            best = cand;
            hi = mid;
        } else {
            lo = mid;
        }
    }
    if ratio(luminance(best), lb) < min {
        best.l = toward;
    }
    best
}

struct Fonts {
    regular: Font,
    bold: Font,
    italic: Font,
    bold_italic: Font,
}

pub fn terminal_bold_weight(weight: f32) -> f32 {
    (weight + 200.).clamp(700., 900.)
}

impl Fonts {
    fn new(family: &SharedString, weight: f32) -> Self {
        let font = |w: f32, style| Font {
            family: family.clone(),
            // `disable_ligatures` turns off `calt` only: a font's `fi` would take one glyph for
            // two cells, and gpui places the glyphs after it a cell short.
            features: FontFeatures(Arc::new(vec![("calt".into(), 0), ("liga".into(), 0)])),
            fallbacks: None,
            weight: FontWeight(w),
            style,
        };
        let bold = terminal_bold_weight(weight);
        Fonts {
            regular: font(weight, FontStyle::Normal),
            bold: font(bold, FontStyle::Normal),
            italic: font(weight, FontStyle::Italic),
            bold_italic: font(bold, FontStyle::Italic),
        }
    }

    fn for_flags(&self, flags: Flags) -> &Font {
        match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
            (false, false) => &self.regular,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (true, true) => &self.bold_italic,
        }
    }
}

/// A run of narrow ASCII cells, with the spaces between them, shaped as one line.
struct Segment {
    start: usize,
    text: String,
    runs: Vec<TextRun>,
}

fn build_row(
    row: &Row<Cell>,
    cols: usize,
    palette: &Palette,
    fonts: &Fonts,
    font_size: Pixels,
    cell_w: Pixels,
    window: &Window,
) -> RowShape {
    let mut shape = RowShape::default();
    let mut seg: Option<Segment> = None;
    let shape_segment = |seg: Segment, shape: &mut RowShape| {
        let line =
            window
                .text_system()
                .shape_line(seg.text.into(), font_size, &seg.runs, Some(cell_w));
        shape.texts.push((seg.start, line));
    };
    let mut col = 0;
    let mut gap = 0;
    while col < cols {
        let cell = &row[Column(col)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            if let Some(s) = seg.take() {
                shape_segment(s, &mut shape);
            }
            col += 1;
            continue;
        }
        let width = if cell.flags.contains(Flags::WIDE_CHAR) {
            2.min(cols - col)
        } else {
            1
        };
        let (fg, bg, default_bg) = palette.cell(cell, col);
        if !default_bg {
            match shape.backgrounds.last_mut() {
                Some((_, end, c)) if *end == col && *c == bg => *end = col + width,
                _ => shape.backgrounds.push((col, col + width, bg)),
            }
        }
        // A placeholder is its picture's, never a glyph: without one, only its background.
        let hidden = cell.flags.contains(Flags::HIDDEN) || cell.c == PLACEHOLDER;
        if !hidden {
            let deco = if cell.flags.contains(Flags::STRIKEOUT) {
                Some(Deco::Strike)
            } else {
                None
            };
            let under = if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                Some(Deco::Double)
            } else if cell.flags.contains(Flags::UNDERCURL) {
                Some(Deco::Curl)
            } else if cell.flags.contains(Flags::DOTTED_UNDERLINE) {
                Some(Deco::Dotted)
            } else if cell.flags.contains(Flags::DASHED_UNDERLINE) {
                Some(Deco::Dashed)
            } else if cell.flags.contains(Flags::UNDERLINE) {
                Some(Deco::Under)
            } else {
                None
            };
            for d in [under, deco].into_iter().flatten() {
                let color = match (d, cell.underline_color()) {
                    (Deco::Strike, _) | (_, None) => fg,
                    (_, Some(c)) => palette.color(c, false),
                };
                match shape.decorations.iter_mut().rev().find(|x| x.2 == d) {
                    Some((_, end, _, c)) if *end == col && *c == color => *end = col + width,
                    _ => shape.decorations.push((col, col + width, d, color)),
                }
            }
        }
        let c = cell.c;
        let blank = c == ' ' || c == '\t' || hidden;
        // Anything else is shaped alone, as wide cells are: gpui puts a line's glyphs a cell
        // apart by count, and a narrow fallback glyph (Cyrillic і, Thai), a split vowel (Bengali)
        // or a right-to-left word reordered moved the rest of the line off its cells.
        let plain = c.is_ascii()
            && cell
                .zerowidth()
                .is_none_or(|z| z.iter().all(|c| is_mark_char(*c)));
        // A line's spaces stay in it: a line a word, each painted as a layer of its own, made
        // painting the rows most of a frame's time.
        if blank && width == 1 {
            gap += 1;
            col += 1;
            continue;
        }
        let boxed = if blank { None } else { boxdraw::glyph(c) };
        if (blank || boxed.is_some() || width == 2 || !plain)
            && let Some(s) = seg.take()
        {
            shape_segment(s, &mut shape);
        }
        if let Some(g) = boxed {
            shape.boxes.push((col, width, g, fg));
        } else if !blank {
            let font = fonts.for_flags(cell.flags);
            if seg.is_none() {
                gap = 0;
            }
            let s = seg.get_or_insert_with(|| Segment {
                start: col,
                text: String::new(),
                runs: Vec::new(),
            });
            // The spaces before it, styled as the glyph before them: nothing of them shows.
            if let Some(r) = s.runs.last_mut().filter(|_| gap > 0) {
                s.text.extend(std::iter::repeat_n(' ', gap));
                r.len += gap;
            }
            gap = 0;
            let before = s.text.len();
            s.text.push(c);
            for z in cell.zerowidth().into_iter().flatten() {
                if !is_mark_char(*z) {
                    s.text.push(*z);
                }
            }
            let len = s.text.len() - before;
            match s.runs.last_mut() {
                Some(r) if r.color == fg && r.font == *font => r.len += len,
                _ => s.runs.push(TextRun {
                    len,
                    font: font.clone(),
                    color: fg,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }),
            }
            if (width == 2 || !plain)
                && let Some(s) = seg.take()
            {
                shape_segment(s, &mut shape);
            }
        }
        col += width;
    }
    if let Some(s) = seg.take() {
        shape_segment(s, &mut shape);
    }
    shape
}

/// A line's spans `[from, to]` of columns on screen row `row`, for the selection and matches.
fn spans(
    start: GridPoint,
    end: GridPoint,
    block: bool,
    line: Line,
    cols: usize,
) -> Option<(usize, usize)> {
    if line < start.line || line > end.line {
        return None;
    }
    if block {
        let (a, b) = (
            start.column.0.min(end.column.0),
            start.column.0.max(end.column.0),
        );
        return Some((a, b));
    }
    let from = if line == start.line {
        start.column.0
    } else {
        0
    };
    let to = if line == end.line {
        end.column.0
    } else {
        cols - 1
    };
    (from <= to).then_some((from, to))
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let (config, theme) = {
            let p = self.pane.read(cx);
            (p.config.clone(), p.theme.clone())
        };
        let fonts = Fonts::new(&config.font_family, config.font_weight);
        let font_size = px(config.font_size);
        let scale = window.scale_factor();
        let ts = window.text_system();
        let font_id = ts.resolve_font(&fonts.regular);
        let advance = ts
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let ascent = f32::from(ts.ascent(font_id, font_size));
        let descent = f32::from(ts.descent(font_id, font_size)).abs();
        let x_height = ts.x_height(font_id, font_size);
        let snap = |v: f32| (v * scale).round() / scale;
        let cell_w = px((f32::from(advance) * scale).round().max(1.) / scale);
        // Round to nearest device pixel (Ghostty's Metrics.calc) and center the shared baseline.
        let cell_h = px(((ascent + descent) * config.line_height * scale)
            .round()
            .max(1.)
            / scale);
        let baseline = px(snap((f32::from(cell_h) - (ascent + descent)) / 2. + ascent));
        let origin = point(
            px(snap(f32::from(bounds.origin.x) + PAD_LEFT)),
            px(snap(f32::from(bounds.origin.y) + PAD_TOP)),
        );
        let room_w = f32::from(bounds.size.width) - PAD_LEFT - PAD_RIGHT;
        let room_h = f32::from(bounds.size.height) - PAD_TOP - PAD_BOTTOM;
        let metrics = Metrics {
            bounds,
            origin,
            cell: size(cell_w, cell_h),
            cell_px: (
                (f32::from(cell_w) * scale)
                    .round()
                    .clamp(1., f32::from(u16::MAX)) as u16,
                (f32::from(cell_h) * scale)
                    .round()
                    .clamp(1., f32::from(u16::MAX)) as u16,
            ),
            cols: (room_w / f32::from(cell_w)).floor().max(0.) as usize,
            rows: (room_h / f32::from(cell_h)).floor().max(0.) as usize,
        };
        self.pane.update(cx, |p, cx| {
            p.fit(metrics, cx);
            p.settle_scroll();
        });

        let pane = self.pane.read(cx);
        let mut emu = pane.session.emu.lock();
        let retired = emu.graphics.take_retired();
        let term = &emu.term;
        let grid = term.grid();
        let mode = *term.mode();
        let cols = term.columns();
        let screen = term.screen_lines();
        let offset = grid.display_offset() as i32;
        // A view between rows draws them higher by that part of a row, whole device pixels so no
        // edge blurs, and the row below it too. Checked under this lock: output since the pane
        // settled may have reset the view, and there's no row below the bottom.
        let frac = if offset > 0 && !mode.contains(TermMode::ALT_SCREEN) {
            pane.scroll_frac
        } else {
            0.
        };
        let shift = crate::pane::row_shift(frac, cell_h, scale);
        let shown = screen + (shift > px(0.)) as usize;
        let top = origin.y - shift;
        let mut palette = Palette {
            selected: None,
            theme: &theme,
            colors: *term.colors(),
            bold_is_bright: config.bold_is_bright,
        };

        // The shapes depend on the font, the cell size, grid width, scale, and palette changes.
        let mut key: u64 = 0xcbf29ce484222325;
        let mut mix = |v: u64| key = (key ^ v).wrapping_mul(0x100000001b3);
        mix(f32::from(cell_w).to_bits() as u64);
        mix(config.font_size.to_bits() as u64);
        mix(config.font_weight.to_bits() as u64);
        mix(config.line_height.to_bits() as u64);
        mix(config.bold_is_bright as u64);
        mix(scale.to_bits() as u64);
        mix(cols as u64);
        for i in 0..alacritty_terminal::term::color::COUNT {
            if let Some(c) = term.colors()[i] {
                mix((i as u64) << 24 | (c.r as u64) << 16 | (c.g as u64) << 8 | c.b as u64);
            }
        }
        let mut cache = pane.cache.borrow_mut();
        if cache.key != key {
            cache.clear();
            cache.key = key;
        }
        let mut next: HashMap<RowKey, Rc<RowShape>> = HashMap::with_capacity(shown);
        let mut rows: Vec<(Pixels, Option<Rc<RowShape>>)> = Vec::with_capacity(shown);
        // Rows to shape, copied out: the reader thread waits on the lock while it's held.
        let mut missed = Vec::new();
        let mut marks = Vec::new();
        let mut runs = Vec::new();
        let selection = term.selection.as_ref().and_then(|s| s.to_range(term));
        let selected = |line| {
            selection
                .as_ref()
                .and_then(|sel| spans(sel.start, sel.end, sel.is_block, line, cols))
        };
        for r in 0..shown {
            let line = Line(r as i32 - offset);
            let row = &grid[line];
            let (hash, pictured) = hash_row(row, cols);
            let h = (hash, theme.selection_text.and_then(|_| selected(line)));
            let y = top + cell_h * r as f32;
            // Read every frame, cached shape or not: a picture can come, change or go.
            if pictured {
                runs.extend(placeholder::runs(row, cols).into_iter().map(|run| (y, run)));
            }
            match next.get(&h).cloned().or_else(|| cache.rows.remove(&h)) {
                Some(shape) => {
                    next.insert(h, shape.clone());
                    rows.push((y, Some(shape)));
                }
                None => {
                    missed.push((rows.len(), h, row.clone()));
                    rows.push((y, None));
                }
            }
            if let Some(id) = mark_on(term, line)
                && let Some(ended) = emu.marks.command(id).and_then(|c| c.end.as_ref())
            {
                let failed = ended.end.exit.is_some_and(|e| e != 0);
                let dot = px(5.);
                let at = point(origin.x - px(8.), y + (cell_h - dot) / 2.);
                marks.push((
                    Bounds::new(at, size(dot, dot)),
                    if failed {
                        theme.destructive
                    } else {
                        theme.subtle
                    },
                ));
            }
        }
        let mut highlights = Vec::new();
        let row_bounds = |r: usize, from: usize, to: usize| {
            Bounds::new(
                point(origin.x + cell_w * from as f32, top + cell_h * r as f32),
                size(cell_w * (to + 1 - from) as f32, cell_h),
            )
        };
        if let Some(find) = pane.find.as_ref() {
            let (first, last) = (-offset, shown as i32 - 1 - offset);
            // Found before the rows that came since scrolled them up.
            let delta = emu.scrolled - find.scanned_at;
            for (i, m) in find.window.matches.iter().enumerate() {
                let (start, end) = (
                    crate::pane::shifted(*m.start(), delta),
                    crate::pane::shifted(*m.end(), delta),
                );
                if end.line.0 < first || start.line.0 > last {
                    continue;
                }
                let color = if find.current == Some(i) {
                    theme.find_current
                } else {
                    theme.find_match
                };
                for l in start.line.0.max(first)..=end.line.0.min(last) {
                    if let Some((a, b)) = spans(start, end, false, Line(l), cols) {
                        highlights.push((row_bounds((l + offset) as usize, a, b), color));
                    }
                }
            }
        }
        if selection.is_some() {
            for r in 0..shown {
                let line = Line(r as i32 - offset);
                if let Some((a, b)) = selected(line) {
                    highlights.push((row_bounds(r, a, b), theme.selection));
                }
            }
        }

        let on_screen = |l: i32| (0..shown as i32).contains(&(l + offset));
        // Each hinted link's box, under its label.
        if let Some(h) = pane.hints.as_ref() {
            for (_, link) in h
                .links
                .iter()
                .enumerate()
                .filter(|(i, _)| h.hints.shown(*i))
            {
                for (l, from, to) in link.spans(cols).filter(|s| on_screen(s.0)) {
                    if to > from {
                        highlights.push((
                            row_bounds((l + offset) as usize, from, to - 1),
                            theme.primary.opacity(0.18),
                        ));
                    }
                }
            }
        }
        let link_t = stroke_thickness(config.font_size, scale);
        let link: Vec<Bounds<Pixels>> = pane
            .hovered_link()
            .map(|link| {
                link.spans(cols)
                    .filter(|s| on_screen(s.0) && s.2 > s.1)
                    .map(|(l, from, to)| {
                        let row_y = top + cell_h * (l + offset) as f32;
                        let y = underline_y(row_y, cell_h, baseline, px(descent), link_t, scale);
                        Bounds::new(
                            point(origin.x + cell_w * from as f32, y),
                            size(cell_w * (to - from) as f32, link_t),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let style = term.cursor_style();
        let cursor_point = grid.cursor.point;
        let cursor_row = cursor_point.line.0 + offset;
        let blink_off = style.blinking && config.cursor_blink && !pane.blink_visible;
        let mut cursor = None;
        if mode.contains(TermMode::SHOW_CURSOR)
            && (0..shown as i32).contains(&cursor_row)
            && !blink_off
            && pane.ime.is_none()
        {
            let cell = &grid[cursor_point];
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let at = point(
                origin.x + cell_w * cursor_point.column.0 as f32,
                top + cell_h * cursor_row as f32,
            );
            let w = if wide { cell_w * 2. } else { cell_w };
            let shape = if pane.focused {
                style.shape
            } else {
                CursorShape::HollowBlock
            };
            let text = (shape == CursorShape::Block
                && cell.c != ' '
                && cell.c != '\t'
                && cell.c != PLACEHOLDER
                && boxdraw::glyph(cell.c).is_none())
            .then(|| {
                let run = TextRun {
                    len: cell.c.len_utf8(),
                    font: fonts.for_flags(cell.flags).clone(),
                    color: theme.cursor_text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(cell.c.to_string().into(), font_size, &[run], None)
            });
            cursor = Some(CursorPaint {
                bounds: Bounds::new(at, size(w, cell_h)),
                shape,
                text,
            });
        }

        let default_fg = palette.named(NamedColor::Foreground);
        let default_bg = palette.named(NamedColor::Background);
        let preedit = pane.ime.as_ref().filter(|t| !t.is_empty()).map(|text| {
            let run = TextRun {
                len: text.len(),
                font: fonts.regular.clone(),
                color: default_fg,
                background_color: Some(default_bg),
                underline: Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: Some(default_fg),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let line =
                window
                    .text_system()
                    .shape_line(text.clone().into(), font_size, &[run], None);
            let at = point(
                origin.x + cell_w * cursor_point.column.0 as f32,
                top + cell_h * cursor_row.max(0) as f32,
            );
            (Bounds::new(at, size(line.width, cell_h)), line)
        });

        let history = term.history_size();
        let scrollbar = (offset > 0 && history > 0).then(|| {
            let track = cell_h * screen as f32;
            let total = (history + screen) as f32;
            let thumb = (track * (screen as f32 / total)).max(px(20.));
            let at = offset as f32 - frac;
            let y = origin.y + (track - thumb) * (1. - at / history as f32);
            let x = bounds.origin.x + bounds.size.width - px(7.);
            (
                Bounds::new(point(x, y), size(px(5.), thumb)),
                theme.foreground.opacity(0.3),
            )
        });

        let mut placeholders = Vec::new();
        for (y, run) in runs {
            let Some(picture) = emu.graphics.picture(run.image_id, run.placement_id) else {
                continue;
            };
            let at = point(origin.x + cell_w * run.col as f32, y);
            let cell = size(cell_w, cell_h);
            if let Some((whole, cells)) =
                placeholder::slice(&run, picture.cells, picture.size, at, cell, scale)
            {
                placeholders.push((whole, cells, picture.render));
            }
        }

        let takes_mouse = mode.intersects(TermMode::MOUSE_MODE);
        let alt_screen = mode.contains(TermMode::ALT_SCREEN);
        let mut behind_images = Vec::new();
        let mut front_images = Vec::new();
        if !emu.graphics.placements().is_empty() {
            let mut visible: Vec<_> = emu
                .graphics
                .placements()
                .iter()
                .filter(|p| p.alt_screen == alt_screen)
                .filter_map(|p| {
                    let screen_row = if alt_screen {
                        p.anchor_line
                    } else {
                        p.anchor_line - emu.scrolled as i64 + i64::from(offset)
                    };
                    if screen_row + p.rows as i64 <= 0 || screen_row >= shown as i64 {
                        return None;
                    }
                    let box_w = f32::from(cell_w) * p.cols as f32;
                    let box_h = f32::from(cell_h) * p.rows as f32;
                    let img_w = p.pixel_size.0.max(1) as f32;
                    let img_h = p.pixel_size.1.max(1) as f32;
                    let fit = (box_w / img_w).min(box_h / img_h);
                    let at = point(
                        origin.x + cell_w * p.col as f32 + px(p.cell_offset.0 as f32 / scale),
                        top + cell_h * screen_row as f32 + px(p.cell_offset.1 as f32 / scale),
                    );
                    let img_bounds = Bounds::new(at, size(px(img_w * fit), px(img_h * fit)));
                    Some((p.z_index, img_bounds, p.render.clone()))
                })
                .collect();
            visible.sort_by_key(|(z, _, _)| *z);
            for (z, img_bounds, render) in visible {
                if z < 0 {
                    behind_images.push((img_bounds, render));
                } else {
                    front_images.push((img_bounds, render));
                }
            }
        }
        let clip = if shift > px(0.) {
            Bounds::new(
                point(bounds.origin.x, origin.y),
                size(bounds.size.width, cell_h * screen as f32),
            )
        } else {
            bounds
        };
        drop(emu);
        for (i, h, row) in missed {
            let shape = match next.get(&h) {
                Some(shape) => shape.clone(),
                None => {
                    palette.selected = h.1;
                    let shape = Rc::new(build_row(
                        &row, cols, &palette, &fonts, font_size, cell_w, window,
                    ));
                    next.insert(h, shape.clone());
                    shape
                }
            };
            rows[i].1 = Some(shape);
        }
        cache.rows = next;
        drop(cache);
        for image in retired {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
        let rows: Vec<(Pixels, Rc<RowShape>)> = rows
            .into_iter()
            .map(|(y, shape)| (y, shape.unwrap_or_default()))
            .collect();
        Frame {
            hitbox,
            metrics,
            background: default_bg,
            dim: self.pane.read(cx).dim,
            rows,
            behind_images,
            front_images,
            placeholders,
            highlights,
            cursor,
            cursor_color: palette.named(NamedColor::Cursor),
            marks,
            preedit,
            scrollbar,
            takes_mouse,
            link,
            link_color: default_fg,
            font_size: config.font_size,
            baseline,
            descent: px(descent),
            x_height,
            clip,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let m = frame.metrics;
        let (cw, ch) = (m.cell.width, m.cell.height);
        window.paint_quad(fill(bounds, frame.background));
        window.set_cursor_style(
            if !frame.link.is_empty() {
                MouseCursor::PointingHand
            } else if frame.takes_mouse {
                MouseCursor::Arrow
            } else {
                MouseCursor::IBeam
            },
            &frame.hitbox,
        );
        window.with_content_mask(Some(gpui::ContentMask { bounds: frame.clip }), |window| {
            for (y, row) in &frame.rows {
                for &(from, to, color) in &row.backgrounds {
                    let b = Bounds::new(
                        point(m.origin.x + cw * from as f32, *y),
                        size(cw * (to - from) as f32, ch),
                    );
                    window.paint_quad(fill(b, color));
                }
            }
            for (b, color) in &frame.highlights {
                window.paint_quad(fill(*b, *color));
            }
            // Over the selection's background and under the block cursor, as kitty layers them.
            for (whole, cells, image) in &frame.placeholders {
                window.with_content_mask(Some(gpui::ContentMask { bounds: *cells }), |window| {
                    let _ = window.paint_image(
                        *whole,
                        *whole,
                        Corners::default(),
                        image.clone(),
                        0,
                        false,
                    );
                });
            }
            if let Some(c) = frame
                .cursor
                .as_ref()
                .filter(|c| c.shape == CursorShape::Block)
            {
                window.paint_quad(fill(c.bounds, frame.cursor_color));
            }
            for (img_bounds, image) in &frame.behind_images {
                let _ = window.paint_image(
                    *img_bounds,
                    *img_bounds,
                    Corners::default(),
                    image.clone(),
                    0,
                    false,
                );
            }
            let paint_aligned =
                |line: &ShapedLine, x: Pixels, y: Pixels, window: &mut Window, cx: &mut App| {
                    let seg_baseline = (ch - line.ascent - line.descent) / 2. + line.ascent;
                    let at = point(x, y + (frame.baseline - seg_baseline));
                    let mut paint = || line.paint(at, ch, TextAlign::Left, None, window, cx);
                    #[cfg(target_os = "macos")]
                    let _ = gpui_apple::AppleTextSystem::without_dilation(&mut paint);
                    #[cfg(not(target_os = "macos"))]
                    let _ = paint();
                };
            for (y, row) in &frame.rows {
                for (col, line) in &row.texts {
                    paint_aligned(line, m.origin.x + cw * *col as f32, *y, window, cx);
                }
                for &(col, width, glyph, color) in &row.boxes {
                    let cell = Bounds::new(
                        point(m.origin.x + cw * col as f32, *y),
                        size(cw * width as f32, ch),
                    );
                    boxdraw::paint(glyph, cell, color, frame.font_size, window);
                }
                for &(from, to, deco, color) in &row.decorations {
                    paint_decoration(
                        deco,
                        m.origin.x + cw * from as f32,
                        cw * (to - from) as f32,
                        *y,
                        ch,
                        frame.font_size,
                        frame.baseline,
                        frame.descent,
                        frame.x_height,
                        color,
                        window,
                    );
                }
            }
            for (img_bounds, image) in &frame.front_images {
                let _ = window.paint_image(
                    *img_bounds,
                    *img_bounds,
                    Corners::default(),
                    image.clone(),
                    0,
                    false,
                );
            }
            if let Some(c) = frame.cursor.as_ref() {
                let b = c.bounds;
                match c.shape {
                    CursorShape::Block => {
                        if let Some(text) = &c.text {
                            paint_aligned(text, b.origin.x, b.origin.y, window, cx);
                        }
                    }
                    CursorShape::Beam => window.paint_quad(fill(
                        Bounds::new(b.origin, size(px(1. / window.scale_factor()), ch)),
                        frame.cursor_color,
                    )),
                    CursorShape::Underline => window.paint_quad(fill(
                        Bounds::new(
                            point(b.origin.x, b.origin.y + ch - px(2.)),
                            size(b.size.width, px(2.)),
                        ),
                        frame.cursor_color,
                    )),
                    CursorShape::HollowBlock => {
                        window.paint_quad(outline(b, frame.cursor_color, BorderStyle::Solid))
                    }
                    CursorShape::Hidden => {}
                }
            }
            if let Some((b, line)) = &frame.preedit {
                window.paint_quad(fill(*b, frame.background));
                paint_aligned(line, b.origin.x, b.origin.y, window, cx);
            }
            for b in &frame.link {
                window.paint_quad(fill(*b, frame.link_color));
            }
            for (b, color) in &frame.marks {
                window.paint_quad(gpui::quad(
                    *b,
                    px(2.5),
                    *color,
                    px(0.),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        });
        if let Some((b, color)) = frame.scrollbar {
            window.paint_quad(gpui::quad(
                b,
                px(2.5),
                color,
                px(0.),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));
        }
        // The background laid over what's drawn: the text fades and the paper keeps its color,
        // which opacity on the pane would let show whatever is behind it through.
        if frame.dim > 0. {
            window.paint_quad(fill(bounds, frame.background.opacity(frame.dim)));
        }

        let pane = self.pane.clone();
        let focus = pane.read(cx).focus_handle_ref().clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, pane.clone()), cx);

        let hitbox = frame.hitbox.clone();
        let takes_mouse = frame.takes_mouse;
        window.on_mouse_event({
            let pane = pane.clone();
            let hitbox = hitbox.clone();
            move |e: &MouseDownEvent, phase, window, cx| {
                if !hitbox.is_hovered(window) {
                    return;
                }
                // A program reading the mouse gets the right-click, ahead of the pane's menu.
                let program = takes_mouse
                    && !(if cfg!(target_os = "macos") {
                        e.modifiers.alt
                    } else {
                        e.modifiers.shift
                    });
                let wanted = match e.button {
                    MouseButton::Right => program && phase == DispatchPhase::Capture,
                    _ => phase == DispatchPhase::Bubble,
                };
                if wanted {
                    pane.update(cx, |p, cx| p.mouse_down(e, window, cx));
                }
            }
        });
        window.on_mouse_event({
            let pane = pane.clone();
            let hitbox = hitbox.clone();
            move |e: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                // A button held for a drag that began elsewhere (another pane, a divider) isn't
                // this pane's: no motion reports, no hover.
                let moves = match e.pressed_button {
                    Some(_) => pane.read(cx).dragging(),
                    None => hitbox.is_hovered(window),
                };
                if moves {
                    pane.update(cx, |p, cx| p.mouse_move(e, window, cx));
                } else if pane.read(cx).hover.is_some() {
                    pane.update(cx, |p, cx| p.hover_links(None, false, cx));
                }
            }
        });
        // ⌘ pressed or let go over a still pointer.
        window.on_modifiers_changed({
            let pane = pane.clone();
            let hitbox = hitbox.clone();
            move |e: &gpui::ModifiersChangedEvent, window, cx| {
                let over = hitbox.is_hovered(window).then(|| window.mouse_position());
                pane.update(cx, |p, cx| {
                    p.hover_links(over, crate::pane::primary(&e.modifiers), cx)
                });
            }
        });
        window.on_mouse_event({
            let pane = pane.clone();
            move |e: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    pane.update(cx, |p, cx| p.mouse_up(e, window, cx));
                }
            }
        });
        window.on_mouse_event({
            let pane = pane.clone();
            let hitbox = hitbox.clone();
            // Not `is_hovered`: that's false from a keypress until the pointer moves, and a
            // swipe or pinch moves none, so a swipe after typing was lost.
            move |e: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                    pane.update(cx, |p, cx| p.scroll_wheel(e, window, cx));
                }
            }
        });
        window.on_mouse_event(move |e: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                pane.update(cx, |p, cx| p.pinched(e, window, cx));
            }
        });
    }
}

fn stroke_thickness(font_size: f32, scale: f32) -> Pixels {
    px(((font_size / 14.) * scale).round().max(1.) / scale)
}

fn underline_y(
    row_y: Pixels,
    cell_h: Pixels,
    baseline: Pixels,
    descent: Pixels,
    thickness: Pixels,
    scale: f32,
) -> Pixels {
    let offset = (f32::from(descent) * 0.45).max(1.5);
    let raw = f32::from(row_y) + f32::from(baseline) + offset;
    let max_y = f32::from(row_y) + f32::from(cell_h) - f32::from(thickness);
    px((raw.min(max_y) * scale).round() / scale)
}

#[allow(clippy::too_many_arguments)]
fn paint_decoration(
    deco: Deco,
    x: Pixels,
    w: Pixels,
    y: Pixels,
    h: Pixels,
    font_size: f32,
    baseline: Pixels,
    descent: Pixels,
    x_height: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let t = stroke_thickness(font_size, scale);
    let base = underline_y(y, h, baseline, descent, t, scale);
    let mut line = |at: Pixels, from: Pixels, len: Pixels| {
        window.paint_quad(fill(Bounds::new(point(from, at), size(len, t)), color))
    };
    match deco {
        Deco::Under => line(base, x, w),
        Deco::Double => {
            let top = base.min(y + h - t * 3.);
            line(top, x, w);
            line(top + t * 2., x, w);
        }
        Deco::Strike => {
            let strike_y = px(
                ((f32::from(y) + f32::from(baseline) - f32::from(x_height) * 0.5) * scale).round()
                    / scale,
            );
            line(strike_y, x, w);
        }
        Deco::Dotted | Deco::Dashed | Deco::Curl => {
            let (on, gap) = match deco {
                Deco::Dotted => (px(1.), px(1.)),
                Deco::Dashed => (px(3.), px(2.)),
                _ => (px(2.), px(2.)),
            };
            let mut at = x;
            let mut up = false;
            while at < x + w {
                let len = on.min(x + w - at);
                let dy = if deco == Deco::Curl && up { -t } else { px(0.) };
                line(base + dy, at, len);
                at += on + if deco == Deco::Curl { px(0.) } else { gap };
                up = !up;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dim_theme_colors_are_lifted_until_they_read() {
        let bg = crate::config::hex("#002b36");
        let fg = crate::config::hex("#073642");
        let lifted = lift_contrast(fg, bg, 4.5);
        let r = ratio(luminance(lifted), luminance(bg));
        assert!(
            (4.5..4.7).contains(&r),
            "expected tight binary search, got {r}"
        );
        let fine = crate::config::hex("#ececee");
        assert_eq!(lift_contrast(fine, bg, 4.5), fine);
        // At Ghostty's default (1.0), muted colors stay untouched.
        assert_eq!(lift_contrast(fg, bg, 1.0), fg);
        // Mid-tone background (lum ~0.21, above 0.179 crossover): darker reaches 4.5:1, lighter can't.
        let mid_bg = crate::config::hex("#7f7f7f");
        let mid_fg = crate::config::hex("#666666");
        let lifted_mid = lift_contrast(mid_fg, mid_bg, 4.5);
        assert!(ratio(luminance(lifted_mid), luminance(mid_bg)) >= 4.5);
    }

    #[test]
    fn bold_is_bright_respects_config() {
        let theme = TerminalTheme::dark();
        let mut cell = Cell {
            fg: Color::Named(NamedColor::Blue),
            ..Default::default()
        };
        cell.flags.insert(Flags::BOLD);

        let off = Palette {
            selected: None,
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: false,
        };
        let (fg_off, _, _) = off.cell(&cell, 0);
        assert_eq!(fg_off, theme.ansi[4]);

        let on = Palette {
            selected: None,
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: true,
        };
        let (fg_on, _, _) = on.cell(&cell, 0);
        assert_eq!(fg_on, theme.ansi[12]);
    }

    #[test]
    fn selection_overrides_dim_and_ansi_only_inside_the_span() {
        let mut theme = TerminalTheme::dark();
        theme.selection_text = Some(theme.ansi[8]);
        let palette = Palette {
            selected: Some((1, 2)),
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: false,
        };
        let cell = Cell {
            fg: Color::Indexed(4),
            flags: Flags::DIM,
            ..Cell::default()
        };
        assert_eq!(palette.cell(&cell, 0).0, theme.ansi[4].opacity(0.5));
        assert_eq!(palette.cell(&cell, 1).0, theme.ansi[8]);
        assert_eq!(palette.cell(&cell, 2).0, theme.ansi[8]);
        assert_eq!(palette.cell(&cell, 3).0, theme.ansi[4].opacity(0.5));
    }

    #[test]
    fn dim_white_on_a_light_background_is_lifted_first_and_pictures_kept() {
        let mut theme = TerminalTheme::light();
        theme.minimum_contrast = 3.;
        let palette = Palette {
            selected: None,
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: false,
        };
        let white = crate::config::hex("#ffffff");
        let cell = Cell {
            fg: Color::Spec(alacritty_terminal::vte::ansi::Rgb {
                r: 255,
                g: 255,
                b: 255,
            }),
            flags: Flags::DIM,
            ..Cell::default()
        };
        let want = lift_contrast(white, theme.background, 3.).opacity(0.5);
        assert_eq!(palette.cell(&cell, 0).0, want);
        assert_ne!(want, white.opacity(0.5));
        // A half-block pixel and a powerline arrow keep the program's color.
        for c in ['\u{2580}', '\u{e0b0}'] {
            let cell = Cell {
                c,
                flags: Flags::empty(),
                ..cell.clone()
            };
            assert_eq!(palette.cell(&cell, 0).0, white);
        }

        // In a dark terminal dim text stays as the program set it, lifted or not.
        let mut theme = TerminalTheme::dark();
        theme.minimum_contrast = 3.;
        let palette = Palette {
            selected: None,
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: false,
        };
        let cell = Cell {
            fg: Color::Indexed(0),
            flags: Flags::DIM,
            ..Cell::default()
        };
        assert_eq!(palette.cell(&cell, 0).0, theme.ansi[0].opacity(0.5));
    }

    #[test]
    fn in_a_light_app_a_faint_grey_has_its_lightness_mirrored() {
        use crate::config::hex;
        use alacritty_terminal::vte::ansi::Rgb;

        let mut theme = TerminalTheme::light();
        theme.minimum_contrast = 3.;
        theme.light_app = true;
        let shown_as = |color: Hsla| {
            let rgba = color.to_rgb();
            let byte = |v: f32| (v * 255.).round() as u8;
            format!(
                "#{:02x}{:02x}{:02x}",
                byte(rgba.r),
                byte(rgba.g),
                byte(rgba.b)
            )
        };
        let spec = |v: &str| {
            let n = u32::from_str_radix(v.trim_start_matches('#'), 16).expect("hex");
            Color::Spec(Rgb {
                r: (n >> 16) as u8,
                g: (n >> 8) as u8,
                b: n as u8,
            })
        };
        let shown = |theme: &TerminalTheme, cell: &Cell| {
            let palette = Palette {
                selected: None,
                theme,
                colors: Colors::default(),
                bold_is_bright: false,
            };
            shown_as(palette.cell(cell, 0).0)
        };
        let text = |fg: &str| Cell {
            fg: spec(fg),
            ..Cell::default()
        };

        // White, the main text, is the darkest; light grey next; a mid grey only gets the floor.
        assert_eq!(shown(&theme, &text("#ffffff")), "#000000");
        assert_eq!(shown(&theme, &text("#c8c8c8")), "#2f2f2f");
        assert_eq!(shown(&theme, &text("#999999")), "#959595");
        // A tinted near-white is still a grey, and keeps its tint.
        assert_eq!(shown(&theme, &text("#cdd6f4")), "#1a2341");
        // A color gets the floor only, however faint.
        let yellow = lift_contrast(hex("#ffff00"), theme.background, 3.);
        let palette = Palette {
            selected: None,
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: false,
        };
        assert_eq!(palette.cell(&text("#ffff00"), 0).0, yellow);
        // The theme's near-black default text on a program's dark diff lines comes out light.
        for line in ["#022800", "#225c2b", "#7a2936"] {
            let on_line = Cell {
                bg: spec(line),
                ..Cell::default()
            };
            assert_eq!(shown(&theme, &on_line), "#e0e0e2", "{line}");
        }
        // A program's own greys on its own dark background get the floor only: they stay faint,
        // and the default it set itself counts as its own.
        let dark = hex("#282c34");
        for grey in ["#3b4048", "#5c6370", "#abb2bf"] {
            let on_dark = Cell {
                bg: spec("#282c34"),
                ..text(grey)
            };
            assert_eq!(
                shown(&theme, &on_dark),
                shown_as(lift_contrast(hex(grey), dark, 3.)),
                "{grey}"
            );
        }
        assert!(
            ratio(
                luminance(lift_contrast(hex("#3b4048"), dark, 3.)),
                luminance(dark)
            ) < 3.1
        );
        let mut set = Colors::default();
        set[NamedColor::Foreground] = Some(Rgb {
            r: 0x3b,
            g: 0x40,
            b: 0x48,
        });
        let palette = Palette {
            selected: None,
            theme: &theme,
            colors: set,
            bold_is_bright: false,
        };
        let on_dark = Cell {
            bg: spec("#282c34"),
            ..Cell::default()
        };
        assert_eq!(
            palette.cell(&on_dark, 0).0,
            lift_contrast(hex("#3b4048"), dark, 3.)
        );
        // Box drawing is a frame: the floor only.
        let frame = Cell {
            c: '\u{2502}',
            ..text("#ffffff")
        };
        assert_eq!(shown(&theme, &frame), "#959595");
        // Dim comes after.
        let dim = Cell {
            flags: Flags::DIM,
            ..text("#ffffff")
        };
        let palette = Palette {
            selected: None,
            theme: &theme,
            colors: Colors::default(),
            bold_is_bright: false,
        };
        assert_eq!(shown(&theme, &dim), "#000000");
        assert_eq!(palette.cell(&dim, 0).0.a, 0.5);

        // Outside a light app, the floor alone.
        theme.light_app = false;
        assert_eq!(shown(&theme, &text("#ffffff")), "#959595");
        // A dark one draws exactly what the program sent.
        let theme = TerminalTheme::dark();
        for fg in ["#ffffff", "#c8c8c8", "#999999", "#171718"] {
            assert_eq!(shown(&theme, &text(fg)), fg);
        }
    }

    #[test]
    fn regular_weight_pairs_with_true_bold() {
        let light = Fonts::new(&"JetBrains Mono".into(), 300.);
        assert_eq!(light.regular.weight, FontWeight(300.));
        assert_eq!(light.bold.weight, FontWeight(700.));
        let regular = Fonts::new(&"Menlo".into(), 400.);
        assert_eq!(regular.regular.weight, FontWeight(400.));
        assert_eq!(regular.bold.weight, FontWeight(700.));

        let medium = Fonts::new(&"Menlo".into(), 500.);
        assert_eq!(medium.bold.weight, FontWeight(700.));

        let semibold = Fonts::new(&"Menlo".into(), 600.);
        assert_eq!(semibold.bold.weight, FontWeight(800.));
    }

    #[test]
    fn the_256_colors_are_xterms() {
        let t = TerminalTheme::dark();
        assert_eq!(indexed(16, &t), rgb(Rgb { r: 0, g: 0, b: 0 }));
        assert_eq!(indexed(196, &t), rgb(Rgb { r: 255, g: 0, b: 0 }));
        assert_eq!(indexed(232, &t), rgb(Rgb { r: 8, g: 8, b: 8 }));
        assert_eq!(
            indexed(255, &t),
            rgb(Rgb {
                r: 238,
                g: 238,
                b: 238
            })
        );
        assert_eq!(indexed(1, &t), t.ansi[1]);
    }

    #[test]
    fn selection_spans_per_row() {
        let p = |l: i32, c: usize| GridPoint::new(Line(l), Column(c));
        assert_eq!(spans(p(0, 3), p(2, 5), false, Line(0), 80), Some((3, 79)));
        assert_eq!(spans(p(0, 3), p(2, 5), false, Line(1), 80), Some((0, 79)));
        assert_eq!(spans(p(0, 3), p(2, 5), false, Line(2), 80), Some((0, 5)));
        assert_eq!(spans(p(0, 3), p(2, 5), false, Line(3), 80), None);
        assert_eq!(spans(p(0, 8), p(2, 5), true, Line(1), 80), Some((5, 8)));
    }

    /// Each glyph on its own cell, by the real text system: shaped in one line with its
    /// neighbours, a narrow fallback glyph pulled the glyphs after it a cell left, a ligature
    /// too, and a right-to-left word came out reordered across the line.
    #[cfg(target_os = "macos")]
    #[test]
    fn every_glyph_lands_on_its_cell() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term, test::TermSize};
        use gpui::AppContext as _;

        struct Blank;
        impl gpui::Render for Blank {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                gpui::div()
            }
        }
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_apple::AppleTextSystem::new()),
            Arc::new(gitviber_ui::assets::Assets),
            gpui_snapshot_platform::current_headless_renderer,
        );
        let window = cx
            .open_window(size(px(400.), px(100.)), |_, cx| cx.new(|_| Blank))
            .unwrap();
        let theme = TerminalTheme::dark();
        let config = crate::TerminalConfig::default();
        cx.update(|cx| gitviber_ui::fonts::ensure(&config.font_family, cx));
        let fonts = Fonts::new(&config.font_family, config.font_weight);
        let font_size = px(config.font_size);
        for text in [
            "ab і cd ef",
            "x שלום עולם y",
            "e\u{301}x yz",
            "fi fl",
            "1. \x1b[1mBelleği\x1b[0m (#1060)",
            "    • Gerçek \x1b[34mçözüm\x1b[0m",
            "        • \x1b[1mYol A\x1b[0m → çağrı",
            "        devam satırı",
            // A picture's cells draw no glyph, whether or not there is a picture.
            "a\x1b[38;5;9;4m\u{10eeee}\u{305}\u{305}\u{10eeee}\x1b[0mb",
        ] {
            let mut term = Term::new(Config::default(), &TermSize::new(30, 2), VoidListener);
            crate::vt::Parser::new().advance(&mut term, text.as_bytes());
            let palette = Palette {
                selected: None,
                theme: &theme,
                colors: *term.colors(),
                bold_is_bright: config.bold_is_bright,
            };
            let row = &term.grid()[Line(0)];
            let cols = term.columns();
            let (cell_w, shape) = cx
                .update_window(window.into(), |_, w, _| {
                    let ts = w.text_system();
                    let advance = ts
                        .advance(ts.resolve_font(&fonts.regular), font_size, 'm')
                        .unwrap()
                        .width;
                    let scale = w.scale_factor();
                    let cell_w = px((f32::from(advance) * scale).round() / scale);
                    let shape = build_row(row, cols, &palette, &fonts, font_size, cell_w, w);
                    (f32::from(cell_w), shape)
                })
                .unwrap();
            let mut seen = vec![false; cols];
            for (start, line) in &shape.texts {
                for g in line.runs.iter().flat_map(|r| &r.glyphs) {
                    let c = line.text[g.index..].chars().next().unwrap();
                    let x = *start as f32 * cell_w + f32::from(g.position.x);
                    // A combining mark draws over its cell, from its left edge or its right.
                    let on = (0..cols)
                        .find(|&i| row[Column(i)].zerowidth().is_some_and(|z| z.contains(&c)));
                    if let Some(on) = on {
                        let left = on as f32 * cell_w;
                        assert!((left - 1. ..=left + cell_w + 1.).contains(&x), "{text:?}");
                        continue;
                    }
                    let col = (x / cell_w).round() as usize;
                    let cell = &row[Column(col.min(cols - 1))];
                    assert!(
                        cell.c == c || (c == ' ' && cell.c == PLACEHOLDER),
                        "{text:?}: {c:?} drawn at column {col}"
                    );
                    assert!(
                        (x - col as f32 * cell_w).abs() <= 1.,
                        "{text:?}: {c:?} at {x}"
                    );
                    seen[col] = true;
                }
            }
            for (col, seen) in seen.iter().enumerate() {
                let c = row[Column(col)].c;
                assert!(
                    *seen || c == ' ' || c == PLACEHOLDER,
                    "{text:?}: column {col} ({c:?}) has no glyph"
                );
            }
            if text.contains(PLACEHOLDER) {
                assert!(
                    shape.decorations.is_empty(),
                    "underlined: its colour is an id"
                );
            }
        }
    }
}
