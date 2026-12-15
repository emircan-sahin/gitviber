//! Add co-author: the repository's recent authors and co-authors to search, or one typed as
//! "Name <email>". Read as it opens, gone when it closes.

use crate::model::text::{author_name, is_co_author};
use gitviber_core::api;
use gitviber_ui::ActiveAppTheme as _;
use gitviber_ui::memory::Live;
use gitviber_ui::widgets::{Ends, list_step, on_list_keys};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use std::rc::Rc;

const SHOWN: usize = 50;

pub type OnAdd = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct CoAuthorPicker {
    query: Entity<InputState>,
    /// None until read.
    authors: Option<Vec<String>>,
    taken: Vec<String>,
    index: Option<usize>,
    scroll: ScrollHandle,
    on_add: OnAdd,
    _subscription: Subscription,
    _load: Task<()>,
    _live: Live,
}

impl CoAuthorPicker {
    pub fn new(
        taken: Vec<String>,
        on_add: OnAdd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search recent authors, or Name <email>")
        });
        let subscription = cx.subscribe(&query, |this, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.index = Some(0);
                this.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        let core = crate::core(cx);
        let load = cx.spawn(async move |this, cx| {
            let authors = cx
                .background_spawn(async move { api::changes::recent_authors(&core) })
                .await
                .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.authors = Some(authors);
                cx.notify();
            })
            .ok();
        });
        CoAuthorPicker {
            query,
            authors: None,
            taken,
            index: Some(0),
            scroll: ScrollHandle::new(),
            on_add,
            _subscription: subscription,
            _load: load,
            _live: Live::new("CoAuthorPicker"),
        }
    }

    /// What it offers: the text typed, when it's a whole co-author, then the authors it finds.
    fn options(&self, cx: &App) -> (Option<String>, Vec<String>) {
        let q = self.query.read(cx).value().trim().to_string();
        let needle = q.to_lowercase();
        let found: Vec<String> = self
            .authors
            .iter()
            .flatten()
            .filter(|a| !self.taken.contains(a) && a.to_lowercase().contains(&needle))
            .take(SHOWN)
            .cloned()
            .collect();
        let typed =
            (is_co_author(&q) && !self.taken.contains(&q) && !found.contains(&q)).then_some(q);
        (typed, found)
    }

    fn rows(&self, cx: &App) -> Vec<String> {
        let (typed, found) = self.options(cx);
        typed.into_iter().chain(found).collect()
    }

    fn add(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(a) = self.rows(cx).get(ix).cloned() {
            (self.on_add)(a, window, cx);
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        if m.platform || m.control || m.alt || m.shift {
            return;
        }
        let n = self.rows(cx).len();
        let typed = !self.query.read(cx).value().is_empty();
        if let Some(to) = list_step(&e.keystroke, self.index, n, Ends::Stop, typed) {
            self.index = Some(to);
            self.scroll.scroll_to_item(to);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match e.keystroke.key.as_str() {
            "enter" => {
                if let Some(i) = self.index {
                    self.add(i, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for CoAuthorPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl Render for CoAuthorPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        let (typed, found) = self.options(cx);
        let typed_one = typed.clone();
        let rows: Vec<String> = typed.into_iter().chain(found).collect();
        let empty = match (&self.authors, self.query.read(cx).value().trim().is_empty()) {
            (None, _) => "Loading…",
            (Some(_), false) => "No match. Type it as Name <email@example.com>.",
            (Some(_), true) => "No recent authors yet. Type Name <email@example.com>.",
        };
        on_list_keys(v_flex(), cx.listener(Self::on_key))
            .key_context("ListFilter")
            .w(px(320.))
            .p_1()
            .gap_1()
            .on_key_down(cx.listener(Self::on_key))
            .child(Input::new(&self.query).small())
            .child(
                v_flex()
                    .id("co-author-rows")
                    .track_scroll(&self.scroll)
                    .max_h(px(224.))
                    .overflow_y_scroll()
                    .children(rows.iter().enumerate().map(|(i, a)| {
                        let hot = self.index == Some(i);
                        let name = author_name(a).to_string();
                        let email = a[name.len().min(a.len())..].trim().to_string();
                        div()
                            .id(("co-author", i))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(t.scaled(28.))
                            .overflow_hidden()
                            .px_2()
                            .rounded(px(3.))
                            .text_size(t.ui_text())
                            .cursor_pointer()
                            .when(hot, |d| d.bg(t.primary).text_color(t.primary_foreground))
                            .when(typed_one.as_deref() == Some(a.as_str()), |d| {
                                d.child(Icon::new(Lucide::Plus).xsmall())
                            })
                            .child(div().min_w_0().whitespace_nowrap().truncate().child(name))
                            .child(
                                div()
                                    .ml_auto()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(gpui_kit::rems(0.6875))
                                    .opacity(0.7)
                                    .child(email),
                            )
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if this.index != Some(i) {
                                    this.index = Some(i);
                                    cx.notify();
                                }
                            }))
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.add(i, window, cx)),
                            )
                    }))
                    .when(rows.is_empty(), |el| {
                        el.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_size(gpui_kit::rems(0.71875))
                                .text_color(t.subtle)
                                .child(empty),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{BorrowAppContext as _, TestAppContext, point, size};

    use super::*;

    struct Host;
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui_kit::test]
    fn rows_keep_scaled_height_and_scroll_with_keys(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("changes-co-authors-layout");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let picker = cx.update(|window, cx| {
            cx.new(|cx| CoAuthorPicker::new(vec![], Rc::new(|_, _, _| {}), window, cx))
        });
        cx.run_until_parked();
        let many: Vec<String> = (0..18)
            .map(|i| format!("Author {i} <a{i}@example.com>"))
            .collect();
        picker.update(cx, |p, cx| {
            p.authors = Some(many);
            cx.notify();
        });
        for scale in [1.0_f32, 1.5_f32] {
            cx.update(|window, cx| {
                cx.update_global::<gitviber_ui::Settings, _>(|s, _| s.ui_scale = scale);
                gitviber_ui::theme::refresh(cx);
                window.set_rem_size(px(16. * scale));
            });
            let p = picker.clone();
            cx.draw(
                point(px(0.), px(0.)),
                size(px(400.), px(500.)),
                move |_, _| div().child(p),
            );
            let expected = cx.update(|_, cx| cx.app_theme().scaled(28.));
            let scroll = picker.read_with(cx, |p, _| p.scroll.clone());
            assert!(
                scroll.max_offset().y > px(0.),
                "scale={scale}: expected vertical overflow"
            );
            for i in 0..18 {
                let b = scroll.bounds_for_item(i).expect("row bounds");
                assert_eq!(b.size.height, expected, "scale={scale} row={i}");
            }
        }
        let down = KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse("down").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        for _ in 0..15 {
            picker.update_in(cx, |p, window, cx| p.on_key(&down, window, cx));
        }
        let p = picker.clone();
        cx.draw(
            point(px(0.), px(0.)),
            size(px(400.), px(500.)),
            move |_, _| div().child(p),
        );
        let offset_y = picker.read_with(cx, |p, _| p.scroll.offset().y);
        assert!(
            offset_y < px(0.),
            "expected scroll to move on down key: {offset_y:?}"
        );
    }
}
