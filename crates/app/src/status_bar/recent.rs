//! The status bar's left: the projects used last, without the open one, each in a place it keeps
//! while the app runs. Too many to fit scroll sideways, faded where they're cut.

use gitviber_ui::projects::{home_dir, home_relative, project_name};
use gitviber_ui::widgets::{Pressable as _, project_tile};
use gitviber_ui::{ActiveAppTheme, UiState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, canvas, div,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px,
};

const SHOWN: usize = 5;

/// Each window's: its open project differs, and so does what it leaves out.
#[derive(Default)]
struct Strip {
    places: Vec<String>,
    scroll: ScrollHandle,
}

/// The `SHOWN` projects used last, without `open`, in `places`: one that stays keeps its place,
/// and a newcomer takes the place of the one that fell out (the one unused longest).
fn keep_places(places: &mut Vec<String>, recent: &[String], open: Option<&str>) {
    let wanted: Vec<&String> = recent
        .iter()
        .filter(|p| Some(p.as_str()) != open)
        .take(SHOWN)
        .collect();
    let mut new = wanted.iter().filter(|p| !places.contains(p));
    let mut next = Vec::with_capacity(SHOWN);
    for place in places.iter() {
        if wanted.contains(&place) {
            next.push(place.clone());
        } else if let Some(n) = new.next() {
            next.push((*n).clone());
        }
    }
    next.extend(new.map(|p| (*p).clone()));
    *places = next;
}

/// `open`: the window's project (its main folder), which the top bar names already. None while
/// there is no other to show.
pub(super) fn recent_projects(
    open: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let strip = window.use_keyed_state("status-recent", cx, |_, _| Strip::default());
    // Only the first few can be wanted: no need to copy a long list each draw.
    let recent: Vec<String> = cx.try_global::<UiState>().map_or_else(Vec::new, |s| {
        s.recent_projects.iter().take(SHOWN + 1).cloned().collect()
    });
    let (places, scroll) = strip.update(cx, |s, _| {
        keep_places(&mut s.places, &recent, open);
        (s.places.clone(), s.scroll.clone())
    });
    if places.is_empty() {
        return None;
    }
    let t = cx.app_theme().clone();
    let home = home_dir();
    let items = places.into_iter().enumerate().map(|(i, path)| {
        let name = project_name(&path).to_string();
        let tip: SharedString = home_relative(&path, home.as_deref()).into();
        let (asked, open) = (path.clone(), open.map(str::to_string));
        let tile = project_tile(&path, t.scaled(16.).into(), cx);
        div()
            .id(SharedString::from(format!("recent-project-{i}")))
            .debug_selector(move || format!("recent-project-{i}"))
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h_full()
            .px(px(6.))
            .rounded(px(3.))
            .hover(|s| s.bg(t.hover).text_color(t.foreground))
            .pressable(cx)
            .named(name.clone())
            .child(tile)
            .child(div().max_w(t.scaled(120.)).truncate().child(name))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(move |_, _, cx| crate::open_repo::open_saved(path.clone().into(), cx))
            // The rail's, without its folders: this strip shows none.
            .context_menu(move |menu, window, cx| {
                let open = open.as_deref();
                crate::projects::project_menu(menu, &asked, open, None, None, window, cx)
            })
            .into_any_element()
    });
    let bg = t.chrome(t.sidebar);
    let strip = div()
        .relative()
        .flex()
        // As wide as its projects, so the divider follows the last; narrower when they don't fit.
        .min_w_0()
        .h_full()
        .child(
            // Only sideways, so a plain wheel scrolls it too.
            div()
                .id("status-recent")
                .flex()
                .items_center()
                .gap_px()
                .h_full()
                .min_w_0()
                .overflow_x_scroll()
                .track_scroll(&scroll)
                .children(items),
        )
        .child(fade(scroll.clone(), bg, Edge::Left))
        .child(fade(scroll, bg, Edge::Right));
    Some(strip.into_any_element())
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Left,
    Right,
}

/// A fade over `edge` while more of the strip is past it. Painted, not laid out: the strip's
/// scroll is only known once it's laid out, in this same frame.
fn fade(scroll: ScrollHandle, bg: gpui_kit::Hsla, edge: Edge) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let cut = match edge {
                Edge::Left => scroll.offset().x < px(-1.),
                Edge::Right => scroll.max_offset().x + scroll.offset().x > px(1.),
            };
            if !cut {
                return;
            }
            let (from, to) = match edge {
                Edge::Left => (bg, bg.opacity(0.)),
                Edge::Right => (bg.opacity(0.), bg),
            };
            window.paint_quad(gpui_kit::fill(
                bounds,
                linear_gradient(90., linear_color_stop(from, 0.), linear_color_stop(to, 1.)),
            ));
        },
    )
    .absolute()
    .top_0()
    .bottom(px(1.))
    .when_else(edge == Edge::Left, |d| d.left_0(), |d| d.right_0())
    .w(px(24.))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::{
        AppContext as _, Context, Modifiers, MouseButton, Render, TestAppContext, VisualTestContext,
    };

    use super::*;

    fn run(places: &mut Vec<String>, recent: &[&str], open: Option<&str>) -> String {
        let recent: Vec<String> = recent.iter().map(|s| s.to_string()).collect();
        keep_places(places, &recent, open);
        places.join(" ")
    }

    #[test]
    fn five_without_the_open_one_latest_first() {
        let mut places = Vec::new();
        let recent = ["p", "a", "b", "c", "d", "e", "f"];
        assert_eq!(run(&mut places, &recent, Some("p")), "a b c d e");
        let mut places = Vec::new();
        assert_eq!(run(&mut places, &recent, None), "p a b c d");
        assert_eq!(run(&mut Vec::new(), &["p"], Some("p")), "");
    }

    #[test]
    fn targets_keep_their_places_as_projects_are_used() {
        let mut places = Vec::new();
        run(&mut places, &["p", "a", "b", "c", "d", "e"], Some("p"));
        // Picking c: the project left behind takes c's place, the rest stay.
        assert_eq!(
            run(&mut places, &["c", "p", "a", "b", "d", "e"], Some("c")),
            "a b p d e"
        );
        // Back to p: c returns where p was.
        assert_eq!(
            run(&mut places, &["p", "c", "a", "b", "d", "e"], Some("p")),
            "a b c d e"
        );
        // One not shown (from the picker): the one left behind takes the place of the one
        // unused longest.
        assert_eq!(
            run(&mut places, &["z", "p", "c", "a", "b", "d", "e"], Some("z")),
            "a b c d p"
        );
    }

    #[test]
    fn the_places_close_up_when_the_list_shrinks() {
        let mut places = Vec::new();
        run(&mut places, &["a", "b", "c"], None);
        assert_eq!(run(&mut places, &["a", "c"], None), "a c");
        assert_eq!(run(&mut places, &["d", "a", "c"], None), "a c d");
    }

    struct Bar;
    impl Render for Bar {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col().justify_end().child(
                div()
                    .h(px(24.))
                    .flex()
                    .children(recent_projects(None, window, cx)),
            )
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    /// Lets the tooltip's delay run out.
    fn wait(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        draw(cx);
    }

    /// The path tooltip goes for the right-click menu, whether it was already showing or
    /// still on its way, and doesn't come to cover the menu.
    #[gpui_kit::test]
    fn no_tooltip_stays_over_a_projects_menu(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("status-recent-tooltip");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| s.add_recent_project("/w/app"));
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let bar = cx.new(|_| Bar);
            gpui_kit::base::Root::new(bar, window, cx)
        });
        draw(cx);
        let item = cx.debug_bounds("recent-project-0").unwrap().center();
        let away = gpui_kit::point(px(600.), px(20.));

        for shown_first in [true, false] {
            cx.simulate_mouse_move(away, None, Modifiers::default());
            draw(cx);
            cx.simulate_mouse_move(item, None, Modifiers::default());
            draw(cx);
            if shown_first {
                wait(cx);
                assert!(cx.debug_bounds("tooltip").is_some(), "hovering shows it");
            }
            cx.simulate_mouse_down(item, MouseButton::Right, Modifiers::default());
            cx.simulate_mouse_up(item, MouseButton::Right, Modifiers::default());
            draw(cx);
            wait(cx);
            assert!(
                cx.debug_bounds("menu-item-Open").is_some(),
                "the menu opens"
            );
            assert!(
                cx.debug_bounds("tooltip").is_none(),
                "no tooltip over the menu (shown first: {shown_first})"
            );
            cx.simulate_keystrokes("escape");
            draw(cx);
            assert!(cx.debug_bounds("menu-item-Open").is_none());
        }
    }
}
