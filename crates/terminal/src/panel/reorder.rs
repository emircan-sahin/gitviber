//! Reordering the terminal tabs: dragged on the strip, or a place left or right from the tab's
//! menu and the keys (tab.moveLeft/moveRight). The order is the saved one.

use super::*;

pub(super) use gitviber_ui::widgets::{drop_edge, drop_line};

/// A tab on the move: its id, and its place when the drag began, for the drop line's side.
#[derive(Clone)]
pub(super) struct DraggedTerminal {
    pub gid: u64,
    pub from: usize,
    title: SharedString,
}

impl DraggedTerminal {
    pub fn new(gid: u64, from: usize, title: impl Into<SharedString>) -> Self {
        DraggedTerminal {
            gid,
            from,
            title: title.into(),
        }
    }
}

impl Render for DraggedTerminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = Icon::new(IconName::SquareTerminal)
            .size(px(14.))
            .text_color(cx.app_theme().muted_foreground);
        gitviber_ui::widgets::drag_chip(Some(icon.into_any_element()), self.title.clone(), cx)
    }
}

/// A live terminal pane being dragged from its header to another split edge, tab, or new tab.
#[derive(Clone)]
pub(super) struct DraggedPane {
    pub pane: PaneId,
    pub from_group: u64,
    title: SharedString,
}

impl DraggedPane {
    pub fn new(pane: PaneId, from_group: u64, title: impl Into<SharedString>) -> Self {
        DraggedPane {
            pane,
            from_group,
            title: title.into(),
        }
    }
}

impl Render for DraggedPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = Icon::new(IconName::Columns2)
            .size(px(14.))
            .text_color(cx.app_theme().muted_foreground);
        gitviber_ui::widgets::drag_chip(Some(icon.into_any_element()), self.title.clone(), cx)
    }
}

/// Moves the item at `from` to `to`, the ones between shifting over; false when nothing moves.
pub(super) fn move_to<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from == to || from >= items.len() || to >= items.len() {
        return false;
    }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

impl TerminalPanel {
    /// The tab `gid` moved to place `to`; it stays open if it was.
    pub(super) fn move_group_to(&mut self, gid: u64, to: usize, cx: &mut Context<Self>) {
        let Some(from) = self.tabs.groups.iter().position(|g| g.id == gid) else {
            return;
        };
        if move_to(&mut self.tabs.groups, from, to) {
            self.save_soon(cx);
            cx.notify();
        }
    }

    /// The tab `gid` a place left (-1) or right (1); none past either end.
    pub(super) fn nudge_group(&mut self, gid: u64, by: isize, cx: &mut Context<Self>) {
        let Some(at) = self.tabs.groups.iter().position(|g| g.id == gid) else {
            return;
        };
        if let Some(to) = at.checked_add_signed(by) {
            self.move_group_to(gid, to, cx);
        }
    }

    /// The open tab a place left (-1) or right (1).
    pub(super) fn move_group(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(gid) = self.tabs.active {
            self.nudge_group(gid, by, cx);
        }
    }

    /// Moves `pane` inside `gid` to `side` of `target` without restarting its PTY.
    pub(super) fn move_pane_within_group(
        &mut self,
        gid: u64,
        pane: PaneId,
        target: PaneId,
        side: layout::DropSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drop = None;
        self.spring_load = None;
        let Some(group) = self.tabs.groups.iter_mut().find(|g| g.id == gid) else {
            return;
        };
        let Some(next) = layout::move_pane_within(&group.layout, pane, target, side) else {
            return;
        };
        group.layout = next;
        group.panes = layout::leaves(&group.layout);
        group.focused = pane;
        group.zoomed = false;
        self.tabs.active = Some(gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Moves a live `pane` from its current tab into `target_gid` (either at `at` or split right
    /// beside the target tab's focused pane). Removes the source tab if it becomes empty.
    pub(super) fn move_pane_to_group(
        &mut self,
        pane: PaneId,
        target_gid: u64,
        at: Option<(PaneId, layout::DropSide)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drop = None;
        self.spring_load = None;
        let Some(from_idx) = self
            .tabs
            .groups
            .iter()
            .position(|g| g.panes.contains(&pane))
        else {
            return;
        };
        let from_gid = self.tabs.groups[from_idx].id;
        if from_gid == target_gid {
            if let Some((target_pane, side)) = at {
                self.move_pane_within_group(target_gid, pane, target_pane, side, window, cx);
            }
            return;
        }
        if !self.tabs.groups.iter().any(|g| g.id == target_gid) {
            return;
        }
        // Detach from source group without dropping the live PaneSlot.
        let remove_source = {
            let src = &mut self.tabs.groups[from_idx];
            match layout::remove_pane(&src.layout, pane) {
                Some(next) => {
                    src.layout = next;
                    src.panes = layout::leaves(&src.layout);
                    if !src.panes.contains(&src.focused) {
                        src.focused = src.panes[0];
                    }
                    src.zoomed &= src.panes.len() > 1;
                    false
                }
                None => true,
            }
        };
        if remove_source {
            self.tabs.groups.remove(from_idx);
            self.outside.remove(&from_gid);
            self.outside_reads.remove(&from_gid);
        } else {
            self.refresh_outside_for(from_gid, cx);
        }
        if let Some(dst) = self.tabs.groups.iter_mut().find(|g| g.id == target_gid) {
            dst.layout = match at {
                Some((target_pane, side)) if dst.panes.contains(&target_pane) => {
                    layout::insert_pane(&dst.layout, target_pane, pane, side)
                }
                _ => layout::split_pane(&dst.layout, dst.focused, pane, Dir::Row),
            };
            dst.panes = layout::leaves(&dst.layout);
            dst.focused = pane;
            dst.zoomed = false;
        }
        self.tabs.active = Some(target_gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Detaches `pane` out of a split tab into a brand-new tab right beside it (PTY stays alive).
    pub(super) fn detach_pane_to_new_group(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detach_pane_to_new_group_at(pane, false, window, cx);
    }

    /// Detaches `pane` out of a split tab into a brand-new tab either right beside its source tab
    /// (`at_end = false`) or at the end of the tab strip (`at_end = true`), keeping its PTY alive.
    pub(super) fn detach_pane_to_new_group_at(
        &mut self,
        pane: PaneId,
        at_end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drop = None;
        self.spring_load = None;
        let Some(from_idx) = self
            .tabs
            .groups
            .iter()
            .position(|g| g.panes.contains(&pane))
        else {
            return;
        };
        if self.tabs.groups[from_idx].panes.len() <= 1 {
            return;
        }
        let from_gid = self.tabs.groups[from_idx].id;
        let Some(next) = layout::remove_pane(&self.tabs.groups[from_idx].layout, pane) else {
            return;
        };
        {
            let src = &mut self.tabs.groups[from_idx];
            src.layout = next;
            src.panes = layout::leaves(&src.layout);
            if !src.panes.contains(&src.focused) {
                src.focused = src.panes[0];
            }
            src.zoomed &= src.panes.len() > 1;
        }
        self.refresh_outside_for(from_gid, cx);
        let name = self.panes.get(&pane).and_then(|s| s.name.clone());
        let new_gid = fresh_id();
        let insert_at = if at_end {
            self.tabs.groups.len()
        } else {
            from_idx + 1
        };
        self.tabs.groups.insert(
            insert_at,
            Group {
                id: new_gid,
                name,
                panes: vec![pane],
                layout: Layout::Pane(pane),
                focused: pane,
                zoomed: false,
            },
        );
        self.tabs.active = Some(new_gid);
        self.refresh_outside_for(new_gid, cx);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Merges every live pane from `from_gid` into `target_gid` on `side` of `target_pane`.
    /// When `from_gid` holds a single pane, inserts it directly beside `target_pane`; when it holds
    /// a multi-pane split tree, merges the subtree along `side`'s axis.
    pub(super) fn merge_group_into_at(
        &mut self,
        from_gid: u64,
        target_gid: u64,
        target_pane: PaneId,
        side: layout::DropSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drop = None;
        self.spring_load = None;
        if from_gid == target_gid {
            return;
        }
        let Some(from_idx) = self.tabs.groups.iter().position(|g| g.id == from_gid) else {
            return;
        };
        if !self.tabs.groups.iter().any(|g| g.id == target_gid) {
            return;
        }
        let from = self.tabs.groups.remove(from_idx);
        self.outside.remove(&from_gid);
        self.outside_reads.remove(&from_gid);
        if let Some(dst) = self.tabs.groups.iter_mut().find(|g| g.id == target_gid) {
            dst.layout = match from.layout {
                Layout::Pane(p) => layout::insert_pane(&dst.layout, target_pane, p, side),
                tree => match side {
                    layout::DropSide::Right => layout::merge_layouts(&dst.layout, tree, Dir::Row),
                    layout::DropSide::Left => {
                        layout::merge_layouts(&tree, dst.layout.clone(), Dir::Row)
                    }
                    layout::DropSide::Bottom => layout::merge_layouts(&dst.layout, tree, Dir::Col),
                    layout::DropSide::Top => {
                        layout::merge_layouts(&tree, dst.layout.clone(), Dir::Col)
                    }
                },
            };
            dst.panes = layout::leaves(&dst.layout);
            dst.focused = from.focused;
            dst.zoomed = false;
        }
        self.tabs.active = Some(target_gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Merges all panes of tab `from_gid` into `target_gid` as a split along `dir`.
    pub(super) fn merge_group_into(
        &mut self,
        from_gid: u64,
        target_gid: u64,
        dir: Dir,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drop = None;
        self.spring_load = None;
        if from_gid == target_gid {
            return;
        }
        let Some(from_idx) = self.tabs.groups.iter().position(|g| g.id == from_gid) else {
            return;
        };
        if !self.tabs.groups.iter().any(|g| g.id == target_gid) {
            return;
        }
        let from = self.tabs.groups.remove(from_idx);
        self.outside.remove(&from_gid);
        self.outside_reads.remove(&from_gid);
        if let Some(dst) = self.tabs.groups.iter_mut().find(|g| g.id == target_gid) {
            dst.layout = layout::merge_layouts(&dst.layout, from.layout, dir);
            dst.panes = layout::leaves(&dst.layout);
            dst.focused = from.focused;
            dst.zoomed = false;
        }
        self.tabs.active = Some(target_gid);
        self.apply_dims(cx);
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_moves_to_its_drop_place() {
        let mut v = vec!['a', 'b', 'c', 'd'];
        assert!(move_to(&mut v, 0, 2));
        assert_eq!(v, ['b', 'c', 'a', 'd']);
        assert!(move_to(&mut v, 3, 0));
        assert_eq!(v, ['d', 'b', 'c', 'a']);
        assert!(move_to(&mut v, 1, 2));
        assert_eq!(v, ['d', 'c', 'b', 'a']);
        assert!(!move_to(&mut v, 1, 1));
        assert!(!move_to(&mut v, 4, 0));
        assert!(!move_to(&mut v, 0, 4));
        assert_eq!(v, ['d', 'c', 'b', 'a']);
        assert!(!move_to(&mut Vec::<u8>::new(), 0, 0));
    }

    #[test]
    fn the_drop_line_is_on_the_side_the_tab_lands() {
        assert_eq!(drop_edge(0, 2), Some(true));
        assert_eq!(drop_edge(3, 1), Some(false));
        assert_eq!(drop_edge(2, 2), None);
        // Each landing as its line said: right of a later tab, left of an earlier one.
        let mut v = vec![0, 1, 2, 3];
        move_to(&mut v, 0, 2);
        assert_eq!(v.iter().position(|&x| x == 0), Some(2));
        assert_eq!(v[1], 2);
        move_to(&mut v, 3, 1);
        assert_eq!(v, [1, 3, 2, 0]);
    }
}
