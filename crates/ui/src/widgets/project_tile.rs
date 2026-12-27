//! A project's tile: its own picture on a neutral tile, else its name's letters on its color
//! (projects.rs).

use gpui_kit::StyledImage as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Div, FontWeight, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px, rems, rgb,
};

use super::FileIcon;
use crate::projects::{Swatch, initials, project_name};
use crate::theme::ActiveAppTheme;
use crate::{AppTheme, UiState};

/// The smallest tile, at scale 1, that holds both letters; smaller ones show one.
const TWO_LETTERS: f32 = 16.;
/// From this size a picture sits inside an edge.
const FRAMED: f32 = 24.;

/// `size` in pixels: 16 in a compact row, 18 in the top bar, 24 in a roomy list.
pub fn project_tile(path: &str, size: f32, cx: &App) -> Div {
    let org = cx.try_global::<UiState>().map(|s| &s.project_org);
    let swatch = match org {
        Some(org) => org.swatch_of(path),
        None => crate::projects::ProjectOrg::default().swatch_of(path),
    };
    let found = org.and_then(|o| o.found.get(path));
    // The chosen image, else the one found in the project.
    let file = org
        .and_then(|o| o.icons.get(path))
        .map(|id| format!("project-icons/{id}.png"))
        .or_else(|| {
            found?
                .image
                .map(|id| format!("project-icons/auto/{id}.png"))
        });
    let mark = found.and_then(|f| f.mark.as_deref());
    if file.is_none() && mark.is_none() {
        return swatch_tile(swatch, project_name(path), size, cx);
    }
    let t = cx.app_theme();
    let (dark, plain, edge) = (t.dark, t.elevated, t.border);
    let two = holds_two(size, t);
    // A picture keeps its own colors: the tile under it is neutral.
    let framed = size >= FRAMED;
    let tile = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(4.))
        .overflow_hidden()
        .bg(plain)
        .when(framed, |d| d.border_1().border_color(edge));
    let Some(file) = file else {
        let mark = mark.expect("one of the two");
        return tile.child(FileIcon::file(mark).size(px((size * 0.62).round())));
    };
    let name = project_name(path).to_string();
    tile.when(framed, |d| d.p(px(size / 10.))).child(
        gpui_kit::img(crate::store::config_dir().join(file))
            .size_full()
            .object_fit(gpui_kit::ObjectFit::Contain)
            .with_fallback(move || initial(swatch, &name, size, two, dark).into_any_element()),
    )
}

/// `name`'s letters on `swatch`; also the color menu's sample.
pub fn swatch_tile(swatch: &Swatch, name: &str, size: f32, cx: &App) -> Div {
    let t = cx.app_theme();
    initial(swatch, name, size, holds_two(size, t), t.dark)
}

/// Whether both letters fit a tile `size` across: the letters grow with the interface.
fn holds_two(size: f32, t: &AppTheme) -> bool {
    size >= f32::from(t.scaled(TWO_LETTERS))
}
fn initial(swatch: &Swatch, name: &str, size: f32, two: bool, dark: bool) -> Div {
    let mut letters = initials(name);
    if !two {
        letters = letters.chars().take(1).collect();
    }
    let text = match size {
        30.0.. => 0.75,
        FRAMED.. => 0.625,
        _ if two => 0.5625,
        _ => 0.5,
    };
    div()
        .size(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(rgb(swatch.fill(dark)))
        .text_color(rgb(swatch.letter(dark)))
        .text_size(rems(text))
        .font_weight(FontWeight::BOLD)
        .child(letters)
}

/// A project on the move, from the top bar picker or the projects list: either takes it.
#[derive(Clone)]
pub struct DraggedProject {
    pub path: String,
}

impl Render for DraggedProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tile = project_tile(&self.path, 16., cx).into_any_element();
        super::drag_chip(Some(tile), project_name(&self.path).to_string(), cx)
    }
}
