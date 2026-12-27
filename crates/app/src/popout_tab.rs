//! Pop-out tab window: moves any live tab (Browser, File, Diff, Markdown, Review…) into its own
//! native GPUI window without reloading it, and docks it back on demand or safe close.

use gitviber_ui::actions::{
    browser, file, history, search, tab as tab_act, terminal, view, workbench,
};
use gitviber_ui::keymap;
use gitviber_ui::memory::Live;
use gitviber_ui::settings::PinchZoom;
use gitviber_ui::state::{SplitAxis, TabSnapshot, UiState};
use gitviber_ui::widgets::{DragOutsideMode, drag_chip, is_outside_viewport, set_drag_outside};
use gitviber_ui::workspace::{Popouts, Tab, TabIcon, Workspace, selection_key, set_popouts};
use gitviber_ui::{ActiveAppTheme, Settings, theme, windows};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, TitleBar};
use gpui_kit::{
    Action, AnyWindowHandle, App, AppContext as _, Context, DispatchPhase, Div, Entity,
    FocusHandle, Global, InteractiveElement as _, IntoElement, KeyDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, PinchEvent, Pixels, Point, Render, SharedString, Stateful,
    StyleRefinement, Styled as _, Subscription, WeakEntity, Window, canvas, div, prelude::*, px,
    rems, size,
};

use std::rc::Rc;

const DEFAULT_SIZE: (f32, f32) = (1080., 740.);
const MIN_SIZE: (f32, f32) = (460., 320.);

#[derive(Default)]
struct OpenPopouts(Vec<(AnyWindowHandle, WeakEntity<PopoutTabWindow>)>);

impl Global for OpenPopouts {}

/// Docks every popped-out tab back whose project the main window shows, so it's saved with the
/// project's tabs and there on the next launch. One of another project goes with that one's.
pub fn dock_for_quit(cx: &mut App) {
    let Some(entries) = cx.try_global::<OpenPopouts>().map(|g| g.0.clone()) else {
        return;
    };
    // Docking shows each tab: the one that was active is what the next launch starts on.
    let main = entries
        .first()
        .and_then(|(_, w)| w.upgrade())
        .and_then(|p| Some((p.read(cx).main_window, p.read(cx).workspace.upgrade()?)));
    let active = main
        .as_ref()
        .and_then(|(_, ws)| ws.read(cx).tabs().active_key().cloned());
    for (win, weak) in entries {
        let Some(entity) = weak.upgrade() else {
            continue;
        };
        if entity.read(cx).can_dock_to_workspace(cx) {
            let _ = win.update(cx, |_, window, cx| {
                entity.update(cx, |this, cx| this.dock_back_and_close(None, window, cx));
            });
        } else if let Some((root, tab)) = entity.read(cx).snapshot() {
            UiState::update(cx, |s| {
                let mut saved = s.workspace(&root).cloned().unwrap_or_default();
                let known = saved.tabs.iter().chain(&saved.secondary_tabs);
                if !known.into_iter().any(|t| t.key == tab.key) {
                    saved.tabs.push(tab);
                    s.save_workspace(&root, saved);
                }
            });
        }
    }
    if let (Some((window, ws)), Some(active)) = (main, active) {
        let _ = window.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| ws.activate_tab(&active, window, cx))
        });
    }
}

/// How the workspace reaches the tabs that left it.
pub fn install(cx: &mut App) {
    set_popouts(
        cx,
        Popouts {
            // A switch asks about the tabs popped out of the project it leaves, too.
            // Asked in the middle of the workspace's update, so without a look at its tabs.
            edits: Rc::new(|root, cx| {
                popped(cx).iter().any(|(_, pop)| {
                    let pop = pop.read(cx);
                    pop.origin_project.as_deref() == Some(root) && pop.is_dirty_unkept(cx)
                })
            }),
            find: Rc::new(|key, root, cx| {
                let (window, pop) = find(key, root, cx)?;
                let handle = pop.read(cx).tab.as_ref()?.1.handle()?.clone();
                Some((window, handle))
            }),
            select: Rc::new(|key, root, selection, cx| {
                let Some((_, pop)) = find(key, root, cx) else {
                    return;
                };
                pop.update(cx, |pop, cx| {
                    if let Some((key, tab)) = &mut pop.tab {
                        *key = selection_key(&selection).into();
                        tab.set_selection(selection);
                    }
                    cx.notify();
                });
            }),
            origin: Rc::new(|window, cx| {
                let open = cx.try_global::<OpenPopouts>()?;
                let (_, pop) = open.0.iter().find(|(w, _)| *w == window)?;
                let pop = pop.upgrade()?;
                let pop = pop.read(cx);
                Some((pop.workspace.clone(), pop.origin_project.clone()))
            }),
        },
    );
}

/// The popped-out tab under `key`: of the project at `root`, or a page, which is any project's.
fn find(
    key: &str,
    root: Option<&std::path::Path>,
    cx: &App,
) -> Option<(AnyWindowHandle, Entity<PopoutTabWindow>)> {
    cx.try_global::<OpenPopouts>()?
        .0
        .iter()
        .find_map(|(w, pop)| {
            let pop = pop.upgrade()?;
            let p = pop.read(cx);
            let here = key.starts_with("browser::") || p.origin_project.as_deref() == root;
            let found = here && p.tab.as_ref().is_some_and(|(k, _)| k.as_ref() == key);
            found.then_some((*w, pop))
        })
}

/// A popped-out tab and its window, for the ask before its edits would be lost.
#[derive(Clone)]
pub(crate) struct Popout {
    window: AnyWindowHandle,
    view: WeakEntity<PopoutTabWindow>,
}

impl Popout {
    /// Its edits were dropped: the window goes, as a dropped tab closes.
    pub(crate) fn close(&self, cx: &mut App) {
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = self
                .view
                .update(cx, |this, cx| this.finish_close_without_dock(window, cx));
        });
    }
}

/// Every pop-out window, with what's in it.
fn popped(cx: &App) -> Vec<(AnyWindowHandle, Entity<PopoutTabWindow>)> {
    let open = cx.try_global::<OpenPopouts>().map_or(&[][..], |g| &g.0);
    open.iter()
        .filter_map(|(window, view)| Some((*window, view.upgrade()?)))
        .collect()
}

/// The tabs popped out of the project at `root` (None: of any) whose unsaved edits nothing else
/// keeps.
pub(crate) fn unkept_of(
    root: Option<&std::path::Path>,
    cx: &App,
) -> Vec<(
    (
        SharedString,
        SharedString,
        gitviber_ui::workspace::TabHandle,
    ),
    Popout,
)> {
    popped(cx)
        .into_iter()
        .filter_map(|(window, view)| {
            let pop = view.read(cx);
            let of = root.is_none() || pop.origin_project.as_deref() == root;
            if !of || !(pop.is_dirty_unkept(cx) || pop.twin_unsaved(cx)) {
                return None;
            }
            let handle = pop.dirty_handles(cx).into_iter().next()?;
            Some((
                handle,
                Popout {
                    window,
                    view: view.downgrade(),
                },
            ))
        })
        .collect()
}

/// Runs `action` in the main window, which comes forward.
fn run_in_main(main: AnyWindowHandle, action: &dyn Action, cx: &mut App) {
    let action = action.boxed_clone();
    let _ = main.update(cx, |_, window, cx| {
        window.activate_window();
        window.dispatch_action(action, cx);
    });
}

macro_rules! send_to_main {
    ($root:expr, $main:expr, $($action:ty),* $(,)?) => {
        $root$(.on_action(move |a: &$action, _: &mut Window, cx: &mut App| run_in_main($main, a, cx)))*
    };
}

/// The keys and menu items that go somewhere: the main window has where. The tab has its own first;
/// what acts on a file or on git without showing it stays out, as it would act on something else.
fn navigation(root: Stateful<Div>, main: AnyWindowHandle) -> Stateful<Div> {
    send_to_main!(
        root,
        main,
        file::OpenRepo,
        workbench::ShowCommands,
        workbench::QuickOpen,
        workbench::OpenChange,
        search::FindInFiles,
        view::Changes,
        view::History,
        view::Pulls,
        view::Issues,
        view::Sessions,
        view::ToggleGitPanel,
        view::ToggleExplorer,
        view::ShowExplorer,
        view::FocusGitPanel,
        view::FocusCode,
        terminal::New,
        terminal::Toggle,
        terminal::Focus,
        browser::Open,
        history::Search,
        tab_act::ReopenClosed,
        tab_act::Next,
        tab_act::Prev,
        tab_act::Last,
        tab_act::Goto1,
        tab_act::Goto2,
        tab_act::Goto3,
        tab_act::Goto4,
        tab_act::Goto5,
        tab_act::Goto6,
        tab_act::Goto7,
        tab_act::Goto8,
    )
}

#[derive(Clone)]
struct DraggedPopoutTab {
    title: SharedString,
}

impl Render for DraggedPopoutTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_chip(None, self.title.clone(), cx)
    }
}

pub struct PopoutTabWindow {
    tab: Option<(SharedString, Tab)>,
    workspace: WeakEntity<Workspace>,
    main_window: AnyWindowHandle,
    /// Project root when this tab was popped out: repo-bound tabs (files, diffs) only dock back
    /// while the main window still shows the same project. Browser tabs can always dock back.
    origin_project: Option<std::path::PathBuf>,
    focus: FocusHandle,
    pinch: PinchZoom,
    dragging_back: bool,
    close_without_dock: bool,
    settling: bool,
    title: String,
    _live: Live,
    _subs: Vec<Subscription>,
}

impl PopoutTabWindow {
    fn new(
        key: SharedString,
        tab: Tab,
        workspace: WeakEntity<Workspace>,
        main_window: AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let origin_project = workspace.upgrade().and_then(|ws| {
            ws.read(cx)
                .project()
                .map(|p| p.read(cx).root().to_path_buf())
        });
        let subs = theme::attach(window, cx);
        let focus = cx.focus_handle();
        if let Some(tab_focus) = tab.focus_handle(cx) {
            tab_focus.focus(window, cx);
        } else {
            focus.focus(window, cx);
        }
        gitviber_browser::ui::register_popout_tab(
            &key,
            window.window_handle(),
            main_window,
            workspace.clone(),
            tab.view(),
            cx,
        );
        let weak = cx.weak_entity();
        {
            let list = &mut cx.default_global::<OpenPopouts>().0;
            list.retain(|(_, w)| w.upgrade().is_some());
            list.push((window.window_handle(), weak.clone()));
        }
        window.on_window_should_close(cx, move |window, cx| {
            if windows::is_quitting(cx) {
                return true;
            }
            weak.update(cx, |this, cx| {
                if this.close_without_dock {
                    return true;
                }
                if !this.can_dock_to_workspace(cx) && this.is_dirty(cx) {
                    this.settle_and_close(window, cx);
                    return false;
                }
                this.dock_back_only(None, cx);
                true
            })
            .unwrap_or(true)
        });
        Self {
            tab: Some((key, tab)),
            workspace,
            main_window,
            origin_project,
            focus,
            pinch: PinchZoom::new(),
            dragging_back: false,
            close_without_dock: false,
            settling: false,
            title: String::new(),
            _live: Live::new("PopoutTabWindow"),
            _subs: subs,
        }
    }

    /// The tab as its own project's workspace saves it, and that project.
    fn snapshot(&self) -> Option<(String, TabSnapshot)> {
        let (key, tab) = self.tab.as_ref()?;
        let sel = serde_json::to_value(tab.selection()?).ok()?;
        let root = self.origin_project.as_ref()?.to_string_lossy().into_owned();
        let key = key.to_string();
        let tab = TabSnapshot {
            key,
            sel,
            preview: false,
        };
        Some((root, tab))
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.tab.as_ref().is_some_and(|(_, tab)| tab.is_dirty(cx))
    }

    fn is_dirty_unkept(&self, cx: &App) -> bool {
        self.tab.as_ref().is_some_and(|(_, tab)| {
            tab.is_dirty(cx) && !tab.handle().is_some_and(|h| h.keeps_edits(cx))
        })
    }

    fn dirty_handles(
        &self,
        cx: &App,
    ) -> Vec<(
        SharedString,
        SharedString,
        gitviber_ui::workspace::TabHandle,
    )> {
        self.tab
            .as_ref()
            .and_then(|(key, tab)| Some((key.clone(), tab.title(cx), tab.handle()?.clone())))
            .into_iter()
            .collect()
    }

    /// The main window has the same file open with typing of its own (opened there before this one
    /// was, or put back with its project): docking would drop one of the two.
    fn twin_unsaved(&self, cx: &App) -> bool {
        self.is_dirty(cx) && self.twin_dirty(cx)
    }

    fn twin_dirty(&self, cx: &App) -> bool {
        let (Some(ws), Some((key, _))) = (self.workspace.upgrade(), &self.tab) else {
            return false;
        };
        let ws = ws.read(cx);
        let root = ws.project().map(|p| p.read(cx).root());
        root == self.origin_project.as_deref()
            && ws.find_tab(key).is_some_and(|t| t.item.is_dirty(cx))
    }

    fn can_dock_to_workspace(&self, cx: &App) -> bool {
        let Some(ws) = self.workspace.upgrade() else {
            return false;
        };
        if self
            .tab
            .as_ref()
            .is_some_and(|(k, _)| k.starts_with("browser::"))
        {
            return true;
        }
        let current = ws
            .read(cx)
            .project()
            .map(|p| p.read(cx).root().to_path_buf());
        current == self.origin_project && !self.twin_unsaved(cx)
    }

    fn dock_back_only(&mut self, to_secondary: Option<SplitAxis>, cx: &mut Context<Self>) -> bool {
        let can_dock = self.can_dock_to_workspace(cx);
        let twin = self.twin_dirty(cx);
        let Some((key, tab)) = self.tab.take() else {
            return true;
        };
        gitviber_browser::ui::unregister_popout_tab(&key, cx);
        gitviber_browser::ui::detach_from_window(&key, cx);
        if !can_dock {
            drop(tab);
            return false;
        }
        let Some(ws) = self.workspace.upgrade() else {
            drop(tab);
            return false;
        };
        let main = self.main_window;
        let _ = main.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                // The one there has typing this one hasn't: it stays, and this one goes.
                if twin {
                    ws.activate_tab(&key, window, cx);
                } else {
                    ws.dock_tab(key, tab, to_secondary, window, cx);
                }
            });
            window.activate_window();
        });
        true
    }

    fn dock_back_and_close(
        &mut self,
        to_secondary: Option<SplitAxis>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock_back_only(to_secondary, cx);
        window.remove_window();
    }

    /// Window close (macOS red traffic light, Linux CSD close, Cmd/Ctrl+W): docks back when
    /// possible; if the tab cannot dock back and has unsaved edits, asks Save / Don't Save /
    /// Cancel before closing.
    fn request_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_dock_to_workspace(cx) && self.is_dirty(cx) {
            self.settle_and_close(window, cx);
        } else {
            self.dock_back_and_close(None, window, cx);
        }
    }

    fn close_tab_and_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dirty(cx) {
            self.settle_and_close(window, cx);
            return;
        }
        self.finish_close_without_dock(window, cx);
    }

    fn settle_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settling {
            return;
        }
        let handles = self.dirty_handles(cx);
        if handles.is_empty() {
            self.finish_close_without_dock(window, cx);
            return;
        }
        self.settling = true;
        let win = window.window_handle();
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            crate::dialogs::unsaved::ask_in_window(
                handles,
                win,
                move |go, cx| {
                    let _ = weak.update(cx, |this, _| this.settling = false);
                    if go {
                        let _ = win.update(cx, |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.finish_close_without_dock(window, cx);
                            });
                        });
                    }
                },
                cx,
            );
        });
    }

    fn handle_drag_move(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging_back || !self.can_dock_to_workspace(cx) {
            return;
        }
        // Only target the main window once the pointer has actually left this pop-out window, so
        // an overlapping main window behind us never hijacks in-window drags.
        let left_window = is_outside_viewport(pos, window.viewport_size(), 0.);
        let screen_pt = window.bounds().origin + pos;
        let source_display = window.display(cx).map(|d| d.id());
        let over_main = left_window
            && self.main_window != window.window_handle()
            && self
                .main_window
                .update(cx, |_, w, cx| {
                    let same_display = match (source_display, w.display(cx).map(|d| d.id())) {
                        (Some(a), Some(b)) => a == b,
                        _ => true,
                    };
                    same_display && w.bounds().contains(&screen_pt)
                })
                .unwrap_or(false);
        let mode = if over_main {
            DragOutsideMode::DockToWindow
        } else {
            DragOutsideMode::Inside
        };
        if gitviber_ui::widgets::drag_outside_mode(cx) != mode {
            set_drag_outside(mode, cx);
            cx.notify();
        }
    }

    fn handle_drag_release(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging_back {
            return;
        }
        self.dragging_back = false;
        set_drag_outside(DragOutsideMode::Inside, cx);
        if !self.can_dock_to_workspace(cx) || !is_outside_viewport(pos, window.viewport_size(), 0.)
        {
            cx.notify();
            return;
        }
        let screen_pt = window.bounds().origin + pos;
        let source_display = window.display(cx).map(|d| d.id());
        let main_bounds = (self.main_window != window.window_handle())
            .then(|| {
                self.main_window
                    .update(cx, |_, w, cx| {
                        let same_display = match (source_display, w.display(cx).map(|d| d.id())) {
                            (Some(a), Some(b)) => a == b,
                            _ => true,
                        };
                        same_display.then(|| w.bounds())
                    })
                    .ok()
                    .flatten()
            })
            .flatten();
        if let Some(bounds) = main_bounds
            && bounds.contains(&screen_pt)
        {
            // If the main workspace already has a secondary split open and the pointer lands in
            // its half, dock straight into Secondary; otherwise dock back into Primary.
            let target = self.workspace.upgrade().and_then(|ws| {
                let ws = ws.read(cx);
                if !ws.has_secondary() {
                    return None;
                }
                let axis = ws.split_axis();
                let in_second = match axis {
                    SplitAxis::Right => screen_pt.x >= bounds.left() + bounds.size.width / 2.,
                    SplitAxis::Bottom => screen_pt.y >= bounds.top() + bounds.size.height / 2.,
                };
                in_second.then_some(axis)
            });
            self.dock_back_and_close(target, window, cx);
            return;
        }
        cx.notify();
    }

    fn finish_close_without_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_without_dock = true;
        if let Some((key, tab)) = self.tab.take() {
            gitviber_browser::ui::unregister_popout_tab(&key, cx);
            gitviber_browser::ui::detach_from_window(&key, cx);
            gitviber_browser::ui::close_page(&key, cx);
            drop(tab);
        }
        window.remove_window();
    }
}

impl Render for PopoutTabWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() && self.dragging_back {
            self.dragging_back = false;
            set_drag_outside(DragOutsideMode::Inside, cx);
        }
        let t = cx.app_theme().clone();
        let (title, icon, view, cacheable) = match self.tab.as_ref() {
            Some((_, tab)) => (tab.title(cx), tab.icon(cx), tab.view(), tab.cacheable(cx)),
            None => (SharedString::from("GitViber"), TabIcon::None, None, true),
        };
        if title.as_ref() != self.title {
            window.set_window_title(&title);
            self.title = title.to_string();
        }
        let can_dock = self.can_dock_to_workspace(cx);
        let left_pad = if window.is_fullscreen() || !cfg!(target_os = "macos") {
            px(12.)
        } else {
            px(80.)
        };
        let icon_el = match icon {
            TabIcon::None => None,
            TabIcon::File(path) => {
                Some(gitviber_ui::widgets::FileIcon::file(&path).into_any_element())
            }
            TabIcon::Icon(name) => Some(
                Icon::new(name)
                    .small()
                    .text_color(t.muted_foreground)
                    .into_any_element(),
            ),
        };
        let weak_close = cx.weak_entity();
        let weak_drag = cx.weak_entity();
        let drag_title = title.clone();
        let titlebar = TitleBar::new()
            .h(t.scaled(40.).max(windows::TOP_BAR_HEIGHT))
            .pl(left_pad)
            .bg(t.chrome(t.panel))
            .border_color(t.border)
            .on_close_window(move |_, window, cx| {
                let _ = weak_close.update(cx, |this, cx| this.request_window_close(window, cx));
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    // Compact draggable tab pill so the remaining empty titlebar area still drags
                    // the native OS window normally.
                    .child(
                        div()
                            .id("popout-tab-drag-pill")
                            .flex()
                            .flex_none()
                            .max_w(t.scaled(260.))
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py(px(3.))
                            .rounded(px(4.))
                            .overflow_hidden()
                            .when(can_dock, |d| {
                                d.bg(t.code(t.background))
                                    .border_1()
                                    .border_color(t.border)
                                    .cursor_grab()
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            "Drag back onto the main window to dock",
                                        )
                                        .build(window, cx)
                                    })
                                    .on_drag(
                                        DraggedPopoutTab { title: drag_title },
                                        move |tab, _, _, cx| {
                                            let _ = weak_drag.update(cx, |this, cx| {
                                                this.dragging_back = true;
                                                set_drag_outside(DragOutsideMode::Inside, cx);
                                                cx.notify();
                                            });
                                            cx.new(|_| tab.clone())
                                        },
                                    )
                            })
                            .children(icon_el)
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(rems(0.78125))
                                    .font_weight(t.medium())
                                    .text_color(t.foreground)
                                    .child(title),
                            ),
                    )
                    .child(div().flex_1().h_full()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .pr_2()
                    .when(can_dock, |d| {
                        d.child(
                            Button::new("popout-tab-dock-main")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ArrowLeft))
                                .label("Dock Back")
                                .tooltip("Return this tab to the main window")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.dock_back_and_close(None, window, cx);
                                })),
                        )
                        .child(
                            Button::new("popout-tab-dock-right")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Columns2))
                                .tooltip("Dock into right split of the main window")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.dock_back_and_close(Some(SplitAxis::Right), window, cx);
                                })),
                        )
                        .child(
                            Button::new("popout-tab-dock-bottom")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Rows2))
                                .tooltip("Dock into bottom split of the main window")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.dock_back_and_close(Some(SplitAxis::Bottom), window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("popout-tab-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip("Close tab without docking back")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab_and_window(window, cx);
                            })),
                    ),
            );

        let content = match view {
            Some(v) if cacheable => v
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            Some(v) => v.into_any_element(),
            None => div().into_any_element(),
        };

        let drag_watcher = self.dragging_back.then(|| {
            let weak = cx.weak_entity();
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let moving = weak.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = moving.update(cx, |this, cx| {
                                this.handle_drag_move(e.position, window, cx);
                            });
                        }
                    });
                    let up = weak.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = up.update(cx, |this, cx| {
                                this.handle_drag_release(e.position, window, cx);
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });

        navigation(div().id("popout-tab-window"), self.main_window)
            .key_context(keymap::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.code(t.background))
            .text_color(t.foreground)
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.dragging_back && e.keystroke.key == "escape" {
                    this.dragging_back = false;
                    set_drag_outside(DragOutsideMode::Inside, cx);
                    cx.stop_active_drag(window);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_action(|_: &view::ZoomIn, _, cx| Settings::step_ui_scale(cx, 1))
            .on_action(|_: &view::ZoomOut, _, cx| Settings::step_ui_scale(cx, -1))
            .on_action(|_: &view::ZoomReset, _, cx| Settings::step_ui_scale(cx, 0))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                let dir = this.pinch.step(e);
                if dir != 0 {
                    Settings::step_ui_scale(cx, dir);
                }
            }))
            .on_action(cx.listener(|this, _: &tab_act::Close, window, cx| {
                this.request_window_close(window, cx);
            }))
            .children(drag_watcher)
            .child(titlebar)
            .child(div().flex_1().min_w_0().min_h_0().child(content))
    }
}

/// Pops the live tab `key` out of `workspace` into its own native window without reloading it.
pub fn open(
    key: SharedString,
    workspace: &Entity<Workspace>,
    main_window: AnyWindowHandle,
    cx: &mut App,
) -> bool {
    open_at(key, workspace, main_window, None, cx)
}

/// Pops the live tab `key` out of `workspace` into its own native window, optionally positioned
/// under `drop_screen` (used for browser-style drag tear-off).
pub fn open_at(
    key: SharedString,
    workspace: &Entity<Workspace>,
    main_window: AnyWindowHandle,
    drop_screen: Option<Point<Pixels>>,
    cx: &mut App,
) -> bool {
    gitviber_browser::ui::detach_from_window(&key, cx);
    let Some((key, tab)) = workspace.update(cx, |ws, cx| ws.take_tab(&key, cx)) else {
        return false;
    };
    let ws_weak = workspace.downgrade();
    // Deferred so `main_window` is no longer borrowed when `popout_bounds_at` reads its display.
    cx.defer(move |cx| {
        let default_size = size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1));
        let min_size = size(px(MIN_SIZE.0), px(MIN_SIZE.1));
        let bounds =
            windows::popout_bounds_at(main_window, drop_screen, default_size, min_size, cx);
        let options = windows::options(Some(bounds), default_size, min_size, cx);
        let payload = std::rc::Rc::new(std::cell::RefCell::new(Some((key, tab))));
        let for_window = payload.clone();
        let ws_for_window = ws_weak.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            let (key, tab) = for_window
                .borrow_mut()
                .take()
                .expect("open_window runs its builder once");
            cx.new(|cx| PopoutTabWindow::new(key, tab, ws_for_window, main_window, window, cx))
        });
        if let Err(err) = opened {
            if let Some((key, tab)) = payload.borrow_mut().take()
                && let Some(ws) = ws_weak.upgrade()
            {
                let _ = main_window.update(cx, |_, window, cx| {
                    ws.update(cx, |ws, cx| ws.dock_tab(key, tab, None, window, cx));
                });
            }
            crate::help::toast(
                gitviber_ui::workspace::Toast::error(err.to_string())
                    .title("Couldn't open tab window"),
                cx,
            );
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitviber_ui::workspace::{Selection, TabItem, Workspace};
    use gpui_kit::{SharedString, TestAppContext, VisualTestContext};

    struct DummyTab {
        title: SharedString,
    }
    impl Render for DummyTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(self.title.clone())
        }
    }
    impl TabItem for DummyTab {
        fn tab_title(&self, _: &App) -> SharedString {
            self.title.clone()
        }
    }

    struct Host(Entity<Workspace>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui_kit::test]
    fn popout_tab_preserves_live_entity_docks_back_and_has_no_leaks(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("popout-tab-test");
        cx.update(gitviber_ui::init);
        let (host, main_cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let main_handle: AnyWindowHandle = main_cx.window_handle();
        let ws = host.read_with(main_cx, |h, _| h.0.clone());
        let entity_id = main_cx.update(|_, cx| {
            let tab = cx.new(|_| DummyTab {
                title: "Live Page".into(),
            });
            let id = tab.entity_id();
            ws.update(cx, |ws, cx| {
                ws.add_tab("browser::live-1", tab, None, cx);
            });
            id
        });
        cx.run_until_parked();
        let snapshot = cx.update(|cx| cx.leak_detector_snapshot());

        for round in 0..3 {
            let (key, tab) = cx
                .update(|cx| ws.update(cx, |ws, cx| ws.take_tab("browser::live-1", cx)))
                .unwrap();
            let ws_weak = ws.downgrade();
            let mut pop_view = None;
            let pop_win = cx.add_window(|window, cx| {
                let v =
                    cx.new(|cx| PopoutTabWindow::new(key, tab, ws_weak, main_handle, window, cx));
                pop_view = Some(v.clone());
                gpui_kit::base::Root::new(v, window, cx)
            });
            let pop_handle: AnyWindowHandle = pop_win.into();
            let pop_view = pop_view.unwrap();
            cx.run_until_parked();
            let _ = cx.update_window(pop_handle, |_, window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();

            // Alternate docking back to Right split and Primary.
            let target = (round % 2 == 0).then_some(SplitAxis::Right);
            let _ = pop_handle.update(cx, |_, window, cx| {
                pop_view.update(cx, |v, cx| v.dock_back_and_close(target, window, cx));
            });
            drop(pop_view);
            cx.run_until_parked();

            // Exact same live Entity returned without rebuild!
            let returned_id = cx.update(|cx| {
                let ws = ws.read(cx);
                let entry = ws.find_tab("browser::live-1").unwrap();
                entry.item.view().unwrap().entity_id()
            });
            assert_eq!(returned_id, entity_id);
        }

        cx.update(|cx| cx.assert_no_new_leaks(&snapshot));
    }

    struct DirtyTab;
    impl Render for DirtyTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child("dirty")
        }
    }
    impl TabItem for DirtyTab {
        fn tab_title(&self, _: &App) -> SharedString {
            "Unsaved.rs".into()
        }
        fn is_dirty(&self, _: &App) -> bool {
            true
        }
    }

    #[gpui_kit::test]
    fn dock_for_quit_returns_a_popout_tab_to_main_workspace(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("popout-dirty-quit-test");
        cx.update(gitviber_ui::init);
        let (host, main_cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let main_handle: AnyWindowHandle = main_cx.window_handle();
        let ws = host.read_with(main_cx, |h, _| h.0.clone());
        main_cx.update(|_, cx| {
            let tab = cx.new(|_| DirtyTab);
            ws.update(cx, |ws, cx| ws.add_tab("file::unsaved", tab, None, cx));
        });
        let (key, tab) = cx
            .update(|cx| ws.update(cx, |ws, cx| ws.take_tab("file::unsaved", cx)))
            .unwrap();
        assert!(cx.update(|cx| ws.read(cx).unkept_dirty_tabs(cx).is_empty()));

        let ws_weak = ws.downgrade();
        let _pop_win = cx.add_window(|window, cx| {
            let v = cx.new(|cx| PopoutTabWindow::new(key, tab, ws_weak, main_handle, window, cx));
            gpui_kit::base::Root::new(v, window, cx)
        });
        cx.run_until_parked();

        cx.update(dock_for_quit);
        cx.run_until_parked();

        let dirty = cx.update(|cx| ws.read(cx).unkept_dirty_tabs(cx));
        assert_eq!(dirty, vec![SharedString::from("file::unsaved")]);
    }

    #[gpui_kit::test]
    fn closing_dirty_popout_tab_asks_instead_of_dropping(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;

        gitviber_ui::test_support::config_dir("popout-dirty-close-test");
        cx.update(gitviber_ui::init);
        let (host, main_cx) = cx.add_window_view(|_, cx| Host(cx.new(Workspace::new)));
        let main_handle: AnyWindowHandle = main_cx.window_handle();
        let ws = host.read_with(main_cx, |h, _| h.0.clone());
        main_cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project("/tmp/gitviber-popout-a".into(), window, cx);
                let tab = cx.new(|_| DirtyTab);
                ws.add_tab("file::unsaved", tab, None, cx);
            });
        });
        let (key, tab) = cx
            .update(|cx| ws.update(cx, |ws, cx| ws.take_tab("file::unsaved", cx)))
            .unwrap();
        let ws_weak = ws.downgrade();
        let mut pop_view = None;
        let pop_win = cx.add_window(|window, cx| {
            let v = cx.new(|cx| PopoutTabWindow::new(key, tab, ws_weak, main_handle, window, cx));
            pop_view = Some(v.clone());
            gpui_kit::base::Root::new(v, window, cx)
        });
        let pop_handle: AnyWindowHandle = pop_win.into();
        let pop_view = pop_view.unwrap();
        cx.run_until_parked();

        // Clicking X on a dirty pop-out tab opens the Unsaved dialog and keeps the tab alive.
        let _ = pop_handle.update(cx, |_, window, cx| {
            pop_view.update(cx, |v, cx| v.close_tab_and_window(window, cx));
        });
        cx.run_until_parked();
        let asking = pop_handle
            .update(cx, |_, window, cx| window.has_active_dialog(cx))
            .unwrap();
        assert!(asking, "closing dirty pop-out tab via X must ask first");
        assert!(cx.update(|cx| pop_view.read(cx).tab.is_some()));

        // Close dialog and switch the main window to a different project so it cannot dock back.
        let _ = pop_handle.update(cx, |_, window, cx| window.close_dialog(cx));
        cx.run_until_parked();
        let _ = main_handle.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                ws.open_project("/tmp/gitviber-popout-b".into(), window, cx);
            });
        });
        assert!(!cx.update(|cx| pop_view.read(cx).can_dock_to_workspace(cx)));

        // A quit's docking leaves an undockable dirty pop-out intact rather than dropping it.
        cx.update(dock_for_quit);
        cx.run_until_parked();
        assert!(
            cx.update(|cx| pop_view.read(cx).tab.is_some()),
            "dock_for_quit must not drop an undockable dirty tab"
        );
        assert!(cx.update(|cx| pop_view.read(cx).tab.is_some()));
    }

    /// Two repos alike to the byte, so nothing on disk tells them apart.
    fn repo(name: &str) -> std::path::PathBuf {
        let dir = gitviber_ui::test_support::temp_dir(name);
        std::fs::write(dir.join("README.md"), "same\n").unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        assert!(made.unwrap().success());
        dir.canonicalize().unwrap()
    }

    struct Popped {
        ws: Entity<Workspace>,
        main: AnyWindowHandle,
        window: AnyWindowHandle,
        view: Entity<PopoutTabWindow>,
    }

    impl Popped {
        fn draw(&self, cx: &mut TestAppContext) {
            for _ in 0..3 {
                cx.run_until_parked();
                let _ = cx.update_window(self.window, |_, window, cx| window.draw(cx).clear(cx));
            }
            cx.run_until_parked();
        }

        fn root(&self, cx: &mut TestAppContext) -> std::path::PathBuf {
            cx.update(|cx| {
                let project = self.ws.read(cx).project().unwrap().read(cx);
                project.root().to_path_buf()
            })
        }

        fn save(&self, cx: &mut TestAppContext) {
            let _ = self.window.update(cx, |_, window, cx| {
                let handle = self.view.read(cx).dirty_handles(cx)[0].2.clone();
                handle.save(window, cx).unwrap().detach();
            });
            cx.run_until_parked();
        }

        /// Types at the start of the popped-out file.
        fn type_text(&self, text: &str, cx: &mut TestAppContext) {
            let text = text.to_string();
            let _ = cx.update_window(self.window, |_, window, cx| {
                let tab = &self.view.read(cx).tab.as_ref().unwrap().1;
                tab.focus_handle(cx).unwrap().focus(window, cx);
            });
            self.draw(cx);
            VisualTestContext::from_window(self.window, cx).simulate_input(&text);
            self.draw(cx);
        }

        fn switch(&self, to: &std::path::Path, cx: &mut TestAppContext) {
            let _ = self.main.update(cx, |_, window, cx| {
                self.ws
                    .update(cx, |ws, cx| ws.open_project(to.into(), window, cx))
            });
            cx.run_until_parked();
        }

        fn is_dirty(&self, cx: &mut TestAppContext) -> bool {
            cx.update(|cx| self.view.read(cx).is_dirty(cx))
        }
    }

    /// `README.md` of `project` open in a window of its own.
    fn pop_out_file(project: &std::path::Path, cx: &mut TestAppContext) -> Popped {
        cx.update(|cx| {
            gitviber_ui::init(cx);
            let core = gitviber_ui::install_core(cx);
            gitviber_diff::set_core(core, cx);
            gitviber_files::init(cx);
            crate::dialogs::unsaved::install(cx);
            install(cx);
            Settings::update(cx, |s| s.markdown_preview = false);
        });
        let mut ws = None;
        let main: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let made = cx.new(Workspace::new);
                Workspace::register_window(&made, window, cx);
                ws = Some(made.clone());
                let host = cx.new(|_| Host(made));
                gpui_kit::base::Root::new(host, window, cx)
            })
            .into();
        let ws = ws.unwrap();
        let _ = main.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| ws.open_project(project.into(), window, cx))
        });
        cx.run_until_parked();
        let _ = main.update(cx, |_, window, cx| {
            let weak = ws.downgrade();
            gitviber_files::open_file(&weak, "README.md", Default::default(), window, cx);
        });
        cx.run_until_parked();
        let (key, tab) = cx
            .update(|cx| ws.update(cx, |ws, cx| ws.take_tab("file::README.md", cx)))
            .unwrap();
        let (weak, mut view) = (ws.downgrade(), None);
        let window: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let v = cx.new(|cx| PopoutTabWindow::new(key, tab, weak, main, window, cx));
                view = Some(v.clone());
                gpui_kit::base::Root::new(v, window, cx)
            })
            .into();
        let popped = Popped {
            ws,
            main,
            window,
            view: view.unwrap(),
        };
        popped.draw(cx);
        popped
    }

    /// A popped-out file outlives its project's place in the main window: a switch leaves it as it
    /// is, typing and all, and a save goes to its own project, though the open one has the very
    /// same file.
    #[gpui_kit::test]
    fn a_popped_out_file_saves_into_its_own_project(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;

        gitviber_ui::test_support::config_dir("popout-own-project");
        let (a, b) = (repo("popout-own-a"), repo("popout-own-b"));
        let pop = pop_out_file(&a, cx);
        let read = |dir: &std::path::Path| std::fs::read_to_string(dir.join("README.md")).unwrap();
        pop.type_text("typed ", cx);
        assert!(pop.is_dirty(cx));
        pop.switch(&b, cx);
        assert_eq!(pop.root(cx), b, "nothing is lost, so nothing is asked");
        let asked = |w: AnyWindowHandle, cx: &mut TestAppContext| {
            w.update(cx, |_, window, cx| window.has_active_dialog(cx))
                .unwrap()
        };
        assert!(!asked(pop.main, cx) && !asked(pop.window, cx));
        assert!(pop.is_dirty(cx));
        pop.save(cx);
        assert!(!pop.is_dirty(cx));
        assert_eq!(
            (read(&a), read(&b)),
            ("typed same\n".into(), "same\n".into())
        );
    }

    /// Opened again from the main window, a popped-out file comes forward: no second editor whose
    /// typing docking would drop.
    #[gpui_kit::test]
    fn a_popped_out_file_has_no_second_copy(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("popout-twin");
        let (a, b) = (repo("popout-twin-a"), repo("popout-twin-b"));
        let pop = pop_out_file(&a, cx);
        let open = |cx: &mut TestAppContext| {
            let _ = pop.main.update(cx, |_, window, cx| {
                let weak = pop.ws.downgrade();
                gitviber_files::open_file(&weak, "README.md", Default::default(), window, cx);
            });
            cx.run_until_parked();
        };
        let has =
            |cx: &mut TestAppContext| cx.update(|cx| pop.ws.read(cx).has_tab("file::README.md"));
        open(cx);
        assert!(!has(cx));
        // The next project's file of that name is another one.
        pop.switch(&b, cx);
        open(cx);
        assert!(has(cx));
        pop.switch(&a, cx);
        assert!(!has(cx));
        // Two copies all the same, both typed into: neither is dropped by docking or closing.
        pop.type_text("popped ", cx);
        let _ = pop.main.update(cx, |_, window, cx| {
            pop.ws.update(cx, |ws, cx| {
                let tab = cx.new(|_| DirtyTab);
                ws.add_tab("file::README.md", tab, None, cx);
                assert!(ws.has_tab("file::README.md"));
                let _ = window;
            })
        });
        assert!(!cx.update(|cx| pop.view.read(cx).can_dock_to_workspace(cx)));
        cx.update(dock_for_quit);
        cx.run_until_parked();
        assert!(cx.update(|cx| pop.view.read(cx).tab.is_some()));
        assert!(has(cx));
        // Saved, this one goes and the typing in the main window stays.
        pop.save(cx);
        let _ = pop.window.update(cx, |_, window, cx| {
            pop.view
                .update(cx, |v, cx| v.dock_back_and_close(None, window, cx))
        });
        cx.run_until_parked();
        let kept = cx.update(|cx| pop.ws.read(cx).unkept_dirty_tabs(cx));
        assert_eq!(kept, vec![SharedString::from("file::README.md")]);
    }

    /// Text nothing else keeps, in a popped-out tab, is asked about before its project is left.
    #[gpui_kit::test]
    fn a_switch_asks_about_a_popped_out_draft(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;

        gitviber_ui::test_support::config_dir("popout-draft");
        let (a, b) = (repo("popout-draft-a"), repo("popout-draft-b"));
        let pop = pop_out_file(&a, cx);
        cx.update(|cx| {
            let tab = cx.new(|_| DirtyTab);
            pop.ws
                .update(cx, |ws, cx| ws.add_tab("draft", tab, None, cx));
            let draft = pop.ws.update(cx, |ws, cx| ws.take_tab("draft", cx));
            pop.view.update(cx, |v, _| v.tab = draft);
        });
        pop.switch(&b, cx);
        assert_eq!(pop.root(cx), a, "the switch waits for the answer");
        let asking = pop
            .main
            .update(cx, |_, window, cx| window.has_active_dialog(cx));
        assert!(asking.unwrap());
    }

    struct Menu(Rc<std::cell::Cell<u32>>, FocusHandle);
    impl Render for Menu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let ran = self.0.clone();
            div()
                .track_focus(&self.1)
                .size_full()
                .on_action(move |_: &workbench::ShowCommands, _, _| ran.set(ran.get() + 1))
        }
    }

    /// The keys that open something elsewhere work in a pop-out window: the main one runs them.
    #[gpui_kit::test]
    fn navigation_keys_run_in_the_main_window(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("popout-keys");
        let a = repo("popout-keys");
        let pop = pop_out_file(&a, cx);
        let ran = Rc::new(std::cell::Cell::new(0));
        let main: AnyWindowHandle = cx
            .add_window(|window, cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                Menu(ran.clone(), focus)
            })
            .into();
        let _ = cx.update_window(main, |_, window, cx| window.draw(cx).clear(cx));
        pop.view.update(cx, |v, cx| {
            v.main_window = main;
            cx.notify();
        });
        pop.draw(cx);
        let _ = pop.window.update(cx, |_, window, cx| {
            window.dispatch_action(Box::new(workbench::ShowCommands), cx)
        });
        cx.run_until_parked();
        assert_eq!(ran.get(), 1);
    }

    /// A page's address as it is now is what a popped-out browser tab saves and docks with.
    #[gpui_kit::test]
    fn a_popped_out_tab_takes_its_newer_selection_back(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("popout-selection");
        let a = repo("popout-selection");
        let pop = pop_out_file(&a, cx);
        let page = |url: &str| Selection::Browser {
            id: "p1".into(),
            url: url.into(),
            title: None,
            device: None,
            zoom: None,
            scheme: None,
        };
        cx.update(|cx| {
            let tab = cx.new(|_| DummyTab { title: "P".into() });
            pop.ws.update(cx, |ws, cx| {
                ws.add_tab("browser::p1", tab, Some(page("http://a.test/")), cx)
            });
            let tab = pop.ws.update(cx, |ws, cx| ws.take_tab("browser::p1", cx));
            pop.view.update(cx, |v, _| v.tab = tab);
            pop.ws.update(cx, |ws, cx| {
                ws.set_selection(&"browser::p1".into(), page("http://b.test/"), cx)
            });
        });
        cx.run_until_parked();
        cx.update(dock_for_quit);
        cx.run_until_parked();
        cx.update(|cx| {
            let ws = pop.ws.read(cx);
            let tab = ws.find_tab("browser::p1").expect("docked");
            let url = match tab.item.selection() {
                Some(Selection::Browser { url, .. }) => url.as_str(),
                _ => "",
            };
            assert_eq!(url, "http://b.test/");
        });
    }

    /// A definition or a link followed from a popped-out file opens in the main window.
    #[gpui_kit::test]
    fn a_link_in_a_popped_out_tab_opens_in_the_main_window(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("popout-links");
        let (a, b) = (repo("popout-links-a"), repo("popout-links-b"));
        for dir in [&a, &b] {
            std::fs::write(dir.join("other.md"), "other\n").unwrap();
        }
        let pop = pop_out_file(&a, cx);
        let follow = |cx: &mut TestAppContext| {
            let _ = pop.window.update(cx, |_, window, cx| {
                let weak = pop.ws.downgrade();
                gitviber_files::open_file(&weak, "other.md", Default::default(), window, cx);
            });
            cx.run_until_parked();
        };
        let has =
            |cx: &mut TestAppContext| cx.update(|cx| pop.ws.read(cx).has_tab("file::other.md"));
        follow(cx);
        assert!(has(cx));
        // Another project is there now: its file of that name isn't the one meant.
        pop.switch(&b, cx);
        follow(cx);
        assert!(!has(cx));
    }
}
