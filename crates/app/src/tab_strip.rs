//! The center's tab strip: a click shows a tab, a double click keeps a preview one, the middle
//! button closes, a drag reorders, the right button has the tab's menu. A tablist for the keys:
//! one tab stop, the active tab its focused one.

use std::collections::HashSet;

use gitviber_ui::actions::{browser, file, tab};
use gitviber_ui::kept_edits;
use gitviber_ui::state::SplitAxis;
use gitviber_ui::widgets::{
    DragOutsideMode, FileIcon, OpenTab, auto_scroll_strip, drag_chip, insert_index,
    keep_open_tab_whole, pointer_on_right, reorder_target, set_drag_outside,
};
use gitviber_ui::workspace::{Selection, TabIcon, Workspace, page_host, selection_path};
use gitviber_ui::{ActiveAppTheme, AppTheme};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, prelude::*, px, rems,
};

pub const TAB_STRIP_HEIGHT: f32 = 36.;
/// A tab is at most 260 wide; past this its title ellipsizes too, so a detail can still show.
const TITLE_MAX: f32 = 170.;

#[derive(Default)]
struct TabDragState {
    active: Option<DraggedTab>,
    /// `(in_secondary_strip, tab_index, on_right_edge)` currently highlighted during drag.
    hover: Option<(bool, usize, bool)>,
}

impl gpui_kit::Global for TabDragState {}

/// True only while a `DraggedTab` drag is actively in progress (never for divider resizes or
/// terminal pane drags), so center split drop zones never cover a live `BrowserTab` during resizes.
pub(crate) fn is_dragging_tab(cx: &mut App) -> bool {
    active_dragged_tab(cx).is_some()
}

/// Returns the `DraggedTab` currently in flight, clearing stale state once GPUI ends the drag.
pub(crate) fn active_dragged_tab(cx: &mut App) -> Option<DraggedTab> {
    if !cx.has_active_drag() {
        clear_tab_drag(cx);
        return None;
    }
    cx.try_global::<TabDragState>()
        .and_then(|d| d.active.clone())
}

pub(crate) fn clear_tab_drag(cx: &mut App) {
    if cx.has_global::<TabDragState>() {
        let state = cx.global_mut::<TabDragState>();
        state.active = None;
        state.hover = None;
    }
    set_drag_outside(DragOutsideMode::Inside, cx);
}

fn hovered_tab_edge(in_secondary: bool, index: usize, cx: &App) -> Option<bool> {
    cx.try_global::<TabDragState>()
        .and_then(|s| s.hover)
        .filter(|(sec, i, _)| *sec == in_secondary && *i == index)
        .map(|(_, _, right)| right)
}

fn set_hovered_tab_edge(hover: Option<(bool, usize, bool)>, window: &mut Window, cx: &mut App) {
    let state = cx.default_global::<TabDragState>();
    if state.hover != hover {
        state.hover = hover;
        window.refresh();
    }
}

/// A tab being dragged, drawn under the pointer as its title.
#[derive(Clone)]
pub(crate) struct DraggedTab {
    pub index: usize,
    pub key: SharedString,
    pub from_secondary: bool,
    title: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_chip(None, self.title.clone(), cx)
    }
}

fn icon(icon: TabIcon, t: &AppTheme) -> Option<AnyElement> {
    match icon {
        TabIcon::None => None,
        TabIcon::File(path) => Some(FileIcon::file(&path).into_any_element()),
        TabIcon::Icon(name) => Some(
            Icon::new(name)
                .small()
                .text_color(t.muted_foreground)
                .into_any_element(),
        ),
    }
}

/// The tabs the strip shows, by index: an agent's browser page while Show agents' tabs is off
/// keeps running out of it.
pub fn visible_tabs(ws: &Workspace, cx: &App) -> Vec<usize> {
    ws.tabs()
        .tabs()
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.item.hidden(cx))
        .map(|(i, _)| i)
        .collect()
}

/// The shown tab `dir` steps from `active`, round the ends; None with fewer than two.
pub fn stepped(visible: &[usize], active: Option<usize>, dir: isize) -> Option<usize> {
    if visible.len() < 2 {
        return None;
    }
    let n = visible.len() as isize;
    let at = match active.and_then(|a| visible.iter().position(|i| *i == a)) {
        Some(at) => at as isize,
        // From a hidden tab: the next shown one past it, or the last before it.
        None => {
            let a = active.unwrap_or(0);
            let after = visible.iter().position(|i| *i > a).unwrap_or(visible.len());
            if dir > 0 {
                after as isize - 1
            } else {
                after as isize
            }
        }
    };
    Some(visible[(at + dir).rem_euclid(n) as usize])
}

/// The strip's focus and scroll, kept by the window's view.
pub struct StripKeys {
    pub(crate) focus: FocusHandle,
    pub(crate) scroll: ScrollHandle,
    pub(crate) sec_scroll: ScrollHandle,
    /// Keeps the active tab whole in each strip.
    open: OpenTab,
    pub(crate) sec_open: OpenTab,
}

impl StripKeys {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            sec_scroll: ScrollHandle::new(),
            open: OpenTab::default(),
            sec_open: OpenTab::default(),
        }
    }
}

/// What a key on the focused strip does to the tab at `at` among `shown` (indices into the tabs).
#[derive(Debug, PartialEq)]
enum StripKey {
    Show(usize),
    Keep,
    Close,
    Menu,
}

fn strip_key(e: &KeyDownEvent, shown: &[usize], at: usize) -> Option<StripKey> {
    let k = &e.keystroke;
    if gitviber_refs::ui::is_menu_key(k) {
        return Some(StripKey::Menu);
    }
    let m = k.modifiers;
    if m.platform || m.control || m.alt || m.shift || m.function {
        return None;
    }
    let last = shown.len().checked_sub(1)?;
    Some(match k.key.as_str() {
        "left" => StripKey::Show(at.saturating_sub(1)),
        "right" => StripKey::Show((at + 1).min(last)),
        "home" => StripKey::Show(0),
        "end" => StripKey::Show(last),
        "enter" | "space" => StripKey::Keep,
        "backspace" | "delete" => StripKey::Close,
        _ => return None,
    })
}

fn on_strip_key(
    ws: &WeakEntity<Workspace>,
    scroll: &ScrollHandle,
    e: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(ws) = ws.upgrade() else { return };
    let (shown, keys, active) = {
        let w = ws.read(cx);
        let shown = visible_tabs(w, cx);
        let keys: Vec<SharedString> = shown
            .iter()
            .map(|i| w.tabs().tabs()[*i].key.clone())
            .collect();
        (shown, keys, w.tabs().active_index())
    };
    let Some(at) = active.and_then(|a| shown.iter().position(|i| *i == a)) else {
        return;
    };
    let Some(key) = strip_key(e, &shown, at) else {
        return;
    };
    cx.stop_propagation();
    match key {
        StripKey::Show(to) => ws.update(cx, |ws, cx| ws.show_tab(&keys[to], window, cx)),
        StripKey::Keep => ws.update(cx, |ws, cx| ws.pin_tab(&keys[at], cx)),
        StripKey::Close => {
            let closable = ws.read(cx).tabs().tabs()[shown[at]].item.closable(cx);
            if closable {
                ws.update(cx, |ws, cx| ws.close_tab(&keys[at], cx));
            }
        }
        StripKey::Menu => {
            if let Some(mut tab) = scroll.bounds_for_item(at) {
                // Bounds as laid out; the strip draws them scrolled.
                tab.origin += scroll.offset();
                gitviber_refs::ui::open_row_menu(tab, window, cx);
            }
        }
    }
}

/// The tab's menu past the close commands: Keep Open for a preview, a page's Reload and Open in
/// System Browser, a file's Show History and Reveal in Explorer View.
fn tab_menu(
    menu: gpui_kit::component::menu::PopupMenu,
    preview: bool,
    selection: Option<&Selection>,
    workspace: &WeakEntity<Workspace>,
    key: &SharedString,
) -> gpui_kit::component::menu::PopupMenu {
    let mut menu = menu;
    if preview {
        let (ws, key) = (workspace.clone(), key.clone());
        menu = menu
            .separator()
            .item(PopupMenuItem::new("Keep Open").on_click(move |_, _, cx| {
                let _ = ws.update(cx, |ws, cx| ws.pin_tab(&key, cx));
            }));
    }
    let Some(selection) = selection else {
        return menu;
    };
    if let Selection::Browser { url, .. } = selection {
        let ws = workspace.clone();
        let reload_key = key.clone();
        let url = url.clone();
        let has_host = !page_host(&url).is_empty();
        return menu
            .separator()
            .item(
                PopupMenuItem::new("Reload")
                    .icon(IconName::RotateCw)
                    .on_click(move |_, window, cx| {
                        let tab = ws.upgrade().and_then(|ws| {
                            ws.read(cx)
                                .find_tab(&reload_key)
                                .and_then(|t| t.item.focus_handle(cx))
                        });
                        if let Some(tab) = tab {
                            tab.dispatch_action(&browser::Reload, window, cx);
                        }
                    }),
            )
            .item(
                PopupMenuItem::new("Open in System Browser")
                    .icon(IconName::ExternalLink)
                    .disabled(!has_host)
                    .on_click(move |_, _, cx| crate::help::open_url(url.clone(), cx)),
            );
    }
    if selection.file().is_none() && !matches!(selection, Selection::File { .. }) {
        return menu;
    }
    let path = selection_path(selection);
    menu.separator()
        .item(
            PopupMenuItem::new("Show History")
                .icon(IconName::RotateCcwClock)
                .on_click(move |_, window, cx| crate::show_history(&path, true, window, cx)),
        )
        .item(
            PopupMenuItem::new("Reveal in Explorer View")
                .icon(IconName::ListTree)
                .disabled(!selection.on_disk())
                .action(Box::new(file::RevealInExplorer)),
        )
}

/// The tabs not built yet (restored, or let go) that have typing kept, dotted as any unsaved
/// one is: their views start from it.
fn kept_unbuilt(workspace: &Entity<Workspace>, cx: &mut App) -> HashSet<SharedString> {
    let ws = workspace.read(cx);
    let Some(project) = ws.project() else {
        return HashSet::new();
    };
    let root = project.read(cx).root().to_string_lossy().into_owned();
    let unbuilt: Vec<(SharedString, Selection)> = [ws.tabs(), ws.secondary_tabs()]
        .iter()
        .flat_map(|tabs| tabs.tabs())
        .filter(|e| e.item.handle().is_none())
        .filter_map(|e| Some((e.key.clone(), e.item.selection()?.clone())))
        .collect();
    unbuilt
        .into_iter()
        .filter(|(_, selection)| kept_edits::holds(&root, selection, cx))
        .map(|(key, _)| key)
        .collect()
}

pub fn tab_strip(
    workspace: &Entity<Workspace>,
    keys: &mut StripKeys,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = cx.app_theme().clone();
    let kept = kept_unbuilt(workspace, cx);
    let ws = workspace.read(cx);
    let active = ws.tabs().active_index();
    let shown = visible_tabs(ws, cx);
    let open = active
        .and_then(|a| shown.iter().position(|i| *i == a))
        .zip(ws.tabs().active_key().cloned())
        .map(|(at, key)| (at, key.into()));
    let ring = keys.focus.is_focused(window) && window.last_input_was_keyboard();
    let entries: Vec<_> = ws
        .tabs()
        .tabs()
        .iter()
        .enumerate()
        .filter(|(i, _)| shown.contains(i))
        .map(|(i, e)| {
            (
                i,
                e.key.clone(),
                e.preview,
                e.item.title(cx),
                e.item.detail(cx),
                e.item.icon(cx),
                e.item.tooltip(cx),
                e.item.closable(cx),
                e.item.is_dirty(cx) || kept.contains(&e.key),
                e.item.selection().cloned(),
            )
        })
        .collect();
    // Two files of one name (a/index.ts, b/index.ts) show their folders.
    let folders = Selection::folders_apart(entries.iter().filter_map(|e| e.9.as_ref()));
    let closables: Vec<bool> = entries.iter().map(|e| e.7).collect();
    let dragging_key = active_dragged_tab(cx).map(|d| d.key);
    let tabs = entries.into_iter().enumerate().map(
        |(
            vis_i,
            (i, key, preview, title, detail, tab_icon, tooltip, closable, dirty, selection),
        )| {
            let is_active = active == Some(i);
            let dragging_this = dragging_key.as_ref() == Some(&key);
            let hover_edge = hovered_tab_edge(false, i, cx);
            let folder = selection
                .as_ref()
                .filter(|s| s.is_file_like())
                .and_then(|s| folders.get(&selection_path(s)))
                .filter(|f| !f.is_empty())
                .cloned();
            let ws_click = workspace.clone();
            let ws_close = workspace.clone();
            let ws_middle = workspace.clone();
            let ws_drop = workspace.clone();
            let ws_menu = workspace.clone();
            let ws_items = workspace.downgrade();
            let key_click = key.clone();
            let key_close = key.clone();
            let key_middle = key.clone();
            let key_menu = key.clone();
            // Close Others / to the Left / to the Right / All: off when they'd close nothing
            // among visible closable tabs.
            let (has_others, has_left, has_right, has_all) = strip_close_flags(&closables, vis_i);
            let close_color = if is_active {
                t.muted_foreground
            } else {
                t.subtle
            };
            div()
                .id(("tab", i))
                .group("tab")
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h_full()
                .pl_3()
                .pr(px(6.))
                .max_w(t.scaled(260.))
                .border_r_1()
                .border_color(t.border)
                .cursor_pointer()
                .text_color(if is_active {
                    t.foreground
                } else {
                    t.muted_foreground
                })
                // The open tab is the content's own surface with no line under it, so it reads as
                // part of it; the others sit back on the strip, over its bottom line.
                .when(is_active, |d| d.bg(t.code(t.background)))
                .when(!is_active, |d| {
                    d.border_b_1()
                        .hover(|s| s.bg(t.hover).text_color(t.foreground))
                })
                .when(is_active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(t.primary),
                    )
                })
                .when(is_active && ring, |d| {
                    d.child(div().absolute().inset_0().border_2().border_color(t.ring))
                })
                .children(icon(tab_icon, &t))
                // The detail gives way first ("Compare main...feature/search"), the title only
                // past its cap.
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(t.scaled(TITLE_MAX))
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(rems(0.8125))
                        .when(is_active, |d| d.font_weight(t.medium()))
                        .when(preview, |d| d.italic())
                        .child(title.clone()),
                )
                .when_some(folder, |d, folder| {
                    d.child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(rems(0.6875))
                            .text_color(t.subtle)
                            .child(folder),
                    )
                })
                .when_some(detail, |d, detail| {
                    d.child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .truncate()
                            .font_family(t.fonts.code.clone())
                            .text_size(rems(0.6875))
                            .text_color(t.subtle)
                            .child(detail),
                    )
                })
                .when(closable, |d| {
                    d.child(
                        div()
                            .id(("tab-close", i))
                            .flex_none()
                            .size(t.scaled(18.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .hover(|s| s.bg(t.active))
                            .text_color(close_color)
                            .child(if dirty {
                                div()
                                    .debug_selector(|| "tab-unsaved-dot".into())
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(t.muted_foreground)
                                    .into_any_element()
                            } else {
                                Icon::new(IconName::X).xsmall().into_any_element()
                            })
                            .when(!is_active && !dirty, |d| {
                                d.invisible().group_hover("tab", |s| s.visible())
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                ws_close.update(cx, |ws, cx| ws.close_tab(&key_close, cx));
                            }),
                    )
                })
                .when_some(tooltip, |d, tip| {
                    d.tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                })
                .on_click(move |event, window, cx| {
                    ws_click.update(cx, |ws, cx| {
                        ws.activate_tab(&key_click, window, cx);
                        if event.click_count() == 2 {
                            ws.pin_tab(&key_click, cx);
                        }
                    });
                })
                .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                    if closable {
                        ws_middle.update(cx, |ws, cx| ws.close_tab(&key_middle, cx));
                    }
                })
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    ws_menu.update(cx, |ws, cx| ws.activate_tab(&key_menu, window, cx));
                })
                .when(dragging_this, |d| d.opacity(0.45))
                .when_some(hover_edge, |d, right| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(t.primary)
                            .when(right, |d| d.right_0())
                            .when(!right, |d| d.left_0()),
                    )
                })
                .on_drag(
                    DraggedTab {
                        index: i,
                        key: key.clone(),
                        from_secondary: false,
                        title,
                    },
                    |tab, _, _, cx| {
                        let state = cx.default_global::<TabDragState>();
                        state.active = Some(tab.clone());
                        state.hover = None;
                        set_drag_outside(DragOutsideMode::Inside, cx);
                        cx.new(|_| tab.clone())
                    },
                )
                .on_drag_move(move |e: &gpui_kit::DragMoveEvent<DraggedTab>, window, cx| {
                    let dragged = e.drag(cx);
                    if e.bounds.contains(&e.event.position) {
                        let right = pointer_on_right(
                            f32::from(e.event.position.x - e.bounds.left()),
                            f32::from(e.bounds.size.width),
                        );
                        let is_noop = !dragged.from_secondary
                            && (dragged.index == i
                                || reorder_target(dragged.index, i, right) == dragged.index);
                        if is_noop {
                            if hovered_tab_edge(false, i, cx).is_some() {
                                set_hovered_tab_edge(None, window, cx);
                            }
                        } else {
                            set_hovered_tab_edge(Some((false, i, right)), window, cx);
                        }
                    } else if hovered_tab_edge(false, i, cx).is_some() {
                        set_hovered_tab_edge(None, window, cx);
                    }
                })
                .on_drop(move |dragged: &DraggedTab, window, cx| {
                    let hovered = hovered_tab_edge(false, i, cx);
                    clear_tab_drag(cx);
                    if dragged.from_secondary {
                        let right = hovered.unwrap_or(true);
                        let idx = insert_index(i, right);
                        ws_drop.update(cx, |ws, cx| {
                            ws.move_tab_to_primary_at(&dragged.key, Some(idx), window, cx);
                        });
                    } else if let Some(right) = hovered {
                        ws_drop.update(cx, |ws, cx| {
                            let from = ws.tabs().position(&dragged.key).unwrap_or(dragged.index);
                            let to = reorder_target(from, i, right);
                            ws.move_tab(from, to, cx);
                        });
                    }
                })
                .context_menu(move |menu, _, _| {
                    let ws_split_r = ws_items.clone();
                    let ws_split_b = ws_items.clone();
                    let ws_pop = ws_items.clone();
                    let key_r = key.clone();
                    let key_b = key.clone();
                    let key_pop = key.clone();
                    let menu = menu
                        .menu_with_disabled("Close", Box::new(tab::Close), !closable)
                        .menu_with_disabled("Close Others", Box::new(tab::CloseOthers), !has_others)
                        .menu_with_disabled(
                            "Close to the Left",
                            Box::new(tab::CloseLeft),
                            !has_left,
                        )
                        .menu_with_disabled(
                            "Close to the Right",
                            Box::new(tab::CloseRight),
                            !has_right,
                        )
                        .menu_with_disabled("Close All", Box::new(tab::CloseAll), !has_all)
                        .separator()
                        .item(
                            PopupMenuItem::new("Split Right")
                                .icon(IconName::Columns2)
                                .on_click(move |_, window, cx| {
                                    let _ = ws_split_r.update(cx, |ws, cx| {
                                        ws.move_tab_to_secondary(
                                            &key_r,
                                            Some(SplitAxis::Right),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new("Split Down")
                                .icon(IconName::Rows2)
                                .on_click(move |_, window, cx| {
                                    let _ = ws_split_b.update(cx, |ws, cx| {
                                        ws.move_tab_to_secondary(
                                            &key_b,
                                            Some(SplitAxis::Bottom),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new("Pop Out to Window")
                                .icon(IconName::SquareArrowOutUpRight)
                                .on_click(move |_, window, cx| {
                                    if let Some(ws) = ws_pop.upgrade() {
                                        crate::popout_tab::open(
                                            key_pop.clone(),
                                            &ws,
                                            window.window_handle(),
                                            cx,
                                        );
                                    }
                                }),
                        );
                    tab_menu(menu, preview, selection.as_ref(), &ws_items, &key)
                })
        },
    );
    let primary_last = workspace.read(cx).tabs().len().saturating_sub(1);
    let (ws_keys, scroll) = (workspace.downgrade(), keys.scroll.clone());
    let drag_scroll = keys.scroll.clone();
    let ws_tail_drop = workspace.clone();
    div()
        .id("tab-strip")
        .key_context("TabStrip")
        .track_focus(&keys.focus)
        .track_scroll(&keys.scroll)
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            on_strip_key(&ws_keys, &scroll, e, window, cx)
        })
        .on_drag_move(move |e: &gpui_kit::DragMoveEvent<DraggedTab>, window, _| {
            if e.bounds.contains(&e.event.position)
                && auto_scroll_strip(
                    &drag_scroll,
                    f32::from(e.event.position.x - e.bounds.left()),
                    f32::from(e.bounds.size.width),
                )
            {
                window.refresh();
            }
        })
        .flex()
        .flex_none()
        .h(t.scaled(TAB_STRIP_HEIGHT))
        .w_full()
        .bg(t.chrome(t.panel))
        .overflow_x_scroll()
        .children(tabs)
        // The strip's bottom line, past the tabs: moves primary tabs to the end or accepts
        // tabs dragged back from Secondary.
        .child(
            div()
                .id("tab-strip-tail")
                .flex_1()
                .min_w(px(36.))
                .h_full()
                .border_b_1()
                .border_color(t.border)
                .drag_over::<DraggedTab>(move |s, dragged, _, cx| {
                    let accent = cx.app_theme().primary;
                    if dragged.from_secondary {
                        s.bg(accent.opacity(0.14)).border_l_2().border_color(accent)
                    } else if dragged.index < primary_last {
                        s.border_l_2().border_color(accent)
                    } else {
                        s
                    }
                })
                .on_drop(move |dragged: &DraggedTab, window, cx| {
                    clear_tab_drag(cx);
                    if dragged.from_secondary {
                        ws_tail_drop.update(cx, |ws, cx| {
                            ws.move_tab_to_primary(&dragged.key, window, cx);
                        });
                    } else {
                        ws_tail_drop.update(cx, |ws, cx| {
                            let last = ws.tabs().len().saturating_sub(1);
                            ws.move_tab(dragged.index, last, cx);
                        });
                    }
                }),
        )
        .child(keep_open_tab_whole(&keys.scroll, &keys.open, open))
        .into_any_element()
}

/// Indices into `ws.secondary_tabs().tabs()` of the tabs the secondary strip shows.
pub fn visible_secondary_tabs(ws: &Workspace, cx: &App) -> Vec<usize> {
    ws.secondary_tabs()
        .tabs()
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.item.hidden(cx))
        .map(|(i, _)| i)
        .collect()
}

/// The secondary split pane's tab strip: shows split tabs, accepts drops from Primary, and offers
/// one-click axis flip and merge-back-to-main controls.
pub fn secondary_tab_strip(
    workspace: &Entity<Workspace>,
    scroll: &ScrollHandle,
    open: &OpenTab,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = cx.app_theme().clone();
    let kept = kept_unbuilt(workspace, cx);
    let ws = workspace.read(cx);
    let active = ws.secondary_tabs().active_index();
    let axis = ws.split_axis();
    let entries: Vec<_> = ws
        .secondary_tabs()
        .tabs()
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.item.hidden(cx))
        .map(|(i, e)| {
            (
                i,
                e.key.clone(),
                e.item.title(cx),
                e.item.icon(cx),
                e.item.tooltip(cx),
                e.item.closable(cx),
                e.item.is_dirty(cx) || kept.contains(&e.key),
                e.item.selection().cloned(),
            )
        })
        .collect();
    let shown_open = entries
        .iter()
        .position(|e| active == Some(e.0))
        .map(|at| (at, entries[at].1.clone().into()));
    let dragging_key = active_dragged_tab(cx).map(|d| d.key);
    let tabs = entries.into_iter().map(
        |(i, key, title, tab_icon, tooltip, closable, dirty, selection)| {
            let is_active = active == Some(i);
            let dragging_this = dragging_key.as_ref() == Some(&key);
            let hover_edge = hovered_tab_edge(true, i, cx);
            let ws_click = workspace.clone();
            let ws_close = workspace.clone();
            let ws_middle = workspace.clone();
            let ws_drop = workspace.clone();
            let ws_menu = workspace.clone();
            let ws_items = workspace.downgrade();
            let key_click = key.clone();
            let key_close = key.clone();
            let key_middle = key.clone();
            let key_menu = key.clone();
            let close_color = if is_active {
                t.muted_foreground
            } else {
                t.subtle
            };
            div()
                .id(("sec-tab", i))
                .group("sec-tab")
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h_full()
                .pl_3()
                .pr(px(6.))
                .max_w(t.scaled(240.))
                .border_r_1()
                .border_color(t.border)
                .cursor_pointer()
                .text_color(if is_active {
                    t.foreground
                } else {
                    t.muted_foreground
                })
                .when(is_active, |d| d.bg(t.code(t.background)))
                .when(!is_active, |d| {
                    d.border_b_1()
                        .hover(|s| s.bg(t.hover).text_color(t.foreground))
                })
                .when(is_active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(t.primary),
                    )
                })
                .children(icon(tab_icon, &t))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(t.scaled(TITLE_MAX))
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(rems(0.8125))
                        .when(is_active, |d| d.font_weight(t.medium()))
                        .child(title.clone()),
                )
                .when(closable, |d| {
                    d.child(
                        div()
                            .id(("sec-tab-close", i))
                            .flex_none()
                            .size(t.scaled(18.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .hover(|s| s.bg(t.active))
                            .text_color(close_color)
                            .child(if dirty {
                                div()
                                    .debug_selector(|| "tab-unsaved-dot".into())
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(t.muted_foreground)
                                    .into_any_element()
                            } else {
                                Icon::new(IconName::X).xsmall().into_any_element()
                            })
                            .when(!is_active && !dirty, |d| {
                                d.invisible().group_hover("sec-tab", |s| s.visible())
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                ws_close
                                    .update(cx, |ws, cx| ws.close_secondary_tab(&key_close, cx));
                            }),
                    )
                })
                .when_some(tooltip, |d, tip| {
                    d.tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                })
                .on_click(move |_, window, cx| {
                    ws_click.update(cx, |ws, cx| {
                        ws.activate_secondary_tab(&key_click, window, cx)
                    });
                })
                .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                    if closable {
                        ws_middle.update(cx, |ws, cx| ws.close_secondary_tab(&key_middle, cx));
                    }
                })
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    ws_menu.update(cx, |ws, cx| {
                        ws.activate_secondary_tab(&key_menu, window, cx)
                    });
                })
                .when(dragging_this, |d| d.opacity(0.45))
                .when_some(hover_edge, |d, right| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(t.primary)
                            .when(right, |d| d.right_0())
                            .when(!right, |d| d.left_0()),
                    )
                })
                .on_drag(
                    DraggedTab {
                        index: i,
                        key: key.clone(),
                        from_secondary: true,
                        title,
                    },
                    |tab, _, _, cx| {
                        let state = cx.default_global::<TabDragState>();
                        state.active = Some(tab.clone());
                        state.hover = None;
                        set_drag_outside(DragOutsideMode::Inside, cx);
                        cx.new(|_| tab.clone())
                    },
                )
                .on_drag_move(move |e: &gpui_kit::DragMoveEvent<DraggedTab>, window, cx| {
                    let dragged = e.drag(cx);
                    if e.bounds.contains(&e.event.position) {
                        let right = pointer_on_right(
                            f32::from(e.event.position.x - e.bounds.left()),
                            f32::from(e.bounds.size.width),
                        );
                        let is_noop = dragged.from_secondary
                            && (dragged.index == i
                                || reorder_target(dragged.index, i, right) == dragged.index);
                        if is_noop {
                            if hovered_tab_edge(true, i, cx).is_some() {
                                set_hovered_tab_edge(None, window, cx);
                            }
                        } else {
                            set_hovered_tab_edge(Some((true, i, right)), window, cx);
                        }
                    } else if hovered_tab_edge(true, i, cx).is_some() {
                        set_hovered_tab_edge(None, window, cx);
                    }
                })
                .on_drop(move |dragged: &DraggedTab, window, cx| {
                    let hovered = hovered_tab_edge(true, i, cx);
                    clear_tab_drag(cx);
                    if !dragged.from_secondary {
                        let right = hovered.unwrap_or(true);
                        let idx = insert_index(i, right);
                        ws_drop.update(cx, |ws, cx| {
                            ws.move_tab_to_secondary_at(&dragged.key, None, Some(idx), window, cx);
                        });
                    } else if let Some(right) = hovered {
                        ws_drop.update(cx, |ws, cx| {
                            let from = ws
                                .secondary_tabs()
                                .position(&dragged.key)
                                .unwrap_or(dragged.index);
                            let to = reorder_target(from, i, right);
                            ws.move_secondary_tab(from, to, cx);
                        });
                    }
                })
                .context_menu(move |menu, _, _| {
                    let ws_main = ws_items.clone();
                    let ws_swap = ws_items.clone();
                    let ws_flip = ws_items.clone();
                    let ws_pop = ws_items.clone();
                    let ws_close_this = ws_items.clone();
                    let key_main = key.clone();
                    let key_pop = key.clone();
                    let key_close_this = key.clone();
                    let next_axis = match axis {
                        SplitAxis::Right => SplitAxis::Bottom,
                        SplitAxis::Bottom => SplitAxis::Right,
                    };
                    let flip_label = match axis {
                        SplitAxis::Right => "Move Split to Bottom",
                        SplitAxis::Bottom => "Move Split to Right",
                    };
                    let menu = menu
                        .item(
                            PopupMenuItem::new("Move to Main Area")
                                .icon(IconName::ArrowLeft)
                                .on_click(move |_, window, cx| {
                                    let _ = ws_main.update(cx, |ws, cx| {
                                        ws.move_tab_to_primary(&key_main, window, cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new("Swap Sides")
                                .icon(IconName::ArrowLeftRight)
                                .on_click(move |_, window, cx| {
                                    let _ = ws_swap.update(cx, |ws, cx| {
                                        ws.swap_center_panes(window, cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new(flip_label)
                                .icon(match next_axis {
                                    SplitAxis::Right => IconName::Columns2,
                                    SplitAxis::Bottom => IconName::Rows2,
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = ws_flip.update(cx, |ws, cx| {
                                        ws.set_split_axis(next_axis, cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new("Pop Out to Window")
                                .icon(IconName::SquareArrowOutUpRight)
                                .on_click(move |_, window, cx| {
                                    if let Some(ws) = ws_pop.upgrade() {
                                        crate::popout_tab::open(
                                            key_pop.clone(),
                                            &ws,
                                            window.window_handle(),
                                            cx,
                                        );
                                    }
                                }),
                        )
                        .separator()
                        .item(PopupMenuItem::new("Close").disabled(!closable).on_click(
                            move |_, _, cx| {
                                let _ = ws_close_this.update(cx, |ws, cx| {
                                    ws.close_secondary_tab(&key_close_this, cx);
                                });
                            },
                        ));
                    tab_menu(menu, false, selection.as_ref(), &ws_items, &key)
                })
        },
    );
    let ws_tail_drop = workspace.clone();
    let ws_swap_btn = workspace.clone();
    let ws_flip_btn = workspace.clone();
    let ws_pop_btn = workspace.clone();
    let ws_merge_btn = workspace.clone();
    let sec_last = workspace.read(cx).secondary_tabs().len().saturating_sub(1);
    let sec_active_key = workspace.read(cx).secondary_tabs().active_key().cloned();
    let next_axis = match axis {
        SplitAxis::Right => SplitAxis::Bottom,
        SplitAxis::Bottom => SplitAxis::Right,
    };
    let (flip_icon, flip_tip) = match axis {
        SplitAxis::Right => (IconName::Rows2, "Stack split below"),
        SplitAxis::Bottom => (IconName::Columns2, "Place split side by side"),
    };
    div()
        .id("secondary-tab-strip")
        .flex()
        .flex_none()
        .items_center()
        .h(t.scaled(TAB_STRIP_HEIGHT))
        .overflow_hidden()
        .w_full()
        .bg(t.chrome(t.panel))
        .child(
            div()
                .id("secondary-tabs-scroll")
                .track_scroll(scroll)
                .on_drag_move({
                    let drag_scroll = scroll.clone();
                    move |e: &gpui_kit::DragMoveEvent<DraggedTab>, window, _| {
                        if e.bounds.contains(&e.event.position)
                            && auto_scroll_strip(
                                &drag_scroll,
                                f32::from(e.event.position.x - e.bounds.left()),
                                f32::from(e.bounds.size.width),
                            )
                        {
                            window.refresh();
                        }
                    }
                })
                .flex()
                .flex_1()
                .h_full()
                .min_w_0()
                .overflow_x_scroll()
                .children(tabs)
                .child(
                    div()
                        .id("secondary-tab-strip-tail")
                        .flex_1()
                        .min_w(px(36.))
                        .h_full()
                        .border_b_1()
                        .border_color(t.border)
                        .drag_over::<DraggedTab>(move |s, dragged, _, cx| {
                            let accent = cx.app_theme().primary;
                            if !dragged.from_secondary {
                                s.bg(accent.opacity(0.14)).border_l_2().border_color(accent)
                            } else if dragged.index < sec_last {
                                s.border_l_2().border_color(accent)
                            } else {
                                s
                            }
                        })
                        .on_drop(move |dragged: &DraggedTab, window, cx| {
                            clear_tab_drag(cx);
                            if !dragged.from_secondary {
                                ws_tail_drop.update(cx, |ws, cx| {
                                    ws.move_tab_to_secondary(&dragged.key, None, window, cx);
                                });
                            } else {
                                ws_tail_drop.update(cx, |ws, cx| {
                                    let last = ws.secondary_tabs().len().saturating_sub(1);
                                    ws.move_secondary_tab(dragged.index, last, cx);
                                });
                            }
                        }),
                )
                .child(keep_open_tab_whole(scroll, open, shown_open)),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .h_full()
                .px_1()
                .gap_0p5()
                .border_b_1()
                .border_color(t.border)
                .child(
                    Button::new("sec-swap-sides")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ArrowLeftRight))
                        .tooltip("Swap primary and split panes")
                        .on_click(move |_, window, cx| {
                            ws_swap_btn.update(cx, |ws, cx| ws.swap_center_panes(window, cx));
                        }),
                )
                .child(
                    Button::new("sec-flip-axis")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(flip_icon))
                        .tooltip(flip_tip)
                        .on_click(move |_, _, cx| {
                            ws_flip_btn.update(cx, |ws, cx| ws.set_split_axis(next_axis, cx));
                        }),
                )
                .when_some(sec_active_key, |d, key| {
                    d.child(
                        Button::new("sec-pop-out")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::SquareArrowOutUpRight))
                            .tooltip("Pop out active split tab to its own window")
                            .on_click(move |_, window, cx| {
                                crate::popout_tab::open(
                                    key.clone(),
                                    &ws_pop_btn,
                                    window.window_handle(),
                                    cx,
                                );
                            }),
                    )
                })
                .child(
                    Button::new("sec-merge-main")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ArrowLeft))
                        .tooltip("Move all split tabs back to main area")
                        .on_click(move |_, window, cx| {
                            ws_merge_btn.update(cx, |ws, cx| {
                                ws.move_all_secondary_to_primary(window, cx);
                            });
                        }),
                ),
        )
        .into_any_element()
}

/// Enablement for `(others, left, right, all)` close actions for visible tab `at`.
fn strip_close_flags(closables: &[bool], at: usize) -> (bool, bool, bool, bool) {
    let left = closables[..at].iter().any(|&c| c);
    let right = closables[at + 1..].iter().any(|&c| c);
    let others = left || right;
    let all = closables[at] || others;
    (others, left, right, all)
}

#[cfg(test)]
mod tests {
    use super::{StripKey, stepped, strip_close_flags, strip_key};
    use gpui_kit::{KeyDownEvent, Keystroke};

    fn key(s: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(s).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn strip_keys_step_without_wrapping() {
        let shown = [0, 2, 3];
        let at = |s: &str, at: usize| strip_key(&key(s), &shown, at);
        assert_eq!(at("right", 1), Some(StripKey::Show(2)));
        assert_eq!(at("right", 2), Some(StripKey::Show(2)));
        assert_eq!(at("left", 0), Some(StripKey::Show(0)));
        assert_eq!(at("end", 0), Some(StripKey::Show(2)));
        assert_eq!(at("home", 2), Some(StripKey::Show(0)));
        assert_eq!(at("space", 1), Some(StripKey::Keep));
        assert_eq!(at("backspace", 1), Some(StripKey::Close));
        assert_eq!(at("shift-f10", 1), Some(StripKey::Menu));
        // ⌥←/⌥→ move the tab (the keymap's), ⌘←/⌘→ step tabs everywhere.
        assert_eq!(at("alt-left", 1), None);
        assert_eq!(at("cmd-right", 1), None);
        assert_eq!(at("a", 1), None);
    }

    #[test]
    fn stepping_skips_hidden_tabs() {
        let shown = [0, 2, 3];
        assert_eq!(stepped(&shown, Some(0), 1), Some(2));
        assert_eq!(stepped(&shown, Some(3), 1), Some(0));
        assert_eq!(stepped(&shown, Some(0), -1), Some(3));
        // From the hidden tab 1: on to 2, or back to 0.
        assert_eq!(stepped(&shown, Some(1), 1), Some(2));
        assert_eq!(stepped(&shown, Some(1), -1), Some(0));
        assert_eq!(stepped(&[4], Some(4), 1), None);
    }

    #[test]
    fn strip_close_flags_ignore_unclosable_and_absent_neighbors() {
        // Single visible closable tab (even if hidden tabs exist elsewhere).
        assert_eq!(strip_close_flags(&[true], 0), (false, false, false, true));
        // Single unclosable tab: nothing can close.
        assert_eq!(strip_close_flags(&[false], 0), (false, false, false, false));
        // [pinned, a, b]: for "a", left has only pinned so Close Left is disabled.
        assert_eq!(
            strip_close_flags(&[false, true, true], 1),
            (true, false, true, true)
        );
        // For "b", left has closable "a", right is empty.
        assert_eq!(
            strip_close_flags(&[false, true, true], 2),
            (true, true, false, true)
        );
    }
}
