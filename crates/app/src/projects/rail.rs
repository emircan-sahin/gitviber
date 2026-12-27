//! The project rail at the window's left edge: a column of tiles that names itself when pointed
//! at. The names open over the content, right of the tiles, which don't move; nothing under it is
//! laid out again. With auto-hide the column is gone and reaching the left edge opens the same
//! list.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gitviber_ui::actions::{project as project_cmds, workbench};
use gitviber_ui::memory::Live;
use gitviber_ui::motion::Tween;
use gitviber_ui::projects::{
    DropOn, Line, MadeFolder, Place, Section, home_dir, home_relative, project_name,
};
use gitviber_ui::widgets::{
    DraggedProject, Ends, Pressable as _, command_kbd, list_step, project_tile,
};
use gitviber_ui::{ActiveAppTheme as _, AppTheme, UiState};
use gpui_kit::assets::IconName;
use gpui_kit::base::GlobalState;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DispatchPhase, Empty, Entity, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseExitEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, canvas,
    deferred, div, point, prelude::FluentBuilder as _, px, rems,
};

use super::{Away, arrange, info, shown_order};

/// The column, at scale 1, its right border included.
pub const WIDTH: f32 = 52.;
/// A tile's cell: the column inside its border, so a tile stands still when the list opens.
const CELL: f32 = WIDTH - 1.;
const OVERLAY: f32 = 240.;
/// The strip that opens a hidden rail: narrow, so the window's resize edge stays reachable.
const EDGE: f32 = 4.;
/// A "Pinned" or "Projects" line.
const HEADING: f32 = 22.;
/// Free space over and under a folder's card, so folders are told apart.
const CARD_GAP: f32 = 8.;
/// Inside the card, under its last tile.
const CARD_FOOT: f32 = 4.;
const OPEN_AFTER: Duration = Duration::from_millis(120);
const CLOSE_AFTER: Duration = Duration::from_millis(200);

/// A row the keys act on, by what it shows, so a change of the list keeps it.
#[derive(Clone, Debug, PartialEq)]
enum RowId {
    Folder(u64),
    Project(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    /// Over the pinned projects, and over those in no folder. The open list names it; the column
    /// has a pin over the former and a hairline over the latter.
    Heading(Section),
    Folder {
        id: u64,
        name: String,
        open: bool,
        members: Vec<String>,
    },
    Project {
        path: String,
        place: Place,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    kind: Kind,
    /// In an open folder's card: whether it's the card's last line.
    group: Option<bool>,
    /// Free space over this line.
    above: f32,
}

impl Row {
    fn id(&self) -> Option<RowId> {
        match &self.kind {
            Kind::Heading(_) => None,
            Kind::Folder { id, .. } => Some(RowId::Folder(*id)),
            Kind::Project { path, .. } => Some(RowId::Project(path.clone())),
        }
    }

    /// The line itself, without the space around it.
    fn body(&self) -> f32 {
        match &self.kind {
            Kind::Heading(_) => HEADING,
            Kind::Folder { open: true, .. } => 24.,
            _ => 40.,
        }
    }

    /// Inside its card, under it. An empty folder's card is its name alone.
    fn foot(&self) -> f32 {
        match (&self.kind, self.group) {
            (Kind::Project { .. }, Some(true)) => CARD_FOOT,
            _ => 0.,
        }
    }

    /// All the room it takes in the list.
    fn height(&self) -> f32 {
        self.above + self.body() + self.foot()
    }
}

/// The arranged list as the rail's rows. A folder that is gone sinks within its own part.
fn rows(state: &UiState, gone: impl Fn(&str) -> bool) -> Vec<Row> {
    let org = &state.project_org;
    // The rail's places are fixed: opening a project never moves a tile under the pointer.
    let order = org.in_place(&state.recent_projects);
    let mut lines = org.layout(&order, "", false).into_iter().peekable();
    let mut out: Vec<Row> = Vec::new();
    while let Some(line) = lines.next() {
        // The projects of `place` that follow, taken off the list.
        let mut run = |place: Place| {
            let mut paths = Vec::new();
            while let Some(Line::Project { place: p, path }) = lines.peek() {
                if *p != place {
                    break;
                }
                paths.push(path.clone());
                lines.next();
            }
            paths
        };
        match line {
            Line::Header(section) => out.push(Row {
                kind: Kind::Heading(section),
                group: None,
                above: 0.,
            }),
            Line::Folder { id, name, open, .. } => {
                let place = Place::Folder(id);
                let shown = shown_order(&run(place), &gone);
                let members: Vec<String> = order
                    .iter()
                    .filter(|p| org.place_of(p) == place)
                    .cloned()
                    .collect();
                out.push(Row {
                    kind: Kind::Folder {
                        id,
                        name,
                        open,
                        members: shown_order(&members, &gone),
                    },
                    group: open.then_some(shown.is_empty()),
                    above: 0.,
                });
                let n = shown.len();
                out.extend(shown.into_iter().enumerate().map(|(i, path)| Row {
                    kind: Kind::Project { path, place },
                    group: Some(i + 1 == n),
                    above: 0.,
                }));
            }
            Line::Project { path, place } => {
                let mut paths = vec![path];
                paths.extend(run(place));
                out.extend(shown_order(&paths, &gone).into_iter().map(|path| Row {
                    kind: Kind::Project { path, place },
                    group: None,
                    above: 0.,
                }));
            }
        }
    }
    // A card never touches what's next to it, and two cards share the space between them.
    for i in 0..out.len() {
        let opens = matches!(out[i].kind, Kind::Folder { open: true, .. });
        let after = i > 0 && out[i - 1].group == Some(true);
        if opens || after {
            // At the top the list's own padding is half of it already.
            out[i].above = if i == 0 { CARD_GAP - 4. } else { CARD_GAP };
        }
    }
    out
}

pub struct ProjectRail {
    /// The window's project, by its main folder.
    main: String,
    away: Option<Away>,
    /// The column shows; else only the left edge opens the list.
    docked: bool,
    /// Wanted open.
    open: bool,
    /// How open it is on screen, 0 shut to 1 open, as it moves there.
    shown: Tween,
    /// The pointer is over it.
    inside: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
    hot: Option<RowId>,
    /// Moved there by a key: the row shows a ring, as a click's doesn't.
    by_key: bool,
    /// A folder being named, in its row.
    naming: Option<(u64, Entity<InputState>, Subscription)>,
    /// The one being named was just made: Escape unmakes it.
    made: Option<MadeFolder>,
    /// The menu opened on a row, while it's up.
    menu: Option<WeakEntity<PopupMenu>>,
    /// The clicked row, which shows no path tooltip until the pointer leaves it: one still
    /// on its way when the row was pressed would come up anyway.
    quiet: Option<String>,
    /// Waiting to open, or to close.
    timer: Option<Task<()>>,
    home: Option<String>,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl ProjectRail {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let subs = vec![
            cx.observe_global::<UiState>(|_, cx| cx.notify()),
            // Tab to it opens it at once; a click's focus waits for the pointer, as hover does.
            cx.on_focus(&focus, window, |this, window, cx| {
                if window.last_input_was_keyboard() {
                    this.by_key = true;
                    this.set_open(window, cx);
                }
            }),
            cx.on_blur(&focus, window, |this, window, cx| {
                if this.open && !this.inside {
                    this.wait_to_close(window, cx);
                }
            }),
        ];
        ProjectRail {
            main: String::new(),
            away: None,
            docked: true,
            open: false,
            shown: Tween::at(0.),
            inside: false,
            focus,
            scroll: ScrollHandle::new(),
            hot: None,
            by_key: false,
            naming: None,
            made: None,
            menu: None,
            quiet: None,
            timer: None,
            home: home_dir(),
            _subs: subs,
            _live: Live::new("ProjectRail"),
        }
    }

    /// For the off-screen picture, which has no pointer.
    #[cfg(feature = "snapshot")]
    pub fn open_for_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inside = true;
        self.set_open(window, cx);
    }

    /// What the window is in, told on each of its draws.
    pub fn sync(
        &mut self,
        main: String,
        away: Option<Away>,
        docked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A popup opening draws the window again. Looked at after that draw, as a menu counts
        // itself open while it's drawn.
        if self.open {
            cx.defer_in(window, Self::step_aside);
        }
        if self.docked != docked {
            // Another way of showing it starts closed, with no motion.
            self.open = false;
            self.shown = Tween::at(0.);
            self.inside = false;
            self.timer = None;
            self.naming = None;
        }
        if self.main != main || self.away != away || self.docked != docked {
            self.main = main;
            self.away = away;
            self.docked = docked;
            cx.notify();
        }
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        rows(UiState::get(cx), |p| info(p, cx).is_some_and(|i| !i.exists))
    }

    /// The keys' row in `rows`: the one moved to, else the open project's, else the first.
    fn hot_at(&self, rows: &[Row]) -> Option<usize> {
        let at = |id: &RowId| rows.iter().position(|r| r.id().as_ref() == Some(id));
        self.hot
            .as_ref()
            .and_then(at)
            .or_else(|| at(&RowId::Project(self.main.clone())))
            .or_else(|| rows.iter().position(|r| r.id().is_some()))
    }

    fn set_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.timer = None;
        if self.open {
            return;
        }
        self.open = true;
        self.shown.head_for(1., cx.background_executor().now());
        window.refresh();
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.timer = None;
        self.naming = None;
        self.open = false;
        self.shown.head_for(0., cx.background_executor().now());
        window.refresh();
        cx.notify();
    }

    /// How much of the open list is on screen at `now`. Reduce Motion: all of it or none, at
    /// once.
    fn progress(&self, now: Instant, cx: &App) -> f32 {
        if cx.reduce_motion() {
            if self.open { 1. } else { 0. }
        } else {
            self.shown.value(now)
        }
    }

    /// Sends the list away when a popup opened that isn't its own, as a shortcut does.
    fn step_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open && !self.held(window, cx) && popup_up(window, cx) {
            // The pointer has to move to ask for it again.
            self.inside = false;
            self.close(window, cx);
        }
    }

    /// Something in the open list is being used, so the pointer leaving doesn't close it.
    fn held(&self, window: &Window, cx: &App) -> bool {
        self.naming.is_some()
            || cx.has_active_drag()
            || self.menu_up(window, cx)
            || (self.focus.is_focused(window) && window.last_input_was_keyboard())
    }

    fn menu_up(&self, window: &Window, cx: &App) -> bool {
        self.menu
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|m| m.focus_handle(cx).contains_focused(window, cx))
    }

    /// Where the pointer is now.
    fn pointer(&mut self, inside: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Under a popup it hasn't arrived: the first movement after that closes asks again. A
        // project being dragged here still opens the list.
        let inside = inside && (self.open || cx.has_active_drag() || !popup_up(window, cx));
        if inside == self.inside {
            return;
        }
        self.inside = inside;
        if !inside {
            if self.open {
                self.wait_to_close(window, cx);
            } else {
                self.timer = None;
            }
        } else if self.open {
            self.timer = None;
        } else if self.progress(cx.background_executor().now(), cx) > 0. {
            // Still on its way out: the pointer on what's left of it turns it round at once.
            self.set_open(window, cx);
        } else {
            self.timer = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(OPEN_AFTER).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    // One opened meanwhile: the list would lie over or under it.
                    if !cx.has_active_drag() && popup_up(window, cx) {
                        this.inside = false;
                    } else {
                        this.set_open(window, cx)
                    }
                });
            }));
        }
    }

    fn wait_to_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOSE_AFTER).await;
                let done = this.update_in(cx, |this, window, cx| {
                    if this.inside {
                        return true;
                    }
                    let held = this.held(window, cx);
                    if !held {
                        this.close(window, cx);
                    }
                    !held
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    /// Follows the pointer by the mouse itself: hover styles can't say it of an area whose rows
    /// cover it. `open_list`: the open list, which a menu over it doesn't count as leaving; one
    /// on its way out is as the column and the edge are.
    fn tracker(&self, open_list: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |bounds, window, _| {
                (
                    bounds,
                    window.insert_hitbox(bounds, gpui_kit::HitboxBehavior::Normal),
                )
            },
            move |_, (bounds, hitbox), window, _| {
                let moved = this.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let inside = if open_list {
                        bounds.contains(&e.position)
                    } else {
                        // A button held on the way through isn't asking for the list; a drag is.
                        hitbox.is_hovered(window)
                            && (e.pressed_button.is_none() || cx.has_active_drag())
                    };
                    let _ = moved.update(cx, |this, cx| this.pointer(inside, window, cx));
                });
                let left = this.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = left.update(cx, |this, cx| this.pointer(false, window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// ↵: opens the keys' project, or folds their folder.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let Some(row) = self.hot_at(&rows).map(|i| rows[i].clone()) else {
            return;
        };
        match row.kind {
            Kind::Project { path, .. } => self.open_row(&path, cx),
            Kind::Folder { id, .. } => arrange(cx, |o, _| o.toggle_folder(id)),
            Kind::Heading(_) => {}
        }
    }

    fn open_row(&mut self, path: &str, cx: &mut Context<Self>) {
        if info(path, cx).is_some_and(|i| !i.exists) {
            super::locate(path, cx)
        } else if self.away.is_some() || path != self.main {
            // Opening the open project does nothing, unless the window is in a worktree of it.
            super::open_project(path, cx)
        }
    }

    /// Brings row `at` of `rows` into view.
    fn scroll_to(&self, rows: &[Row], at: usize, t: &AppTheme) {
        // The space over it comes into view with it.
        let top = top_of(rows, at, t) - t.scaled(rows[at].above);
        let bottom = top + t.scaled(rows[at].height());
        let view = self.scroll.bounds().size.height;
        let mut off = -self.scroll.offset().y;
        if top < off {
            off = top;
        } else if bottom > off + view {
            off = bottom - view;
        }
        self.scroll.set_offset(point(px(0.), -off));
    }

    fn move_to(&mut self, rows: &[Row], at: usize, cx: &mut Context<Self>) {
        self.hot = rows[at].id();
        self.by_key = true;
        let t = cx.app_theme().clone();
        self.scroll_to(rows, at, &t);
        cx.notify();
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if self.naming.is_some() {
            // The name field has the keys; Escape leaves the name as it was, and a folder
            // just made is unmade.
            if k.key == "escape" {
                self.naming = None;
                if let Some(made) = self.made.take() {
                    self.hot = made.with.as_ref().map(|w| RowId::Project(w.0.clone()));
                    arrange(cx, |o, _| o.unmake_folder(&made));
                }
                self.focus.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if k.key == "escape" && self.open {
            self.close(window, cx);
            return cx.stop_propagation();
        }
        let rows = self.rows(cx);
        let at = self.hot_at(&rows);
        if gitviber_refs::ui::is_menu_key(k) {
            if let Some(at) = at {
                let t = cx.app_theme().clone();
                self.scroll_to(&rows, at, &t);
                let mut row = self.scroll.bounds();
                row.origin.y += top_of(&rows, at, &t) + self.scroll.offset().y;
                row.size.height = t.scaled(rows[at].body());
                gitviber_refs::ui::open_row_menu(row, window, cx);
            }
            return cx.stop_propagation();
        }
        let m = k.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let keys: Vec<usize> = (0..rows.len())
            .filter(|i| rows[*i].id().is_some())
            .collect();
        let pos = at.and_then(|a| keys.iter().position(|r| *r == a));
        if let Some(to) = list_step(k, pos, keys.len(), Ends::Stop, false) {
            self.move_to(&rows, keys[to], cx);
            return cx.stop_propagation();
        }
        match (k.key.as_str(), at.map(|i| rows[i].kind.clone())) {
            ("enter" | "space", _) => self.choose(cx),
            ("left" | "right", Some(Kind::Folder { id, open, .. })) => {
                if open != (k.key == "right") {
                    arrange(cx, |o, _| o.toggle_folder(id));
                }
            }
            // ← on a filed project goes up to its folder.
            (
                "left",
                Some(Kind::Project {
                    place: Place::Folder(id),
                    ..
                }),
            ) => {
                if let Some(i) = rows.iter().position(|r| r.id() == Some(RowId::Folder(id))) {
                    self.move_to(&rows, i, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// ⌫: removes the keys' row (not the open project), the keys going on to its neighbour.
    fn forget_row(&mut self, _: &project_cmds::Forget, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let Some(at) = self.hot_at(&rows) else {
            return;
        };
        let Kind::Project { path, .. } = &rows[at].kind else {
            return;
        };
        if *path == self.main {
            return;
        }
        self.hot = rows[at + 1..]
            .iter()
            .find_map(Row::id)
            .or_else(|| rows[..at].iter().rev().find_map(Row::id));
        self.by_key = true;
        super::forget(path, cx);
    }

    fn new_folder(&mut self, with: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut made = None;
        arrange(cx, |o, _| {
            made = Some(o.make_folder("New Folder", with.as_deref()))
        });
        let Some(made) = made else { return };
        self.name_folder(made.id, window, cx);
        self.made = Some(made);
    }

    fn name_folder(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.set_open(window, cx);
        self.made = None;
        self.hot = Some(RowId::Folder(id));
        let input = cx.new(|cx| InputState::new(window, cx));
        if let Some(name) = UiState::get(cx)
            .project_org
            .folders
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
        {
            input.update(cx, |i, cx| {
                i.set_value(name, window, cx);
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
        let sub = cx.subscribe_in(
            &input,
            window,
            |this: &mut Self, _, e: &InputEvent, window, cx| {
                if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.finish_naming(window, cx);
                }
            },
        );
        self.naming = Some((id, input, sub));
        cx.notify();
    }

    /// Keeps the typed name; an empty one leaves the folder's as it was.
    fn finish_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.naming.take() else {
            return;
        };
        self.made = None;
        let name = input.read(cx).value().to_string();
        arrange(cx, |o, _| o.rename_folder(id, &name));
        if input.focus_handle(cx).is_focused(window) {
            self.focus.focus(window, cx);
        }
        if !self.inside {
            self.wait_to_close(window, cx);
        }
        cx.notify();
    }

    /// Row `ix`, `shown` of the way into the open list.
    fn row(
        &self,
        ix: usize,
        row: &Row,
        keyed: bool,
        shown: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let (open, drawn) = (self.open, self.open || shown > 0.);
        let base = div()
            .id(SharedString::from(match row.id() {
                Some(RowId::Folder(id)) => format!("rail-folder-{id}"),
                Some(RowId::Project(path)) => format!("rail-{path}"),
                None => format!("rail-heading-{ix}"),
            }))
            .debug_selector(move || format!("rail-line-{ix}"))
            .group("rail-row")
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .w_full()
            .h(t.scaled(row.body()))
            // A card's own space is around the card.
            .when(row.group.is_none(), |d| d.mt(t.scaled(row.above)));
        // Behind the row's content, so hover and the keys' ring shift nothing. In a card it keeps
        // inside the border.
        let side = if row.group.is_some() { 6. } else { 3. };
        let drop = t.active;
        let wash = div()
            .absolute()
            .left(px(side))
            .right(px(side))
            .top(px(1.))
            .bottom(px(1.))
            .rounded(px(9.))
            .border_1()
            .border_color(if keyed && self.by_key {
                t.ring
            } else {
                gpui_kit::transparent_black()
            })
            .group_drag_over::<DraggedProject>("rail-row", move |s| s.bg(drop));
        let wash = match row.kind {
            Kind::Heading(_) => wash,
            _ => wash
                .when(open && keyed, |d| d.bg(t.hover))
                .group_hover("rail-row", |s| s.bg(t.hover)),
        };
        match &row.kind {
            Kind::Heading(section) => {
                let (words, into) = match section {
                    Section::Pinned => ("Pinned", Place::Pinned),
                    Section::Projects => ("Projects", Place::Loose),
                };
                base.child(wash)
                    // The pin, like the hairline below, gives way to the name as the list opens.
                    .when(*section == Section::Pinned && shown < 1., |d| {
                        d.child(
                            div()
                                .debug_selector(|| "rail-pin".into())
                                .absolute()
                                .left_0()
                                .top_0()
                                .h_full()
                                .w(t.scaled(CELL))
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(1. - shown)
                                .child(
                                    Icon::new(IconName::Pin)
                                        .size(t.scaled(11.))
                                        .text_color(t.subtle),
                                ),
                        )
                    })
                    // The hairline gives way to the name as the list opens, so neither pops.
                    .when(*section == Section::Projects && shown < 1., |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(10.))
                                .w(t.scaled(CELL) - px(20.))
                                .h(px(1.))
                                .opacity(1. - shown)
                                .bg(t.border),
                        )
                    })
                    .when(drawn, |d| {
                        d.child(
                            div()
                                .relative()
                                // Over the tiles' left edge.
                                .pl(t.scaled((CELL - 32.) / 2.))
                                .opacity(shown)
                                .text_size(t.scaled(11.))
                                .text_color(t.muted_foreground)
                                .child(words),
                        )
                    })
                    .on_drop(move |dragged: &DraggedProject, _, cx| {
                        let path = dragged.path.clone();
                        arrange(cx, |o, recent| o.drop_on(&path, DropOn::Into(into), recent));
                    })
                    .into_any_element()
            }
            Kind::Folder {
                id,
                name,
                open: unfolded,
                members,
            } => {
                let (id, unfolded) = (*id, *unfolded);
                let cell = if unfolded {
                    div()
                        .relative()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .w(t.scaled(CELL))
                        .child(
                            Icon::new(IconName::FolderOpen)
                                .size(t.scaled(11.))
                                .text_color(t.muted_foreground),
                        )
                } else {
                    let folder = div()
                        .flex()
                        .flex_wrap()
                        .content_center()
                        .justify_center()
                        .gap(px(2.))
                        .size(t.scaled(32.))
                        .rounded(px(9.))
                        .bg(t.elevated)
                        .border_1()
                        .border_color(t.border)
                        .children(
                            members
                                .iter()
                                .take(4)
                                .map(|p| project_tile(p, f32::from(t.scaled(12.)), cx)),
                        );
                    cell(folder.into_any_element(), members.contains(&self.main), &t)
                };
                let title = match self.naming.as_ref().filter(|n| n.0 == id) {
                    Some((_, input, _)) => div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).small())
                        .into_any_element(),
                    None => div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(if unfolded { 0.6875 } else { 0.78125 }))
                                .font_weight(t.semibold())
                                .when(unfolded, |d| d.text_color(t.foreground.opacity(0.9)))
                                .child(gitviber_ui::widgets::single_line(name)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(rems(0.6875))
                                .text_color(t.subtle)
                                .child(members.len().to_string()),
                        )
                        .into_any_element(),
                };
                let words = drawn.then(|| {
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .pr(px(10.))
                        .child(title)
                        .child(
                            Icon::new(if unfolded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(t.subtle),
                        )
                });
                let weak = cx.weak_entity();
                base.cursor_pointer()
                    .named(name.clone())
                    .child(wash)
                    .child(cell)
                    .children(words)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hot = Some(RowId::Folder(id));
                        this.by_key = false;
                        arrange(cx, |o, _| o.toggle_folder(id));
                        cx.notify();
                    }))
                    .on_drop(move |dragged: &DraggedProject, _, cx| {
                        let path = dragged.path.clone();
                        arrange(cx, |o, recent| {
                            o.drop_on(&path, DropOn::Into(Place::Folder(id)), recent)
                        });
                    })
                    .context_menu(move |menu, _, cx| {
                        let shown = cx.entity().downgrade();
                        let _ = weak.update(cx, |this, _| this.menu = Some(shown));
                        folder_menu(menu, id, unfolded, &weak)
                    })
                    .into_any_element()
            }
            Kind::Project { path, .. } => {
                let path = path.clone();
                // Unknown until it's looked at: taken as there, not flashed dimmed.
                let missing = info(&path, cx).is_some_and(|i| !i.exists);
                let current = path == self.main;
                let away = self.away.clone().filter(|_| current);
                let detail: SharedString = match &away {
                    _ if missing => {
                        format!("Not found · {}", home_relative(&path, self.home.as_deref()))
                    }
                    Some(a) => format!("In worktree {}", a.folder),
                    None => home_relative(&path, self.home.as_deref()),
                }
                .into();
                let tile = div().when(missing, |d| d.opacity(0.45)).child(project_tile(
                    &path,
                    f32::from(t.scaled(32.)),
                    cx,
                ));
                let words = drawn.then(|| {
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pr(px(10.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(rems(0.78125))
                                .font_weight(t.medium())
                                .when(missing, |d| d.text_color(t.muted_foreground))
                                .child(project_name(&path).to_string()),
                        )
                });
                let actions = open.then(|| row_actions(&path, missing, away.as_ref(), &t));
                let weak = cx.weak_entity();
                let (clicked, dropped_on, dragged, asked) =
                    (path.clone(), path.clone(), path.clone(), path.clone());
                let (main, menu_away) = (self.main.clone(), away);
                let left = path.clone();
                base.cursor_pointer()
                    .named(project_name(&path).to_string())
                    .child(wash)
                    .child(cell(tile.into_any_element(), current, &t))
                    .children(words)
                    .children(actions)
                    .when(open, |d| {
                        let (rail, row) = (cx.weak_entity(), path.clone());
                        d.tooltip(move |window, cx| {
                            let quiet = rail
                                .upgrade()
                                .is_some_and(|r| r.read(cx).quiet.as_ref() == Some(&row));
                            if quiet {
                                cx.new(|_| Empty).into()
                            } else {
                                gpui_kit::component::tooltip::Tooltip::new(detail.clone())
                                    .build(window, cx)
                            }
                        })
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, _| {
                        if !hovered && this.quiet.as_ref() == Some(&left) {
                            this.quiet = None;
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hot = Some(RowId::Project(clicked.clone()));
                        this.quiet = Some(clicked.clone());
                        this.by_key = false;
                        this.open_row(&clicked, cx);
                        cx.notify();
                    }))
                    .on_drag(DraggedProject { path: dragged }, |d, _, _, cx| {
                        cx.new(|_| d.clone())
                    })
                    .on_drop(move |dragged: &DraggedProject, _, cx| {
                        let (from, to) = (dragged.path.clone(), dropped_on.clone());
                        arrange(cx, |o, recent| {
                            o.keep_places(recent);
                            o.put_before(&from, &to);
                        });
                    })
                    .context_menu(move |menu, window, cx| {
                        let shown = cx.entity().downgrade();
                        let _ = weak.update(cx, |this, _| this.menu = Some(shown));
                        let namer = weak.clone();
                        let new_folder: super::NewFolder = Rc::new(move |path, window, cx| {
                            let _ = namer
                                .update(cx, |this, cx| this.new_folder(Some(path), window, cx));
                        });
                        super::project_menu(
                            menu,
                            &asked,
                            Some(&main),
                            menu_away.as_ref(),
                            Some(new_folder),
                            window,
                            cx,
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn list(&self, shown: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows(cx);
        let focused = self.focus.is_focused(window);
        let keyed = focused.then(|| self.hot_at(&rows)).flatten();
        let t = cx.app_theme().clone();
        let mut items: Vec<AnyElement> = Vec::new();
        // The lines of the folder's card being filled.
        let mut lines: Vec<AnyElement> = Vec::new();
        let mut first = 0;
        for (i, row) in rows.iter().enumerate() {
            let line = self.row(i, row, keyed == Some(i), shown, cx);
            let Some(last) = row.group else {
                items.push(line);
                continue;
            };
            if lines.is_empty() {
                first = i;
            }
            lines.push(line);
            if last {
                let lines = std::mem::take(&mut lines);
                items.push(card(lines, rows[first].above, row.foot(), &t));
            }
        }
        let weak = cx.weak_entity();
        div()
            .id("project-rail-list")
            .debug_selector(|| "project-rail-list".into())
            .key_context("ProjectList")
            .track_focus(&self.focus)
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .w_full()
            .on_action(cx.listener(Self::forget_row))
            .children(items)
            .child(
                // Below the last row: a right click there makes a folder.
                div()
                    .id("rail-rest")
                    .flex_1()
                    .min_h(px(8.))
                    .context_menu(move |menu, _, cx| {
                        let shown = cx.entity().downgrade();
                        let _ = weak.update(cx, |this, _| this.menu = Some(shown));
                        let weak = weak.clone();
                        menu.item(
                            PopupMenuItem::new("New Folder…")
                                .icon(IconName::FolderPlus)
                                .on_click(move |_, window, cx| {
                                    let _ = weak
                                        .update(cx, |this, cx| this.new_folder(None, window, cx));
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Open Project and Settings, at the bottom.
    fn footer(&self, drawn: bool, t: &AppTheme, cx: &App) -> AnyElement {
        let line = |button: Button, words: &'static str, action: Box<dyn gpui_kit::Action>| {
            let asked = action.boxed_clone();
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(t.scaled(32.))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .w(t.scaled(CELL))
                        .child(button.on_click(move |_, window, cx| {
                            window.dispatch_action(action.boxed_clone(), cx)
                        })),
                )
                .when(drawn, |d| {
                    d.child(
                        div()
                            .id(words)
                            .flex_1()
                            .cursor_pointer()
                            .text_size(rems(0.78125))
                            .text_color(t.muted_foreground)
                            .child(words)
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(asked.boxed_clone(), cx)
                            }),
                    )
                })
        };
        let button = |id: &'static str, icon: IconName| Button::new(id).ghost().small().icon(icon);
        let add = button("open-project-rail", IconName::Plus)
            .accessibility_label("Open project")
            .when(!drawn, |b| b.tooltip("Open project"));
        let settings = button("rail-settings", IconName::SlidersHorizontal)
            .accessibility_label("Settings")
            .when(!drawn, |b| {
                b.tooltip("Open Settings")
                    .tooltip_key_binding(command_kbd("workbench.openSettings", cx))
            });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .py_1()
            .child(line(
                add,
                "Open Project…",
                Box::new(gitviber_ui::actions::file::OpenRepo),
            ))
            .child(line(
                settings,
                "Settings",
                Box::new(workbench::OpenSettings),
            ))
            .into_any_element()
    }

    /// The open list, over what is right of the column, `shown` of the way in: from the column
    /// its edge moves out, and hidden it slides in from the window's edge. What's in it is laid
    /// out at its full width all along, and clipped, so no ellipsis crawls.
    fn overlay(&mut self, shown: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.app_theme().clone();
        let full = f32::from(t.scaled(OVERLAY));
        let (left, width) = if self.docked {
            let column = f32::from(t.scaled(WIDTH));
            (0., column + (full - column) * shown)
        } else {
            (full * (shown - 1.), full)
        };
        let list = self.list(shown, window, cx);
        let footer = self.footer(true, &t, cx);
        let body = div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            // Inside the border.
            .w(px(full - 1.))
            .child(
                div()
                    .pt_1()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
            .child(footer);
        let panel = div()
            .debug_selector(|| "project-rail-overlay".into())
            .absolute()
            .left(px(left))
            .top_0()
            .h_full()
            .w(px(width))
            .overflow_hidden()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.border)
            .shadow_lg()
            .occlude()
            .child(self.tracker(self.open, cx))
            .child(body);
        deferred(panel).with_priority(1).into_any_element()
    }
}

/// A popover, a menu or a dialog is up in this window: one floating thing at a time, as native
/// menus have it.
fn popup_up(window: &mut Window, cx: &mut App) -> bool {
    GlobalState::is_popup_up_in(window.window_handle().window_id(), cx)
        || window.has_active_dialog(cx)
}

/// How far down the list row `at`'s own line starts.
fn top_of(rows: &[Row], at: usize, t: &AppTheme) -> Pixels {
    let over: Pixels = rows[..at].iter().map(|r| t.scaled(r.height())).sum();
    over + t.scaled(rows[at].above)
}

/// An open folder's card, round its name and its projects: the split's look in the Sessions
/// list. Drawn as one frame behind the lines, which it doesn't move.
fn card(lines: Vec<AnyElement>, above: f32, foot: f32, t: &AppTheme) -> AnyElement {
    div()
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .w_full()
        .mt(t.scaled(above))
        .pb(t.scaled(foot))
        .child(
            div()
                .absolute()
                .left(px(4.))
                .right(px(4.))
                .top_0()
                .bottom_0()
                .rounded(px(9.))
                .border_1()
                .border_color(t.border_strong.opacity(0.65))
                .bg(t.foreground.opacity(0.018)),
        )
        .children(lines)
        .into_any_element()
}

/// A tile in the column's cell, marked when it's the open project.
fn cell(tile: AnyElement, current: bool, t: &AppTheme) -> gpui_kit::Div {
    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(t.scaled(CELL))
        .h_full()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(t.scaled(36.))
                .rounded(px(9.))
                .when(current, |d| {
                    d.bg(t.active).debug_selector(|| "rail-current".into())
                })
                .child(tile),
        )
        .when(current, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .w(px(3.))
                    .h(t.scaled(20.))
                    .rounded_full()
                    .bg(t.primary),
            )
        })
}

/// The open list's buttons on a pointed-at row, over its own end: New Terminal (or Locate…)
/// and the row's menu.
fn row_actions(path: &str, missing: bool, away: Option<&Away>, t: &AppTheme) -> gpui_kit::Div {
    let first = if missing {
        let path = path.to_string();
        Button::new("rail-locate")
            .ghost()
            .xsmall()
            .icon(IconName::FolderSearch)
            .tooltip("Locate…")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                super::locate(&path, cx)
            })
    } else {
        let dir = super::terminal_dir(path, away);
        Button::new("rail-terminal")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .tooltip("New Terminal Here")
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                super::terminal_in(&dir, window, cx)
            })
    };
    let more = Button::new("rail-more")
        .ghost()
        .xsmall()
        .icon(IconName::Ellipsis)
        .tooltip("More")
        .on_click(|e, window, cx| {
            cx.stop_propagation();
            // The row's own menu, opened left of the button.
            let mut at = e.position();
            at.x -= px(64.);
            gitviber_refs::ui::open_row_menu(
                gpui_kit::Bounds::new(at, Default::default()),
                window,
                cx,
            );
        });
    div()
        .absolute()
        .right(px(8.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(t.border)
        .bg(t.elevated)
        .occlude()
        .invisible()
        .group_hover("rail-row", |s| s.visible())
        .child(first)
        .child(more)
}

/// A folder row's right-click menu.
fn folder_menu(menu: PopupMenu, id: u64, open: bool, rail: &WeakEntity<ProjectRail>) -> PopupMenu {
    let (new, rename) = (rail.clone(), rail.clone());
    menu.item(
        PopupMenuItem::new(if open { "Collapse" } else { "Expand" })
            .on_click(move |_, _, cx| arrange(cx, |o, _| o.toggle_folder(id))),
    )
    .item(
        PopupMenuItem::new("Rename…")
            .icon(IconName::Pencil)
            .on_click(move |_, window, cx| {
                let _ = rename.update(cx, |this, cx| this.name_folder(id, window, cx));
            }),
    )
    .item(
        PopupMenuItem::new("New Folder…")
            .icon(IconName::FolderPlus)
            .on_click(move |_, window, cx| {
                let _ = new.update(cx, |this, cx| this.new_folder(None, window, cx));
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new("Delete Folder")
            .icon(IconName::Trash)
            .on_click(move |_, _, cx| arrange(cx, |o, _| o.delete_folder(id))),
    )
}

impl Render for ProjectRail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::refresh(false, cx);
        let root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key));
        // One reading of the clock: the list's place and whether it still moves have to agree, or
        // its last frame is never asked for.
        let now = cx.background_executor().now();
        let shown = self.progress(now, cx);
        if !cx.reduce_motion() && self.shown.moving(now) {
            window.request_animation_frame();
        }
        if self.open || shown > 0. {
            let overlay = self.overlay(shown, window, cx);
            return root.child(overlay);
        }
        let tracker = self.tracker(false, cx);
        if !self.docked {
            return root.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(px(EDGE))
                    .child(tracker),
            );
        }
        let t = cx.app_theme().clone();
        let list = self.list(0., window, cx);
        let footer = self.footer(false, &t, cx);
        root.child(tracker)
            .child(
                div()
                    .pt_1()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::popover::Popover;

    fn state(paths: &[&str]) -> UiState {
        let mut s = UiState::default();
        for p in paths {
            s.add_recent_project(p);
        }
        s
    }

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match &r.kind {
                Kind::Heading(Section::Pinned) => "Pinned".into(),
                Kind::Heading(Section::Projects) => "-".into(),
                Kind::Folder { name, open, .. } => {
                    format!("{}{name}", if *open { "v " } else { "> " })
                }
                Kind::Project { path, .. } => path.clone(),
            })
            .collect()
    }

    #[test]
    fn folders_show_between_the_pins_and_the_rest_folded_or_not() {
        let mut s = state(&["/a", "/b", "/c", "/d", "/e"]);
        let fun = s.project_org.new_folder("Fun");
        s.project_org.move_to("/c", Place::Folder(fun));
        s.project_org.move_to("/d", Place::Folder(fun));
        s.project_org.toggle_pin("/b");
        let got = rows(&s, |_| false);
        assert_eq!(
            names(&got),
            ["Pinned", "/b", "v Fun", "/c", "/d", "-", "/a", "/e"]
        );
        // The open folder's card ends at its last member.
        assert_eq!(got[2].group, Some(false));
        assert_eq!(got[4].group, Some(true));
        assert_eq!(got[5].group, None);

        s.project_org.toggle_folder(fun);
        let got = rows(&s, |_| false);
        assert_eq!(names(&got), ["Pinned", "/b", "> Fun", "-", "/a", "/e"]);
        // A closed one keeps its members for its tile.
        let Kind::Folder { members, .. } = &got[2].kind else {
            panic!("a folder")
        };
        assert_eq!(members, &["/c", "/d"]);
    }

    #[test]
    fn opening_a_project_moves_no_tile_and_a_new_one_goes_last() {
        let mut s = state(&["/a", "/b", "/c"]);
        s.add_recent_project("/c");
        assert_eq!(names(&rows(&s, |_| false)), ["/a", "/b", "/c"]);
        s.add_recent_project("/d");
        s.add_recent_project("/a");
        assert_eq!(names(&rows(&s, |_| false)), ["/a", "/b", "/c", "/d"]);
    }

    /// A new folder's name is all selected, so typing replaces it; Escape unmakes the folder.
    #[gpui_kit::test]
    fn a_new_folders_name_is_typed_over_and_escape_unmakes_it(cx: &mut gpui_kit::TestAppContext) {
        gitviber_ui::test_support::config_dir("rail-new-folder");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| *s = state(&["/a", "/b"]));
            arrange(cx, |o, _| o.toggle_pin("/b"));
        });
        let mut rail = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ProjectRail::new(window, cx));
            rail = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let rail = rail.unwrap();
        cx.run_until_parked();
        rail.update_in(cx, |r, window, cx| {
            r.new_folder(Some("/b".into()), window, cx)
        });
        cx.run_until_parked();
        cx.simulate_input("Fun");
        let typed = rail.read_with(cx, |r, cx| {
            r.naming.as_ref().map(|n| n.1.read(cx).value().to_string())
        });
        assert_eq!(typed.as_deref(), Some("Fun"));
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| {
            let org = &UiState::get(cx).project_org;
            assert!(org.folders.is_empty());
            assert_eq!(org.place_of("/b"), Place::Pinned);
        });
    }

    /// Two folders never touch: the space between their cards is the same as around one, and
    /// `top_of`, which the keys' scroll and row menu go by, says where each line is drawn.
    #[gpui_kit::test]
    fn folder_cards_stand_apart_and_top_of_says_where(cx: &mut gpui_kit::TestAppContext) {
        gitviber_ui::test_support::config_dir("rail-cards");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            let mut s = state(&["/a", "/b", "/c", "/d"]);
            let (one, two) = (
                s.project_org.new_folder("One"),
                s.project_org.new_folder("Two"),
            );
            s.project_org.move_to("/a", Place::Folder(one));
            s.project_org.move_to("/b", Place::Folder(two));
            s.project_org.toggle_pin("/c");
            UiState::update(cx, |u| *u = s);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ProjectRail::new(window, cx));
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let (got, at, t) = cx.update(|_, cx| {
            let got = rows(UiState::get(cx), |_| false);
            let t = cx.app_theme().clone();
            let at: Vec<Pixels> = (0..got.len()).map(|i| top_of(&got, i, &t)).collect();
            (got, at, t)
        });
        assert_eq!(
            names(&got),
            ["Pinned", "/c", "v One", "/a", "v Two", "/b", "-", "/d"]
        );
        let drawn: Vec<_> = (0..got.len())
            .map(|i| {
                let line: &'static str = Box::leak(format!("rail-line-{i}").into_boxed_str());
                cx.debug_bounds(line).expect("drawn")
            })
            .collect();
        for i in 1..got.len() {
            assert_eq!(drawn[i].top() - drawn[0].top(), at[i] - at[0], "line {i}");
        }
        // From a card's last line to what is next: its foot and the free space.
        let apart = t.scaled(CARD_FOOT + CARD_GAP);
        assert_eq!(drawn[4].top() - drawn[3].bottom(), apart, "card to card");
        assert_eq!(drawn[6].top() - drawn[5].bottom(), apart, "card to heading");
        assert_eq!(
            drawn[2].top() - drawn[1].bottom(),
            t.scaled(CARD_GAP),
            "row to card"
        );
    }

    /// A window with the rail and a popover of its own beside it, as the Sessions list has.
    struct Beside {
        rail: Entity<ProjectRail>,
        popover: bool,
    }

    impl Render for Beside {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.rail.update(cx, |r, cx| {
                r.sync("/a".into(), None, true, window, cx);
            });
            div()
                .size_full()
                .flex()
                .child(div().w(px(WIDTH)).h_full().child(self.rail.clone()))
                .child(
                    Popover::new("beside")
                        .trigger(Button::new("beside-trigger").label("New in…"))
                        .open(self.popover)
                        .content(|_, _, _| div().child("a list of its own")),
                )
        }
    }

    /// One floating thing at a time: under a popover or a dialog the rail opens nothing, and
    /// one that comes up sends the open list away.
    #[gpui_kit::test]
    fn the_list_and_a_popup_are_never_up_together(cx: &mut gpui_kit::TestAppContext) {
        gitviber_ui::test_support::config_dir("rail-popup");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| *s = state(&["/a", "/b"]));
        });
        let mut host = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let rail = cx.new(|cx| ProjectRail::new(window, cx));
            let view = cx.new(|_| Beside {
                rail,
                popover: false,
            });
            host = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let host = host.unwrap();
        let rail = host.read_with(cx, |h, _| h.rail.clone());
        cx.run_until_parked();

        let popover = |up: bool, cx: &mut gpui_kit::VisualTestContext| {
            host.update(cx, |h, cx| {
                h.popover = up;
                cx.notify();
            });
            cx.run_until_parked();
        };
        let wait = |ms: u64, cx: &mut gpui_kit::VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        // One movement over the column, a little further down each time.
        let mut y = 100.;
        let mut point_at = |x: f32, cx: &mut gpui_kit::VisualTestContext| {
            y += 1.;
            cx.simulate_mouse_move(point(px(x), px(y)), None, Default::default());
            cx.run_until_parked();
        };
        let open = |cx: &mut gpui_kit::VisualTestContext| rail.read_with(cx, |r, _| r.open);

        popover(true, cx);
        point_at(20., cx);
        wait(300, cx);
        assert!(!open(cx), "under a popover");
        popover(false, cx);
        wait(300, cx);
        assert!(!open(cx), "not without the pointer moving");
        point_at(20., cx);
        wait(150, cx);
        assert!(open(cx), "the next movement");

        popover(true, cx);
        assert!(!open(cx), "a popover came up over it");
        wait(300, cx);
        popover(false, cx);
        point_at(20., cx);
        wait(150, cx);
        assert!(open(cx));

        // The rail's own row menu keeps it open, and so does a press on the list that closes it.
        let menu_up = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| GlobalState::is_popup_menu_open(cx))
        };
        wait(300, cx);
        // Over its tile: the popover's last frames may still cover the names.
        let row = point(
            px(20.),
            cx.debug_bounds("rail-line-1").expect("a row").center().y,
        );
        cx.simulate_mouse_move(row, None, Default::default());
        cx.simulate_mouse_down(row, gpui_kit::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(row, gpui_kit::MouseButton::Right, Default::default());
        cx.run_until_parked();
        host.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(menu_up(cx), "a menu to speak of");
        assert!(open(cx), "its own menu");
        let elsewhere = point(px(20.), px(700.));
        cx.simulate_click(elsewhere, Default::default());
        cx.run_until_parked();
        host.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(!menu_up(cx));
        assert!(open(cx), "its own menu, closed");

        // One that comes up while the list is still waiting.
        point_at(600., cx);
        wait(300, cx);
        wait(300, cx);
        assert!(!open(cx));
        point_at(20., cx);
        wait(60, cx);
        popover(true, cx);
        wait(100, cx);
        assert!(!open(cx), "the wait looks again");
        popover(false, cx);
        point_at(20., cx);
        wait(150, cx);
        assert!(open(cx));

        cx.update(|window, cx| window.open_dialog(cx, |dialog, _, _| dialog));
        cx.run_until_parked();
        assert!(!open(cx), "a dialog came up over it");
        point_at(20., cx);
        wait(300, cx);
        assert!(!open(cx), "under a dialog");
        cx.update(|window, cx| window.close_all_dialogs(cx));
        cx.run_until_parked();
        point_at(20., cx);
        wait(150, cx);
        assert!(open(cx));
    }

    #[gpui_kit::test]
    fn a_popup_in_another_window_leaves_the_list_alone(cx: &mut gpui_kit::TestAppContext) {
        gitviber_ui::test_support::config_dir("rail-popup-window");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            UiState::update(cx, |s| *s = state(&["/a", "/b"]));
        });
        let make = |cx: &mut gpui_kit::TestAppContext, popover: bool| {
            let mut host = None;
            let window = cx.add_window(|window, cx| {
                let rail = cx.new(|cx| ProjectRail::new(window, cx));
                let view = cx.new(|_| Beside { rail, popover });
                host = Some(view.clone());
                gpui_kit::base::Root::new(view, window, cx)
            });
            (gpui_kit::AnyWindowHandle::from(window), host.unwrap())
        };
        let (_other, _) = make(cx, true);
        let (here, host) = make(cx, false);
        let rail = host.read_with(cx, |h, _| h.rail.clone());
        let mut cx = gpui_kit::VisualTestContext::from_window(here, cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_mouse_move(point(px(20.), px(100.)), None, Default::default());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert!(rail.read_with(&cx, |r, _| r.open));
    }

    #[test]
    fn a_gone_folder_sinks_within_its_own_part() {
        let mut s = state(&["/a", "/b", "/c", "/d"]);
        let fun = s.project_org.new_folder("Fun");
        s.project_org.move_to("/c", Place::Folder(fun));
        s.project_org.move_to("/d", Place::Folder(fun));
        let got = rows(&s, |p| p == "/a" || p == "/c");
        assert_eq!(names(&got), ["v Fun", "/d", "/c", "-", "/b", "/a"]);
    }
}
