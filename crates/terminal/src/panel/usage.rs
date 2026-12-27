//! Each terminal's shell process, for the status bar's resource use.

use super::*;

/// A live terminal's shell, what the terminal is called in the tooltip, and where it runs.
pub struct SessionShell {
    pub pid: u32,
    pub name: String,
    pub dir: PathBuf,
}

/// Every window's terminals, docked and popped out. The name is the user's for the pane or its
/// tab, else its number. Never a title a shell or a program set: many shells set it to the command
/// they run, secrets and all.
pub fn session_shells(cx: &App) -> Vec<SessionShell> {
    let Some(live) = cx.try_global::<LivePanels>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for panel in live.0.iter().filter_map(|e| e.panel.upgrade()) {
        let panel = panel.read(cx);
        for (tab, g) in panel.tabs.groups.iter().enumerate() {
            for (pane, id) in g.panes.iter().enumerate() {
                let Some(slot) = panel.panes.get(id) else {
                    continue;
                };
                let view = slot.view.read(cx);
                let Some(pid) = view.pty_id().and_then(|pty| panel.core.ptys.shell(pty)) else {
                    continue;
                };
                let name = slot
                    .name
                    .clone()
                    .or_else(|| g.name.clone().filter(|_| g.panes.len() == 1))
                    .unwrap_or_else(|| terminal_number(tab, pane, g.panes.len()));
                out.push(SessionShell {
                    pid,
                    name,
                    dir: view.dir().to_path_buf(),
                });
            }
        }
    }
    out
}
