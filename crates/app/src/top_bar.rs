//! The top bar: the traffic lights' room, the wordmark, the chips and git actions features put
//! there (project, branch, worktree, pull request; undo, refresh, pull, push), a newer
//! release's badge, and the panel toggles. These act on the workspace itself, never by way of
//! focus: they work whatever has it.

use gitviber_ui::actions::workbench;
use gitviber_ui::assets::LOGO;
use gitviber_ui::keymap;
use gitviber_ui::widgets::{BarWords, Look, StatusDot, command_kbd};
use gitviber_ui::workspace::{BarSlot, PanelContext, Registry, Slot};
use gitviber_ui::{ActiveAppTheme, windows};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, TitleBar};
use gpui_kit::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement as _, SharedString, Styled as _,
    WeakEntity, Window, div, img, prelude::*, px, rems,
};

use crate::workspace_view::WorkspaceView;

/// What the buttons need to know to draw.
struct Bar<'a> {
    cx: &'a App,
}

impl Bar<'_> {
    /// The command's title, for a tooltip that shows its keys beside it.
    fn title(&self, id: &str) -> &'static str {
        keymap::command(id).map(|c| c.title).unwrap_or_default()
    }

    fn icon_button(&self, id: &'static str, icon: IconName, command: &str) -> Button {
        Button::new(id)
            .ghost()
            .small()
            .icon(icon)
            .tooltip(self.title(command))
            .tooltip_key_binding(command_kbd(command, self.cx))
    }

    /// A panel's button: a screen reader hears the panel's name and whether it's shown, where
    /// the tooltip says the command and its keys.
    fn panel_button(
        &self,
        id: &'static str,
        icon: IconName,
        name: impl Into<SharedString>,
        command: &str,
        shown: bool,
    ) -> Button {
        self.icon_button(id, icon, command)
            .accessibility_label(name)
            .toggled(shown)
    }
}

/// An element the tests find on screen by its id.
pub(crate) fn named(id: &'static str, button: impl IntoElement) -> impl IntoElement {
    div().debug_selector(move || id.into()).child(button)
}

/// The line between two groups, in this bar and the status bar.
pub(crate) fn divider(words: BarWords, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .w(px(1.))
        .h(px(18.))
        .mx(words.divider_margin())
        .bg(cx.app_theme().border_strong)
        .into_any_element()
}

/// The terminal's button; while it's hidden, a dot for an agent that asked or news not looked at
/// (`news`), which its tooltip and name say too.
fn terminal_button(
    bar: &Bar,
    shown: bool,
    news: Option<Look>,
    open: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let what = news.map(|look| match look {
        Look::Needs => "needs you",
        _ => "not viewed",
    });
    let mut button = bar
        .panel_button(
            "toggle-terminal",
            IconName::PanelBottom,
            what.map_or_else(
                || "Terminal".into(),
                |what| format!("Terminal, a terminal {what}"),
            ),
            "terminal.toggle",
            shown,
        )
        .disabled(!open)
        .on_click(on_click);
    if let Some(what) = what {
        button = button.tooltip(format!(
            "{} · a terminal: {what}",
            bar.title("terminal.toggle")
        ));
    }
    div()
        .relative()
        .child(button)
        .when_some(news, |d, look| {
            d.child(
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .child(StatusDot(look)),
            )
        })
        .into_any_element()
}

pub fn top_bar(
    ctx: &PanelContext,
    view: WeakEntity<WorkspaceView>,
    terminal_news: Option<Look>,
    // The project rail has its column, and Settings at its foot.
    rail: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let chips: Vec<AnyElement> = Registry::get(cx)
        .bar_items(BarSlot::TopChips)
        .into_iter()
        .filter_map(|item| (item.render)(ctx, window, cx))
        .collect();
    let actions: Vec<AnyElement> = Registry::get(cx)
        .bar_items(BarSlot::TopActions)
        .into_iter()
        .filter_map(|item| (item.render)(ctx, window, cx))
        .collect();
    let t = cx.app_theme().clone();
    let left_pad = if window.is_fullscreen() || !cfg!(target_os = "macos") {
        px(12.)
    } else {
        px(80.)
    };
    let words = BarWords::of(window, cx);
    let wordmark = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .child(img(LOGO).size(px(18.)))
        .when(words.wordmark, |d| {
            d.child(
                div()
                    .font_weight(t.semibold())
                    .text_size(rems(0.8125))
                    .child("GitViber"),
            )
        });
    let bar = Bar { cx };
    // The panels are a project's: without one there is nothing to show or hide.
    let open = ctx.project.is_some();
    let toggle = |slot| {
        let view = view.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |view, cx| view.toggle_panel(slot, window, cx));
        }
    };
    let shown = |slot| {
        ctx.workspace
            .upgrade()
            .is_some_and(|ws| ws.read(cx).is_open(slot))
    };
    let right = div()
        .debug_selector(|| "top-bar-end".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(words.gap())
        .pr_2()
        .when_some(crate::updates::badge_button(words.verbs, cx), |d, badge| {
            d.child(badge).child(divider(words, cx))
        })
        .children(actions)
        .child(divider(words, cx))
        .child(named(
            "toggle-terminal",
            terminal_button(
                &bar,
                shown(Slot::Bottom),
                terminal_news,
                open,
                toggle(Slot::Bottom),
            ),
        ))
        .child(named(
            "toggle-git",
            bar.panel_button(
                "toggle-git",
                IconName::PanelLeft,
                "Git Panel",
                "view.toggleGitPanel",
                shown(Slot::Left),
            )
            .disabled(!open)
            .on_click(toggle(Slot::Left)),
        ))
        .child(named(
            "toggle-explorer",
            bar.panel_button(
                "toggle-explorer",
                IconName::PanelRight,
                "Explorer",
                "view.toggleExplorer",
                shown(Slot::Right),
            )
            .disabled(!open)
            .on_click(toggle(Slot::Right)),
        ))
        .children((!rail).then(|| {
            // A global command: it opens whatever has focus.
            bar.icon_button(
                "settings",
                IconName::SlidersHorizontal,
                "workbench.openSettings",
            )
            .on_click(|_, window, cx| window.dispatch_action(Box::new(workbench::OpenSettings), cx))
        }));
    TitleBar::new()
        .h(t.scaled(40.).max(windows::TOP_BAR_HEIGHT))
        .pl(left_pad)
        .bg(t.chrome(t.sidebar))
        .border_color(t.border)
        // Sized by the window alone (`w_0`): what's in it can't widen the title bar's row,
        // which would push the right end out of the window.
        .child(
            div()
                .flex()
                .flex_1()
                .w_0()
                .min_w_0()
                .h_full()
                .items_center()
                .child(
                    div()
                        .debug_selector(|| "top-bar-start".into())
                        .flex()
                        .flex_1()
                        .w_0()
                        .min_w_0()
                        .items_center()
                        .gap(if words.tight { px(4.) } else { px(8.) })
                        .overflow_hidden()
                        .when(!words.tight, |d| d.child(wordmark))
                        .when(!words.tight && !chips.is_empty(), |d| {
                            d.child(divider(words, cx))
                        })
                        .children(chips),
                )
                .child(right),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen reader names a panel's button by its panel, not by the tooltip's command and keys.
    #[gpui_kit::test]
    fn a_panels_button_is_named_by_its_panel(cx: &mut gpui_kit::TestAppContext) {
        gitviber_ui::test_support::config_dir("top-bar");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            let bar = Bar { cx };
            let button = bar.panel_button(
                "toggle-git",
                IconName::PanelLeft,
                "Git Panel",
                "view.toggleGitPanel",
                true,
            );
            assert_eq!(button.accessibility_name().as_deref(), Some("Git Panel"));
        });
    }
}
