//! The keyboard on the PR and issue lists, as the old app's lists had it: ↑/↓, Home/End and
//! PgUp/PgDn land on a row as a click does (its preview), ↵ keeps its tab, Space previews it,
//! → opens it and goes on to its page, ↓ on the last row loads more, ⇧F10 opens its menu.

use gpui_kit::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Pixels, ScrollStrategy,
    UniformListScrollHandle, Window, point, px, size,
};

use gitviber_ui::widgets::{Ends, list_step};

/// A PR's or issue's row at 100% zoom, every one as tall: 6px above and below a 16px title line,
/// 2px, and a 16px meta line whose bordered label chips fit inside it. Drawn `scaled` by the UI
/// zoom, with room to spare so the chips never clip at 80% or 150%.
pub const ROW: f32 = 48.;

/// The row's height as drawn at the current UI zoom.
pub fn row_height(cx: &App) -> Pixels {
    cx.try_global::<gitviber_ui::AppTheme>()
        .map_or(px(ROW), |t| t.scaled(ROW))
}

pub struct Rows {
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    /// The row the keys are on, by its page's url.
    pub cursor: Option<String>,
}

impl Rows {
    pub fn new<V>(cx: &mut Context<V>) -> Self {
        Rows {
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            cursor: None,
        }
    }

    /// Where the keys start in `urls`: the cursor, else the open row, else the first.
    pub fn at(&self, urls: &[&str], active: Option<&str>) -> Option<usize> {
        let find = |u: &str| urls.iter().position(|x| *x == u);
        self.cursor
            .as_deref()
            .and_then(find)
            .or_else(|| active.and_then(find))
            .or((!urls.is_empty()).then_some(0))
    }

    pub fn put(&mut self, urls: &[&str], ix: usize) {
        self.cursor = urls.get(ix).map(|u| u.to_string());
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
    }

    pub fn is_focused(&self, window: &gpui_kit::Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Row `ix`'s right-click menu from the keyboard. One scrolled out of view is brought in
    /// first; next-frame callbacks run before that frame's draw, so the second one sees it there.
    pub fn open_menu(&self, ix: usize, window: &mut Window, cx: &mut App) {
        let height = row_height(cx);
        if let Some(row) = shown_row(&self.scroll, ix, height) {
            return gitviber_refs::ui::open_row_menu(row, window, cx);
        }
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        let scroll = self.scroll.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                if let Some(row) = shown_row(&scroll, ix, height) {
                    gitviber_refs::ui::open_row_menu(row, window, cx);
                }
            })
        });
    }
}

/// Where row `ix` was last drawn, rows `height` tall, when all of it is in view.
fn shown_row(
    scroll: &UniformListScrollHandle,
    ix: usize,
    height: Pixels,
) -> Option<Bounds<Pixels>> {
    let s = scroll.0.borrow();
    row_in_view(s.base_handle.bounds(), s.base_handle.offset().y, ix, height)
}

/// Row `ix` of a list drawn in `list`, scrolled by `offset`, rows `height` tall: its bounds when
/// all of it is in view.
fn row_in_view(
    list: Bounds<Pixels>,
    offset: Pixels,
    ix: usize,
    height: Pixels,
) -> Option<Bounds<Pixels>> {
    let top = list.origin.y + offset + height * ix as f32;
    let row = Bounds::new(point(list.origin.x, top), size(list.size.width, height));
    (list.size.height > px(0.) && row.top() >= list.top() && row.bottom() <= list.bottom())
        .then_some(row)
}

/// What a key on a list does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKey {
    /// Land on this row: its preview.
    Move(usize),
    /// Keep its tab, as a double-click.
    Keep,
    Preview,
    /// Open it and go on to its page.
    Page,
    /// The next page of the list.
    More,
    /// Its right-click menu (⇧F10).
    Menu,
}

/// The key's meaning on row `at` of `n`; `more`: a next page can load.
pub fn row_key(ev: &KeyDownEvent, at: Option<usize>, n: usize, more: bool) -> Option<RowKey> {
    let at = at?;
    if gitviber_refs::ui::is_menu_key(&ev.keystroke) {
        return Some(RowKey::Menu);
    }
    let m = ev.keystroke.modifiers;
    if m.alt || m.platform || m.control || m.shift {
        return None;
    }
    let key = ev.keystroke.key.as_str();
    if key == "down" && at + 1 == n && more {
        return Some(RowKey::More);
    }
    if let Some(to) = list_step(&ev.keystroke, Some(at), n, Ends::Stop, false) {
        return Some(RowKey::Move(to));
    }
    match key {
        "enter" => Some(RowKey::Keep),
        "space" => Some(RowKey::Preview),
        "right" => Some(RowKey::Page),
        _ => None,
    }
}

/// The workspace's tab gets focus, as → on a row does.
pub fn focus_page(
    ws: &gpui_kit::WeakEntity<gitviber_ui::workspace::Workspace>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    if let Some(ws) = ws.upgrade() {
        ws.update(cx, |ws, cx| ws.focus_center(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse(s).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn shift_f10_opens_the_rows_menu_and_other_shifted_keys_pass() {
        assert_eq!(
            row_key(&key("shift-f10"), Some(2), 5, false),
            Some(RowKey::Menu)
        );
        assert_eq!(row_key(&key("shift-f10"), None, 0, false), None);
        assert_eq!(row_key(&key("shift-down"), Some(2), 5, false), None);
        assert_eq!(row_key(&key("down"), Some(4), 5, true), Some(RowKey::More));
        assert_eq!(
            row_key(&key("enter"), Some(1), 5, false),
            Some(RowKey::Keep)
        );
    }

    /// Zoomed in, ⇧F10's menu opens on the row drawn there, not where a 100% row would be.
    #[test]
    fn a_zoomed_rows_menu_lands_on_the_row_drawn() {
        let list = Bounds::new(point(px(0.), px(100.)), size(px(300.), px(400.)));
        let zoomed = px((ROW * 1.5).round());
        let row = row_in_view(list, px(0.), 3, zoomed).unwrap();
        assert_eq!(row.top(), px(100.) + zoomed * 3.);
        assert_eq!(row.size.height, zoomed);
        // Row 5 ends past the list at 150% (100 + 6 × 72 > 500), though not at 100%.
        assert!(row_in_view(list, px(0.), 5, zoomed).is_none());
        assert!(row_in_view(list, px(0.), 5, px(ROW)).is_some());
        // Scrolled up by two rows, row 5 is in view again.
        assert!(row_in_view(list, -zoomed * 2., 5, zoomed).is_some());
    }
}
