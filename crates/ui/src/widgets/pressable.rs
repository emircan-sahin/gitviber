//! A clickable div that Tab reaches, as the old app's buttons were.

use gpui_kit::{App, BoxShadow, Div, Hsla, InteractiveElement as _, MouseButton, Stateful};
use gpui_kit::{Styled as _, point, px};

use crate::ActiveAppTheme;

pub trait Pressable {
    /// A tab stop: ↵ and Space click it (GPUI's keyboard click), under the pointing hand. A
    /// pointer press leaves focus where it was, as WebKit's buttons did; keys that put focus here
    /// ring it.
    fn pressable(self, cx: &App) -> Self;
}

impl Pressable for Stateful<Div> {
    fn pressable(self, cx: &App) -> Self {
        let ring = focus_ring(cx.app_theme().ring);
        self.tab_index(0)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .focus_visible(move |s| s.shadow(ring))
    }
}

/// The keys' ring, drawn inside the control: nothing moves, and no list cuts it off.
pub fn focus_ring(color: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.5),
        inset: true,
    }]
}
