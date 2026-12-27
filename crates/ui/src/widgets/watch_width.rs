//! How wide a view is drawn, for the ones that change shape in a narrow sidebar.

use gpui_kit::{App, Context, IntoElement, Pixels, Styled as _, WeakEntity, Window, canvas, px};

/// A zero-height line across its parent's top. When the parent's width differs from what
/// `known` last heard, `tell` gets it after this frame: a change made while drawing draws
/// nothing again.
pub fn watch_width<V: 'static>(
    view: WeakEntity<V>,
    known: Pixels,
    tell: fn(&mut V, Pixels, &mut Context<V>),
) -> impl IntoElement {
    canvas(
        move |bounds, window: &mut Window, cx: &mut App| {
            let width = bounds.size.width;
            if width != known {
                window.defer(cx, move |_, cx| {
                    let _ = view.update(cx, |v, cx| {
                        tell(v, width, cx);
                        cx.notify();
                    });
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .w_full()
    .h(px(0.))
}

/// [`watch_width`] for the height: a zero-width line down its parent's left side.
pub fn watch_height<V: 'static>(
    view: WeakEntity<V>,
    known: Pixels,
    tell: fn(&mut V, Pixels, &mut Context<V>),
) -> impl IntoElement {
    canvas(
        move |bounds, window: &mut Window, cx: &mut App| {
            let height = bounds.size.height;
            if height != known {
                window.defer(cx, move |_, cx| {
                    let _ = view.update(cx, |v, cx| {
                        tell(v, height, cx);
                        cx.notify();
                    });
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .h_full()
    .w(px(0.))
}
