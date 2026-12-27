//! The filter's box, the line of file type buttons under it, and the "Only md · Show all" line
//! that stays while types are on. The buttons are one stop for the keys: Tab reaches them from the
//! box, the arrows move between them, Space toggles.

use std::cell::Cell;
use std::rc::Rc;

use gitviber_ui::ActiveAppTheme as _;
use gitviber_ui::widgets::{Toggle as _, focus_ring, watch_width};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, Bounds, Context, FocusHandle, InteractiveElement as _, IntoElement,
    KeyBinding, KeyDownEvent, ParentElement as _, Pixels, Point, SharedString,
    StatefulInteractiveElement as _, Styled as _, TextRun, Window, canvas, div, point,
    prelude::FluentBuilder as _, px,
};

use super::*;

gpui_kit::actions!(explorer_types, [TypesTab, TypesShiftTab]);

const CONTEXT: &str = "ExplorerTypes";
/// Buttons in the line at most; the rest are in More's menu.
const MOST: usize = 6;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", TypesTab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", TypesShiftTab, Some(CONTEXT)),
    ]);
}

pub(super) struct Row {
    pub(super) focus: FocusHandle,
    /// The keys' button.
    at: usize,
    width: Pixels,
    /// The types with a button of their own, as last drawn.
    shown: usize,
    /// Where More was drawn, for its menu from the keys.
    more: Rc<Cell<Bounds<Pixels>>>,
}

impl Row {
    pub(super) fn new(cx: &mut App) -> Self {
        Row {
            focus: cx.focus_handle(),
            at: 0,
            width: px(0.),
            shown: 0,
            more: Rc::default(),
        }
    }
}

/// How many of the buttons `widths` wide go in `room`, leaving space for More when some don't.
fn fit(widths: &[Pixels], total: usize, more: Pixels, gap: Pixels, room: Pixels) -> usize {
    let most = widths.len().min(MOST);
    (0..=most)
        .rev()
        .find(|&n| {
            let used = widths[..n].iter().fold(px(0.), |a, w| a + *w + gap);
            used + if n < total { more + gap } else { px(0.) } <= room + gap
        })
        .unwrap_or(0)
}

impl ExplorerPanel {
    /// The listed types with their counts, a type that is on but has no file left among them.
    fn type_entries(&self) -> Vec<(String, usize)> {
        let Some(f) = self.filter.as_ref().filter(|f| f.files.is_some()) else {
            return Vec::new();
        };
        let mut entries = tree::type_order(&f.counts, &self.built.counts);
        for kind in &self.types {
            if !entries.iter().any(|(k, _)| k == kind) {
                entries.push((kind.clone(), 0));
            }
        }
        entries
    }

    /// The box and its type buttons, while the box is open.
    pub(super) fn render_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let input = self.filter_input()?;
        let entries = self.type_entries();
        let types = (!entries.is_empty()).then(|| self.render_types(entries, window, cx));
        let t = cx.app_theme();
        Some(
            div()
                .flex_none()
                .border_b_1()
                .border_color(t.border)
                // Esc is the box's action, which reaches here before any key listener.
                .on_action(cx.listener(
                    |this, _: &gpui_kit::component::input::Escape, window, cx| {
                        this.filter_escape(window, cx)
                    },
                ))
                .child(
                    div()
                        .id("explorer-filter")
                        .flex()
                        .items_center()
                        .h(px(32.))
                        .px_2()
                        // Tab goes to the types rather than indenting the box.
                        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                            if this.filtering_types_shown() {
                                this.types_row.focus.focus(window, cx);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        // ↓ or ↵ go to the rows.
                        .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                            if matches!(e.keystroke.key.as_str(), "down" | "enter") {
                                this.focus.focus(window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&input).xsmall().appearance(false)),
                        ),
                )
                .children(types)
                .into_any_element(),
        )
    }

    fn filtering_types_shown(&self) -> bool {
        !self.type_entries().is_empty()
    }

    fn render_types(
        &mut self,
        entries: Vec<(String, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let rem = window.rem_size();
        let gap = rem * 0.25;
        let measure = |text: SharedString, window: &mut Window| {
            let mut font = gpui_kit::font(t.fonts.ui.clone());
            font.weight = t.fonts.ui_weight;
            let run = TextRun {
                len: text.len(),
                font,
                color: t.foreground,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(text, rem * 0.75, &[run], None)
                .width
        };
        // A compact button: its border, a quarter rem each side, and the gap before the count.
        let pad = rem * 0.5 + px(2.);
        let widths: Vec<Pixels> = entries
            .iter()
            .take(MOST)
            .map(|(kind, n)| {
                let w = measure(kind.clone().into(), window)
                    + measure(n.to_string().into(), window)
                    + gap
                    + pad;
                w.max(rem * 1.5).ceil()
            })
            .collect();
        let more = (measure("More".into(), window) + pad).ceil();
        let known = self.types_row.width;
        // Until the first frame says how wide the line is, as many as there may be.
        let shown = if known == px(0.) {
            widths.len()
        } else {
            fit(&widths, entries.len(), more, gap, known - rem)
        };
        self.types_row.shown = shown;
        let has_more = shown < entries.len();
        let stops = shown + usize::from(has_more);
        self.types_row.at = self.types_row.at.min(stops.saturating_sub(1));
        let cursor = self
            .types_row
            .focus
            .is_focused(window)
            .then_some(self.types_row.at);
        let button = |i: usize, on: bool, name: String, cx: &App| {
            Button::new(("explorer-type", i))
                .outline()
                .xsmall()
                .compact()
                .tab_stop(false)
                .accessibility_label(name)
                .toggle(on, cx)
                .when(cursor == Some(i), |b| b.shadow(focus_ring(t.ring)))
        };
        let buttons: Vec<Button> = entries
            .iter()
            .take(shown)
            .enumerate()
            .map(|(i, (kind, n))| {
                let on = self.types.contains(kind);
                let name = format!("{kind} files, {n}");
                let kind = kind.clone();
                button(i, on, name, cx)
                    .child(kind.clone())
                    .child(div().text_color(t.subtle).child(n.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.types_row.at = i;
                        this.toggle_type(&kind, cx);
                    }))
            })
            .collect();
        let hidden_on = entries
            .iter()
            .skip(shown)
            .any(|(k, _)| self.types.contains(k));
        let more_at = self.types_row.more.clone();
        let more = has_more.then(|| {
            button(shown, hidden_on, "More file types".into(), cx)
                .child("More")
                .child(
                    canvas(move |b, _, _| more_at.set(b), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.types_row.at = shown;
                    this.open_more(window, cx);
                }))
        });
        div()
            .id("explorer-types")
            .track_focus(&self.types_row.focus)
            .key_context(CONTEXT)
            .relative()
            .flex()
            .items_center()
            .gap(gap)
            .h(t.scaled(30.))
            .px_2()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::types_key))
            .on_action(cx.listener(|this, _: &TypesTab, window, cx| {
                this.focus.focus(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TypesShiftTab, window, cx| {
                if let Some(input) = this.filter_input() {
                    input.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }))
            .child(watch_width(
                cx.weak_entity(),
                known,
                |this: &mut Self, width, _| this.types_row.width = width,
            ))
            .children(buttons)
            .children(more)
            .into_any_element()
    }

    fn types_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        if m.alt || m.platform || m.control {
            return;
        }
        let entries = self.type_entries();
        let shown = self.types_row.shown;
        let stops = shown + usize::from(shown < entries.len());
        let at = self.types_row.at;
        match e.keystroke.key.as_str() {
            "left" if stops > 0 => self.types_row.at = (at + stops - 1) % stops,
            "right" if stops > 0 => self.types_row.at = (at + 1) % stops,
            "space" | "enter" => match entries.get(at).filter(|_| at < shown) {
                Some((kind, _)) => self.toggle_type(kind, cx),
                None => self.open_more(window, cx),
            },
            "down" => self.focus.focus(window, cx),
            "up" => {
                if let Some(input) = self.filter_input() {
                    input.update(cx, |s, cx| s.focus(window, cx));
                }
            }
            "escape" => self.filter_escape(window, cx),
            // The tree's other keys don't move it from here.
            "home" | "end" | "pageup" | "pagedown" => {}
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// More's menu: the types without a button, by count.
    fn open_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rest: Vec<(String, usize, bool)> = self
            .type_entries()
            .into_iter()
            .skip(self.types_row.shown)
            .map(|(k, n)| {
                let on = self.types.contains(&k);
                (k, n, on)
            })
            .collect();
        let bounds = self.types_row.more.get();
        let at: Point<Pixels> = point(bounds.left(), bounds.bottom() + px(4.));
        let back = self.types_row.focus.clone();
        let height = cx.app_theme().scaled(360.);
        let me = cx.weak_entity();
        self.show_menu(at, window, cx, move |menu, _, _| {
            let menu = menu.action_context(back).scrollable(true).max_h(height);
            rest.iter().fold(menu, |menu, (kind, n, on)| {
                let (me, kind) = (me.clone(), kind.clone());
                let item = PopupMenuItem::new(format!("{kind}  {n}")).checked(*on);
                menu.item(item.on_click(move |_, _, cx| {
                    _ = me.update(cx, |this, cx| this.toggle_type(&kind, cx));
                }))
            })
        });
    }

    /// "Only md · Show all   42 files", while types are on.
    pub(super) fn render_types_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.types.is_empty() {
            return None;
        }
        let t = cx.app_theme();
        let listed = |f: &&Filter| f.files.is_some() && !(f.found == 0 && self.looking());
        let count = self.filter.as_ref().filter(listed).map(|f| {
            if f.capped {
                format!("{}+ files", tree::MAX_MATCHES)
            } else if f.found == 1 {
                "1 file".to_string()
            } else {
                format!("{} files", f.found)
            }
        });
        // All of them, when the line is too narrow to say so.
        let only = SharedString::from(format!("Only {}", self.types.join(", ")));
        let said = only.clone();
        Some(
            div()
                .id("explorer-types-line")
                .debug_selector(|| "explorer-types-line".into())
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .h(t.scaled(26.))
                .px_2()
                .border_b_1()
                .border_color(t.border)
                .bg(t.primary.opacity(0.08))
                .text_size(t.ui_text())
                .text_color(t.foreground)
                .child(
                    div()
                        .id("explorer-types-only")
                        .min_w_0()
                        .truncate()
                        .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
                        .child(only),
                )
                .child(div().flex_none().text_color(t.subtle).child("·"))
                .child(
                    Button::new("explorer-types-all")
                        .link()
                        .xsmall()
                        .flex_none()
                        .label("Show all")
                        .on_click(cx.listener(|this, _, _, cx| this.set_types(Vec::new(), cx))),
                )
                .child(div().flex_1())
                .children(count.map(|c| div().flex_none().text_color(t.subtle).child(c)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_takes_what_fits_and_keeps_room_for_more() {
        let widths = [px(40.); 8];
        let n = |total, room: f32| fit(&widths, total, px(36.), px(4.), px(room));
        assert_eq!(n(8, 1000.), MOST);
        // Three buttons (40 + 4 each) and More (36).
        assert_eq!(n(8, 168.), 3);
        assert_eq!(n(8, 167.), 2);
        // All of them fit: no More to make room for.
        assert_eq!(fit(&widths[..3], 3, px(36.), px(4.), px(128.)), 3);
        assert_eq!(n(8, 10.), 0);
    }
}
