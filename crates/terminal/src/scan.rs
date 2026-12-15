//! The few sequences alacritty's parser leaves unhandled that the pane acts on: OSC 133 (command
//! marks), OSC 7 (the shell's folder), OSC 7501 (a program's status), XTVERSION (CSI > q) and the
//! color scheme query (CSI ? 996 n). Watched alongside the parser, with
//! where each one ends, so a mark lands where the cursor was at it. Plain text is skipped a chunk
//! at a time; OSCs of other numbers (an OSC 52 of megabytes) aren't kept.
//!
//! It also bounds what alacritty's parser holds: vte keeps an OSC's bytes in a buffer that only
//! grows, so one past `MAX_OSC` is cut (`CutOsc`) and the rest of it skipped, and after a big one
//! the pane starts a fresh parser.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// What follows `133;`.
    Mark(String),
    /// An OSC 133 past MAX_KEPT: what follows `133;` up to there, to a whole character.
    CutMark(String),
    /// What follows `7;`: a file URL.
    Cwd(String),
    /// A notification escape: OSC 9, 777 or 99, and what follows its number.
    Notify(u32, String),
    /// What follows `7501;`: a program's status, or `?`, the probe for it.
    ProgramStatus(String),
    XtVersion,
    /// CSI ? 996 n: is the background dark or light.
    ColorScheme,
    /// CSI 16 t: cell size in pixels.
    CellSizePixels,
    SyncEnd,
    /// Kitty Graphics Protocol APC (`ESC _ G <payload> ESC \`).
    KittyGraphics(Vec<u8>),
    /// iTerm2 Inline Images Protocol OSC (`ESC ] 1337;File=<payload> BEL|ST`).
    ItermImage(Vec<u8>),
    /// An OSC past MAX_OSC: cancel it in the parser and skip what's left of it.
    CutOsc,
    /// The cut OSC ended here; `esc`: an ESC that ended it, to feed first.
    OscSkipped {
        esc: bool,
    },
    /// An OSC past BIG_OSC ended (whole): the parser's buffer stayed that big.
    BigOscEnded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    Csi,
    Osc,
    OscEsc,
    Skip,
    SkipEsc,
    ApcFirst,
    Apc,
    ApcEsc,
    ApcSkip,
    ApcSkipEsc,
}

/// Longer than our zsh's marks (its command line is cut at 200 characters, encoded); fish's command
/// line comes whole, so a longer mark keeps this much of it.
const MAX_KEPT: usize = 4096;
const MAX_CSI: usize = 16;
/// An OSC 52 of the most the clipboard takes (about 1 MB decoded) fits.
pub const MAX_OSC: usize = 1_500_000;
/// Past this an OSC's buffer is worth giving back.
const BIG_OSC: usize = 64 * 1024;
/// Maximum single Kitty Graphics APC payload kept (8 MiB; chunked payloads are typically 4 KiB).
pub const MAX_APC: usize = 8 * 1024 * 1024;

pub struct Scanner {
    state: State,
    buf: Vec<u8>,
    /// Whether this OSC's payload is still kept: its number may be one we read.
    keep: bool,
    /// An OSC 133 that grew past MAX_KEPT: its start is kept, the rest passed over.
    cut: bool,
    /// An OSC 1337;File= inline image payload: kept up to MAX_OSC.
    iterm_file: bool,
    /// This OSC's length so far.
    osc_len: usize,
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner {
            state: State::Ground,
            buf: Vec::new(),
            keep: true,
            cut: false,
            iterm_file: false,
            osc_len: 0,
        }
    }
}

impl Scanner {
    /// Feeds `bytes`; each find comes with the offset just past its last byte.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<(usize, Found)>) {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            match self.state {
                State::Ground => match bytes[i..].iter().position(|&b| b == 0x1b) {
                    Some(at) => {
                        i += at;
                        self.state = State::Esc;
                    }
                    None => return,
                },
                State::Esc => {
                    self.state = match b {
                        b'[' => State::Csi,
                        b']' => State::Osc,
                        b'_' => State::ApcFirst,
                        0x1b => State::Esc,
                        _ => State::Ground,
                    };
                    self.buf.clear();
                    self.keep = true;
                    self.cut = false;
                    self.iterm_file = false;
                    self.osc_len = 0;
                }
                State::Csi => match b {
                    0x40..=0x7e => {
                        match (b, &self.buf[..]) {
                            (b'q', b">" | b">0") => out.push((i + 1, Found::XtVersion)),
                            (b'n', b"?996") => out.push((i + 1, Found::ColorScheme)),
                            (b'l', b"?2026") => out.push((i + 1, Found::SyncEnd)),
                            (b't', b"16") => out.push((i + 1, Found::CellSizePixels)),
                            _ => {}
                        }
                        self.state = State::Ground;
                    }
                    0x1b => self.state = State::Esc,
                    0x18 | 0x1a => self.state = State::Ground,
                    0x20..=0x3f if self.buf.len() < MAX_CSI => self.buf.push(b),
                    _ => {}
                },
                State::Osc => match b {
                    0x07 => {
                        self.end_osc(i + 1, out);
                    }
                    0x1b => self.state = State::OscEsc,
                    0x18 | 0x1a => self.state = State::Ground,
                    _ if self.keep && !self.cut => {
                        self.osc_len += 1;
                        self.buf.push(b);
                        self.check_number();
                    }
                    _ => {
                        // A payload not kept (an OSC 52's) or kept whole: on to its end, or the cap.
                        let room = MAX_OSC.saturating_sub(self.osc_len);
                        let rest = &bytes[i..bytes.len().min(i + room)];
                        match rest
                            .iter()
                            .position(|&b| matches!(b, 0x07 | 0x1b | 0x18 | 0x1a))
                        {
                            Some(at) => {
                                self.osc_len += at;
                                i += at;
                            }
                            None => {
                                self.osc_len += rest.len();
                                i += rest.len();
                                if self.osc_len >= MAX_OSC {
                                    out.push((i, Found::CutOsc));
                                    self.state = State::Skip;
                                }
                            }
                        }
                        continue;
                    }
                },
                State::Skip => match bytes[i..]
                    .iter()
                    .position(|&b| matches!(b, 0x07 | 0x1b | 0x18 | 0x1a))
                {
                    Some(at) => {
                        i += at;
                        if bytes[i] == 0x1b {
                            self.state = State::SkipEsc;
                        } else {
                            out.push((i + 1, Found::OscSkipped { esc: false }));
                            self.state = State::Ground;
                        }
                    }
                    None => return,
                },
                State::SkipEsc => {
                    if b == b'\\' {
                        out.push((i + 1, Found::OscSkipped { esc: false }));
                        self.state = State::Ground;
                    } else {
                        // An escape that starts something else: it goes to the parser again.
                        out.push((i, Found::OscSkipped { esc: true }));
                        self.state = State::Esc;
                        continue;
                    }
                }
                State::OscEsc => {
                    if b == b'\\' {
                        self.end_osc(i + 1, out);
                    } else {
                        // Another escape cut the OSC short: this byte follows that ESC.
                        self.state = State::Esc;
                        continue;
                    }
                }
                State::ApcFirst => match b {
                    b'G' => self.state = State::Apc,
                    0x1b => self.state = State::ApcSkipEsc,
                    0x18 | 0x1a => self.state = State::Ground,
                    _ => self.state = State::ApcSkip,
                },
                State::Apc => match b {
                    0x1b => self.state = State::ApcEsc,
                    0x18 | 0x1a => {
                        self.buf = Vec::new();
                        self.state = State::Ground;
                    }
                    _ => {
                        let room = MAX_APC.saturating_sub(self.buf.len());
                        let rest = &bytes[i..bytes.len().min(i + room)];
                        match rest.iter().position(|&c| matches!(c, 0x1b | 0x18 | 0x1a)) {
                            Some(at) => {
                                self.buf.extend_from_slice(&rest[..at]);
                                i += at;
                            }
                            None => {
                                self.buf.extend_from_slice(rest);
                                i += rest.len();
                                if self.buf.len() >= MAX_APC {
                                    self.buf = Vec::new();
                                    self.state = State::ApcSkip;
                                }
                            }
                        }
                        continue;
                    }
                },
                State::ApcEsc => {
                    if b == b'\\' {
                        let data = std::mem::take(&mut self.buf);
                        out.push((i + 1, Found::KittyGraphics(data)));
                        self.state = State::Ground;
                    } else {
                        self.buf = Vec::new();
                        self.state = State::Esc;
                        continue;
                    }
                }
                State::ApcSkip => match bytes[i..]
                    .iter()
                    .position(|&c| matches!(c, 0x1b | 0x18 | 0x1a))
                {
                    Some(at) => {
                        i += at;
                        if bytes[i] == 0x1b {
                            self.state = State::ApcSkipEsc;
                        } else {
                            self.state = State::Ground;
                        }
                    }
                    None => return,
                },
                State::ApcSkipEsc => {
                    if b == b'\\' {
                        self.state = State::Ground;
                    } else {
                        self.state = State::Esc;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    /// Stops keeping a payload once its number isn't one we read, or it's grown past any mark.
    fn check_number(&mut self) {
        if self.iterm_file {
            if self.osc_len >= MAX_OSC {
                self.keep = false;
                self.iterm_file = false;
                self.buf = Vec::new();
            }
            return;
        }
        if self.buf.len() > MAX_KEPT {
            // A C mark's command line can be any length: its start names the command.
            if self.buf.starts_with(b"133;") {
                self.buf.truncate(MAX_KEPT);
                self.cut = true;
            } else {
                self.keep = false;
            }
            return;
        }
        let number_done = self.buf.last() == Some(&b';') || self.buf.len() > 4;
        if number_done {
            let number = self.buf.split(|&b| b == b';').next().unwrap_or(&[]);
            if number == b"1337" {
                const PREFIX: &[u8] = b"1337;File=";
                if self.buf.len() >= PREFIX.len() {
                    if self.buf.starts_with(PREFIX) {
                        self.iterm_file = true;
                    } else {
                        self.keep = false;
                    }
                } else if !PREFIX.starts_with(&self.buf) {
                    self.keep = false;
                }
            } else if !matches!(number, b"133" | b"7" | b"9" | b"777" | b"99" | b"7501") {
                self.keep = false;
            }
        }
    }

    fn end_osc(&mut self, end: usize, out: &mut Vec<(usize, Found)>) {
        self.state = State::Ground;
        if self.osc_len > BIG_OSC {
            out.push((end, Found::BigOscEnded));
        }
        if !self.keep {
            self.iterm_file = false;
            return;
        }
        if self.iterm_file {
            self.iterm_file = false;
            const PREFIX_LEN: usize = b"1337;File=".len();
            if self.buf.len() > PREFIX_LEN {
                out.push((end, Found::ItermImage(self.buf[PREFIX_LEN..].to_vec())));
            }
            self.buf = Vec::new();
            return;
        }
        if self.cut
            && let Err(e) = std::str::from_utf8(&self.buf)
            && e.error_len().is_none()
        {
            self.buf.truncate(e.valid_up_to());
        }
        let text = String::from_utf8_lossy(&self.buf);
        if let Some(mark) = text.strip_prefix("133;") {
            let mark = mark.to_string();
            out.push((
                end,
                if self.cut {
                    Found::CutMark(mark)
                } else {
                    Found::Mark(mark)
                },
            ));
        } else if let Some(url) = text.strip_prefix("7;") {
            out.push((end, Found::Cwd(url.to_string())));
        } else if let Some(data) = text.strip_prefix("7501;") {
            out.push((end, Found::ProgramStatus(data.to_string())));
        } else {
            for code in [9, 777, 99] {
                if let Some(data) = text.strip_prefix(&format!("{code};")) {
                    out.push((end, Found::Notify(code, data.to_string())));
                }
            }
        }
        self.buf = Vec::new();
    }
}

/// The folder an OSC 7 names: `file://host/path`, percent-encoded. Only this machine's.
pub fn cwd_from_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    if !host.is_empty() && host != "localhost" && !host_is_this_machine(host) {
        return None;
    }
    let path = &rest[slash..];
    let mut out = Vec::with_capacity(path.len());
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = path
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

pub(crate) fn host_is_this_machine(host: &str) -> bool {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is ours and its length is passed.
        let ok = unsafe { libc_gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
        if ok {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..len]);
            let short = |s: &str| s.split('.').next().unwrap_or(s).to_ascii_lowercase();
            return short(&name) == short(host);
        }
    }
    let _ = host;
    false
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "gethostname"]
    fn libc_gethostname(name: *mut std::ffi::c_char, len: usize) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(chunks: &[&[u8]]) -> Vec<(usize, usize, Found)> {
        let mut s = Scanner::default();
        let mut all = vec![];
        for (n, chunk) in chunks.iter().enumerate() {
            let mut out = vec![];
            s.feed(chunk, &mut out);
            all.extend(out.into_iter().map(|(at, f)| (n, at, f)));
        }
        all
    }

    #[test]
    fn marks_folders_and_xtversion_with_where_they_end() {
        let bytes = b"hi\x1b]133;A\x07$ \x1b]133;D;0\x1b\\\x1b[>q\x1b]7;file:///tmp\x07";
        let found = scan(&[bytes]);
        assert_eq!(
            found,
            vec![
                (0, 10, Found::Mark("A".into())),
                (0, 23, Found::Mark("D;0".into())),
                (0, 27, Found::XtVersion),
                (0, 43, Found::Cwd("file:///tmp".into())),
            ]
        );
    }

    #[test]
    fn a_sequence_split_across_reads_is_found_where_it_ends() {
        let found = scan(&[b"\x1b]13", b"3;C;cmdline=ls -l", b"\x07rest"]);
        assert_eq!(found, vec![(2, 1, Found::Mark("C;cmdline=ls -l".into()))]);
        assert_eq!(
            scan(&[b"\x1b", b"[>0", b"q"]),
            vec![(2, 1, Found::XtVersion)]
        );
    }

    #[test]
    fn other_sequences_are_passed_over_and_big_oscs_not_kept() {
        let mut big = b"\x1b]52;c;".to_vec();
        big.extend(std::iter::repeat_n(b'A', 100_000));
        big.extend(b"\x07\x1b]133;B\x07");
        let mut s = Scanner::default();
        let mut out = vec![];
        s.feed(&big, &mut out);
        assert_eq!(
            out,
            vec![
                (big.len() - 8, Found::BigOscEnded),
                (big.len(), Found::Mark("B".into()))
            ]
        );
        assert!(s.buf.capacity() < MAX_KEPT * 2);
        // DA2 and DECSCUSR aren't XTVERSION; an ESC inside an OSC ends it.
        assert!(scan(&[b"\x1b[>c\x1b[2 q\x1b[>1q"]).is_empty());
        assert_eq!(
            scan(&[b"\x1b]133;A\x1b[>q"]),
            vec![(0, 11, Found::XtVersion)]
        );
        assert!(scan(&[b"\x1b]1337;SetMark\x07"]).is_empty());
        assert_eq!(
            scan(&[b"\x1b]9;Claude needs you\x07\x1b]777;notify;T;B\x1b\\"]),
            vec![
                (0, 21, Found::Notify(9, "Claude needs you".into())),
                (0, 39, Found::Notify(777, "notify;T;B".into())),
            ]
        );
    }

    #[test]
    fn program_status_and_the_color_scheme_query_are_found() {
        assert_eq!(
            scan(&[b"\x1b]7501;?\x1b\\\x1b[c\x1b]7501;state=idle:app=x\x07\x1b[?996n"]),
            vec![
                (0, 10, Found::ProgramStatus("?".into())),
                (0, 37, Found::ProgramStatus("state=idle:app=x".into())),
                (0, 44, Found::ColorScheme),
            ]
        );
        // Other numbers that start the same aren't kept; DSR 6 isn't the scheme query.
        assert!(scan(&[b"\x1b]75012;x\x07\x1b]750;x\x07\x1b[?6n\x1b[996n"]).is_empty());
    }

    #[test]
    fn an_osc_7_names_a_folder_on_this_machine() {
        assert_eq!(
            cwd_from_url("file:///Users/me/Ekran%20Resmi").as_deref(),
            Some("/Users/me/Ekran Resmi")
        );
        assert_eq!(
            cwd_from_url("file://localhost/tmp").as_deref(),
            Some("/tmp")
        );
        assert_eq!(cwd_from_url("file://some-other-host.example/tmp"), None);
        assert_eq!(cwd_from_url("http://x/tmp"), None);
    }

    #[test]
    fn an_osc_past_the_cap_is_cut_and_the_rest_skipped() {
        let mut s = Scanner::default();
        let mut out = vec![];
        s.feed(b"\x1b]52;c;", &mut out);
        let chunk = vec![b'A'; 1 << 20];
        s.feed(&chunk, &mut out);
        assert!(out.is_empty());
        s.feed(&chunk, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, Found::CutOsc);
        out.clear();
        s.feed(&chunk, &mut out);
        s.feed(b"AAA\x07ok", &mut out);
        assert_eq!(out, vec![(4, Found::OscSkipped { esc: false })]);
        // Ended by another sequence's ESC: that ESC is the parser's again.
        let mut s = Scanner::default();
        let mut out = vec![];
        s.feed(b"\x1b]52;c;", &mut out);
        s.feed(&vec![b'A'; MAX_OSC + 10], &mut out);
        s.feed(b"\x1b", &mut out);
        s.feed(b"[>q", &mut out);
        assert_eq!(
            out[1..],
            [(0, Found::OscSkipped { esc: true }), (3, Found::XtVersion)]
        );
    }

    /// fish sends the command line whole: a mark past MAX_KEPT keeps its start, so the command
    /// still gets its mark, its time and its notification.
    #[test]
    fn a_mark_past_the_cap_keeps_its_start_to_a_whole_character() {
        let mut bytes = b"\x1b]133;C;cmdline=echo ".to_vec();
        bytes.extend("ş".repeat(3000).as_bytes());
        bytes.push(0x07);
        let end = bytes.len();
        bytes.extend(b"\x1b]133;D;0\x07");
        let (a, b) = bytes.split_at(1000);
        let found = scan(&[a, b]);
        let [(1, at, Found::CutMark(data)), (1, _, Found::Mark(d))] = &found[..] else {
            panic!("{found:?}")
        };
        assert_eq!((*at, d.as_str()), (end - 1000, "D;0"));
        // "133;C;cmdline=echo " is odd: the cut falls inside a ş.
        assert_eq!(data.len(), MAX_KEPT - "133;".len() - 1);
        assert!(data.starts_with("C;cmdline=echo şş") && data.ends_with('ş'));
        // Past the cap another number's payload is still dropped: a cut folder would be wrong.
        let mut seven = b"\x1b]7;file:///".to_vec();
        seven.extend(std::iter::repeat_n(b'a', MAX_KEPT));
        seven.push(0x07);
        assert!(scan(&[&seven]).is_empty());
    }

    #[test]
    fn a_big_osc_that_ends_says_so() {
        let mut big = b"\x1b]52;c;".to_vec();
        big.extend(std::iter::repeat_n(b'A', 100_000));
        big.push(0x07);
        let found = scan(&[&big]);
        assert_eq!(found, vec![(0, big.len(), Found::BigOscEnded)]);
    }

    #[test]
    fn kitty_apc_iterm_image_and_cell_size_query_are_found_across_chunks() {
        let found = scan(&[
            b"\x1b[16t\x1b_Gi=31,a=q;",
            b"AAAA\x1b\\\x1b_Xignored\x1b\\\x1b]1337;File=inline=1:AQID\x07\x1b]1337;SetMark\x07",
        ]);
        assert_eq!(
            found,
            vec![
                (0, 5, Found::CellSizePixels),
                (1, 6, Found::KittyGraphics(b"i=31,a=q;AAAA".to_vec())),
                (1, 44, Found::ItermImage(b"inline=1:AQID".to_vec())),
            ]
        );
    }
}
