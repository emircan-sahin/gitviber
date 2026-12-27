//! The top bar's project chip and its picker: the saved projects as the user arranged them
//! (gitviber_ui::projects): Pinned, folders, the rest by last opened or by hand. A filter on
//! top, ↑/↓ Home/End PgUp/PgDn ↵ and ⇧F10 on the rows, drags to reorder or file, and a right-click menu for the
//! pin, the color and the folder.

use gitviber_ui::keymap::file;
use gitviber_ui::memory::Live;
use gitviber_ui::projects::{
    DropOn, MadeFolder, Line, Place, ProjectOrg, ProjectSort, SWATCHES, Section, home_dir, home_relative,
    project_name,
};
use gitviber_ui::widgets::{
    DraggedProject, Ends, Keycaps, list_step, on_list_keys, project_tile, swatch_tile,
};
use gitviber_ui::workspace::{PanelContext, forget_project, open_saved_project};
use gitviber_ui::{ActiveAppTheme, Project, UiState};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    Anchor, AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, Focusable as _,
    FontWeight, Global, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, StyleRefinement,
    Styled as _, Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px, rems,
};

use crate::ui::{is_menu_key, open_row_menu};
use gitviber_ui::widgets::{key_hint, key_hints};

mod chip;
mod menu;

pub use chip::{ProjectChip, project_chip, switch_project};
pub use menu::color_submenu;
use menu::project_menu;

/// The row the keys act on, by what it shows, so a change of the list keeps it.
#[derive(Clone, Debug, PartialEq)]
enum Hot {
    Folder(u64),
    Project(String),
}

impl Hot {
    fn of(line: &Line) -> Option<Hot> {
        match line {
            Line::Folder { id, .. } => Some(Hot::Folder(*id)),
            Line::Project { path, .. } => Some(Hot::Project(path.clone())),
            Line::Header(_) => None,
        }
    }
}

/// Changes the arrangement and stores it.
fn arrange(cx: &mut App, f: impl FnOnce(&mut ProjectOrg, &[String])) {
    UiState::update(cx, |s| {
        let recent = s.recent_projects.clone();
        f(&mut s.project_org, &recent)
    });
}

const LIST_MAX: f32 = 400.;

pub struct ProjectPicker {
    /// The window's project, by its main folder.
    main: String,
    chip: WeakEntity<ProjectChip>,
    query: Entity<InputState>,
    hot: Option<Hot>,
    /// A folder being named, in its row.
    naming: Option<(u64, Entity<InputState>, Subscription)>,
    /// The one being named was just made: Escape unmakes it.
    made: Option<MadeFolder>,
    scroll: ScrollHandle,
    home: Option<String>,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl ProjectPicker {
    fn new(
        main: String,
        chip: WeakEntity<ProjectChip>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects…"));
        let subs = vec![
            cx.subscribe_in(
                &query,
                window,
                |this: &mut Self, _, e: &InputEvent, _, cx| match e {
                    // A search starts on its first match.
                    InputEvent::Change => {
                        this.hot = this.lines(cx).iter().find_map(Hot::of);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.choose(cx),
                    _ => {}
                },
            ),
            cx.observe_global::<UiState>(|_, cx| cx.notify()),
        ];
        ProjectPicker {
            hot: Some(Hot::Project(main.clone())),
            main,
            chip,
            query,
            naming: None,
            made: None,
            scroll: ScrollHandle::new(),
            home: home_dir(),
            _subs: subs,
            _live: Live::new("ProjectPicker"),
        }
    }

    fn typed(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        let s = UiState::get(cx);
        s.project_org
            .layout(&s.recent_projects, &self.typed(cx), false)
    }

    /// The keys' row as a line of `lines`: the one moved to, else the first row.
    fn hot_line(&self, lines: &[Line]) -> Option<usize> {
        let first = lines.iter().position(Line::is_row);
        self.hot
            .as_ref()
            .and_then(|h| lines.iter().position(|l| Hot::of(l).as_ref() == Some(h)))
            .or(first)
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        let _ = self.chip.update(cx, |c, cx| c.close(cx));
    }

    fn open(&mut self, path: String, cx: &mut Context<Self>) {
        self.close(cx);
        if path != self.main {
            open_saved_project(&path, cx);
        }
    }

    /// ↵: opens the project, or folds the folder.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        match self.hot_line(&lines).map(|i| &lines[i]) {
            Some(Line::Project { path, .. }) => self.open(path.clone(), cx),
            Some(Line::Folder { id, .. }) => {
                let id = *id;
                arrange(cx, |o, _| o.toggle_folder(id));
            }
            _ => {}
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if self.naming.is_some() {
            // The name field has the keys; Escape leaves the name as it was.
            if k.key == "escape" {
                self.finish_naming(false, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let lines = self.lines(cx);
        let at = self.hot_line(&lines);
        if is_menu_key(k) {
            if let Some(mut row) = at.and_then(|i| self.scroll.bounds_for_item(i)) {
                row.origin += self.scroll.offset();
                open_row_menu(row, window, cx);
            }
            return cx.stop_propagation();
        }
        let m = k.modifiers;
        if m.platform || m.control || m.alt || m.shift {
            return;
        }
        let rows: Vec<usize> = (0..lines.len()).filter(|i| lines[*i].is_row()).collect();
        let n = rows.len();
        let pos = at.and_then(|a| rows.iter().position(|r| *r == a));
        let typed = self.typed(cx);
        let searching = !typed.trim().is_empty();
        let step = list_step(k, pos, n, Ends::Wrap, !typed.is_empty());
        let to = match k.key.as_str() {
            _ if step.is_some() => step.map(|p| rows[p]),
            // With nothing typed the caret has nowhere to go: ←/→ fold and unfold.
            "left" | "right" if !searching => {
                let open = k.key == "right";
                match at.map(|i| &lines[i]) {
                    Some(Line::Folder { id, open: was, .. }) if *was != open => {
                        let id = *id;
                        arrange(cx, |o, _| o.toggle_folder(id));
                        None
                    }
                    // ← on a filed project goes up to its folder.
                    Some(Line::Project {
                        place: Place::Folder(id),
                        ..
                    }) if !open => lines
                        .iter()
                        .position(|l| matches!(l, Line::Folder { id: f, .. } if f == id)),
                    _ => return,
                }
            }
            "escape" => {
                self.close(cx);
                None
            }
            "enter" => {
                self.choose(cx);
                None
            }
            _ => return,
        };
        if let Some(to) = to {
            self.hot = Hot::of(&lines[to]);
            self.scroll.scroll_to_item(to);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The folder `id`'s name in a field in its row; ↵ or leaving it keeps what was typed.
    fn start_naming(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let name = UiState::get(cx)
            .project_org
            .folders
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Folder name")
                .default_value(name)
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this: &mut Self, _, e: &InputEvent, window, cx| match e {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_naming(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.made = None;
        self.hot = Some(Hot::Folder(id));
        self.naming = Some((id, input, sub));
        cx.notify();
    }

    fn finish_naming(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.naming.take() else {
            return;
        };
        let made = self.made.take();
        if keep {
            let name = input.read(cx).value().to_string();
            arrange(cx, |o, _| o.rename_folder(id, &name));
        } else if let Some(made) = made {
            self.hot = made.with.as_ref().map(|w| Hot::Project(w.0.clone()));
            arrange(cx, |o, _| o.unmake_folder(&made));
        }
        self.query.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// A new folder, named in its row; `with` goes into it.
    fn new_folder(&mut self, with: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut made = None;
        arrange(cx, |o, _| {
            made = Some(o.make_folder("New Folder", with.as_deref()))
        });
        let Some(made) = made else { return };
        // A filter could hide the new folder.
        self.query.update(cx, |q, cx| q.set_value("", window, cx));
        self.start_naming(made.id, window, cx);
        self.made = Some(made);
    }

    fn header(&self, section: Section, cx: &Context<Self>) -> AnyElement {
        let t = cx.app_theme();
        let (label, place) = match section {
            Section::Pinned => ("PINNED", Place::Pinned),
            Section::Projects => ("PROJECTS", Place::Loose),
        };
        div()
            .id(label)
            .flex_none()
            .flex()
            .items_end()
            .h(t.scaled(24.))
            .overflow_hidden()
            .px_2()
            .pb_1()
            .text_size(rems(0.65625))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.subtle)
            .child(label)
            .drag_over::<DraggedProject>(|s, _, _, cx| s.bg(cx.app_theme().active))
            .on_drop(move |d: &DraggedProject, _, cx| {
                let path = d.path.clone();
                arrange(cx, |o, recent| {
                    o.drop_on(&path, DropOn::Into(place), recent)
                });
            })
            .into_any_element()
    }

    fn folder(
        &self,
        id: u64,
        name: &str,
        open: bool,
        count: usize,
        hot: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let naming = self
            .naming
            .as_ref()
            .filter(|(n, _, _)| *n == id)
            .map(|(_, input, _)| input.clone());
        let weak = cx.weak_entity();
        let fg = if hot {
            t.primary_foreground
        } else {
            t.foreground
        };
        let dim = if hot {
            t.primary_foreground.opacity(0.8)
        } else {
            t.subtle
        };
        div()
            .id(("project-folder", id as usize))
            .flex_none()
            .flex()
            .items_center()
            .gap_1p5()
            .h(t.scaled(28.))
            .overflow_hidden()
            .px_2()
            .rounded(px(3.))
            .text_size(rems(0.75))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .when(hot && naming.is_none(), |d| d.bg(t.primary))
            .cursor_pointer()
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(dim),
            )
            .child(
                Icon::new(if open {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                })
                .small()
                .text_color(dim),
            )
            .map(|d| match naming {
                Some(input) => d.child(div().flex_1().child(Input::new(&input).xsmall())),
                None => d
                    .child(div().flex_1().min_w_0().truncate().child(name.to_string()))
                    .child(
                        div()
                            .text_size(rems(0.65625))
                            .text_color(dim)
                            .child(count.to_string()),
                    ),
            })
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.naming.is_none() && this.hot != Some(Hot::Folder(id)) {
                    this.hot = Some(Hot::Folder(id));
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.naming.is_none() {
                    this.hot = Some(Hot::Folder(id));
                    arrange(cx, |o, _| o.toggle_folder(id));
                }
            }))
            .drag_over::<DraggedProject>(|s, _, _, cx| s.bg(cx.app_theme().active))
            .on_drop(move |d: &DraggedProject, _, cx| {
                let path = d.path.clone();
                arrange(cx, |o, recent| {
                    o.drop_on(&path, DropOn::Into(Place::Folder(id)), recent)
                });
            })
            .context_menu(move |menu, _, _| {
                let (rename, add) = (weak.clone(), weak.clone());
                menu.item(
                    PopupMenuItem::new("Rename…")
                        .icon(IconName::Pencil)
                        .on_click(move |_, window, cx| {
                            let _ = rename.update(cx, |p, cx| p.start_naming(id, window, cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(if open { "Collapse" } else { "Expand" })
                        .on_click(move |_, _, cx| arrange(cx, |o, _| o.toggle_folder(id))),
                )
                .item(
                    PopupMenuItem::new("Delete Folder")
                        .icon(IconName::Trash)
                        .on_click(move |_, _, cx| arrange(cx, |o, _| o.delete_folder(id))),
                )
                .separator()
                .item(
                    PopupMenuItem::new("New Folder…")
                        .icon(IconName::FolderPlus)
                        .on_click(move |_, window, cx| {
                            let _ = add.update(cx, |p, cx| p.new_folder(None, window, cx));
                        }),
                )
            })
            .into_any_element()
    }

    fn project(&self, path: &str, place: Place, hot: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.app_theme().clone();
        let current = path == self.main;
        let name = project_name(path).to_string();
        let detail = home_relative(path, self.home.as_deref());
        let dim = if hot {
            t.primary_foreground.opacity(0.8)
        } else {
            t.subtle
        };
        let org = &UiState::get(cx).project_org;
        let folders: Vec<(u64, String)> =
            org.folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let (hover, click, drop_to) = (path.to_string(), path.to_string(), path.to_string());
        let path = path.to_string();
        let weak = cx.weak_entity();
        div()
            .id(SharedString::from(format!("project-row-{path}")))
            .debug_selector({
                let path = path.clone();
                move || format!("project-row-{path}")
            })
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(t.scaled(40.))
            .overflow_hidden()
            .px_2()
            .when(matches!(place, Place::Folder(_)), |d| d.pl(t.scaled(26.)))
            .rounded(px(3.))
            .cursor_pointer()
            .when(hot, |d| d.bg(t.primary).text_color(t.primary_foreground))
            .child(project_tile(&path, f32::from(t.scaled(18.)), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(rems(0.75))
                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(name),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(rems(0.65625))
                            .text_color(dim)
                            .child(detail),
                    ),
            )
            .when(place == Place::Pinned, |d| {
                d.child(Icon::new(IconName::Pin).xsmall().text_color(dim))
            })
            .when(current, |d| d.child(Icon::new(IconName::Check).small()))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                let h = Some(Hot::Project(hover.clone()));
                if this.naming.is_none() && this.hot != h {
                    this.hot = h;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open(click.clone(), cx)))
            .on_drag(DraggedProject { path: path.clone() }, |d, _, _, cx| {
                cx.new(|_| d.clone())
            })
            .drag_over::<DraggedProject>(|s, _, _, cx| s.bg(cx.app_theme().active))
            .on_drop(move |d: &DraggedProject, _, cx| {
                let (path, before) = (d.path.clone(), drop_to.clone());
                arrange(cx, |o, recent| {
                    o.drop_on(&path, DropOn::Before(before), recent)
                });
            })
            .context_menu(move |menu, window, cx| {
                project_menu(menu, &path, place, current, &folders, &weak, window, cx)
            })
            .into_any_element()
    }
}

impl Render for ProjectPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        let lines = self.lines(cx);
        let hot_at = self.hot_line(&lines);
        let sort = UiState::get(cx).project_org.sort;
        let searching = !self.typed(cx).trim().is_empty();
        let shown: Vec<AnyElement> = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let hot = hot_at == Some(i);
                match line {
                    Line::Header(s) => self.header(*s, cx),
                    Line::Folder {
                        id,
                        name,
                        open,
                        count,
                    } => self.folder(*id, name, *open, *count, hot, cx),
                    Line::Project { path, place } => self.project(path, *place, hot, cx),
                }
            })
            .collect();
        let empty = shown.is_empty();
        let weak = cx.weak_entity();
        let sort_button = Button::new("project-sort")
            .debug_selector(|| "project-sort".into())
            .ghost()
            .xsmall()
            .icon(IconName::ArrowDownUp)
            .tooltip(match sort {
                ProjectSort::Recent => "Sorted by last opened",
                ProjectSort::Manual => "Sorted by hand",
            })
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str, to: ProjectSort| {
                    PopupMenuItem::new(label)
                        .checked(sort == to)
                        .on_click(move |_, _, cx| arrange(cx, |o, recent| o.set_sort(to, recent)))
                };
                menu.label("Sort")
                    .item(item("Last Opened", ProjectSort::Recent))
                    .item(item("Manual (drag to arrange)", ProjectSort::Manual))
            });
        let new_folder = Button::new("project-new-folder")
            .ghost()
            .xsmall()
            .icon(IconName::FolderPlus)
            .tooltip("New folder")
            .on_click(cx.listener(|this, _, window, cx| this.new_folder(None, window, cx)));
        let action = |id: &'static str,
                      icon: IconName,
                      label: &'static str,
                      keys: Keycaps,
                      act: Box<dyn gpui_kit::Action>| {
            let weak = weak.clone();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(t.scaled(28.))
                .overflow_hidden()
                .px_2()
                .rounded(px(3.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .text_size(rems(0.75))
                .child(Icon::new(icon).small().text_color(t.muted_foreground))
                .child(div().flex_1().child(label))
                .child(keys.compact())
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |p, cx| p.close(cx));
                    window.dispatch_action(act.boxed_clone(), cx);
                })
        };
        on_list_keys(div(), cx.listener(Self::on_key))
            .debug_selector(|| "project-picker".into())
            .key_context("ProjectPicker ListFilter")
            .capture_key_down(cx.listener(Self::on_key))
            .w(t.scaled(340.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div().flex_1().child(
                            Input::new(&self.query)
                                .appearance(false)
                                .prefix(Icon::new(IconName::Search).small().text_color(t.subtle)),
                        ),
                    )
                    .child(sort_button)
                    .child(new_folder),
            )
            .child(
                div()
                    .id("project-list")
                    .track_scroll(&self.scroll)
                    .max_h(px(LIST_MAX))
                    .overflow_y_scroll()
                    .p_1()
                    .flex()
                    .flex_col()
                    .children(shown)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_3()
                                .text_center()
                                .text_size(rems(0.75))
                                .text_color(t.subtle)
                                .child(if searching {
                                    "No project matches"
                                } else {
                                    "No projects yet"
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(t.border)
                    .p_1()
                    .child(action(
                        "project-open",
                        IconName::Plus,
                        "Open repository…",
                        Keycaps::command("file.openRepo", cx),
                        Box::new(file::OpenRepo),
                    ))
                    .child(action(
                        "project-clone",
                        IconName::FolderDown,
                        "Clone repository…",
                        Keycaps::command("file.cloneRepo", cx),
                        Box::new(file::CloneRepo),
                    )),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(t.border)
                    .px_2p5()
                    .py_1p5()
                    .text_size(rems(0.65625))
                    .text_color(t.subtle)
                    .child(key_hints([
                        key_hint("enter", "open"),
                        key_hint("", "drag to arrange"),
                        key_hint("", "right-click for more"),
                    ])),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{BorrowAppContext as _, TestAppContext, VisualTestContext, point, size};

    use super::*;

    struct Host;
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// ↑/↓ walk the rows past the headers, ←/→ fold a folder, and a filter starts on its match.
    #[gpui_kit::test]
    fn keys_walk_the_rows_and_fold_folders(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("refs-project-picker");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| {
                for p in ["/w/a", "/w/b", "/w/c"] {
                    s.add_recent_project(p);
                }
                s.project_org.toggle_pin("/w/a");
                let f = s.project_org.new_folder("Work");
                s.project_org.move_to("/w/b", Place::Folder(f));
            });
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let picker = cx.update(|window, cx| {
            cx.new(|cx| ProjectPicker::new("/w/c".into(), WeakEntity::new_invalid(), window, cx))
        });
        let draw = |cx: &mut VisualTestContext| {
            let picker = picker.clone();
            cx.draw(
                point(px(0.), px(0.)),
                size(px(400.), px(600.)),
                move |_, _| div().child(picker),
            );
        };
        draw(cx);
        let key = |k: &str, cx: &mut VisualTestContext| {
            let e = KeyDownEvent {
                keystroke: gpui_kit::Keystroke::parse(k).unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            picker.update_in(cx, |p, window, cx| p.on_key(&e, window, cx));
        };
        let hot = |cx: &mut VisualTestContext| picker.read_with(cx, |p, _| p.hot.clone());
        // Opens on the window's project, the last row.
        assert_eq!(hot(cx), Some(Hot::Project("/w/c".into())));
        key("down", cx);
        assert_eq!(hot(cx), Some(Hot::Project("/w/a".into())));
        key("down", cx);
        assert_eq!(hot(cx), Some(Hot::Folder(1)));
        key("left", cx);
        let folded = cx.update(|_, cx| UiState::get(cx).project_org.folders[0].collapsed);
        assert!(folded);
        key("down", cx);
        assert_eq!(hot(cx), Some(Hot::Project("/w/c".into())));
        key("up", cx);
        key("right", cx);
        key("down", cx);
        assert_eq!(hot(cx), Some(Hot::Project("/w/b".into())));
        // ← on a filed project goes up to its folder.
        key("left", cx);
        assert_eq!(hot(cx), Some(Hot::Folder(1)));
        picker.update_in(cx, |p, window, cx| {
            p.query.update(cx, |q, cx| q.set_value("b", window, cx))
        });
        draw(cx);
        assert_eq!(hot(cx), Some(Hot::Folder(1)));
        key("down", cx);
        assert_eq!(hot(cx), Some(Hot::Project("/w/b".into())));
    }

    /// A new folder's name is all selected, so typing replaces it; Escape unmakes the folder.
    #[gpui_kit::test]
    fn a_new_folders_name_is_typed_over_and_escape_unmakes_it(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("refs-project-picker-folder");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| {
                s.add_recent_project("/w/a");
                s.add_recent_project("/w/b");
                s.project_org.toggle_pin("/w/a");
            });
        });
        let mut picker = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let p = cx.new(|cx| {
                ProjectPicker::new("/w/b".into(), WeakEntity::new_invalid(), window, cx)
            });
            picker = Some(p.clone());
            gpui_kit::base::Root::new(p, window, cx)
        });
        let picker = picker.unwrap();
        cx.run_until_parked();
        picker.update_in(cx, |p, window, cx| {
            p.new_folder(Some("/w/a".into()), window, cx)
        });
        cx.run_until_parked();
        cx.simulate_input("Fun");
        let typed = picker.read_with(cx, |p, cx| {
            p.naming.as_ref().map(|n| n.1.read(cx).value().to_string())
        });
        assert_eq!(typed.as_deref(), Some("Fun"));
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| {
            let org = &UiState::get(cx).project_org;
            assert!(org.folders.is_empty());
            assert_eq!(org.place_of("/w/a"), Place::Pinned);
        });
    }

    #[gpui_kit::test]
    fn rows_keep_scaled_height_and_scroll_when_many_projects(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("refs-project-picker-layout");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| {
                for i in 0..18 {
                    s.add_recent_project(&format!("/w/p{i}"));
                }
                s.project_org.toggle_pin("/w/p0");
                let f = s.project_org.new_folder("Work");
                s.project_org.move_to("/w/p1", Place::Folder(f));
            });
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let picker = cx.update(|window, cx| {
            cx.new(|cx| ProjectPicker::new("/w/p0".into(), WeakEntity::new_invalid(), window, cx))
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
                size(px(600.), px(700.)),
                move |_, _| div().child(p),
            );
            let (lines, scroll, h_header, h_folder, h_project) = picker.read_with(cx, |p, cx| {
                let t = cx.app_theme();
                (
                    p.lines(cx),
                    p.scroll.clone(),
                    t.scaled(24.),
                    t.scaled(28.),
                    t.scaled(40.),
                )
            });
            assert!(
                scroll.max_offset().y > px(0.),
                "scale={scale}: expected vertical overflow"
            );
            for (i, line) in lines.iter().enumerate() {
                let expected = match line {
                    Line::Header(_) => h_header,
                    Line::Folder { .. } => h_folder,
                    Line::Project { .. } => h_project,
                };
                let b = scroll.bounds_for_item(i).expect("row bounds");
                assert_eq!(b.size.height, expected, "scale={scale} line={i}");
            }
        }
    }
}
