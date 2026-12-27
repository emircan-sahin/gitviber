//! Trusted input for an agent's tab: the mouse, wheel and key events a command becomes, where on
//! the view they land, and the keys an agent holds down, apart from AppKit (macos/native.rs
//! makes them NSEvents) so it can be tested. Points are the page's CSS px from its viewport's
//! top left; keys are a Mac's (kVK_* codes), as a US keyboard has them.

/// A wheel event's failure where AppKit won't make one for the view's window: the page scrolls
/// by script instead.
pub const NO_WHEEL: &str = "No native wheel event here.";

/// Which mouse button a press/release uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Button {
    #[default]
    Left,
    Middle,
    Right,
}

/// What one native pointer event does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Move,
    /// A press; `clicks` is the click count (2 for the second press of a double click).
    Down {
        button: Button,
        clicks: u8,
    },
    Up {
        button: Button,
        clicks: u8,
    },
    /// A move with the left button held.
    Drag,
    /// A wheel turn, in px: up/left are negative, down/right are positive.
    Wheel {
        dx: f64,
        dy: f64,
    },
}

impl Pointer {
    /// The buttons held while WebKit reads it (`NSEvent.pressedMouseButtons`): pointer events
    /// carry them as `buttons`, and a drag handler checks them.
    pub fn buttons(self) -> usize {
        match self {
            Self::Down {
                button: Button::Left,
                ..
            }
            | Self::Drag => 1,
            Self::Down {
                button: Button::Right,
                ..
            } => 2,
            Self::Down {
                button: Button::Middle,
                ..
            } => 4,
            _ => 0,
        }
    }
}

/// A click's events at one point: a move there first, as a mouse gets there, then each press.
pub fn clicks(count: u8, button: Button) -> Vec<Pointer> {
    let mut out = vec![Pointer::Move];
    for clicks in 1..=count.max(1) {
        out.push(Pointer::Down { button, clicks });
        out.push(Pointer::Up { button, clicks });
    }
    out
}

/// How many moves a drag takes from one end to the other: enough for a sortable list's
/// threshold and a slider's steps, few enough to stay quick.
const DRAG_STEPS: usize = 10;

/// A drag from `a` to `b`: pressed at `a`, moved there with the button held, let go at `b`.
pub fn drag(a: (f64, f64), b: (f64, f64)) -> Vec<(Pointer, (f64, f64))> {
    let mut out = vec![
        (Pointer::Move, a),
        (
            Pointer::Down {
                button: Button::Left,
                clicks: 1,
            },
            a,
        ),
    ];
    for step in 1..=DRAG_STEPS {
        let t = step as f64 / DRAG_STEPS as f64;
        out.push((
            Pointer::Drag,
            (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t),
        ));
    }
    out.push((
        Pointer::Up {
            button: Button::Left,
            clicks: 1,
        },
        b,
    ));
    out
}

/// The most one wheel event turns, as a mouse's notches do: a page that eases or snaps its own
/// scrolling sees several.
const WHEEL_STEP: u32 = 120;

/// The wheel events that scroll `px` along `(dx_sign, dy_sign)` where each axis is `-1.0`, `0.0`,
/// or `1.0` (`-1` for up/left, `+1` for down/right).
pub fn wheel_dir(px: u32, dx_sign: f64, dy_sign: f64) -> Vec<Pointer> {
    let mut left = px;
    let mut out = vec![];
    while left > 0 {
        let step = f64::from(left.min(WHEEL_STEP));
        out.push(Pointer::Wheel {
            dx: dx_sign * step,
            dy: dy_sign * step,
        });
        left -= left.min(WHEEL_STEP);
    }
    out
}

/// A point in the page's CSS px, in the view's points: CSS px times the page's zoom, from the
/// top left; up from the bottom in a view that isn't flipped.
pub fn to_view(at: (f64, f64), zoom: f64, height: f64, flipped: bool) -> (f64, f64) {
    let (x, y) = (at.0 * zoom, at.1 * zoom);
    (x, if flipped { y } else { height - y })
}

/// Text as `type` puts it in: a line break of any kind is one, so `\r\n` leaves no `\r`.
pub fn as_typed(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Whether `s` was meant as a point, two numbers with a comma, though maybe not a valid one
/// (`-5,10`): a selector never looks like that.
pub fn looks_like_point(s: &str) -> bool {
    let number = |s: &str| {
        let s = s.trim();
        !s.is_empty()
            && s.chars().any(|c| c.is_ascii_digit())
            && s.chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
    };
    s.split_once(',')
        .is_some_and(|(x, y)| number(x) && number(y))
}

/// `412,300` as a point; None for anything else (a ref, a selector).
pub fn point(s: &str) -> Option<(f64, f64)> {
    let (x, y) = s.split_once(',')?;
    let n = |s: &str| {
        let s = s.trim();
        let digits = !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.');
        digits.then(|| s.parse::<f64>().ok()).flatten()
    };
    Some((n(x)?, n(y)?))
}

/// NSEventModifierFlags' bits for the modifiers, and those an arrow or a function key carries.
pub const SHIFT: u64 = 1 << 17;
pub const CONTROL: u64 = 1 << 18;
pub const OPTION: u64 = 1 << 19;
pub const COMMAND: u64 = 1 << 20;
const NUMERIC_PAD: u64 = 1 << 21;
const FUNCTION: u64 = 1 << 23;

/// A key as AppKit sends it: its virtual key code, what it types unshifted and shifted (AppKit's
/// function-key characters for the named ones), the flags it carries itself, and for a modifier
/// its flag.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub code: u16,
    plain: char,
    shifted: char,
    flags: u64,
    pub modifier: Option<u64>,
}

/// One key event: a modifier's change (`flagsChanged`), or a key going down or up.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyStep {
    Flags { code: u16, flags: u64 },
    Down(Stroke),
    Up(Stroke),
}

/// A key's event as AppKit fills it in: `chars` with every modifier, `bare` with Shift only.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub code: u16,
    pub chars: String,
    pub bare: String,
    pub flags: u64,
}

impl Key {
    fn stroke(&self, held: u64) -> Stroke {
        let flags = held | self.flags;
        let bare = if flags & SHIFT != 0 {
            self.shifted
        } else {
            self.plain
        };
        // ⌃ and a letter type its control character, as AppKit has it.
        let chars = if flags & CONTROL != 0 && bare.is_ascii_alphabetic() {
            char::from(bare.to_ascii_lowercase() as u8 & 0x1f)
        } else {
            bare
        };
        Stroke {
            code: self.code,
            chars: chars.to_string(),
            bare: bare.to_string(),
            flags,
        }
    }
}

/// What a US keyboard has on each key: unshifted, shifted, and its virtual key code.
#[rustfmt::skip]
const US: [(char, char, u16); 47] = [
    ('a', 'A', 0x00), ('s', 'S', 0x01), ('d', 'D', 0x02), ('f', 'F', 0x03), ('h', 'H', 0x04),
    ('g', 'G', 0x05), ('z', 'Z', 0x06), ('x', 'X', 0x07), ('c', 'C', 0x08), ('v', 'V', 0x09),
    ('b', 'B', 0x0B), ('q', 'Q', 0x0C), ('w', 'W', 0x0D), ('e', 'E', 0x0E), ('r', 'R', 0x0F),
    ('y', 'Y', 0x10), ('t', 'T', 0x11), ('1', '!', 0x12), ('2', '@', 0x13), ('3', '#', 0x14),
    ('4', '$', 0x15), ('6', '^', 0x16), ('5', '%', 0x17), ('=', '+', 0x18), ('9', '(', 0x19),
    ('7', '&', 0x1A), ('-', '_', 0x1B), ('8', '*', 0x1C), ('0', ')', 0x1D), (']', '}', 0x1E),
    ('o', 'O', 0x1F), ('u', 'U', 0x20), ('[', '{', 0x21), ('i', 'I', 0x22), ('p', 'P', 0x23),
    ('l', 'L', 0x25), ('j', 'J', 0x26), ('\'', '"', 0x27), ('k', 'K', 0x28), (';', ':', 0x29),
    ('\\', '|', 0x2A), (',', '<', 0x2B), ('/', '?', 0x2C), ('n', 'N', 0x2D), ('m', 'M', 0x2E),
    ('.', '>', 0x2F), ('`', '~', 0x32),
];

/// The keys a DOM name says, in any case: what they type (AppKit's characters), their code,
/// and the flags they carry.
#[rustfmt::skip]
const NAMED: [(&str, char, u16, u64); 18] = [
    ("enter", '\r', 0x24, 0), ("return", '\r', 0x24, 0), ("tab", '\t', 0x30, 0),
    ("space", ' ', 0x31, 0), ("backspace", '\u{7f}', 0x33, 0), ("escape", '\u{1b}', 0x35, 0),
    ("esc", '\u{1b}', 0x35, 0), ("delete", '\u{f728}', 0x75, FUNCTION),
    ("home", '\u{f729}', 0x73, FUNCTION), ("end", '\u{f72b}', 0x77, FUNCTION),
    ("pageup", '\u{f72c}', 0x74, FUNCTION), ("pagedown", '\u{f72d}', 0x79, FUNCTION),
    ("arrowleft", '\u{f702}', 0x7B, FUNCTION | NUMERIC_PAD),
    ("arrowright", '\u{f703}', 0x7C, FUNCTION | NUMERIC_PAD),
    ("arrowdown", '\u{f701}', 0x7D, FUNCTION | NUMERIC_PAD),
    ("arrowup", '\u{f700}', 0x7E, FUNCTION | NUMERIC_PAD),
    ("insert", '\u{f727}', 0x72, FUNCTION), ("help", '\u{f746}', 0x72, FUNCTION),
];

/// F1 to F12's codes, in order.
const F_KEYS: [u16; 12] = [
    0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F,
];

/// The modifiers by name, with their flag and their left key's code.
const MODIFIERS: [(&str, u64, u16); 10] = [
    ("shift", SHIFT, 0x38),
    ("control", CONTROL, 0x3B),
    ("ctrl", CONTROL, 0x3B),
    ("alt", OPTION, 0x3A),
    ("option", OPTION, 0x3A),
    ("meta", COMMAND, 0x37),
    ("cmd", COMMAND, 0x37),
    ("command", COMMAND, 0x37),
    // The platform's shortcut key: ⌘ on a Mac.
    ("controlormeta", COMMAND, 0x37),
    ("super", COMMAND, 0x37),
];

/// A key by its DOM name (Enter, ArrowDown, F5, Shift, Meta) or what it types (a, A, 7, ?);
/// None for one a US keyboard has no key for.
pub fn key(name: &str) -> Option<Key> {
    let lower = match name.to_ascii_lowercase().as_str() {
        " " => "space".to_string(),
        l @ ("up" | "down" | "left" | "right") => format!("arrow{l}"),
        l => l.to_string(),
    };
    if let Some(&(_, flag, code)) = MODIFIERS.iter().find(|m| m.0 == lower) {
        return Some(Key {
            code,
            plain: '\0',
            shifted: '\0',
            flags: 0,
            modifier: Some(flag),
        });
    }
    if let Some(&(_, c, code, flags)) = NAMED.iter().find(|n| n.0 == lower) {
        return Some(Key {
            code,
            plain: c,
            shifted: if c == '\t' { '\u{19}' } else { c },
            flags,
            modifier: None,
        });
    }
    if let Some(n) = lower
        .strip_prefix('f')
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| (1..=12).contains(n))
    {
        let c = char::from_u32(0xf704 + n as u32 - 1)?;
        return Some(Key {
            code: F_KEYS[n - 1],
            plain: c,
            shifted: c,
            flags: FUNCTION,
            modifier: None,
        });
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let (plain, shifted, code) = *US.iter().find(|k| k.0 == c || k.1 == c)?;
    Some(Key {
        code,
        plain,
        shifted,
        // A capital or a shifted sign is typed with Shift.
        flags: if c == shifted && c != plain { SHIFT } else { 0 },
        modifier: None,
    })
}

/// Whether a chord going down on a focused <select> opens its menu, as Space and the up and
/// down arrows do on a Mac; Tab, Escape, Enter and the rest don't.
pub fn opens_menu(chord: &str) -> bool {
    let Ok((_, last)) = self::chord(chord) else {
        return false;
    };
    key(last).is_some_and(|k| matches!(k.code, 0x31 | 0x7D | 0x7E))
}

/// `Meta+Shift+a`: the modifiers' names and the key's; `+` alone, or last, is the plus key.
pub fn chord(chord: &str) -> Result<(Vec<&str>, &str), String> {
    let (mods, last) = match chord.strip_suffix("++") {
        Some(mods) => (mods, "+"),
        None => match chord.rsplit_once('+') {
            Some((mods, last)) if !last.is_empty() => (mods, last),
            _ => ("", chord),
        },
    };
    let mods: Vec<&str> = mods.split('+').filter(|m| !m.is_empty()).collect();
    for m in &mods {
        if key(m).and_then(|k| k.modifier).is_none() {
            return Err(format!(
                "Not a modifier: {m} (Meta, Control, Alt, Shift) in {chord}"
            ));
        }
    }
    if key(last).is_none() {
        return Err(format!(
            "No key {last:?} on a US keyboard: a name (Enter, Tab, ArrowDown, F5, Shift) or a \
             character it types. Text of any language goes in with `type`"
        ));
    }
    Ok((mods, last))
}

/// What the Edit menu does for a ⌘ key the page let through, done in the page itself: a key
/// event alone selects or copies nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
}

/// What a key command asks of the tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Keys {
    /// A chord pressed and let go, or half of it for `press --hold`: to the key down, or the
    /// rest.
    Press(String, Half),
    Down(String),
    Up(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Half {
    Both,
    Down,
    Up,
}

/// The keys an agent holds down on a tab, kept from one command to the next until it lets them
/// go: modifiers go with later keys and clicks, and a held key (a game's W) stays down.
#[derive(Default, Debug)]
pub struct Held {
    flags: u64,
    keys: Vec<Key>,
}

impl Held {
    /// The modifiers held, as NSEventModifierFlags.
    pub fn flags(&self) -> u64 {
        self.flags
    }

    /// Whether any key or modifier is held down.
    pub fn any(&self) -> bool {
        self.flags != 0 || !self.keys.is_empty()
    }

    fn holds(&self, key: &Key) -> bool {
        self.keys.iter().any(|k| k.code == key.code)
    }

    /// Every held key let go, then every modifier: the pane that held them closed.
    pub fn release_all(&mut self) -> Vec<KeyStep> {
        let mut steps: Vec<KeyStep> = self
            .keys
            .drain(..)
            .map(|k| KeyStep::Up(k.stroke(self.flags)))
            .collect();
        for (_, flag, code) in MODIFIERS {
            if self.flags & flag != 0 {
                self.flags &= !flag;
                steps.push(KeyStep::Flags {
                    code,
                    flags: self.flags,
                });
            }
        }
        steps
    }

    /// A chord pressed and let go: its modifiers down that aren't already, the key down and up,
    /// those modifiers up again; held ones stay as they were. With it, what the Edit menu would
    /// do for it. Halved, it stops at the key down, or goes on from there.
    pub fn press(&self, chord: &str, half: Half) -> Result<(Vec<KeyStep>, Option<Edit>), String> {
        let (mods, last) = self::chord(chord)?;
        let key = self::key(last).ok_or("No such key")?;
        let mut flags = self.flags;
        let mut steps = vec![];
        let mut added = vec![];
        for m in mods.iter().filter_map(|m| self::key(m)) {
            let flag = m.modifier.unwrap_or_default();
            if flags & flag == 0 {
                flags |= flag;
                steps.push(KeyStep::Flags {
                    code: m.code,
                    flags,
                });
                added.push((m.code, flag));
            }
        }
        let mut edit = None;
        let mut up_at = steps.len();
        match key.modifier {
            Some(flag) if flags & flag == 0 => {
                steps.push(KeyStep::Flags {
                    code: key.code,
                    flags: flags | flag,
                });
                up_at = steps.len();
                steps.push(KeyStep::Flags {
                    code: key.code,
                    flags,
                });
            }
            Some(_) => {}
            // Held down already (`key down`): a key can't go down twice.
            None if self.holds(&key) => {
                return Err(format!(
                    "{last} is held down already: `key up {last}` lets it go"
                ))
            }
            None => {
                let stroke = key.stroke(flags);
                edit = edit_of(stroke.flags, key.plain);
                steps.push(KeyStep::Down(stroke.clone()));
                up_at = steps.len();
                steps.push(KeyStep::Up(stroke));
            }
        }
        for (code, flag) in added.into_iter().rev() {
            flags &= !flag;
            steps.push(KeyStep::Flags { code, flags });
        }
        Ok(match half {
            Half::Both => (steps, edit),
            Half::Down => (steps[..up_at].to_vec(), edit),
            Half::Up => (steps.split_off(up_at), None),
        })
    }

    /// A key held down from now: a modifier with what comes after, any other until `up`.
    pub fn down(&mut self, name: &str) -> Result<Vec<KeyStep>, String> {
        let key = self::key(name).ok_or_else(|| unknown(name))?;
        match key.modifier {
            Some(flag) if self.flags & flag != 0 => Err(format!("{name} is held already")),
            Some(flag) => {
                self.flags |= flag;
                Ok(vec![KeyStep::Flags {
                    code: key.code,
                    flags: self.flags,
                }])
            }
            None if self.holds(&key) => Err(format!("{name} is held already")),
            None => {
                let down = KeyStep::Down(key.stroke(self.flags));
                self.keys.push(key);
                Ok(vec![down])
            }
        }
    }

    /// A held key let go.
    pub fn up(&mut self, name: &str) -> Result<Vec<KeyStep>, String> {
        let key = self::key(name).ok_or_else(|| unknown(name))?;
        let held = match key.modifier {
            Some(flag) => self.flags & flag != 0,
            None => self.holds(&key),
        };
        if !held {
            return Err(format!("{name} isn't held: `key down {name}` first"));
        }
        Ok(match key.modifier {
            Some(flag) => {
                self.flags &= !flag;
                vec![KeyStep::Flags {
                    code: key.code,
                    flags: self.flags,
                }]
            }
            None => {
                self.keys.retain(|k| k.code != key.code);
                vec![KeyStep::Up(key.stroke(self.flags))]
            }
        })
    }
}

pub fn unknown(name: &str) -> String {
    format!("No key {name:?} on a US keyboard: Enter, Tab, ArrowDown, F5, Shift, w, ...")
}

/// ⌘A, ⌘C, ⌘X, ⌘V, ⌘Z and ⇧⌘Z, with no other modifier.
fn edit_of(flags: u64, plain: char) -> Option<Edit> {
    let mods = flags & (SHIFT | CONTROL | OPTION | COMMAND);
    match (mods, plain) {
        (COMMAND, 'a') => Some(Edit::SelectAll),
        (COMMAND, 'c') => Some(Edit::Copy),
        (COMMAND, 'x') => Some(Edit::Cut),
        (COMMAND, 'v') => Some(Edit::Paste),
        (COMMAND, 'z') => Some(Edit::Undo),
        (m, 'z') if m == COMMAND | SHIFT => Some(Edit::Redo),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turkish letters, and any other a US keyboard has no key for, are refused by name, with
    /// the way to type them: never sent as some other key.
    #[test]
    fn letters_no_us_key_types_are_refused_and_sent_to_type() {
        let mut held = Held::default();
        for c in [
            "ğ", "ü", "ş", "ı", "ö", "ç", "Ğ", "Ü", "Ş", "İ", "Ö", "Ç", "é", "ß", "€", "£", "§",
            "±", "ä", "ñ", "日", "😀", "\t", "\n", "\u{0}",
        ] {
            assert_eq!(key(c), None, "{c:?}");
            let e = chord(c).unwrap_err();
            assert!(e.contains("`type`"), "{c:?}: {e}");
            assert!(chord(&format!("Meta+{c}")).is_err(), "Meta+{c:?}");
            assert!(held.press(c, Half::Both).is_err(), "{c:?}");
            assert!(held.down(c).is_err(), "{c:?}");
            assert!(held.up(c).is_err(), "{c:?}");
        }
        // Lowercasing İ or ı mustn't land on i's key, nor K (Kelvin sign) on k's.
        for c in ["İ", "ı", "\u{212a}", "\u{17f}"] {
            assert_eq!(key(c), None, "{c:?}");
        }
        assert_eq!(held.flags(), 0);
    }
}
