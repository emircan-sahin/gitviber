//! Pop-out terminal window: hosts detached live `TerminalPane`s in their own native GPUI window
//! without restarting PTYs or agents, and docks them back into the main window on demand or safe
//! close.

use gitviber_ui::actions::view;
use gitviber_ui::keymap::ROOT_CONTEXT;
use gitviber_ui::memory::Live;
use gitviber_ui::{ActiveAppTheme as _, Settings, windows};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px, rems, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, TitleBar, h_flex};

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
        let panel = cx.new(|cx| {
            TerminalPanel::from_detached(
                detached,
                source_panel.clone(),
                source_window,
                workspace,
                window,
                cx,
            )
        });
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
        if !self.panel.read(cx).has_terminals() {
            self.close_without_dock = true;
            window.remove_window();
            return;
        }
        // Reuses the docked kill confirmation path: asks first if any command or agent is busy,
        // and closes this window via `PanelEvent::Empty` once all panes are gone.
        self.panel.update(cx, |p, cx| p.kill_all(window, cx));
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
        let left_pad = if window.is_fullscreen() || !cfg!(target_os = "macos") {
            px(12.)
        } else {
            px(80.)
        };
        let weak_close = cx.weak_entity();
        let titlebar = TitleBar::new()
            .h(t.scaled(40.).max(windows::TOP_BAR_HEIGHT))
            .pl(left_pad)
            .bg(t.chrome(t.panel))
            .border_color(t.border)
            .on_close_window(move |_, window, cx| {
                let _ = weak_close.update(cx, |this, cx| {
                    this.dock_back_and_close(window, cx);
                });
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        Icon::new(IconName::SquareTerminal)
                            .small()
                            .text_color(t.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(rems(0.78125))
                            .font_weight(t.medium())
                            .text_color(t.foreground)
                            .child(gitviber_ui::widgets::single_line(&tab_title)),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .pr_2()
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
                    ),
            );

        div()
            .id("popout-terminal-window")
            .key_context(ROOT_CONTEXT)
            .size_full()
            .flex()
            .flex_col()
            .text_color(t.foreground)
            .on_action(|_: &view::ZoomIn, _, cx| Settings::step_ui_scale(cx, 1))
            .on_action(|_: &view::ZoomOut, _, cx| Settings::step_ui_scale(cx, -1))
            .on_action(|_: &view::ZoomReset, _, cx| Settings::step_ui_scale(cx, 0))
            .child(titlebar)
            .child(div().flex_1().min_w_0().min_h_0().child(self.panel.clone()))
    }
}

/// Opens a detached terminal tab/pane in its own native GPUI window, optionally centered under
/// `drop_screen` (used for browser-style tear-off drags). Deferred so `windows::popout_bounds_at`
/// can read `bounds_window.display(cx)` without re-entering a currently borrowed window update.
pub(super) fn open_at(
    detached: DetachedTerminal,
    source_panel: WeakEntity<TerminalPanel>,
    source_window: AnyWindowHandle,
    bounds_window: AnyWindowHandle,
    drop_screen: Option<gpui::Point<gpui::Pixels>>,
    workspace: Option<WeakEntity<gitviber_ui::workspace::Workspace>>,
    cx: &mut App,
) {
    cx.defer(move |cx| {
        let default_size = size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1));
        let min_size = size(px(MIN_SIZE.0), px(MIN_SIZE.1));
        let bounds =
            windows::popout_bounds_at(bounds_window, drop_screen, default_size, min_size, cx);
        let options = windows::options(Some(bounds), default_size, min_size, cx);
        let payload = std::rc::Rc::new(std::cell::RefCell::new(Some(detached)));
        let for_window = payload.clone();
        let source_for_window = source_panel.clone();
        let ws_for_window = workspace.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            let detached = for_window
                .borrow_mut()
                .take()
                .expect("open_window runs its builder once");
            cx.new(|cx| {
                PopoutTerminalWindow::new(
                    detached,
                    source_for_window,
                    source_window,
                    ws_for_window,
                    window,
                    cx,
                )
            })
        });
        if let Err(err) = opened {
            if let Some(detached) = payload.borrow_mut().take()
                && let Some(source) = source_panel.upgrade()
            {
                let _ = source_window.update(cx, |_, window, cx| {
                    source.update(cx, |p, cx| p.dock_back(detached, window, cx));
                });
            }
            if let Some(ws) = workspace.and_then(|w| w.upgrade()) {
                ws.update(cx, |ws, cx| {
                    ws.toast(
                        gitviber_ui::workspace::Toast::error(err.to_string())
                            .title("Couldn't open terminal window"),
                        cx,
                    );
                });
            }
        }
    });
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
        // The shell starts on an OS thread outside the test executor.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while cx.update(|cx| {
            main_panel.read(cx).panes[&p2]
                .view
                .read(cx)
                .pty_id()
                .is_none()
        }) {
            assert!(
                std::time::Instant::now() < deadline,
                "split shell never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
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

    #[gpui::test]
    fn popout_receives_settings_leaves_main_dock_open_routes_paste_and_forwards_nested_root(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        gitviber_ui::test_support::config_dir("popout-terminal-parity-test");
        cx.update(gitviber_ui::init);
        let core = Arc::new(gitviber_core::Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();

        struct WsHost(Entity<gitviber_ui::workspace::Workspace>);
        impl Render for WsHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let (ws_host, main_cx) =
            cx.add_window_view(|_, cx| WsHost(cx.new(gitviber_ui::workspace::Workspace::new)));
        let ws = ws_host.read_with(main_cx, |h, _| h.0.clone());
        let main_handle: AnyWindowHandle = main_cx.window_handle();
        let main_panel = main_cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_open(gitviber_ui::workspace::Slot::Bottom, true, cx);
            });
            cx.new(|cx| {
                let mut p = TerminalPanel::new(
                    core.clone(),
                    dir.clone(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                );
                p.bound = Some(super::super::Bound {
                    workspace: ws.downgrade(),
                    _project: Vec::new(),
                    _subscriptions: Vec::new(),
                });
                p.open_terminal(dir.clone(), None, window, cx);
                p.split(Dir::Row, None, window, cx);
                p.split(Dir::Row, None, window, cx);
                p
            })
        });
        cx.run_until_parked();

        let (p2, p3) = cx.update(|cx| {
            let p = main_panel.read(cx);
            (p.tabs.groups[0].panes[1], p.tabs.groups[0].panes[2])
        });

        // Pop out p2 into popout #1 with the main workspace attached.
        let detached = cx
            .update(|cx| main_panel.update(cx, |p, cx| p.detach_pane_for_popout(p2, cx)))
            .unwrap();
        let mut pop1_view = None;
        let pop1_win = cx.add_window(|window, cx| {
            let v = cx.new(|cx| {
                PopoutTerminalWindow::new(
                    detached,
                    main_panel.downgrade(),
                    main_handle,
                    Some(ws.downgrade()),
                    window,
                    cx,
                )
            });
            pop1_view = Some(v.clone());
            gpui_kit::base::Root::new(v, window, cx)
        });
        let pop1_handle: AnyWindowHandle = pop1_win.into();
        let pop1_view = pop1_view.unwrap();
        cx.run_until_parked();

        // 1. Settings update propagates via sync_look to the popped-out panel.
        cx.update(|cx| {
            Settings::update(cx, |s| s.terminal_font_size = 16.0);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let font_size = pop1_view.read(cx).panel.read(cx).config.font_size;
            assert!((font_size - 16.0).abs() < 0.01);
        });

        // 3. paste_to_agent routes cleanly to the popped-out panel's own_window.
        let pop1_panel = cx.update(|cx| pop1_view.read(cx).panel.clone());
        cx.update(|cx| {
            pop1_panel.update(cx, |p, _| {
                if let Some(slot) = p.panes.get_mut(&p2) {
                    slot.agent = Some(crate::agent::PaneAgent {
                        name: "Claude Code".into(),
                        command: Some("claude".into()),
                        session: None,
                        cwd: None,
                        state: Some(crate::agent::AgentState::Waiting),
                    });
                }
            });
        });
        let pasted = main_handle
            .update(cx, |_, window, cx| {
                crate::paste_to_agent(&dir, "hello", window, cx)
            })
            .unwrap();
        assert!(
            pasted,
            "paste_to_agent must find and route to popped-out agent pane"
        );
        cx.run_until_parked();

        // 4. Nested pop-out forwards root source_panel & source_window (not pop1).
        let nested = cx
            .update(|cx| pop1_panel.update(cx, |p, cx| p.detach_pane_for_popout(p2, cx)))
            .unwrap();
        // 2. Detaching the last pane in pop1 must NOT close Slot::Bottom on the main workspace!
        cx.update(|cx| {
            assert!(
                ws.read(cx).is_open(gitviber_ui::workspace::Slot::Bottom),
                "emptying a pop-out terminal must not collapse the main window's terminal dock"
            );
            let p1 = pop1_view.read(cx).panel.read(cx);
            assert_eq!(p1.source_window, Some(main_handle));
            assert_eq!(
                p1.source_panel.as_ref().and_then(|w| w.upgrade()),
                Some(main_panel.clone())
            );
        });

        // Close pop1 and host nested in pop2 using root source_panel/source_window.
        let root_source = cx.update(|cx| {
            pop1_view
                .read(cx)
                .panel
                .read(cx)
                .source_panel
                .clone()
                .unwrap()
        });
        let root_win = cx.update(|cx| pop1_view.read(cx).panel.read(cx).source_window.unwrap());
        drop(pop1_view);
        let _ = pop1_handle.update(cx, |_, w, _| w.remove_window());
        cx.run_until_parked();

        let mut pop2_view = None;
        let pop2_win = cx.add_window(|window, cx| {
            let v = cx.new(|cx| {
                PopoutTerminalWindow::new(
                    nested,
                    root_source,
                    root_win,
                    Some(ws.downgrade()),
                    window,
                    cx,
                )
            });
            pop2_view = Some(v.clone());
            gpui_kit::base::Root::new(v, window, cx)
        });
        let pop2_handle: AnyWindowHandle = pop2_win.into();
        let pop2_view = pop2_view.unwrap();
        cx.run_until_parked();

        // Closing the last pane in pop2 via close_pane also must NOT close main Slot::Bottom.
        let pop2_panel = cx.update(|cx| pop2_view.read(cx).panel.clone());
        let _ = pop2_handle.update(cx, |_, window, cx| {
            pop2_panel.update(cx, |p, cx| p.close_pane(p2, window, cx));
        });
        drop(pop2_view);
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                ws.read(cx).is_open(gitviber_ui::workspace::Slot::Bottom),
                "closing last pane in a pop-out terminal must not collapse main Slot::Bottom"
            );
            assert!(main_panel.read(cx).panes.contains_key(&p3));
        });

        cx.update(|cx| main_panel.update(cx, |p, cx| p.close_all(cx)));
        let _ = main_handle.update(cx, |_, w, _| w.remove_window());
        cx.run_until_parked();
    }
}
