//! A right-click menu opened from a picker reaches past the picker's popover. A press in it is not
//! a press outside, so the row runs what was picked; real mouse events in a window drawn as the
//! app's top bar is.

use std::rc::Rc;

use gitviber_core::git;
use gitviber_ui::projects::Place;
use gitviber_ui::workspace::PanelContext;
use gitviber_ui::{Project, UiState};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Pixels, Point, Render, Styled as _, TestAppContext, VisualTestContext,
    WeakEntity, Window, div, point, px,
};

use crate::RepoState;
use crate::project_picker::project_chip;
use crate::worktrees::worktree_chip;

type Chip = fn(&PanelContext, &mut Window, &mut App) -> Option<AnyElement>;

struct Host {
    project: Entity<Project>,
    chip: Chip,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ctx = PanelContext {
            workspace: WeakEntity::new_invalid(),
            project: Some(self.project.clone()),
        };
        div()
            .size_full()
            .flex()
            .items_start()
            .children((self.chip)(&ctx, window, cx))
    }
}

/// A window holding `chip`, its popover still closed, and the project it is for.
fn window_with<'a>(
    name: &str,
    chip: Chip,
    cx: &'a mut TestAppContext,
) -> (Entity<Project>, &'a mut VisualTestContext) {
    let dir = gitviber_ui::test_support::config_dir(name);
    cx.update(|cx| {
        gitviber_ui::init(cx);
        gitviber_ui::install_core(cx);
    });
    let project = cx.update(|cx| cx.new(|cx| Project::new(dir.clone(), cx)));
    let host = project.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let host = cx.new(|_| Host {
            project: host,
            chip,
        });
        gpui_kit::base::Root::new(host, window, cx)
    });
    settle(cx);
    (project, cx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn't drawn"))
}

fn drawn(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    settle(cx);
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

fn right_click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    settle(cx);
}

/// The middle of the menu row at `selector`, which must lie past the popover around `picker`
/// (its surface pads the picker by less than this).
fn past_the_popover(
    selector: &'static str,
    picker: &'static str,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    let at = bounds(selector, cx).center();
    let popover = bounds(picker, cx).dilate(px(20.));
    assert!(
        !popover.contains(&at),
        "{selector} at {at:?} must be outside the popover {popover:?}"
    );
    at
}

/// A press far from every popup.
const AWAY: Point<Pixels> = point(px(1500.), px(900.));

fn worktree(path: &str, branch: &str, main: bool) -> git::Worktree {
    git::Worktree {
        path: path.into(),
        head: Some("abc1234".into()),
        branch: Some(branch.into()),
        detached: false,
        bare: false,
        locked: false,
        lock_reason: None,
        in_use: false,
        prunable: false,
        current: main,
        main,
    }
}

/// The worktree chip's popover open over two worktrees.
fn worktrees<'a>(name: &str, cx: &'a mut TestAppContext) -> &'a mut VisualTestContext {
    let (project, cx) = window_with(name, worktree_chip, cx);
    let state = cx.update(|_, cx| RepoState::get(&project, cx));
    state.update(cx, |s, cx| {
        s.worktrees = Rc::new(vec![
            worktree("/w/app", "main", true),
            worktree("/w/app-fix", "fix", false),
        ]);
        cx.notify();
    });
    settle(cx);
    click(point(px(20.), px(10.)), cx);
    assert!(drawn("worktree-row-1", cx), "the chip opens its list");
    cx
}

/// The menu of the linked worktree's row, opened by a right-click near the row's bottom.
fn row_menu(cx: &mut VisualTestContext) {
    let row = bounds("worktree-row-1", cx);
    right_click(point(row.origin.x + px(40.), row.bottom() - px(3.)), cx);
    assert!(drawn("menu-item-Copy path", cx), "the row's menu opens");
}

#[gpui_kit::test]
fn a_worktree_menu_item_past_the_popover_runs(cx: &mut TestAppContext) {
    let cx = worktrees("refs-popover-worktree", cx);
    row_menu(cx);
    let at = past_the_popover("menu-item-Copy path", "worktree-picker", cx);
    click(at, cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("/w/app-fix"));
    assert!(!drawn("menu-item-Copy path", cx), "the menu closes");
    assert!(!drawn("worktree-row-1", cx), "picking closes the list");
}

#[gpui_kit::test]
fn a_press_outside_the_popover_and_its_menu_closes_both(cx: &mut TestAppContext) {
    let cx = worktrees("refs-popover-outside", cx);
    row_menu(cx);
    click(AWAY, cx);
    assert!(!drawn("menu-item-Copy path", cx));
    assert!(!drawn("worktree-row-1", cx));
}

#[gpui_kit::test]
fn escape_closes_the_menu_and_then_the_popover(cx: &mut TestAppContext) {
    let cx = worktrees("refs-popover-escape", cx);
    row_menu(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!drawn("menu-item-Copy path", cx));
    assert!(
        drawn("worktree-row-1", cx),
        "the first Escape is the menu's"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!drawn("worktree-row-1", cx));
}

#[gpui_kit::test]
fn a_project_submenu_past_the_popover_files_the_project(cx: &mut TestAppContext) {
    let (_, cx) = window_with("refs-popover-project", project_chip, cx);
    let folder = cx.update(|_, cx| {
        let mut folder = 0;
        UiState::update(cx, |s| {
            s.add_recent_project("/w/other");
            folder = s.project_org.new_folder("Work");
        });
        folder
    });
    click(point(px(20.), px(10.)), cx);
    let row = bounds("project-row-/w/other", cx);
    right_click(point(row.right() - px(6.), row.bottom() - px(3.)), cx);
    let at = past_the_popover("menu-item-Move to Folder", "project-picker", cx);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    settle(cx);
    let at = past_the_popover("menu-item-Work", "project-picker", cx);
    click(at, cx);
    let place = cx.update(|_, cx| UiState::get(cx).project_org.place_of("/w/other"));
    assert_eq!(place, Place::Folder(folder));
    assert!(!drawn("menu-item-Work", cx), "the menus close");
    assert!(
        drawn("project-row-/w/other", cx),
        "filing a project keeps the list open"
    );
    click(AWAY, cx);
    assert!(!drawn("project-row-/w/other", cx));
}

#[gpui_kit::test]
fn a_press_outside_the_popover_and_its_dropdown_closes_both(cx: &mut TestAppContext) {
    let (_, cx) = window_with("refs-popover-dropdown", project_chip, cx);
    click(point(px(20.), px(10.)), cx);
    let sort = bounds("project-sort", cx).center();
    click(sort, cx);
    let item = bounds("menu-item-Last Opened", cx).center();
    click(item, cx);
    assert!(
        !drawn("menu-item-Last Opened", cx),
        "picking closes the menu"
    );
    assert!(drawn("project-picker", cx), "and leaves the list open");
    click(sort, cx);
    assert!(drawn("menu-item-Last Opened", cx));
    click(AWAY, cx);
    assert!(!drawn("menu-item-Last Opened", cx));
    assert!(!drawn("project-picker", cx));
}

/// A button's tooltip still waiting to show doesn't after a right press, which opens menus.
#[gpui_kit::test]
fn a_right_press_drops_a_buttons_pending_tooltip(cx: &mut TestAppContext) {
    let (_, cx) = window_with("refs-popover-tooltip", project_chip, cx);
    click(point(px(20.), px(10.)), cx);
    let sort = bounds("project-sort", cx).center();
    let hover_then = |press: bool, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(AWAY, None, Modifiers::default());
        settle(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle(cx);
        cx.simulate_mouse_move(sort, None, Modifiers::default());
        settle(cx);
        if press {
            right_click(sort, cx);
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle(cx);
    };
    hover_then(false, cx);
    assert!(drawn("tooltip", cx), "hovering shows it");
    hover_then(true, cx);
    assert!(!drawn("tooltip", cx));
}
