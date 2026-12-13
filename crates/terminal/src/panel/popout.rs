//! Pop-out terminal window: hosts detached live `TerminalPane`s in their own native GPUI window
//! without restarting PTYs or agents, and docks them back into the main window on demand or safe
//! close.

use gitviber_ui::memory::Live;
use gitviber_ui::{ActiveAppTheme as _, windows};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex};

use super::{DetachedTerminal, PanelEvent, TerminalPanel};

const DEFAULT_SIZE: (f32, f32) = (920., 600.);
const MIN_SIZE: (f32, f32) = (440., 260.);

pub(super) struct PopoutTerminalWindow {
    panel: Entity<TerminalPanel>,
    source_panel: WeakEntity<TerminalPanel>,
    source_window: AnyWindowHandle,
    close_without_dock: bool,
    docked: bool,
    title: String,
    _live: Live,
    _subs: Vec<Subscription>,
}

impl PopoutTerminalWindow {
    fn new(
        detached: DetachedTerminal,
        source_panel: WeakEntity<TerminalPanel>,
        source_window: AnyWindowHandle,
        workspace: Option<WeakEntity<gitviber_ui::workspace::Workspace>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subs = gitviber_ui::theme::attach(window, cx);
        let panel = cx
            .new(|cx| TerminalPanel::from_detached(detached, source_window, workspace, window, cx));
        subs.push(cx.observe(&panel, |_, _, cx| cx.notify()));
        subs.push(
            cx.subscribe_in(&panel, window, |this, _, e: &PanelEvent, window, cx| {
                if *e == PanelEvent::Empty {
                    this.close_without_dock = true;
                    window.remove_window();
                    cx.notify();
                }
            }),
        );
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            if windows::is_quitting(cx) {
                return true;
            }
            let _ = weak.update(cx, |this, cx| {
                if !this.close_without_dock && !this.docked {
                    this.dock_back_only(cx);
                }
            });
            true
        });
        Self {
            panel,
            source_panel,
            source_window,
            close_without_dock: false,
            docked: false,
            title: String::new(),
            _live: Live::new("PopoutTerminalWindow"),
            _subs: subs,
        }
    }

    /// Docks all live panes back into the source `TerminalPanel` without killing any PTY.
    /// Returns true if the panes were handed back.
    fn dock_back_only(&mut self, cx: &mut Context<Self>) -> bool {
        if self.docked {
            return true;
        }
        let Some(source) = self.source_panel.upgrade() else {
            return false;
        };
        let Some(detached) = self
            .panel
            .update(cx, |p, cx| p.detach_all_for_dock_back(cx))
        else {
            self.docked = true;
            return true;
        };
        self.docked = true;
        let source_window = self.source_window;
        let _ = source_window.update(cx, |_, window, cx| {
            source.update(cx, |p, cx| p.dock_back(detached, window, cx));
            window.activate_window();
        });
        true
    }

    fn dock_back_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock_back_only(cx);
        window.remove_window();
    }

    fn kill_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_without_dock = true;
        self.panel.update(cx, |p, cx| p.close_all(cx));
        window.remove_window();
    }
}

impl Render for PopoutTerminalWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        let tab_title = self
            .panel
            .read(cx)
            .active_group_title(cx)
            .unwrap_or_else(|| "Terminal".into());
        let win_title = format!("Terminal — {tab_title}");
        if win_title != self.title {
            window.set_window_title(&win_title);
            self.title = win_title;
        }
        let can_dock = self.source_panel.upgrade().is_some();
        let pressed = window.use_keyed_state("popout-term-drag", cx, |_, _| false);
        let (down, moved) = (pressed.clone(), pressed);
        let titlebar = h_flex()
            .id("popout-terminal-titlebar")
            .h(windows::TOP_BAR_HEIGHT)
            .w_full()
            .flex_none()
            .items_center()
            .gap_2()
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
            .child(
                Icon::new(IconName::SquareTerminal)
                    .small()
                    .text_color(t.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(t.medium())
                    .text_color(t.foreground)
                    .child(tab_title),
            )
            .when(can_dock, |d| {
                d.child(
                    Button::new("popout-term-dock-back")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::PanelBottom))
                        .label("Dock Back")
                        .tooltip("Return this terminal to the main window")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.dock_back_and_close(window, cx);
                        })),
                )
            })
            .child(
                Button::new("popout-term-kill")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Trash))
                    .tooltip("Kill terminal and close window")
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.kill_and_close(window, cx);
                    })),
            );

        div()
            .id("popout-terminal-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(t.terminal_background())
            .text_color(t.foreground)
            .child(titlebar)
            .child(div().flex_1().min_w_0().min_h_0().child(self.panel.clone()))
    }
}

/// Opens a detached terminal tab/pane in its own native GPUI window.
pub(super) fn open(
    detached: DetachedTerminal,
    source_panel: WeakEntity<TerminalPanel>,
    source_window: AnyWindowHandle,
    workspace: Option<WeakEntity<gitviber_ui::workspace::Workspace>>,
    cx: &mut App,
) -> bool {
    let default_size = size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1));
    let min_size = size(px(MIN_SIZE.0), px(MIN_SIZE.1));
    let bounds = windows::popout_bounds(source_window, default_size, min_size, cx);
    let options = windows::options(Some(bounds), default_size, min_size, cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            PopoutTerminalWindow::new(detached, source_panel, source_window, workspace, window, cx)
        })
    })
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{TerminalConfig, TerminalTheme};
    use crate::layout::Dir;
    use gpui::{TestAppContext, VisualContext as _};
    use std::sync::Arc;

    #[gpui::test]
    fn popout_terminal_window_preserves_live_pane_docks_back_and_has_no_leaks(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        gitviber_ui::test_support::config_dir("popout-terminal-test");
        cx.update(gitviber_ui::init);
        let core = Arc::new(gitviber_core::Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let (main_panel, main_cx) = cx.add_window_view(|window, cx| {
            TerminalPanel::new(
                core.clone(),
                dir.clone(),
                TerminalConfig::default(),
                TerminalTheme::dark(),
                window,
                cx,
            )
        });
        let main_handle: AnyWindowHandle = main_cx.window_handle();
        main_panel.update_in(main_cx, |p, w, cx| {
            p.open_terminal(dir.clone(), None, w, cx);
            p.split(Dir::Row, None, w, cx);
        });
        cx.run_until_parked();
        let _ = cx.update_window(main_handle, |_, w, cx| w.draw(cx).clear(cx));
        cx.run_until_parked();

        let (p2, p2_entity) = cx.update(|cx| {
            let p = main_panel.read(cx);
            let id = p.tabs.groups[0].panes[1];
            (id, p.panes[&id].view.entity_id())
        });
        let snapshot = cx.update(|cx| cx.leak_detector_snapshot());

        for _ in 0..3 {
            let detached = cx
                .update(|cx| main_panel.update(cx, |p, cx| p.detach_pane_for_popout(p2, cx)))
                .unwrap();
            let source_weak = main_panel.downgrade();
            let mut pop_view = None;
            let pop_win = cx.add_window(|window, cx| {
                let v = cx.new(|cx| {
                    PopoutTerminalWindow::new(detached, source_weak, main_handle, None, window, cx)
                });
                pop_view = Some(v.clone());
                gpui_kit::base::Root::new(v, window, cx)
            });
            let pop_handle: AnyWindowHandle = pop_win.into();
            let pop_view = pop_view.unwrap();
            cx.run_until_parked();
            cx.update(|cx| {
                let p = pop_view.read(cx).panel.read(cx);
                assert_eq!(p.own_window, pop_handle);
                assert_eq!(p.source_window, Some(main_handle));
                assert_eq!(
                    p.panes[&p2].view.read(cx).bound_window(),
                    pop_handle.window_id(),
                    "TerminalPane window subscriptions must rebind to the pop-out window"
                );
                let ptys = crate::all_ptys_in(&dir.to_string_lossy(), cx);
                assert!(
                    p.panes[&p2]
                        .view
                        .read(cx)
                        .pty_id()
                        .is_some_and(|id| ptys.contains(&id)),
                    "all_ptys_in must include popped-out terminals for Browser Dev Ports"
                );
            });
            let _ = cx.update_window(pop_handle, |_, w, cx| w.draw(cx).clear(cx));
            cx.run_until_parked();

            let _ = pop_handle.update(cx, |_, window, cx| {
                pop_view.update(cx, |v, cx| v.dock_back_and_close(window, cx));
            });
            drop(pop_view);
            cx.run_until_parked();

            let (returned_entity, rebound_win) = cx.update(|cx| {
                let v = &main_panel.read(cx).panes[&p2].view;
                (v.entity_id(), v.read(cx).bound_window())
            });
            assert_eq!(returned_entity, p2_entity);
            assert_eq!(
                rebound_win,
                main_handle.window_id(),
                "TerminalPane window subscriptions must rebind back to the main window"
            );
        }

        cx.update(|cx| cx.assert_no_new_leaks(&snapshot));
        cx.update(|cx| main_panel.update(cx, |p, cx| p.close_all(cx)));
        let _ = main_handle.update(cx, |_, w, _| w.remove_window());
        cx.run_until_parked();
    }
}
