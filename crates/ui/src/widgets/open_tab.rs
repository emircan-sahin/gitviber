//! Keeps a tab strip's open tab whole. GPUI's `scroll_to_item` goes by the strip's width of the
//! frame before and does nothing on a strip's first frame, so a restored strip, a narrowed panel
//! and a tab grown by a split left the open tab cut. This looks once the strip is laid out.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    App, ElementId, IntoElement, Pixels, ScrollHandle, Styled as _, Window, canvas, point, px,
};

/// The open tab as last drawn; the view that draws the strip keeps it.
#[derive(Clone, Default)]
pub struct OpenTab(Rc<RefCell<Option<Drawn>>>);

impl OpenTab {
    /// The open tab was picked again: the next draw brings it back into sight.
    pub fn show_again(&self) {
        self.0.borrow_mut().take();
    }
}

struct Drawn {
    tab: ElementId,
    /// From the strip's start, unscrolled.
    left: Pixels,
    width: Pixels,
    strip: Pixels,
    whole: bool,
}

/// The strip's last child, or a sibling drawn after it. `open`: the open tab's place among the
/// strip's children and its id. The strip scrolls to it when it's another tab, when it or the
/// strip changed width, and when the tabs before it pushed it out of sight; a strip scrolled by
/// hand otherwise stays.
pub fn keep_open_tab_whole(
    scroll: &ScrollHandle,
    state: &OpenTab,
    open: Option<(usize, ElementId)>,
) -> impl IntoElement {
    let (scroll, state) = (scroll.clone(), state.clone());
    canvas(
        move |_, window: &mut Window, cx: &mut App| {
            let Some((at, tab)) = open else { return };
            let Some(item) = scroll.bounds_for_item(at) else {
                return;
            };
            let view = scroll.bounds();
            let (left, width, strip) =
                (item.left() - view.left(), item.size.width, view.size.width);
            let near = |a: Pixels, b: Pixels| (a - b).abs() < px(0.5);
            let (due, resized) = match state.0.borrow().as_ref() {
                None => (true, true),
                Some(was) => {
                    let resized = !near(was.strip, strip);
                    let due = resized
                        || was.tab != tab
                        || !near(was.width, width)
                        || (!near(was.left, left) && was.whole);
                    (due, resized)
                }
            };
            let mut offset = scroll.offset();
            if due {
                // The right end in sight, then the left: a tab wider than the strip shows from
                // its start.
                let x = offset.x.min(strip - left - width).max(-left);
                // A strip of a new width is drawn again, for tabs that size themselves by it.
                if x != offset.x || resized {
                    offset.x = x;
                    scroll.set_offset(point(x, offset.y));
                    let view = window.current_view();
                    window.defer(cx, move |_, cx| cx.notify(view));
                }
            }
            let whole = left + offset.x > px(-0.5) && left + width + offset.x < strip + px(0.5);
            *state.0.borrow_mut() = Some(Drawn {
                tab,
                left,
                width,
                strip,
                whole,
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_0()
}
