//! The one idle terminal closed last, shell and all, kept while its notice offers Undo: a close
//! by mistake is taken back as it was.

use gitviber_ui::workspace::Toast;

use super::*;

pub(super) struct Closed {
    id: PaneId,
    slot: PaneSlot,
    /// Its tab as it was, and where.
    tab: Group,
    at: usize,
}

impl TerminalPanel {
    /// Closes the idle `id`, keeping it until its notice goes.
    pub(super) fn close_keeping(
        &mut self,
        id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A window of its own goes with its last terminal, and the notice with it.
        let window_goes = self.source_window.is_some() && self.panes.len() == 1;
        // Without the root there's no notice to offer it in.
        let no_notices = window.root::<gpui_kit::base::Root>().flatten().is_none();
        let at = self.tabs.groups.iter().position(|g| g.panes.contains(&id));
        let Some(at) = at.filter(|_| !window_goes && !no_notices) else {
            self.close_pane(id, window, cx);
            return;
        };
        let tab = self.tabs.groups[at].clone();
        let name = self.pane_title(id, cx);
        let Some(slot) = self.take_pane(id, window, cx) else {
            return;
        };
        self.end_closed(cx);
        self.closed = Some(Closed { id, slot, tab, at });
        let (undo, gone) = (cx.weak_entity(), cx.weak_entity());
        Toast::success(format!("Closed {name}"))
            .replacing("closed-terminal")
            .undo(move |window, cx| {
                let _ = undo.update(cx, |p, cx| p.reopen_closed(id, window, cx));
            })
            .on_close(move |_, cx| {
                let _ = gone.update(cx, |p, cx| p.end_closed_if(id, cx));
            })
            .show(window, cx);
    }

    /// Ends the kept terminal's shell.
    pub(super) fn end_closed(&mut self, cx: &mut Context<Self>) {
        if let Some(closed) = self.closed.take() {
            Self::end_pane(closed.slot, cx);
        }
    }

    pub(super) fn end_closed_if(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if self.closed.as_ref().is_some_and(|c| c.id == id) {
            self.end_closed(cx);
        }
    }

    /// Puts the kept terminal back: its tab as it was if nothing there changed since, else right
    /// of the focused pane; a tab of its own where the tab has gone.
    pub(super) fn reopen_closed(
        &mut self,
        id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(closed) = self.closed.take_if(|c| c.id == id) else {
            return;
        };
        let Closed {
            mut slot, tab, at, ..
        } = closed;
        // Its history's file may have gone while nothing named it: written again.
        slot.history_file = None;
        slot.history_saved = false;
        slot.serialized_at = 0;
        // With what changed while it was away.
        let (config, theme) = (self.config.clone(), self.theme.clone());
        let links = self.link_ctx.clone();
        slot.view.update(cx, |p, cx| {
            p.set_config(config, cx);
            p.set_theme(theme, cx);
            p.set_links(links, cx);
            p.mark_dirty(cx);
        });
        self.panes.insert(id, slot);
        let gid = tab.id;
        match self.tabs.groups.iter_mut().find(|g| g.id == gid) {
            Some(g) => {
                if tab.panes.iter().filter(|&&p| p != id).eq(g.panes.iter()) {
                    g.layout = tab.layout;
                    g.panes = tab.panes;
                } else {
                    g.layout = layout::split_pane(&g.layout, g.focused, id, Dir::Row);
                    g.panes = layout::leaves(&g.layout);
                }
                g.focused = id;
                g.zoomed = false;
            }
            None => {
                let at = at.min(self.tabs.groups.len());
                self.tabs.groups.insert(
                    at,
                    Group {
                        panes: vec![id],
                        layout: Layout::Pane(id),
                        focused: id,
                        zoomed: false,
                        ..tab
                    },
                );
            }
        }
        self.divider = None;
        self.tabs.active = Some(gid);
        self.apply_dims(cx);
        if self.source_window.is_none()
            && let Some(ws) = self.workspace()
        {
            ws.update(cx, |ws, cx| ws.set_open(Slot::Bottom, true, cx));
        }
        self.focus_active(window, cx);
        attention::agents_changed(cx);
        self.save_soon(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use gitviber_core::Core;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui_kit::test]
    fn an_idle_terminal_closed_by_mistake_comes_back(cx: &mut TestAppContext) {
        // Real shells, whose reader threads wake the panel as in the app.
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        gitviber_ui::test_support::config_dir("term-closed");
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let core = Arc::new(Core::new(Arc::new(|_| {})));
        let dir = std::env::temp_dir();
        let mut panel = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                TerminalPanel::new(
                    core.clone(),
                    dir.clone(),
                    TerminalConfig::default(),
                    TerminalTheme::dark(),
                    window,
                    cx,
                )
            });
            panel = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let panel = panel.unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        for _ in 0..2 {
            panel.update_in(cx, |p, window, cx| {
                p.open_terminal(dir.clone(), None, window, cx)
            });
        }
        panel.update_in(cx, |p, window, cx| p.split(Dir::Row, None, window, cx));
        // Their shells up and at the prompt: an idle one.
        let wait = |cx: &mut VisualTestContext, done: &dyn Fn(&mut VisualTestContext) -> bool| {
            for _ in 0..400 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
                if done(cx) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("never happened");
        };
        wait(cx, &|cx| {
            panel.read_with(cx, |p, cx| {
                p.panes().all(|v| {
                    let v = v.read(cx);
                    v.pty_id().is_some() && !v.session.busy()
                })
            })
        });
        let tabs = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                p.tabs
                    .groups
                    .iter()
                    .map(|g| (g.id, g.panes.clone(), g.layout.clone()))
                    .collect::<Vec<_>>()
            })
        };
        let before = tabs(cx);
        let (first, split) = (before[0].1[0], before[1].1[1]);
        panel.update(cx, |p, _| {
            p.panes.get_mut(&first).expect("first").name = Some("build".into())
        });
        let shell = |id: PaneId, cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, cx| {
                let slot = p.panes.get(&id).expect("a pane");
                slot.view.read(cx).pty_id().expect("a shell")
            })
        };
        let up = |pty: u32| core.ptys.shell(pty).is_some();
        let notices =
            |cx: &mut VisualTestContext| cx.update(|window, cx| window.notifications(cx).len());
        let (first_pty, split_pty) = (shell(first, cx), shell(split, cx));

        // A tab of its own: closed without a question, its shell kept, and back as it was.
        panel.update_in(cx, |p, window, cx| p.close_tab_at(0, window, cx));
        assert!(!cx.has_pending_prompt());
        assert_eq!(tabs(cx).len(), 1);
        assert_eq!(notices(cx), 1);
        assert!(up(first_pty));
        panel.update_in(cx, |p, window, cx| p.reopen_closed(first, window, cx));
        assert_eq!(tabs(cx), before);
        assert_eq!(
            panel.read_with(cx, |p, cx| p.pane_title(first, cx)),
            "build"
        );
        assert_eq!(shell(first, cx), first_pty);

        // One side of a split comes back to its side.
        panel.update_in(cx, |p, window, cx| {
            p.kill(vec![split], "this terminal", window, cx)
        });
        assert_eq!(tabs(cx)[1].1.len(), 1);
        panel.update_in(cx, |p, window, cx| p.reopen_closed(split, window, cx));
        assert_eq!(tabs(cx), before);

        // Only the last one is kept, and only one notice offers it.
        for id in [split, first] {
            panel.update_in(cx, |p, window, cx| {
                p.kill(vec![id], "this terminal", window, cx)
            });
        }
        wait(cx, &|_| !up(split_pty));
        assert!(up(first_pty));
        assert_eq!(notices(cx), 1);
        panel.update_in(cx, |p, window, cx| p.reopen_closed(split, window, cx));
        assert_eq!(panel.read_with(cx, |p, _| p.panes.len()), 1);

        // The shell goes with the notice.
        cx.update(|window, _| window.activate_window());
        wait(cx, &|cx| {
            cx.executor().advance_clock(Duration::from_secs(1));
            !up(first_pty)
        });
        panel.update_in(cx, |p, window, cx| p.reopen_closed(first, window, cx));
        assert_eq!(panel.read_with(cx, |p, _| p.panes.len()), 1);

        // A quit keeps none.
        let last = before[1].1[0];
        let last_pty = shell(last, cx);
        panel.update_in(cx, |p, window, cx| {
            p.kill(vec![last], "this terminal", window, cx)
        });
        assert!(up(last_pty));
        panel.update(cx, |p, cx| p.save_at_quit(cx));
        wait(cx, &|_| !up(last_pty));
        panel.update_in(cx, |p, window, cx| p.reopen_closed(last, window, cx));
        assert_eq!(panel.read_with(cx, |p, _| p.panes.len()), 0);

        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}
