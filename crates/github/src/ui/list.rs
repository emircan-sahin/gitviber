//! What the PRs and Issues panels share above their lists: Open / Closed / All with counts, the
//! chips that narrow it (whose work, drafts, an author), the labels picked, and a box that
//! filters the rows loaded. The chips, labels and author are kept per repository.

use gitviber_ui::AppTheme;
use gitviber_ui::widgets::{CountBadge, watch_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rems,
};

use crate::logic::narrow::{Choice, Filter, ListKind, Narrow, Scope, compact_count, scopes_for};
use crate::model::{Counts, LabelItem};
use crate::store::Store;
use crate::ui::common::{label_dot, theme};

/// A list panel whose controls these are.
pub trait ListPanel: 'static + Sized {
    fn controls(&mut self) -> &mut ListControls;
    /// What narrows the list changed: back to its first page, and read again.
    fn narrowed(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Where ↓ and ↵ in the filter box go: the rows.
    fn focus_rows(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// The label filter's picker.
    fn pick_labels(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

pub struct ListControls {
    pub kind: ListKind,
    /// The repository's main worktree: what the chips, labels and author are kept under.
    pub main: String,
    pub filter: Filter,
    pub choice: Choice,
    pub labels: Vec<LabelItem>,
    pub author: Option<String>,
    pub find: Entity<InputState>,
    /// The filter box shows: Find (⌘F) opens it, Esc closes it once empty.
    pub find_open: bool,
    pub needle: String,
    pub tabs_focus: FocusHandle,
    /// The panel's, as last drawn: a narrow one says its filters in one row.
    pub width: Pixels,
    _find: Vec<Subscription>,
}

impl ListControls {
    pub fn new<P: ListPanel>(
        kind: ListKind,
        main: String,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> Self {
        let placeholder = if kind == ListKind::Pulls {
            "Filter loaded pull requests"
        } else {
            "Filter loaded issues"
        };
        let find = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &find,
            window,
            |this: &mut P, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.controls().needle = input.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.focus_rows(window, cx),
                _ => {}
            },
        );
        let saved = Store::get(cx);
        let choice = saved.choice(&main, kind);
        let (labels, author) = saved.picked(&main, kind);
        ListControls {
            kind,
            main,
            filter: Filter::Open,
            choice,
            labels,
            author,
            find,
            find_open: false,
            needle: String::new(),
            tabs_focus: cx.focus_handle(),
            width: px(0.),
            _find: vec![sub],
        }
    }

    /// The chips that name the account wait on it, but not for it: the saved one lists at once.
    /// Once it can't be read (`me_usable` false) everyone's are listed, and the choice stays.
    pub fn narrow(&self, me_usable: bool) -> Narrow {
        Narrow {
            scope: if me_usable { self.choice.scope } else { None },
            draft: self.choice.draft,
            labels: self.labels.iter().map(|l| l.name.clone()).collect(),
            author: self.author.clone(),
        }
    }

    pub fn set_choice(&mut self, choice: Choice, cx: &mut App) {
        // "Created by me" and an author both say who opened it: picking one lets the other go.
        if choice.scope == Some(Scope::Created) {
            self.author = None;
        }
        self.save(choice, cx);
    }

    fn save(&mut self, choice: Choice, cx: &mut App) {
        self.choice = choice;
        let (main, kind) = (self.main.clone(), self.kind);
        Store::update(cx, |s| s.set_choice(&main, kind, choice));
    }

    /// Keeps the labels and author for the repository; the panels call it on every narrowing.
    pub fn save_picked(&self, cx: &mut App) {
        let (main, kind, labels, author) = (
            self.main.clone(),
            self.kind,
            self.labels.clone(),
            self.author.clone(),
        );
        Store::update(cx, |s| {
            s.set_picked(&main, kind, &labels, author.as_deref())
        });
    }

    pub fn set_author(&mut self, login: Option<String>, cx: &mut App) {
        if login.is_some() && self.choice.scope == Some(Scope::Created) {
            self.save(
                Choice {
                    scope: None,
                    ..self.choice
                },
                cx,
            );
        }
        self.author = login;
    }

    pub fn add_label(&mut self, label: LabelItem) {
        if !self.labels.iter().any(|l| l.name == label.name) {
            self.labels.push(label);
        }
    }

    pub fn clear(&mut self, cx: &mut App) {
        self.save(Choice::default(), cx);
        self.author = None;
        self.labels.clear();
    }

    /// The find box's test, while it has text.
    pub fn matches(&self, fields: &[&str]) -> bool {
        self.needle.is_empty()
            || fields
                .iter()
                .any(|f| f.to_lowercase().contains(&self.needle))
    }

    /// Find (⌘F) in the panel: the filter box shows, its text selected to type over.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut App) {
        self.find_open = true;
        self.find.update(cx, |f, cx| {
            f.focus(window, cx);
            f.select_all(window, cx);
        });
    }
}

fn change<P: ListPanel>(
    cx: &mut Context<P>,
    f: impl Fn(&mut ListControls, &mut App) + 'static,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this: &mut P, _, window, cx| {
        f(this.controls(), cx);
        this.narrowed(window, cx);
        cx.notify();
    })
}

/// The panel is drawn, and narrower than `width` at scale 1.
fn narrower(c: &ListControls, width: f32, t: &AppTheme) -> bool {
    c.width > px(0.) && c.width < t.scaled(width)
}

/// What a list's root draws to learn its width.
pub fn watch_list_width<P: ListPanel>(c: &ListControls, cx: &mut Context<P>) -> impl IntoElement {
    watch_width(cx.weak_entity(), c.width, |this: &mut P, width, _| {
        this.controls().width = width
    })
}

/// Open / Closed / All, each with its count when known (Closed is All less Open, so uncounted).
/// One tab stop: ←/→ pick the neighbour.
pub fn filter_tabs<P: ListPanel>(
    c: &ListControls,
    counts: Option<Counts>,
    cx: &mut Context<P>,
) -> gpui_kit::Stateful<Div> {
    let t = theme(cx);
    let value = c.filter;
    // The counts give way before a word is cut.
    let narrow = narrower(c, 270., &t);
    let tabs: Vec<AnyElement> = Filter::ALL
        .into_iter()
        .map(|f| {
            let on = f == value;
            let count = counts.and_then(|c| match f {
                Filter::Open => Some(c.open),
                Filter::Closed => None,
                Filter::All => Some(c.open + c.closed),
            });
            let hover = t.foreground;
            div()
                .id(SharedString::from(format!("filter-{}", f.as_str())))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .h(t.scaled(22.))
                .overflow_hidden()
                .whitespace_nowrap()
                .px(px(5.))
                .rounded(px(3.))
                .cursor_pointer()
                .text_size(rems(0.72))
                .font_weight(t.medium())
                .when(on, |d| d.bg(t.active).text_color(t.foreground))
                .when(!on, |d| {
                    d.text_color(t.subtle).hover(move |s| s.text_color(hover))
                })
                .child(f.label())
                .when_some(count.filter(|_| !narrow), |d, n| {
                    d.child(CountBadge::new(compact_count(n)).active(on))
                })
                .on_click(change(cx, move |c, _| c.filter = f))
                .into_any_element()
        })
        .collect();
    let ring = t.ring;
    div()
        .id("filter-tabs")
        .track_focus(&c.tabs_focus)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .rounded(px(4.))
        // Keys only: a click on a tab focuses the group too, and ringed it all. The border is
        // always there, so the ring doesn't shift the tabs.
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
        .on_key_down(cx.listener(|this: &mut P, ev: &KeyDownEvent, window, cx| {
            let m = ev.keystroke.modifiers;
            let step: isize = match ev.keystroke.key.as_str() {
                "left" => -1,
                "right" => 1,
                _ => return,
            };
            if m.alt || m.platform || m.control || m.shift {
                return;
            }
            let all = Filter::ALL;
            let at = all
                .iter()
                .position(|f| *f == this.controls().filter)
                .unwrap_or(0) as isize;
            this.controls().filter = all[(at + step).rem_euclid(all.len() as isize) as usize];
            this.narrowed(window, cx);
            cx.stop_propagation();
            cx.notify();
        }))
        .children(tabs)
}

fn chip(
    id: &'static str,
    label: impl Into<SharedString>,
    on: bool,
    off: Option<&'static str>,
    t: &AppTheme,
) -> gpui_kit::Stateful<Div> {
    let hover = t.hover;
    div()
        .id(id)
        .debug_selector(|| id.into())
        .flex_none()
        .h(t.scaled(22.))
        .overflow_hidden()
        .whitespace_nowrap()
        .px(px(8.))
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .text_size(rems(0.69))
        .when(on, |d| {
            d.border_color(t.primary.opacity(0.5))
                .bg(t.primary.opacity(0.15))
                .text_color(t.foreground)
        })
        .when(!on, |d| {
            d.border_color(t.border).text_color(t.muted_foreground)
        })
        .when(off.is_none() && !on, |d| {
            d.cursor_pointer().hover(move |s| s.bg(hover))
        })
        .when_some(off, |d, why| {
            d.opacity(0.5)
                .tooltip(move |window, cx| Tooltip::new(why).build(window, cx))
        })
        .child(label.into())
}

/// The label filter: a tag alone, with how many are picked beside it.
fn label_chip<P: ListPanel>(c: &ListControls, t: &AppTheme, cx: &mut Context<P>) -> AnyElement {
    let picked = c.labels.len();
    let on = picked > 0;
    let hover = t.hover;
    div()
        .id("pick-labels")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(t.scaled(22.))
        .px(px(7.))
        .rounded_full()
        .border_1()
        .cursor_pointer()
        .text_size(rems(0.69))
        .when(on, |d| {
            d.border_color(t.primary.opacity(0.5))
                .bg(t.primary.opacity(0.15))
        })
        .when(!on, |d| {
            d.border_color(t.border).hover(move |s| s.bg(hover))
        })
        .child(
            Icon::new(IconName::Tag)
                .xsmall()
                .text_color(t.muted_foreground),
        )
        .when(on, |d| d.child(picked.to_string()))
        .tooltip(|window, cx| Tooltip::new("Filter by label").build(window, cx))
        .on_click(cx.listener(|this: &mut P, _, window, cx| this.pick_labels(window, cx)))
        .into_any_element()
}

/// Draft and Ready: at most one on.
fn draft_chips<P: ListPanel>(choice: Choice, t: &AppTheme, cx: &mut Context<P>) -> [AnyElement; 2] {
    [
        ("chip-draft", "Draft", true),
        ("chip-ready", "Ready", false),
    ]
    .map(|(id, label, value)| {
        let on = choice.draft == Some(value);
        chip(id, label, on, None, t)
            .on_click(change(cx, move |c, cx| {
                c.set_choice(
                    Choice {
                        draft: (!on).then_some(value),
                        ..choice
                    },
                    cx,
                )
            }))
            .into_any_element()
    })
}

/// A narrow list's scope: one button that shows the choice and offers the others.
fn scope_menu<P: ListPanel>(
    c: &ListControls,
    me_off: Option<&'static str>,
    cx: &mut Context<P>,
) -> AnyElement {
    let (kind, choice, author) = (c.kind, c.choice, c.author.is_some());
    let current = scopes_for(kind)
        .find(|s| choice.scope == Some(s.id))
        .map_or("All", |s| s.label);
    let panel = cx.weak_entity();
    let menu = Button::new("scope-menu")
        .outline()
        .xsmall()
        .label(current)
        .dropdown_caret(true)
        .dropdown_menu(move |mut menu, _, _| {
            let pick = |scope: Option<Scope>| {
                let panel = panel.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = panel.update(cx, |this, cx| {
                        let c = this.controls();
                        let choice = c.choice;
                        c.set_choice(Choice { scope, ..choice }, cx);
                        if scope.is_none() {
                            c.author = None;
                        }
                        this.narrowed(window, cx);
                        cx.notify();
                    });
                }
            };
            menu = menu.item(
                PopupMenuItem::new("All")
                    .checked(choice.scope.is_none() && !author)
                    .on_click(pick(None)),
            );
            for s in scopes_for(kind) {
                menu = menu.item(
                    PopupMenuItem::new(s.label)
                        .checked(choice.scope == Some(s.id))
                        .disabled(me_off.is_some())
                        .on_click(pick(Some(s.id))),
                );
            }
            match me_off {
                Some(why) => menu.separator().item(PopupMenuItem::label(why)),
                None => menu,
            }
        });
    div()
        .debug_selector(|| "scope-menu".into())
        .child(menu)
        .into_any_element()
}

fn chip_row() -> Div {
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .py(px(6.))
        .border_b_1()
}

/// The chips under a list's header: All, then whose work it is, and for pull requests drafts or
/// those ready, and the label filter. One scope at a time; Draft and Ready toggle. `me_off`: why the ones that name the
/// account are off.
pub fn narrow_bar<P: ListPanel>(
    c: &ListControls,
    me_off: Option<&'static str>,
    cx: &mut Context<P>,
) -> Div {
    let t = theme(cx);
    let choice = c.choice;
    let author = c.author.as_ref().map(|author| {
        removable(
            "chip-author",
            div()
                .min_w_0()
                .whitespace_nowrap()
                .truncate()
                .child(gitviber_ui::widgets::single_line(&format!(
                    "Author: {author}"
                )))
                .into_any_element(),
            change(cx, |c, cx| c.set_author(None, cx)),
            &t,
        )
    });
    if narrower(c, 340., &t) {
        let mut row = vec![scope_menu(c, me_off, cx)];
        row.extend(author);
        if c.kind == ListKind::Pulls {
            row.extend(draft_chips(choice, &t, cx));
        }
        return chip_row()
            .border_color(t.border)
            .children(row)
            .child(div().ml_auto().child(label_chip(c, &t, cx)));
    }
    let mut chips: Vec<AnyElement> = vec![
        chip(
            "chip-all",
            "All",
            choice.scope.is_none() && c.author.is_none(),
            None,
            &t,
        )
        .on_click(change(cx, move |c, cx| {
            c.set_choice(
                Choice {
                    scope: None,
                    ..choice
                },
                cx,
            );
            c.author = None;
        }))
        .into_any_element(),
    ];
    for s in scopes_for(c.kind) {
        let id = s.id;
        let mut el = chip(s.key, s.label, choice.scope == Some(id), me_off, &t);
        if me_off.is_none() {
            el = el.on_click(change(cx, move |c, cx| {
                c.set_choice(
                    Choice {
                        scope: Some(id),
                        ..choice
                    },
                    cx,
                )
            }));
        }
        chips.push(el.into_any_element());
    }
    chips.extend(author);
    if c.kind == ListKind::Pulls {
        chips.push(
            div()
                .mx(px(2.))
                .h(px(12.))
                .w(px(1.))
                .bg(t.border)
                .into_any_element(),
        );
        chips.extend(draft_chips(choice, &t, cx));
    }
    chips.push(label_chip(c, &t, cx));
    chip_row()
        .border_color(t.border)
        .children(chips)
        // The dimmed chips' reason, said where it's seen rather than only on hover.
        .when_some(me_off, |d, why| {
            d.child(
                div()
                    .w_full()
                    .text_size(rems(0.69))
                    .text_color(t.subtle)
                    .child(format!("{why}.")),
            )
        })
}

/// A filter the list is narrowed by, with × to take it off.
pub fn removable(
    id: &'static str,
    content: AnyElement,
    on_remove: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    t: &AppTheme,
) -> AnyElement {
    let hover = t.hover;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .max_w(t.scaled(190.))
        .pl(px(6.))
        .pr(px(2.))
        .rounded_full()
        .border_1()
        .border_color(t.border_strong)
        .bg(t.active)
        .text_size(rems(0.656))
        .child(content)
        .child(
            div()
                .id(id)
                .flex_none()
                .size(t.scaled(14.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(Icon::new(IconName::X).xsmall().text_color(t.subtle))
                .on_click(on_remove),
        )
        .into_any_element()
}

/// The labels the list is filtered by, each to take off, under its header.
pub fn selected_labels<P: ListPanel>(labels: &[LabelItem], cx: &mut Context<P>) -> Option<Div> {
    if labels.is_empty() {
        return None;
    }
    let t = theme(cx);
    let mut row: Vec<AnyElement> = Vec::new();
    for (i, l) in labels.iter().enumerate() {
        let name = l.name.clone();
        let id: &'static str = [
            "label-0", "label-1", "label-2", "label-3", "label-4", "label-5", "label-6", "label-7",
        ]
        .get(i)
        .copied()
        .unwrap_or("label-n");
        row.push(removable(
            id,
            div()
                .flex()
                .min_w_0()
                .overflow_hidden()
                .items_center()
                .gap(px(4.))
                .child(label_dot(l, &t))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .truncate()
                        .child(gitviber_ui::widgets::single_line(&l.name)),
                )
                .into_any_element(),
            change(cx, move |c, _| c.labels.retain(|m| m.name != name)),
            &t,
        ));
    }
    if labels.len() > 1 {
        row.push(
            Button::new("labels-clear")
                .ghost()
                .xsmall()
                .label("Clear")
                .on_click(change(cx, |c, _| c.labels.clear()))
                .into_any_element(),
        );
    }
    Some(
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(t.border)
            .children(row),
    )
}

/// The box that filters the loaded rows, while it's open: Esc clears it, then closes it; ↓ and
/// ↵ go on to the rows it leaves.
pub fn find_box<P: ListPanel>(c: &ListControls, cx: &mut Context<P>) -> Option<Div> {
    if !c.find_open {
        return None;
    }
    let t = theme(cx);
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(4.))
            .border_b_1()
            .border_color(t.border)
            .capture_key_down(cx.listener(|this: &mut P, ev: &KeyDownEvent, window, cx| {
                let m = ev.keystroke.modifiers;
                if m.alt || m.platform || m.control || m.shift {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        let c = this.controls();
                        if c.needle.is_empty() {
                            c.find_open = false;
                            this.focus_rows(window, cx);
                        } else {
                            let find = c.find.clone();
                            c.needle.clear();
                            find.update(cx, |f, cx| f.set_value("", window, cx));
                        }
                    }
                    "down" => this.focus_rows(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(Icon::new(IconName::Search).xsmall().text_color(t.subtle))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&c.find).xsmall().appearance(false)),
            )
            .child(
                Button::new("close-find")
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip("Close filter")
                    .on_click(cx.listener(|this: &mut P, _, window, cx| {
                        let c = this.controls();
                        c.find_open = false;
                        c.needle.clear();
                        let find = c.find.clone();
                        find.update(cx, |f, cx| f.set_value("", window, cx));
                        this.focus_rows(window, cx);
                        cx.notify();
                    })),
            ),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Render, TestAppContext, size};

    use super::*;

    struct Host(ListControls);

    impl ListPanel for Host {
        fn controls(&mut self) -> &mut ListControls {
            &mut self.0
        }
        fn narrowed(&mut self, _: &mut Window, _: &mut Context<Self>) {}
        fn focus_rows(&mut self, _: &mut Window, _: &mut Context<Self>) {}
        fn pick_labels(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(watch_list_width(&self.0, cx))
                .child(narrow_bar(&self.0, None, cx))
        }
    }

    #[gpui_kit::test]
    fn a_narrow_list_says_its_filters_in_one_row(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("github-narrow-list");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            crate::store::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            Host(ListControls::new(
                ListKind::Pulls,
                "/repo".into(),
                window,
                cx,
            ))
        });
        let at = |width: f32, cx: &mut gpui_kit::VisualTestContext| {
            cx.simulate_resize(size(px(width), px(400.)));
            // The width is learnt in one frame and used in the next.
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            (
                cx.debug_bounds("scope-menu").is_some(),
                cx.debug_bounds("chip-all").is_some(),
                cx.debug_bounds("chip-draft").is_some(),
            )
        };
        assert_eq!(at(400., cx), (false, true, true));
        assert_eq!(at(280., cx), (true, false, true));
        assert_eq!(at(400., cx), (false, true, true));
    }
}
