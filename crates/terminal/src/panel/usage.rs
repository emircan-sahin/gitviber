//! Each terminal's shell process, for the status bar's resource use.

use super::*;

/// A live terminal's shell, what the user knows the terminal by, and where it runs.
pub struct SessionShell {
    pub pid: u32,
    pub name: String,
    pub dir: PathBuf,
}

/// Every window's terminals, docked and popped out. The name is the user's for the pane, else
/// its agent's, else what its header says.
pub fn session_shells(cx: &App) -> Vec<SessionShell> {
    let Some(live) = cx.try_global::<LivePanels>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for panel in live.0.iter().filter_map(|e| e.panel.upgrade()) {
        let panel = panel.read(cx);
        for (&id, slot) in &panel.panes {
            let pane = slot.view.read(cx);
            let Some(pid) = pane.pty_id().and_then(|pty| panel.core.ptys.shell(pty)) else {
                continue;
            };
            let name = slot
                .name
                .clone()
                .or_else(|| slot.agent.as_ref().map(|a| a.name.clone()))
                .unwrap_or_else(|| panel.pane_title(id, cx));
            out.push(SessionShell {
                pid,
                name,
                dir: pane.dir().to_path_buf(),
            });
        }
    }
    out
}
