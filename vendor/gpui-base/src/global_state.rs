#[cfg(not(target_family = "wasm"))]
use std::time::Instant;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
#[cfg(target_family = "wasm")]
use web_time::Instant;

use gpui::{App, Entity, Global, OwnedMenu, WindowId};

use crate::text::TextViewState;

/// Holds the deferred interaction context open for as long as it is alive.
///
/// Handed out by [`GlobalState::register_deferred_popover`]; drop it to close
/// the context again. The registry only ever weighs the token's liveness, its
/// place among the others and whether it is a popup menu's.
pub struct DeferredPopover(Rc<bool>);

/// Application-wide state shared by Base behaviors.
pub struct GlobalState {
    app_menus: Vec<OwnedMenu>,
    deferred_popovers: Vec<Weak<bool>>,
    /// The window each of them is in.
    popup_windows: Vec<(Weak<bool>, Option<WindowId>)>,
    suppress_text_selection: bool,
    /// The text views being prepainted or painted, innermost last. Kept
    /// apart from what views read of this global: pushing and popping as
    /// they draw is not a change of it.
    text_view_state_stack: RefCell<Vec<Entity<TextViewState>>>,
    /// The order the next selectable text painted this frame takes, which
    /// changes as text paints without changing this global.
    selection_document_order: Cell<u64>,
    /// When a finger last went down. A tap reaches controls as a mouse press;
    /// this is how they tell it from one.
    last_touch: Option<Instant>,
}

impl Global for GlobalState {}

impl GlobalState {
    fn new() -> Self {
        Self {
            app_menus: Vec::new(),
            deferred_popovers: Vec::new(),
            popup_windows: Vec::new(),
            suppress_text_selection: false,
            text_view_state_stack: RefCell::new(Vec::new()),
            selection_document_order: Cell::new(1),
            last_touch: None,
        }
    }

    /// Records that a finger went down. Called from the touch drag GPUI
    /// offers on every touch, before it becomes a tap, a long press or a pan.
    pub fn note_touch(cx: &mut App) {
        Self::init(cx);
        Self::global_mut(cx).last_touch = Some(Instant::now());
    }

    /// Whether the press being handled came from a finger: a touch went
    /// down recently enough that the mouse events of a tap are still
    /// arriving. A double tap takes up to twice the tap interval.
    pub fn is_touch_press(cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|state| state.last_touch)
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(1))
    }

    /// Ensures that the Base global exists.
    #[doc(hidden)]
    pub fn init(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::new());
        }
    }

    /// Suppresses window-level text selection for the current mouse down.
    ///
    /// Controls that own a press or drag interaction use this so the same
    /// pointer event does not also start application text selection.
    pub fn suppress_text_selection(cx: &mut App) {
        Self::global_mut(cx).suppress_text_selection = true;
    }

    /// Clears the current mouse-down text-selection suppression.
    #[doc(hidden)]
    pub fn reset_text_selection_suppression(cx: &mut App) {
        Self::global_mut(cx).suppress_text_selection = false;
    }

    /// Returns whether the current mouse down suppresses text selection.
    #[doc(hidden)]
    pub fn is_text_selection_suppressed(cx: &App) -> bool {
        Self::global(cx).suppress_text_selection
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn global_mut(cx: &mut App) -> &mut Self {
        cx.global_mut::<Self>()
    }

    pub(crate) fn text_view_state(&self) -> Option<Entity<TextViewState>> {
        self.text_view_state_stack.borrow().last().cloned()
    }

    pub(crate) fn push_text_view_state(&self, state: Entity<TextViewState>) {
        self.text_view_state_stack.borrow_mut().push(state);
    }

    pub(crate) fn pop_text_view_state(&self) {
        self.text_view_state_stack.borrow_mut().pop();
    }

    #[doc(hidden)]
    pub fn begin_selection_frame(&self) {
        self.selection_document_order.set(1);
    }

    pub(crate) fn next_selection_document_order(&self) -> u64 {
        let order = self.selection_document_order.get();
        self.selection_document_order.set(order.wrapping_add(1));
        order
    }

    /// Returns the application menus.
    pub fn app_menus(&self) -> &[OwnedMenu] {
        &self.app_menus
    }

    /// Replaces the application menus.
    pub fn set_app_menus(&mut self, menus: Vec<OwnedMenu>) {
        self.app_menus = menus;
    }

    /// Returns whether any deferred popup currently owns an open interaction
    /// context. Popup menus don't count: a text input steps aside for popups
    /// around it, not for a menu that is about to close.
    pub fn is_in_deferred_context(cx: &App) -> bool {
        Self::global(cx)
            .deferred_popovers
            .iter()
            .any(|popover| popover.upgrade().is_some_and(|menu| !*menu))
    }

    /// Whether a popup menu (context menu, dropdown or submenu) is on screen.
    pub fn is_popup_menu_open(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|state| {
            state
                .deferred_popovers
                .iter()
                .any(|popover| popover.upgrade().is_some_and(|menu| *menu))
        })
    }

    /// Whether a popover, select or menu is up in `window`.
    pub fn is_popup_up_in(window: WindowId, cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|state| {
            state.popup_windows.iter().any(|(popup, at)| {
                popup.strong_count() > 0 && at.is_none_or(|at| at == window)
            })
        })
    }

    /// Says which window `popup` is in, where its owner knows better than the one in front
    /// when it was registered.
    pub fn place_popup(popup: &DeferredPopover, window: WindowId, cx: &mut App) {
        let token = Rc::downgrade(&popup.0);
        for (other, at) in &mut Self::global_mut(cx).popup_windows {
            if other.ptr_eq(&token) {
                *at = Some(window);
            }
        }
    }

    /// The popups and menus opened after `popover` that are still open, which
    /// is how those opened from inside it appear here.
    pub(crate) fn deferred_popovers_after(popover: &DeferredPopover, cx: &App) -> Vec<Weak<bool>> {
        let token = Rc::downgrade(&popover.0);
        Self::global(cx)
            .deferred_popovers
            .iter()
            .skip_while(|other| !other.ptr_eq(&token))
            .skip(1)
            .filter(|other| other.strong_count() > 0)
            .cloned()
            .collect()
    }

    /// Registers an open deferred popup, which stays registered for as long as
    /// the returned token is held.
    ///
    /// A token rather than an identifier, because popup state is routinely
    /// dropped without ever being closed: state that stops being rendered — a
    /// popover scrolled out of a virtual list, a panel closed while its menu is
    /// open — is collected at the end of the frame, with no chance to
    /// deregister. A registration that outlived its popup would leave the
    /// application believing a popup is open forever, and everything that
    /// steps aside for open popups (the native context menu of a text input,
    /// say) would stay disabled for the rest of the session.
    pub fn register_deferred_popover(cx: &mut App) -> DeferredPopover {
        Self::register(false, cx)
    }

    /// Registers a popup menu while it is on screen, so that a popover it was
    /// opened from knows a press in it is not a press outside.
    pub fn register_popup_menu(cx: &mut App) -> DeferredPopover {
        Self::init(cx);
        Self::register(true, cx)
    }

    fn register(menu: bool, cx: &mut App) -> DeferredPopover {
        let token = Rc::new(menu);
        // A popup is opened by the person in front of its window.
        let window = cx.active_window().map(|w| w.window_id());
        let state = Self::global_mut(cx);
        state
            .deferred_popovers
            .retain(|popover| popover.strong_count() > 0);
        state.deferred_popovers.push(Rc::downgrade(&token));
        state.popup_windows.retain(|(popup, _)| popup.strong_count() > 0);
        state.popup_windows.push((Rc::downgrade(&token), window));
        DeferredPopover(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn initialization_is_idempotent_and_suppression_can_be_reset(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            GlobalState::init(cx);
            GlobalState::suppress_text_selection(cx);
            GlobalState::init(cx);
            assert!(GlobalState::is_text_selection_suppressed(cx));

            GlobalState::reset_text_selection_suppression(cx);
            assert!(!GlobalState::is_text_selection_suppressed(cx));

            assert!(!GlobalState::is_in_deferred_context(cx));
            let popover = GlobalState::register_deferred_popover(cx);
            assert!(GlobalState::is_in_deferred_context(cx));
            drop(popover);
            assert!(!GlobalState::is_in_deferred_context(cx));
        });
    }

    /// Popup state is routinely dropped without being closed first, and a
    /// registration that survived it would disable everything that steps aside
    /// for an open popup, permanently.
    #[gpui::test]
    fn a_dropped_registration_closes_the_deferred_context(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            GlobalState::init(cx);

            let outer = GlobalState::register_deferred_popover(cx);
            {
                let _inner = GlobalState::register_deferred_popover(cx);
                assert!(GlobalState::is_in_deferred_context(cx));
            }
            assert!(GlobalState::is_in_deferred_context(cx));

            drop(outer);
            assert!(!GlobalState::is_in_deferred_context(cx));

            // Registering again must not resurrect the collected ones.
            let popover = GlobalState::register_deferred_popover(cx);
            assert_eq!(GlobalState::global(cx).deferred_popovers.len(), 1);
            drop(popover);
            assert!(!GlobalState::is_in_deferred_context(cx));
        });
    }
}
