//! Trusted input for an agent's tab on Linux: WPE events handed straight to the page's WPEView
//! (`isTrusted: true`, user activation), never touching X11/Wayland's cursor or focus.

use super::engine::{self, Input};
use super::{agent, crashes, main_reply, pages, wpe};
use crate::input::{self, Button, Edit, Half, KeyStep, Keys, Pointer};
use gitviber_core::Res;
use std::path::PathBuf;
use std::time::Duration;

const GONE: &str = "The page is gone.";

/// Brief settle time after sending a pointer event so WPE's web process handles it before the
/// next step queries the DOM.
const PACE: Duration = Duration::from_millis(16);

/// One pointer event at `at` (CSS px; where the pointer last was when None, else the middle of
/// the page): `done` gets the point once WPE has handled it.
pub fn agent_pointer(
    id: &str,
    what: Pointer,
    at: Option<(f64, f64)>,
    done: Box<dyn FnOnce((f64, f64))>,
) -> Res<()> {
    // Letting a button go still goes, so a tab the user took isn't left mid-press.
    if !matches!(what, Pointer::Up { .. }) {
        agent::yours(id)?;
    }
    crashes::check(id)?;
    let (num, zoom, size, prev, mods) = {
        let mut list = pages().lock().unwrap();
        let p = list.get_mut(id).ok_or(GONE)?;
        let size = p.view_size();
        let zoom = p.effective_zoom();
        let at = at
            .or(p.pointer)
            .unwrap_or((size.0 / zoom / 2.0, size.1 / zoom / 2.0));
        p.pointer = Some(at);
        (p.num, zoom, size, at, wpe_mods(p.held.flags()))
    };
    let (x, y) = input::to_view(prev, zoom, size.1, true);
    let _ = size;
    if matches!(what, Pointer::Down { .. }) {
        engine::input(num, Input::Focus(true));
    }
    let event = match what {
        Pointer::Move => Input::Move { x, y, mods },
        Pointer::Drag => Input::Move {
            x,
            y,
            mods: mods | wpe::MOD_BUTTON1,
        },
        Pointer::Down { button, clicks } => Input::Down {
            x,
            y,
            button: wpe_button(button),
            count: u32::from(clicks.max(1)),
            mods,
        },
        Pointer::Up { button, .. } => Input::Up {
            x,
            y,
            button: wpe_button(button),
            mods,
        },
        // WPE's scroll deltas are negated relative to CSS scroll direction; precise pixels match CSS px.
        Pointer::Wheel { dx, dy } => Input::Scroll {
            x,
            y,
            dx: -dx,
            dy: -dy,
            precise: true,
            mods,
        },
    };
    engine::input(num, event);
    let reply = main_reply(done, move || prev)?;
    engine::after(PACE, move || reply.send(prev));
    Ok(())
}

/// Key events on the tab, as `keys` asks, with the keys its agents hold (input.rs `Held`).
pub fn agent_keys(id: &str, keys: Keys) -> Res<()> {
    if !matches!(keys, Keys::Up(_) | Keys::Press(_, Half::Up)) {
        agent::yours(id)?;
    }
    crashes::check(id)?;
    let (num, steps, edit) = {
        let mut list = pages().lock().unwrap();
        let p = list.get_mut(id).ok_or(GONE)?;
        let (steps, edit) = match &keys {
            Keys::Press(chord, half) => p.held.press(chord, *half)?,
            Keys::Down(name) => (p.held.down(name)?, None),
            Keys::Up(name) => (p.held.up(name)?, None),
        };
        (p.num, steps, edit)
    };
    engine::input(num, Input::Focus(true));
    let edit = edit.or_else(|| linux_ctrl_edit(&steps));
    if let Some(edit) = edit {
        // Send the key events so page keydown/keyup listeners see them; for clipboard ops also
        // isolate them through the tab's clipboard script rather than WPE's display clipboard.
        match edit {
            Edit::Copy | Edit::Cut | Edit::Paste => {
                send_steps(num, &steps);
                edit_page(id, num, edit);
                return Ok(());
            }
            Edit::SelectAll | Edit::Undo | Edit::Redo => {
                send_steps(num, &steps);
                edit_page(id, num, edit);
                return Ok(());
            }
        }
    }
    send_steps(num, &steps);
    Ok(())
}

/// Releases all keys an agent held down on tab `id` (e.g. when the user takes the tab or pane closes).
pub(super) fn release_keys(id: &str) {
    let found = {
        let mut list = pages().lock().unwrap();
        list.get_mut(id)
            .map(|p| (p.num, p.held.release_all()))
            .filter(|(_, steps)| !steps.is_empty())
    };
    if let Some((num, steps)) = found {
        send_steps(num, &steps);
    }
}

/// `text` inserted at the page's caret (like an input method), a character at a time so rich-text
/// editors and split OTP inputs receive each trusted input event in order without resetting caret.
pub fn agent_text(id: &str, text: &str) -> Res<()> {
    agent::yours(id)?;
    crashes::check(id)?;
    let num = super::num(id).ok_or(GONE)?;
    let normalized = input::as_typed(text);
    engine::input(num, Input::Focus(true));
    for c in normalized.chars() {
        if c == '\n' {
            engine::editing_command(num, "InsertNewline");
        } else {
            engine::editing_command_with_arg(num, "InsertText", c.to_string());
        }
    }
    Ok(())
}

fn wpe_button(button: Button) -> u32 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
    }
}

pub(super) fn insert_text(num: u64, text: &str) {
    // Split on newlines so each line break triggers InsertNewline in order with surrounding text.
    let mut parts = text.split('\n').peekable();
    while let Some(chunk) = parts.next() {
        if !chunk.is_empty() {
            engine::editing_command_with_arg(num, "InsertText", chunk.to_string());
        }
        if parts.peek().is_some() {
            engine::editing_command(num, "InsertNewline");
        }
    }
}

fn edit_page(id: &str, num: u64, edit: Edit) {
    match edit {
        Edit::SelectAll => engine::editing_command(num, "SelectAll"),
        Edit::Undo => engine::editing_command(num, "Undo"),
        Edit::Redo => engine::editing_command(num, "Redo"),
        Edit::Copy => agent::clipboard_action(id, num, "copy", |_| {}),
        Edit::Cut => agent::clipboard_action(id, num, "cut", |_| {}),
        Edit::Paste => {
            agent::clipboard_action(id, num, "paste", move |text| {
                if let Some(text) = text.filter(|t| !t.is_empty()) {
                    insert_text(num, &text);
                }
            });
        }
    }
}

/// Detects Linux Ctrl+C/X/V/A/Z/Shift+Z editing chords if `input.rs` didn't already classify them
/// as macOS Cmd chords.
fn linux_ctrl_edit(steps: &[KeyStep]) -> Option<Edit> {
    for step in steps {
        if let KeyStep::Down(s) = step {
            let mods = s.flags & (input::SHIFT | input::CONTROL | input::OPTION | input::COMMAND);
            let ch = s.bare.chars().next().map(|c| c.to_ascii_lowercase());
            match (mods, ch) {
                (m, Some('a')) if m == input::CONTROL => return Some(Edit::SelectAll),
                (m, Some('c')) if m == input::CONTROL => return Some(Edit::Copy),
                (m, Some('x')) if m == input::CONTROL => return Some(Edit::Cut),
                (m, Some('v')) if m == input::CONTROL => return Some(Edit::Paste),
                (m, Some('z')) if m == input::CONTROL => return Some(Edit::Undo),
                (m, Some('z')) if m == input::CONTROL | input::SHIFT => return Some(Edit::Redo),
                _ => {}
            }
        }
    }
    None
}

fn send_steps(num: u64, steps: &[KeyStep]) {
    for step in steps {
        if let Some(ev) = step_to_input(step) {
            engine::input(num, ev);
        }
    }
}

/// Converts a platform-free `input::KeyStep` (macOS virtual key codes & NSEvent flags) into a WPE
/// keyboard `Input` (X11 keysym & WPE modifier bits).
pub(super) fn step_to_input(step: &KeyStep) -> Option<Input> {
    match step {
        KeyStep::Flags { code, flags } => {
            let (keyval, bit) = match *code {
                0x38 => (0xffe1, input::SHIFT),   // Shift_L
                0x3B => (0xffe3, input::CONTROL), // Control_L
                0x3A => (0xffe9, input::OPTION),  // Alt_L
                0x37 => (0xffeb, input::COMMAND), // Super_L
                _ => return None,
            };
            let down = (*flags & bit) != 0;
            Some(Input::Key {
                down,
                keycode: 0,
                keyval,
                mods: wpe_mods(*flags),
            })
        }
        KeyStep::Down(s) => Some(Input::Key {
            down: true,
            keycode: 0,
            keyval: stroke_keyval(s.code, &s.bare),
            mods: wpe_mods(s.flags),
        }),
        KeyStep::Up(s) => Some(Input::Key {
            down: false,
            keycode: 0,
            keyval: stroke_keyval(s.code, &s.bare),
            mods: wpe_mods(s.flags),
        }),
    }
}

pub(super) fn wpe_mods(flags: u64) -> u32 {
    let mut out = 0;
    if flags & input::CONTROL != 0 {
        out |= wpe::MOD_CONTROL;
    }
    if flags & input::SHIFT != 0 {
        out |= wpe::MOD_SHIFT;
    }
    if flags & input::OPTION != 0 {
        out |= wpe::MOD_ALT;
    }
    if flags & input::COMMAND != 0 {
        out |= wpe::MOD_META;
    }
    out
}

fn stroke_keyval(code: u16, bare: &str) -> u32 {
    let named = match code {
        0x24 => 0xff0d, // Enter
        0x30 => 0xff09, // Tab
        0x31 => 0x0020, // Space
        0x33 => 0xff08, // BackSpace
        0x35 => 0xff1b, // Escape
        0x75 => 0xffff, // Delete
        0x73 => 0xff50, // Home
        0x77 => 0xff57, // End
        0x74 => 0xff55, // Page_Up
        0x79 => 0xff56, // Page_Down
        0x7B => 0xff51, // Left
        0x7C => 0xff53, // Right
        0x7D => 0xff54, // Down
        0x7E => 0xff52, // Up
        0x72 => 0xff63, // Insert
        0x7A => 0xffbe, // F1
        0x78 => 0xffbf, // F2
        0x63 => 0xffc0, // F3
        0x76 => 0xffc1, // F4
        0x60 => 0xffc2, // F5
        0x61 => 0xffc3, // F6
        0x62 => 0xffc4, // F7
        0x64 => 0xffc5, // F8
        0x65 => 0xffc6, // F9
        0x6D => 0xffc7, // F10
        0x67 => 0xffc8, // F11
        0x6F => 0xffc9, // F12
        _ => 0,
    };
    if named != 0 {
        return named;
    }
    match bare.chars().next() {
        Some(c) if (c as u32) < 0x100 => c as u32,
        Some(c) => 0x0100_0000 | c as u32,
        None => 0,
    }
}

/// The next file chooser on the tab, while this command runs, gets `files` (an agent's
/// `upload`), the user's never.
pub fn agent_upload(id: &str, files: Vec<PathBuf>) -> Res<()> {
    agent::yours(id)?;
    let mut list = pages().lock().unwrap();
    let p = list.get_mut(id).ok_or(GONE)?;
    p.chosen = None;
    p.upload = Some(files);
    Ok(())
}

/// How many files the chooser took, or why none, once it came.
pub fn agent_chosen(id: &str) -> Res<Option<Res<usize>>> {
    let list = pages().lock().unwrap();
    let p = list.get(id).ok_or(GONE)?;
    Ok(p.chosen.clone())
}

/// The upload over: no chooser after this gets its files.
pub fn agent_upload_done(id: &str) -> Res<()> {
    let mut list = pages().lock().unwrap();
    let p = list.get_mut(id).ok_or(GONE)?;
    p.upload = None;
    p.chosen = None;
    Ok(())
}

/// Checks if an agent armed `upload` for page `id`; if so, answers the chooser immediately
/// (returning `Some(files)` to pass to WebKit) without showing a dialog to the user.
pub(super) fn choose_for_agent(id: &str, multiple: bool) -> Option<Vec<PathBuf>> {
    let mut list = pages().lock().unwrap();
    let p = list.get_mut(id)?;
    let files = p.upload.take()?;
    if files.len() > 1 && !multiple {
        p.chosen = Some(Err(format!(
            "The page's chooser takes one file, not {}",
            files.len()
        )));
        Some(Vec::new())
    } else {
        p.chosen = Some(Ok(files.len()));
        Some(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Held;

    #[test]
    fn key_steps_translate_to_x11_keysyms_and_wpe_modifiers() {
        let held = Held::default();
        let (steps, _) = held.press("Enter", Half::Both).unwrap();
        assert_eq!(steps.len(), 2);
        match step_to_input(&steps[0]).unwrap() {
            Input::Key {
                down: true,
                keyval: 0xff0d,
                mods: 0,
                ..
            } => {}
            other => panic!("unexpected: {other:?}"),
        }

        let (steps, _) = held.press("Control+Shift+a", Half::Both).unwrap();
        let down = steps
            .iter()
            .find_map(|s| match s {
                KeyStep::Down(_) => step_to_input(s),
                _ => None,
            })
            .unwrap();
        match down {
            Input::Key {
                down: true,
                keyval,
                mods,
                ..
            } => {
                assert_eq!(keyval, 'A' as u32);
                assert_eq!(mods, wpe::MOD_CONTROL | wpe::MOD_SHIFT);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn ctrl_shortcuts_classify_as_linux_edits() {
        let held = Held::default();
        let (steps, _) = held.press("Control+c", Half::Both).unwrap();
        assert_eq!(linux_ctrl_edit(&steps), Some(Edit::Copy));
        let (steps, _) = held.press("Control+Shift+z", Half::Both).unwrap();
        assert_eq!(linux_ctrl_edit(&steps), Some(Edit::Redo));
    }

    #[test]
    fn mouse_buttons_map_to_wpe_button_numbers() {
        assert_eq!(wpe_button(Button::Left), 1);
        assert_eq!(wpe_button(Button::Middle), 2);
        assert_eq!(wpe_button(Button::Right), 3);
    }
}
