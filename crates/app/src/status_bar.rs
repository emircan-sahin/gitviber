//! The status bar: the projects used last on the left; a merge or rebase in progress, resource
//! use and free disk space, features' own items (the file's language), dictation and Open in on
//! the right.

mod recent;
mod usage;

#[cfg(test)]
pub(crate) use usage::take_for_test;

use gitviber_ui::ActiveAppTheme;
use gitviber_ui::memory;
use gitviber_ui::workspace::{BarSlot, PanelContext, Registry};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    Window, div, prelude::*, px,
};

use crate::open_in_button::OpenInButton;
use crate::voice_overlay::VoiceOverlay;

pub const STATUS_BAR_HEIGHT: f32 = 24.;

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
    left.push(recent);
    let operation = operation(ctx, cx);
    let root = ctx
        .project
        .as_ref()
        .map(|p| p.read(cx).root().to_path_buf());
    let usage = usage::item(root, operation.is_some(), window, cx);
    let right: Vec<AnyElement> = Registry::get(cx)
        .bar_items(BarSlot::StatusRight)
        .into_iter()
        .filter_map(|i| (i.render)(ctx, window, cx))
        .collect();
    let t = cx.app_theme().clone();
    // Open in is about a repo.
    let repo = ctx.project.is_some();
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
                .flex()
                .flex_none()
                .items_center()
                .h_full()
                .gap_px()
                .whitespace_nowrap()
                .children(operation)
                .children(usage)
                // Features' own (the open file's language).
                .children(right)
                .children(crate::voice_overlay::status_bar_button(voice, cx))
                .when(memory::readout_enabled(), |d| {
                    let footprint = memory::footprint()
                        .map(memory::format_bytes)
                        .unwrap_or_default();
                    let detail = memory::live_counts()
                        .iter()
                        .map(|(k, n)| format!("{k} {n}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    d.child(
                        item("status-memory", cx)
                            .text_color(t.subtle)
                            .font_family(t.fonts.code.clone())
                            .child(format!("{footprint} · {} live", memory::live_total()))
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(detail.clone())
                                    .build(window, cx)
                            }),
                    )
                })
                .when(repo, |d| d.child(open_in.clone())),
        )
        .into_any_element()
}
