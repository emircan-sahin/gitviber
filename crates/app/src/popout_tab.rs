//! Pop-out tab window: moves any live tab (Browser, File, Diff, Markdown, Review…) into its own
//! native GPUI window without reloading it, and docks it back on demand or safe close.

use gitviber_ui::actions::tab as tab_act;
use gitviber_ui::memory::Live;
use gitviber_ui::state::SplitAxis;
use gitviber_ui::workspace::{Tab, TabIcon, Workspace};
use gitviber_ui::{ActiveAppTheme, theme, windows};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Global, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription, WeakEntity,
    Window, div, prelude::*, px, size,
};

const DEFAULT_SIZE: (f32, f32) = (1080., 740.);
const MIN_SIZE: (f32, f32) = (460., 320.);

#[derive(Default)]
struct OpenPopouts(Vec<(AnyWindowHandle, WeakEntity<PopoutTabWindow>)>);

impl Global for OpenPopouts {}

/// Docks back any popped-out tab carrying unsaved edits that aren't self-kept, so the standard
/// quit Save/Discard/Cancel prompt covers it before leaving.
pub fn dock_dirty_for_quit(cx: &mut App) {
    let Some(entries) = cx.try_global::<OpenPopouts>().map(|g| g.0.clone()) else {
        return;
    };
    for (win, weak) in entries {
        let Some(entity) = weak.upgrade() else {
            continue;
        };
        let needs_settle = entity.read(cx).tab.as_ref().is_some_and(|(_, tab)| {
            tab.is_dirty(cx) && !tab.handle().is_some_and(|h| h.keeps_edits(cx))
        });
        if needs_settle {
            let _ = win.update(cx, |_, window, cx| {
                entity.update(cx, |this, cx| this.dock_back_and_close(None, window, cx));
            });
        }
    }
}

pub struct PopoutTabWindow {
    tab: Option<(SharedString, Tab)>,
    workspace: WeakEntity<Workspace>,
    main_window: AnyWindowHandle,
    /// Project root when this tab was popped out: repo-bound tabs (files, diffs) only dock back
    /// while the main window still shows the same project. Browser tabs can always dock back.
    origin_project: Option<std::path::PathBuf>,
    close_without_dock: bool,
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
        if let Some(focus) = tab.focus_handle(cx) {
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
        window.on_window_should_close(cx, move |_window, cx| {
            if windows::is_quitting(cx) {
                return true;
            }
            let _ = weak.update(cx, |this, cx| {
                if !this.close_without_dock {
                    this.dock_back_only(None, cx);
                }
            });
            true
        });
        Self {
            tab: Some((key, tab)),
            workspace,
            main_window,
            origin_project,
            close_without_dock: false,
            title: String::new(),
            _live: Live::new("PopoutTabWindow"),
            _subs: subs,
        }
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
        current == self.origin_project
    }

    fn dock_back_only(&mut self, to_secondary: Option<SplitAxis>, cx: &mut Context<Self>) -> bool {
        let can_dock = self.can_dock_to_workspace(cx);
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
            ws.update(cx, |ws, cx| ws.dock_tab(key, tab, to_secondary, window, cx));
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

    fn close_tab_and_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_without_dock = true;
        if let Some((key, tab)) = self.tab.take() {
            gitviber_browser::ui::unregister_popout_tab(&key, cx);
            gitviber_browser::ui::detach_from_window(&key, cx);
            drop(tab);
        }
        window.remove_window();
    }
}

impl Render for PopoutTabWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let pressed = window.use_keyed_state("popout-tab-drag", cx, |_, _| false);
        let (down, moved) = (pressed.clone(), pressed);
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
        let titlebar = div()
            .id("popout-tab-titlebar")
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(windows::TOP_BAR_HEIGHT)
            .w_full()
            .when(cfg!(target_os = "macos"), |d| d.pl(px(80.)))
            .when(!cfg!(target_os = "macos"), |d| d.pl_3())
            .pr_2()
            .bg(t.chrome(t.panel))
            .border_b_1()
            .border_color(t.border)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                down.update(cx, |p, _| *p = true);
            })
            .on_mouse_move(move |e, window, cx| {
                if *moved.read(cx) {
                    moved.update(cx, |p, _| *p = false);
                    if e.dragging() {
                        window.start_window_move();
                    }
                }
            })
            .on_click(|e, window, _| {
                if e.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
            .children(icon_el)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(t.medium())
                    .text_color(t.foreground)
                    .child(title),
            )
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
            );

        let content = match view {
            Some(v) if cacheable => v
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            Some(v) => v.into_any_element(),
            None => div().into_any_element(),
        };

        div()
            .id("popout-tab-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(t.code(t.background))
            .text_color(t.foreground)
            .on_action(cx.listener(|this, _: &tab_act::Close, window, cx| {
                this.dock_back_and_close(None, window, cx);
            }))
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
    gitviber_browser::ui::detach_from_window(&key, cx);
    let Some((key, tab)) = workspace.update(cx, |ws, cx| ws.take_tab(&key, cx)) else {
        return false;
    };
    let ws_weak = workspace.downgrade();
    let default_size = size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1));
    let min_size = size(px(MIN_SIZE.0), px(MIN_SIZE.1));
    let bounds = windows::popout_bounds(main_window, default_size, min_size, cx);
    let options = windows::options(Some(bounds), default_size, min_size, cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| PopoutTabWindow::new(key, tab, ws_weak, main_window, window, cx))
    })
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitviber_ui::workspace::{TabItem, Workspace};
    use gpui_kit::{SharedString, TestAppContext};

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
    fn dock_dirty_for_quit_returns_unsaved_popout_tab_to_main_workspace(cx: &mut TestAppContext) {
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

        cx.update(dock_dirty_for_quit);
        cx.run_until_parked();

        let dirty = cx.update(|cx| ws.read(cx).unkept_dirty_tabs(cx));
        assert_eq!(dirty, vec![SharedString::from("file::unsaved")]);
    }
}
