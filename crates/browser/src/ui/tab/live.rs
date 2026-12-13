//! A page the tab draws itself (Linux): its newest frame shown over the page area, and the
//! pointer and wheel the area gets handed to the page. A key goes to the page from `page_key`,
//! which leaves the app its shortcuts as on macOS. Elsewhere the page is a native view and these
//! do nothing.

#[cfg(target_os = "linux")]
pub(super) use imp::{key_to_page, LivePage};

#[cfg(not(target_os = "linux"))]
mod stub {
    use super::super::BrowserTab;
    use gpui::{AnyElement, App, Context, Div, Stateful, Window};

    impl BrowserTab {
        pub(in super::super) fn watch_frames(&mut self, _: &mut Window, _: &mut Context<Self>) {}
        pub(in super::super) fn rebind_live(&mut self, _: &mut Window, _: &mut Context<Self>) {}
        pub(in super::super) fn drop_live(&mut self, _: &mut App) {}
        pub(in super::super) fn live_inspector(
            &self,
            _: &gitviber_ui::theme::AppTheme,
            _: &mut Context<Self>,
        ) -> Option<AnyElement> {
            None
        }
        pub(in super::super) fn live_frame(&self) -> Option<AnyElement> {
            None
        }
        pub(in super::super) fn live_menu(
            &self,
            _: &gitviber_ui::theme::AppTheme,
            _: &mut Context<Self>,
        ) -> Option<AnyElement> {
            None
        }
        pub(in super::super) fn page_input(
            &self,
            area: Stateful<Div>,
            _: &mut Context<Self>,
        ) -> Stateful<Div> {
            area
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::super::{drop_picture, BrowserTab};
    use crate::linux::{self, engine::Input, wpe, Answer, Ask, Cursor, Item};
    use futures::channel::mpsc::TryRecvError;
    use futures::StreamExt as _;
    use gitviber_ui::theme::AppTheme;
    use gpui::{
        canvas, div, img, prelude::FluentBuilder as _, px, relative, AnyElement, App, Bounds,
        ClipboardItem, Context, CursorStyle, Div, FocusHandle, FontWeight, InteractiveElement as _,
        IntoElement, KeyUpEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, ParentElement as _, PathPromptOptions, Pixels, PromptLevel, RenderImage,
        ScrollDelta, ScrollWheelEvent, Stateful, StatefulInteractiveElement as _, Styled as _,
        Task, Window,
    };
    use gpui_kit::assets::IconName;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::{Icon, Sizable as _};
    use std::sync::Arc;

    #[derive(Default)]
    pub struct LivePage {
        image: Option<Arc<RenderImage>>,
        /// The window's scale when the frame came: its pixels over that are its size in points.
        scale: f32,
        cursor: Cursor,
        /// The page's question now on show, by its number.
        asked: Option<u64>,
        /// A `<select>`'s list, drawn over the page.
        menu: Option<Menu>,
        /// The page's Web Inspector, drawn under it while open.
        inspector: Option<Inspector>,
        _frames: Option<Task<()>>,
    }

    /// An inspector is a page of its own (linux/mod.rs `inspector`), with no address or tools.
    struct Inspector {
        id: String,
        image: Option<Arc<RenderImage>>,
        scale: f32,
        cursor: Cursor,
        focus: FocusHandle,
        _frames: Option<Task<()>>,
    }

    struct Menu {
        n: u64,
        items: Vec<Item>,
        at: (i32, i32, i32, i32),
    }

    impl BrowserTab {
        /// Takes the page's frames from now on, each as it comes.
        pub(in super::super) fn watch_frames(
            &mut self,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            let Some(mut rx) = linux::frames(&self.saved.id) else {
                return;
            };
            self.live._frames = Some(cx.spawn_in(window, async move |this, cx| {
                while rx.next().await.is_some() {
                    // Coalesce bursts of queued wakeups (frame + cursor + ask) into one update.
                    let mut closed = false;
                    loop {
                        match rx.try_recv() {
                            Ok(()) => {}
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Closed) => {
                                closed = true;
                                break;
                            }
                        }
                    }
                    let taken = this.update_in(cx, |this, window, cx| this.take_live(window, cx));
                    if taken.is_err() || closed {
                        break;
                    }
                }
            }));
        }

        /// Re-binds the page's and Web Inspector's frame tasks to `window` when the live tab moves
        /// between windows (Pop-Out / Dock-Back), so prompts, scale, and frames follow the new
        /// window and never die when the old window closes.
        pub(in super::super) fn rebind_live(
            &mut self,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            if self.made.is_some() {
                self.watch_frames(window, cx);
            }
            if let Some(id) = self.live.inspector.as_ref().map(|i| i.id.clone()) {
                let frames = Self::spawn_inspector_frames(&id, window, cx);
                if let Some(inspector) = self.live.inspector.as_mut() {
                    inspector._frames = frames;
                }
            }
        }

        fn spawn_inspector_frames(
            id: &str,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> Option<Task<()>> {
            linux::frames(id).map(|mut rx| {
                cx.spawn_in(window, async move |this, cx| {
                    while rx.next().await.is_some() {
                        let mut closed = false;
                        loop {
                            match rx.try_recv() {
                                Ok(()) => {}
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Closed) => {
                                    closed = true;
                                    break;
                                }
                            }
                        }
                        let taken = this.update_in(cx, |this, window, cx| {
                            this.take_inspector_frame(window, cx)
                        });
                        if taken.is_err() || closed {
                            break;
                        }
                    }
                })
            })
        }

        fn take_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            self.take_ask(window, cx);
            let cursor = linux::cursor(&self.saved.id);
            if std::mem::replace(&mut self.live.cursor, cursor) != cursor {
                cx.notify();
            }
            let Some(f) = linux::take_frame(&self.saved.id) else {
                return;
            };
            if f.width == 0 || f.height == 0 {
                return;
            }
            // BGRA already, the order RenderImage keeps: no conversion.
            let Some(buffer) = image::RgbaImage::from_raw(f.width, f.height, f.bgra) else {
                return;
            };
            let next = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
            self.live.scale = window.scale_factor();
            if let Some(old) = self.live.image.replace(next) {
                drop_picture(old, cx);
            }
            cx.notify();
        }

        /// Shows what the page asks, once each: a dialog over the window, the file chooser, or a
        /// `<select>`'s list over the page. Their answers go back to the page.
        fn take_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let asking = linux::asking(&self.saved.id);
            let n = asking.as_ref().map(|(n, _)| *n);
            if n == self.live.asked {
                return;
            }
            self.live.asked = n;
            self.live.menu = None;
            cx.notify();
            let Some((n, ask)) = asking else {
                return;
            };
            let id = self.saved.id.clone();
            match ask {
                Ask::Say {
                    host,
                    message,
                    cancel,
                } => {
                    let buttons: &[&str] = if cancel { &["OK", "Cancel"] } else { &["OK"] };
                    let said = window.prompt(
                        PromptLevel::Info,
                        &format!("{host} says"),
                        Some(&message),
                        buttons,
                        cx,
                    );
                    cx.spawn(async move |_, _| {
                        let ok = said.await.ok() == Some(0);
                        linux::answer(&id, n, Answer::Said(ok));
                    })
                    .detach();
                }
                Ask::Files { multiple } => {
                    let picked = cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple,
                        prompt: None,
                    });
                    cx.spawn(async move |_, _| {
                        let files = match picked.await {
                            Ok(Ok(Some(files))) => files,
                            _ => Vec::new(),
                        };
                        linux::answer(&id, n, Answer::Files(files));
                    })
                    .detach();
                }
                Ask::Options { items, at } => self.live.menu = Some(Menu { n, items, at }),
            }
        }

        fn pick(&mut self, n: u64, item: Option<u32>, cx: &mut Context<Self>) {
            self.live.menu = None;
            linux::answer(&self.saved.id, n, Answer::Picked(item));
            cx.notify();
        }

        /// A `<select>`'s list under its box, as the page placed it.
        pub(in super::super) fn live_menu(
            &self,
            t: &AppTheme,
            cx: &mut Context<Self>,
        ) -> Option<AnyElement> {
            let menu = self.live.menu.as_ref()?;
            let (x, y, w, h) = menu.at;
            let n = menu.n;
            let rows = menu.items.iter().enumerate().map(|(i, item)| {
                let row = div()
                    .id(("option", i))
                    .px_2()
                    .py(px(3.))
                    .whitespace_nowrap()
                    .child(item.label.clone());
                if item.group {
                    row.font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.muted_foreground)
                } else if !item.enabled {
                    row.pl_4().text_color(t.subtle)
                } else {
                    row.pl_4()
                        .when(item.selected, |r| r.bg(t.active))
                        .hover(|s| s.bg(t.hover))
                        .cursor_pointer()
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.pick(n, Some(i as u32), cx)),
                        )
                }
            });
            Some(
                div()
                    .id("select-list")
                    .absolute()
                    .left(px(x.max(0) as f32))
                    .top(px(y.saturating_add(h).max(0) as f32))
                    .min_w(px(w.max(0) as f32))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .py_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.elevated)
                    .text_color(t.foreground)
                    .text_sm()
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |this, _, _, cx| this.pick(n, None, cx)))
                    .children(rows)
                    .into_any_element(),
            )
        }

        /// The frame out of the window's atlas, and no more frames: the tab let its page go.
        pub(in super::super) fn drop_live(&mut self, cx: &mut App) {
            self.live._frames = None;
            self.live.menu = None;
            self.live.asked = None;
            self.live.cursor = Cursor::Arrow;
            if let Some(old) = self.live.image.take() {
                drop_picture(old, cx);
            }
            if let Some(image) = self.live.inspector.take().and_then(|i| i.image) {
                drop_picture(image, cx);
            }
        }

        /// The page's newest frame, at its own size from the area's top left: while the area
        /// resizes, the old frame shows unstretched until the page draws at the new size.
        pub(in super::super) fn live_frame(&self) -> Option<AnyElement> {
            let image = self.live.image.clone()?;
            let size = image.size(0);
            let scale = self.live.scale.max(1.);
            Some(
                img(image)
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(size.width.0 as f32 / scale))
                    .h(px(size.height.0 as f32 / scale))
                    .into_any_element(),
            )
        }

        /// The page area handing the page what it gets.
        pub(in super::super) fn page_input(
            &self,
            area: Stateful<Div>,
            cx: &mut Context<Self>,
        ) -> Stateful<Div> {
            live_input(area, self.saved.id.clone(), self.live.cursor, cx)
        }

        /// Opens or closes the inspector under the page as linux/mod.rs says (`inspector`: its
        /// page's id, or None).
        pub(crate) fn set_inspector(
            &mut self,
            inspector: Option<String>,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            if let Some(old) = self.live.inspector.take() {
                if let Some(image) = old.image {
                    drop_picture(image, cx);
                }
            }
            let Some(id) = inspector else {
                return cx.notify();
            };
            let frames = Self::spawn_inspector_frames(&id, window, cx);
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            self.live.inspector = Some(Inspector {
                id,
                image: None,
                scale: 1.,
                cursor: Cursor::Arrow,
                focus,
                _frames: frames,
            });
            cx.notify();
        }

        fn take_inspector_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let Some(inspector) = self.live.inspector.as_mut() else {
                return;
            };
            let cursor = linux::cursor(&inspector.id);
            if std::mem::replace(&mut inspector.cursor, cursor) != cursor {
                cx.notify();
            }
            let Some(f) = linux::take_frame(&inspector.id) else {
                return;
            };
            if f.width == 0 || f.height == 0 {
                return;
            }
            let Some(buffer) = image::RgbaImage::from_raw(f.width, f.height, f.bgra) else {
                return;
            };
            let next = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
            inspector.scale = window.scale_factor();
            if let Some(old) = inspector.image.replace(next) {
                drop_picture(old, cx);
            }
            cx.notify();
        }

        /// The inspector under the page: its own bar with a close button, then its frames,
        /// which take the pointer and keys as the page does.
        pub(in super::super) fn live_inspector(
            &self,
            t: &AppTheme,
            cx: &mut Context<Self>,
        ) -> Option<AnyElement> {
            let inspector = self.live.inspector.as_ref()?;
            let id = inspector.id.clone();
            let mut keys = gpui::KeyContext::default();
            keys.add(super::super::PAGE_CONTEXT);
            keys.set("page", id.clone());
            let placed = id.clone();
            let area = div()
                .id("browser-inspector")
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .key_context(keys)
                .track_focus(&inspector.focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        if let Some(i) = &this.live.inspector {
                            i.focus.focus(window, cx);
                        }
                    }),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds: Bounds<Pixels>, _, window, _| {
                            let rect = crate::Rect {
                                x: f32::from(bounds.origin.x) as f64,
                                y: f32::from(bounds.origin.y) as f64,
                                w: f32::from(bounds.size.width) as f64,
                                h: f32::from(bounds.size.height) as f64,
                            };
                            let scale = window.scale_factor() as f64;
                            let _ = linux::place_scaled(&placed, rect, None, scale);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .children(inspector.image.clone().map(|image| {
                    let size = image.size(0);
                    let scale = inspector.scale.max(1.);
                    img(image)
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(size.width.0 as f32 / scale))
                        .h(px(size.height.0 as f32 / scale))
                }));
            let area = live_input(area, id.clone(), inspector.cursor, cx);
            let bar = div()
                .flex()
                .items_center()
                .justify_between()
                .h(t.scaled(26.))
                .overflow_hidden()
                .px(px(8.))
                .border_t_1()
                .border_b_1()
                .border_color(t.border)
                .bg(t.panel)
                .text_size(t.ui_text())
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .truncate()
                        .child("Web Inspector"),
                )
                .child(
                    Button::new("close-inspector")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Close))
                        .tooltip("Close Web Inspector")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::close(&id);
                            this.set_inspector(None, window, cx);
                        })),
                );
            Some(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h(relative(0.45))
                    .child(bar)
                    .child(area)
                    .into_any_element(),
            )
        }
    }

    fn cursor_style(cursor: Cursor) -> CursorStyle {
        match cursor {
            Cursor::Arrow => CursorStyle::Arrow,
            Cursor::Pointer => CursorStyle::PointingHand,
            Cursor::Text => CursorStyle::IBeam,
            Cursor::VerticalText => CursorStyle::IBeamCursorForVerticalLayout,
            Cursor::Crosshair => CursorStyle::Crosshair,
            Cursor::OpenHand => CursorStyle::OpenHand,
            Cursor::ClosedHand => CursorStyle::ClosedHand,
            Cursor::NotAllowed => CursorStyle::OperationNotAllowed,
            Cursor::ResizeLeft => CursorStyle::ResizeLeft,
            Cursor::ResizeRight => CursorStyle::ResizeRight,
            Cursor::ResizeLeftRight => CursorStyle::ResizeLeftRight,
            Cursor::ResizeUp => CursorStyle::ResizeUp,
            Cursor::ResizeDown => CursorStyle::ResizeDown,
            Cursor::ResizeUpDown => CursorStyle::ResizeUpDown,
            Cursor::ResizeUpLeftDownRight => CursorStyle::ResizeUpLeftDownRight,
            Cursor::ResizeUpRightDownLeft => CursorStyle::ResizeUpRightDownLeft,
            Cursor::ResizeColumn => CursorStyle::ResizeColumn,
            Cursor::ResizeRow => CursorStyle::ResizeRow,
            Cursor::DragLink => CursorStyle::DragLink,
            Cursor::DragCopy => CursorStyle::DragCopy,
            Cursor::ContextMenu => CursorStyle::ContextualMenu,
        }
    }

    /// A live page's area handing page `id` the pointer, wheel and key ups (key downs go
    /// through `page_key`).
    fn live_input(
        area: Stateful<Div>,
        id: String,
        cursor: Cursor,
        cx: &mut Context<BrowserTab>,
    ) -> Stateful<Div> {
        {
            let at = |p: gpui::Point<gpui::Pixels>| (f32::from(p.x) as f64, f32::from(p.y) as f64);
            let area = if cursor == Cursor::Arrow {
                area
            } else {
                area.cursor(cursor_style(cursor))
            };
            let (i1, i2, i3, i4, i5) = (id.clone(), id.clone(), id.clone(), id.clone(), id);
            area.on_mouse_move(cx.listener(move |_, e: &MouseMoveEvent, _, _| {
                let (x, y) = at(e.position);
                let mods = mods(&e.modifiers)
                    | if e.pressed_button == Some(MouseButton::Left) {
                        wpe::MOD_BUTTON1
                    } else {
                        0
                    };
                linux::input_at(&i1, x, y, |x, y| Input::Move { x, y, mods });
            }))
            .on_any_mouse_down(cx.listener(move |_, e: &MouseDownEvent, _, _| {
                let (x, y) = at(e.position);
                let (button, count, mods) =
                    (button(e.button), e.click_count as u32, mods(&e.modifiers));
                linux::user_input(&i2);
                linux::input(&i2, Input::Focus(true));
                linux::input_at(&i2, x, y, |x, y| Input::Down {
                    x,
                    y,
                    button,
                    count,
                    mods,
                });
            }))
            .capture_any_mouse_up(cx.listener(move |_, e: &MouseUpEvent, _, cx| {
                // A page's Copy button copies from a click.
                watch_copy(cx);
                let (x, y) = at(e.position);
                let (button, mods) = (button(e.button), mods(&e.modifiers));
                linux::input_at(&i3, x, y, |x, y| Input::Up { x, y, button, mods });
            }))
            .on_scroll_wheel(cx.listener(move |_, e: &ScrollWheelEvent, _, _| {
                let (x, y) = at(e.position);
                let mods = mods(&e.modifiers);
                let (dx, dy, precise) = match e.delta {
                    ScrollDelta::Pixels(p) => (f32::from(p.x) as f64, f32::from(p.y) as f64, true),
                    // gpui counts a wheel notch as 3 lines and WebKit sizes a notch itself:
                    // passed on as is, each notch scrolled three times as far.
                    ScrollDelta::Lines(p) => (p.x as f64 / 3., p.y as f64 / 3., false),
                };
                linux::input_at(&i4, x, y, |x, y| Input::Scroll {
                    x,
                    y,
                    dx,
                    dy,
                    precise,
                    mods,
                });
            }))
            .on_key_up(cx.listener(move |_, e: &KeyUpEvent, _, _| {
                linux::input(&i5, key(false, &e.keystroke));
            }))
        }
    }

    /// A key `page_key` found to be the page's. A paste takes the system clipboard's text, and
    /// a copy gives the page's back to it.
    pub fn key_to_page(id: &str, k: &gpui::Keystroke, cx: &mut App) {
        linux::user_input(id);
        if let Some((n, Ask::Options { .. })) = linux::asking(id) {
            if k.key == "escape" {
                return linux::answer(id, n, Answer::Picked(None));
            }
        }
        let m = &k.modifiers;
        let (ctrl, shift) = (m.control && !m.alt && !m.platform, m.shift);
        let paste = ctrl && k.key == "v" || shift && !m.control && k.key == "insert";
        let copy = ctrl && !shift && (k.key == "c" || k.key == "x" || k.key == "insert")
            || shift && !m.control && k.key == "delete";
        if paste {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                linux::paste_from(text);
            }
        }
        linux::input(id, key(true, k));
        if copy {
            watch_copy(cx);
        }
    }

    fn watch_copy(cx: &mut App) {
        let copied = linux::copied();
        cx.spawn(async move |cx| {
            if let Ok(text) = copied.await {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            }
        })
        .detach();
    }

    fn key(down: bool, k: &gpui::Keystroke) -> Input {
        Input::Key {
            down,
            keycode: 0,
            keyval: keyval(&k.key, k.key_char.as_deref()),
            mods: mods(&k.modifiers),
        }
    }

    fn mods(m: &Modifiers) -> u32 {
        [
            (m.control, wpe::MOD_CONTROL),
            (m.shift, wpe::MOD_SHIFT),
            (m.alt, wpe::MOD_ALT),
            (m.platform, wpe::MOD_META),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .fold(0, |bits, (_, bit)| bits | bit)
    }

    fn button(b: MouseButton) -> u32 {
        match b {
            MouseButton::Middle => 2,
            MouseButton::Right => 3,
            _ => 1,
        }
    }

    /// The X keysym WPE's keyboard events carry, for gpui's key name and the text it types.
    fn keyval(key: &str, typed: Option<&str>) -> u32 {
        let named = match key {
            "enter" => 0xff0d,
            "backspace" => 0xff08,
            "tab" => 0xff09,
            "escape" => 0xff1b,
            "delete" => 0xffff,
            "insert" => 0xff63,
            "left" => 0xff51,
            "up" => 0xff52,
            "right" => 0xff53,
            "down" => 0xff54,
            "home" => 0xff50,
            "end" => 0xff57,
            "pageup" => 0xff55,
            "pagedown" => 0xff56,
            "space" => 0x20,
            _ => 0,
        };
        if named != 0 {
            return named;
        }
        if let Some(n) = key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (1..=24).contains(n))
        {
            return 0xffbe + n - 1;
        }
        // Latin-1 keysyms are the code point; the rest of Unicode is 0x0100_0000 plus it.
        // Skip control chars in `typed` (e.g. Ctrl+A -> '\x01') so the base key wins, and never
        // turn unrecognized multi-character key names (e.g. "shift", "capslock") into their first letter.
        let single_key = || {
            let mut chars = key.chars();
            let first = chars.next()?;
            chars.next().is_none().then_some(first)
        };
        match typed
            .and_then(|s| s.chars().next())
            .filter(|c| !c.is_control())
            .or_else(single_key)
        {
            Some(c) if (c as u32) < 0x100 => c as u32,
            Some(c) => 0x0100_0000 | c as u32,
            None => 0,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn keyval_maps_named_function_unicode_and_ignores_unknown_names() {
            assert_eq!(keyval("enter", None), 0xff0d);
            assert_eq!(keyval("escape", None), 0xff1b);
            assert_eq!(keyval("f1", None), 0xffbe);
            assert_eq!(keyval("f12", None), 0xffc9);
            assert_eq!(keyval("f24", None), 0xffd5);
            assert_eq!(keyval("f25", None), 0);
            // Control character in `typed` falls back to base key (e.g. Ctrl+A).
            assert_eq!(keyval("a", Some("\u{1}")), b'a' as u32);
            // Printable typed character wins over unshifted key name.
            assert_eq!(keyval("a", Some("A")), b'A' as u32);
            // Non-Latin1 Unicode maps to 0x0100_0000 | codepoint.
            assert_eq!(keyval("ş", Some("ş")), 0x0100_0000 | ('ş' as u32));
            // Multi-character modifier/unknown key names must not become their first letter.
            assert_eq!(keyval("shift", None), 0);
            assert_eq!(keyval("capslock", None), 0);
            assert_eq!(keyval("", None), 0);
        }

        #[test]
        fn cursor_style_maps_all_linux_browser_cursors() {
            assert_eq!(cursor_style(Cursor::Arrow), CursorStyle::Arrow);
            assert_eq!(cursor_style(Cursor::Pointer), CursorStyle::PointingHand);
            assert_eq!(cursor_style(Cursor::Text), CursorStyle::IBeam);
            assert_eq!(
                cursor_style(Cursor::VerticalText),
                CursorStyle::IBeamCursorForVerticalLayout
            );
            assert_eq!(cursor_style(Cursor::Crosshair), CursorStyle::Crosshair);
            assert_eq!(cursor_style(Cursor::OpenHand), CursorStyle::OpenHand);
            assert_eq!(cursor_style(Cursor::ClosedHand), CursorStyle::ClosedHand);
            assert_eq!(
                cursor_style(Cursor::NotAllowed),
                CursorStyle::OperationNotAllowed
            );
            assert_eq!(cursor_style(Cursor::ResizeLeft), CursorStyle::ResizeLeft);
            assert_eq!(cursor_style(Cursor::ResizeRight), CursorStyle::ResizeRight);
            assert_eq!(
                cursor_style(Cursor::ResizeLeftRight),
                CursorStyle::ResizeLeftRight
            );
            assert_eq!(cursor_style(Cursor::ResizeUp), CursorStyle::ResizeUp);
            assert_eq!(cursor_style(Cursor::ResizeDown), CursorStyle::ResizeDown);
            assert_eq!(
                cursor_style(Cursor::ResizeUpDown),
                CursorStyle::ResizeUpDown
            );
            assert_eq!(
                cursor_style(Cursor::ResizeUpLeftDownRight),
                CursorStyle::ResizeUpLeftDownRight
            );
            assert_eq!(
                cursor_style(Cursor::ResizeUpRightDownLeft),
                CursorStyle::ResizeUpRightDownLeft
            );
            assert_eq!(
                cursor_style(Cursor::ResizeColumn),
                CursorStyle::ResizeColumn
            );
            assert_eq!(cursor_style(Cursor::ResizeRow), CursorStyle::ResizeRow);
            assert_eq!(cursor_style(Cursor::DragLink), CursorStyle::DragLink);
            assert_eq!(cursor_style(Cursor::DragCopy), CursorStyle::DragCopy);
            assert_eq!(
                cursor_style(Cursor::ContextMenu),
                CursorStyle::ContextualMenu
            );
        }
    }
}
