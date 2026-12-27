//! "New session in…": the open project, then the saved ones as the top bar picker arranges
//! them, filtered when there are many.

use gitviber_ui::memory::Live;
use gitviber_ui::projects::{Line, Section, project_name};
use gitviber_ui::widgets::{Ends, Pressable as _, list_step, on_list_keys, project_tile};
use gitviber_ui::{ActiveAppTheme as _, UiState};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};

/// More saved projects than this and the list gets a filter.
const FILTER_ABOVE: usize = 10;
const LIST_MAX: f32 = 320.;

/// What the menu asks of the sidebar.
pub(super) enum Picked {
    Project(String),
    Close,
}

pub(super) struct ProjectMenu {
    /// The window's project, listed first.
    open: Option<String>,
    query: Entity<InputState>,
    filtering: bool,
    /// Which project row the keys are on.
    hot: usize,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl EventEmitter<Picked> for ProjectMenu {}

impl ProjectMenu {
    pub fn new(open: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects…"));
        let filtering = cx
            .try_global::<UiState>()
            .is_some_and(|s| s.recent_projects.len() > FILTER_ABOVE);
        let subs = vec![
            cx.subscribe(&query, |this: &mut Self, _, e: &InputEvent, cx| match e {
                InputEvent::Change => {
                    this.hot = 0;
                    this.scroll.set_offset(Default::default());
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.choose(cx),
                _ => {}
            }),
            cx.observe_global::<UiState>(|_, cx| cx.notify()),
        ];
        Self {
            open,
            query,
            filtering,
            hot: 0,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _subs: subs,
            _live: Live::new("SessionProjectMenu"),
        }
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        let query = self.query.read(cx).value().to_string();
        let lines = cx.try_global::<UiState>().map_or_else(Vec::new, |s| {
            s.project_org.layout(&s.recent_projects, &query, true)
        });
        open_first(lines, self.open.as_deref())
    }

    fn paths(lines: &[Line]) -> Vec<&String> {
        lines
            .iter()
            .filter_map(|l| match l {
                Line::Project { path, .. } => Some(path),
                _ => None,
            })
            .collect()
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let paths = Self::paths(&lines);
        if let Some(path) = paths.get(self.hot.min(paths.len().saturating_sub(1))) {
            cx.emit(Picked::Project((*path).clone()));
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() {
            return;
        }
        let lines = self.lines(cx);
        let n = Self::paths(&lines).len();
        let typed = !self.query.read(cx).value().is_empty();
        if let Some(to) = list_step(&e.keystroke, Some(self.hot), n, Ends::Wrap, typed) {
            self.hot = to;
            // The line holding that project: headers and folders are lines too.
            if let Some(at) = lines
                .iter()
                .enumerate()
                .filter(|(_, l)| matches!(l, Line::Project { .. }))
                .nth(to)
            {
                self.scroll.scroll_to_item(at.0);
            }
            cx.notify();
            return cx.stop_propagation();
        }
        match e.keystroke.key.as_str() {
            "enter" => self.choose(cx),
            "escape" => cx.emit(Picked::Close),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// The open project's line moved to the top, and headings left with nothing under them dropped.
fn open_first(mut lines: Vec<Line>, open: Option<&str>) -> Vec<Line> {
    let own = |l: &Line| matches!(l, Line::Project { path, .. } if Some(path.as_str()) == open);
    let Some(at) = lines.iter().position(own) else {
        return lines;
    };
    let first = lines.remove(at);
    let mut out = vec![first];
    let mut rest = lines.into_iter().peekable();
    while let Some(line) = rest.next() {
        let heading = !matches!(line, Line::Project { .. });
        if heading && !matches!(rest.peek(), Some(Line::Project { .. })) {
            continue;
        }
        out.push(line);
    }
    out
}

impl Focusable for ProjectMenu {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.filtering {
            self.query.read(cx).focus_handle(cx)
        } else {
            self.focus.clone()
        }
    }
}

impl Render for ProjectMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        let lines = self.lines(cx);
        let hot = self.hot.min(Self::paths(&lines).len().saturating_sub(1));
        let heading = |text: String, icon: Option<IconName>| {
            h_flex()
                .h(t.scaled(22.))
                .flex_none()
                .gap_1p5()
                .px_2()
                .text_size(t.scaled(11.))
                .text_color(t.muted_foreground)
                .when_some(icon, |d, i| d.child(Icon::new(i).xsmall()))
                .child(div().min_w_0().truncate().child(text))
                .into_any_element()
        };
        let mut row = 0;
        let shown: Vec<AnyElement> =
            lines
                .iter()
                .map(|line| match line {
                    Line::Header(Section::Pinned) => heading("Pinned".into(), None),
                    Line::Header(Section::Projects) => heading("Projects".into(), None),
                    Line::Folder { name, .. } => heading(name.clone(), Some(IconName::Folder)),
                    Line::Project { path, .. } => {
                        let at = row;
                        row += 1;
                        let picked = path.clone();
                        h_flex()
                            .id(("new-session-in", at))
                            .debug_selector(move || format!("new-session-in-{at}"))
                            .pressable(cx)
                            .h(t.scaled(26.))
                            .flex_none()
                            .gap_2()
                            .px_2()
                            .rounded(px(3.))
                            .text_size(t.scaled(12.))
                            .when(at == hot, |d| d.bg(t.active))
                            .hover(|s| s.bg(t.hover))
                            .child(project_tile(path, t.scaled(16.).into(), cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(project_name(path).to_string()),
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Picked::Project(picked.clone()))
                            }))
                            .into_any_element()
                    }
                })
                .collect();
        let empty = shown.is_empty();
        let list = v_flex()
            .id("new-session-projects")
            .max_h(t.scaled(LIST_MAX))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_1()
            .children(shown)
            .when(empty, |d| {
                d.child(
                    div()
                        .p_2()
                        .text_size(t.scaled(12.))
                        .text_color(t.muted_foreground)
                        .child("No project matches."),
                )
            });
        on_list_keys(div(), cx.listener(Self::on_key))
            .key_context("SessionProjectMenu ListFilter")
            .capture_key_down(cx.listener(Self::on_key))
            .when(!self.filtering, |d| d.track_focus(&self.focus))
            .w(t.scaled(240.))
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .text_size(t.scaled(11.))
                    .text_color(t.muted_foreground)
                    .child("New session in"),
            )
            .when(self.filtering, |d| {
                d.child(div().p_1().child(Input::new(&self.query).small()))
            })
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use gitviber_ui::projects::{ProjectFolder, ProjectOrg};

    use super::*;

    #[test]
    fn the_open_project_leads_and_emptied_headings_go() {
        let recent = ["/a", "/b", "/c"].map(String::from);
        let org = ProjectOrg {
            pinned: vec!["/b".into()],
            folders: vec![ProjectFolder {
                id: 1,
                name: "work".into(),
                collapsed: false,
                projects: vec!["/c".into()],
                extra: Default::default(),
            }],
            ..Default::default()
        };
        let shown = |open| {
            open_first(org.layout(&recent, "", true), open)
                .iter()
                .map(|line| match line {
                    Line::Header(Section::Pinned) => "Pinned".to_string(),
                    Line::Header(Section::Projects) => "Projects".into(),
                    Line::Folder { name, .. } => name.clone(),
                    Line::Project { path, .. } => path.clone(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown(None),
            ["Pinned", "/b", "work", "/c", "Projects", "/a"]
        );
        assert_eq!(shown(Some("/c")), ["/c", "Pinned", "/b", "Projects", "/a"]);
        assert_eq!(shown(Some("/a")), ["/a", "Pinned", "/b", "work", "/c"]);
    }
}
