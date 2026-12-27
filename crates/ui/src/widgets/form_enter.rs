//! Enter in a dialog that holds a form. The dialog binds Enter to Confirm, which by default
//! closes it before the field's `PressEnter` reaches the form, so nothing happens.

use gpui_kit::{App, ClickEvent, Window};

/// A form dialog's `on_ok`: refused and passed on, Enter is the form's own. The field submits
/// (an empty or invalid one stays open), or the focused button is pressed. Not for a question
/// about something that can't be undone, which keeps its default.
pub fn form_enter(_: &ClickEvent, _: &mut Window, cx: &mut App) -> bool {
    cx.propagate();
    false
}
