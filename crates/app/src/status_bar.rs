//! The status bar: the projects used last on the left; a merge or rebase in progress, resource
//! use and free disk space, features' own items (the file's language), dictation and Open in on
//! the right.

mod recent;
mod usage;

#[cfg(test)]
pub(crate) use usage::take_for_test;

use gitviber_ui::ActiveAppTheme;
use gitviber_ui::memory;
use gitviber_ui::widgets::BarWords;
use gitviber_ui::workspace::{BarSlot, PanelContext, Registry};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    Window, div, prelude::*, px,
};

use crate::open_in_button::OpenInButton;
use crate::top_bar::{divider, named};
use crate::voice_overlay::VoiceOverlay;

pub const STATUS_BAR_HEIGHT: f32 = 24.;

/// One of the right side's groups: whether it shows anything, its name, and what's in it.
type Group<T> = (bool, &'static str, Vec<T>);

/// The groups side by side with a divider between those that show: none at an outer edge, none
/// beside an empty group, never two together.
fn separated<T>(groups: Vec<Group<T>>, divider: impl Fn(&'static str) -> T) -> Vec<T> {
    let mut out = Vec::new();
    let mut after = false;
    for (shows, name, items) in groups {
        if shows && after {
            out.push(divider(name));
        }
        after |= shows;
        out.extend(items);
    }
    out
}

fn item(id: &'static str, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = cx.app_theme();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .h_full()
        .px(t.scaled(6.))
        .rounded(px(3.))
        .hover(|s| s.bg(t.hover))
}

/// A merge or rebase in progress with its conflicts: what the branch is in the middle of. The
/// branch itself is in the top bar, ahead and behind on its Push and Pull buttons.
fn operation(ctx: &PanelContext, cx: &mut App) -> Option<AnyElement> {
    let state = gitviber_refs::RepoState::existing(ctx.project.as_ref()?, cx)?;
    let status = state.read(cx).status.clone()?;
    let op = status.operation.as_ref()?;
    let mut text = op.kind.to_uppercase();
    if let (Some(step), Some(total)) = (op.step, op.total) {
        text.push_str(&format!(" {step}/{total}"));
    }
    let n = status.conflicted.len();
    if n > 0 {
        text.push_str(&format!(
            " · {n} {}",
            if n == 1 { "conflict" } else { "conflicts" }
        ));
    }
    let t = cx.app_theme();
    Some(
        div()
            .debug_selector(|| "status-operation".into())
            .px(px(6.))
            .font_weight(t.semibold())
            .text_color(t.conflict)
            .child(text)
            .into_any_element(),
    )
}

pub fn status_bar(
    ctx: &PanelContext,
    open_in: &Entity<OpenInButton>,
    voice: &Entity<VoiceOverlay>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    // The open project is named in the top bar, so it isn't among the recent ones. A linked
    // worktree's is its main folder, which is what the list holds.
    let open = ctx.project.as_ref().map(|p| {
        let p = p.read(cx);
        p.main_worktree()
            .unwrap_or(p.root())
            .to_string_lossy()
            .into_owned()
    });
    let recent = recent::recent_projects(open.as_deref(), window, cx);
    let mut left: Vec<AnyElement> = Registry::get(cx)
        .bar_items(BarSlot::StatusLeft)
        .into_iter()
        .filter_map(|i| (i.render)(ctx, window, cx))
        .collect();
    left.extend(recent);
    let operation = operation(ctx, cx);
    let root = ctx
        .project
        .as_ref()
        .map(|p| p.read(cx).root().to_path_buf());
    let usage = usage::item(root, operation.is_some(), window, cx);
    let language: Vec<AnyElement> = Registry::get(cx)
        .bar_items(BarSlot::StatusRight)
        .into_iter()
        .filter_map(|i| (i.render)(ctx, window, cx))
        .collect();
    let t = cx.app_theme().clone();
    // Open in is about a repo.
    let repo = ctx.project.is_some();
    let mut tail: Vec<AnyElement> = crate::voice_overlay::status_bar_button(voice, cx)
        .into_iter()
        .collect();
    if memory::readout_enabled() {
        let footprint = memory::footprint()
            .map(memory::format_bytes)
            .unwrap_or_default();
        let detail = memory::live_counts()
            .iter()
            .map(|(k, n)| format!("{k} {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        tail.push(
            item("status-memory", cx)
                .text_color(t.subtle)
                .font_family(t.fonts.code.clone())
                .child(format!("{footprint} · {} live", memory::live_total()))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                })
                .into_any_element(),
        );
    }
    if repo {
        tail.push(open_in.clone().into_any_element());
    }
    let (usage, used) = usage.map_or((None, false), |(e, shows)| (Some(e), shows));
    let groups = vec![
        (
            operation.is_some(),
            "operation",
            operation.into_iter().collect(),
        ),
        (used, "usage", usage.into_iter().collect()),
        // Features' own (the open file's language).
        (!language.is_empty(), "language", language),
        (!tail.is_empty(), "tail", tail),
    ];
    let words = BarWords::of(window, cx);
    // Named by the group each stands before.
    let line = |before: &'static str| {
        let id = match before {
            "usage" => "status-divider-usage",
            "language" => "status-divider-language",
            "tail" => "status-divider-tail",
            _ => "status-divider-operation",
        };
        named(id, divider(words, cx)).into_any_element()
    };
    // The one after the projects: only between them and something.
    if !left.is_empty() && groups.iter().any(|g| g.0) {
        left.push(named("status-divider-projects", divider(words, cx)).into_any_element());
    }
    let right = separated(groups, line);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .h(t.scaled(STATUS_BAR_HEIGHT))
        .overflow_hidden()
        .px_1()
        .bg(t.chrome(t.sidebar))
        .border_t_1()
        .border_color(t.border)
        .text_color(t.muted_foreground)
        .text_size(gpui_kit::rems(0.71875))
        .child(
            div()
                .flex()
                .flex_1()
                .items_center()
                .h_full()
                .gap_1()
                .mr_2()
                .min_w_0()
                .overflow_hidden()
                .children(left),
        )
        .child(
            div()
                .debug_selector(|| "status-end".into())
                .flex()
                .flex_none()
                .items_center()
                .h_full()
                .gap_px()
                .whitespace_nowrap()
                .children(right),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_divider_stands_only_between_groups_that_show() {
        let joined = |shows: [bool; 4]| {
            let groups = ["o", "u", "l", "t"]
                .into_iter()
                .zip(shows)
                .map(|(name, shows)| {
                    let items = if shows { vec![name] } else { Vec::new() };
                    (shows, name, items)
                })
                .collect();
            separated(groups, |_| "|").concat()
        };
        assert_eq!(joined([true; 4]), "o|u|l|t");
        assert_eq!(joined([false, true, false, true]), "u|t");
        assert_eq!(joined([false, true, false, false]), "u");
        assert_eq!(joined([true, false, false, true]), "o|t");
        assert_eq!(joined([false; 4]), "");
        // Waiting on its first reading, the usage item is there with nothing to see.
        let waiting = vec![(false, "u", vec!["_"]), (true, "t", vec!["t"])];
        assert_eq!(separated(waiting, |_| "|").concat(), "_t");
    }
}
