//! Floating ⌘-hover (Ctrl-hover on Linux) preview card for files in the terminal and explorer:
//! raster images, live animated GIF/WebP/APNG, SVGs, aspect- and size-aware video previews
//! (AVFoundation on macOS), PDF first-page thumbnails (PDFKit on macOS), and short code/text
//! snippets centered on a link's `:line` when present.
//!
//! All disk I/O and media decoding run off the UI thread (`cx.background_spawn`). Every GPU
//! texture (`Arc<RenderImage>`) is returned via `cx.drop_image` on replacement and on release so
//! memory stays flat across repeated hovers.

use std::fs::File;
use std::io::Read as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gitviber_diff::language::language_for;
use gitviber_diff::raster::{self, Next, Player};
use gitviber_ui::ActiveAppTheme as _;
use gitviber_ui::memory::Live;
use gitviber_ui::widgets::FileIcon;
use gpui_kit::base::input::Rope;
use gpui_kit::base::text::{TextView, TextViewState, TextViewStyle};
use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DevicePixels, Entity, FontWeight, Global,
    HighlightStyle, ImageSource, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, Point, Render, RenderImage, Resource, SharedString,
    StyleRefinement, Styled as _, StyledImage as _, StyledText, SvgRenderer, SvgSize, Task, Window,
    anchored, deferred, div, img, point, prelude::FluentBuilder as _, px, relative, rems, size,
};

use crate::media::{MediaKind, media_kind};

/// Debounce before starting disk reads / decoders when sweeping across links with ⌘ held.
const DEBOUNCE: Duration = Duration::from_millis(130);
/// Polling interval when waiting for the next animated GIF/WebP/APNG frame.
const ANIM_RETRY: Duration = Duration::from_millis(15);
/// Dwell per storyboard frame in a looping video preview.
#[cfg(target_os = "macos")]
const VIDEO_FRAME_STEP: Duration = Duration::from_millis(480);

/// Raster image hover cap: larger files show a fast metadata card instead of decoding on hover.
const MAX_IMAGE_BYTES: u64 = 64 << 20;
/// SVG hover cap.
const MAX_SVG_BYTES: u64 = 4 << 20;
/// Text/code hover read cap (enough to reach most `:line` targets without loading huge logs).
const MAX_TEXT_READ: usize = 256 << 10;
/// Maximum lines shown in a code/text snippet card.
const MAX_CODE_LINES: usize = 12;
/// Maximum displayed characters per code snippet line.
const MAX_CODE_LINE_CHARS: usize = 86;
/// Maximum source bytes parsed by tree-sitter for hover syntax highlighting.
const MAX_HIGHLIGHT_BYTES: usize = 64 << 10;
/// Lookback bytes parsed before a deep `:line` focus so multi-line constructs stay accurate.
const HIGHLIGHT_LOOKBACK_BYTES: usize = 16 << 10;
/// Maximum bytes passed to `TextViewState::markdown` for a hover preview card.
const MAX_MD_PREVIEW_BYTES: usize = 4 << 10;
/// Maximum non-frontmatter lines included in a Markdown hover preview card.
const MAX_MD_PREVIEW_LINES: usize = 28;
/// Videos up to this size decode a short looping storyboard; larger videos grab only 1 poster
/// keyframe so multi-GB recordings open instantaneously with constant memory.
#[cfg(any(target_os = "macos", test))]
const VIDEO_ANIM_MAX_BYTES: u64 = 100 << 20;
/// Smaller videos get slightly denser storyboard sampling.
#[cfg(any(target_os = "macos", test))]
const VIDEO_FINE_ANIM_MAX_BYTES: u64 = 25 << 20;

/// Where a previewed file lives on disk, resolved off the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewPath {
    /// A file inside an open repository: resolved and confined via `gitviber_core::fs::resolve`.
    Repo { root: PathBuf, rel: String },
    /// A file outside the repository (e.g. `/tmp/shot.png`, `~/Desktop/demo.mp4`).
    External(PathBuf),
}

/// What to preview when ⌘-hovering a file link or explorer row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewTarget {
    pub path: PreviewPath,
    /// Display name or relative path shown in the card footer.
    pub label: String,
    /// Optional 1-based line number (e.g. from a terminal `file.rs:42` link).
    pub line: Option<u32>,
}

impl PreviewTarget {
    pub fn repo(root: PathBuf, rel: String, line: Option<u32>) -> Self {
        PreviewTarget {
            label: rel.clone(),
            path: PreviewPath::Repo { root, rel },
            line,
        }
    }

    pub fn external(path: PathBuf, label: String, line: Option<u32>) -> Self {
        PreviewTarget {
            path: PreviewPath::External(path),
            label,
            line,
        }
    }

    fn icon_path(&self) -> String {
        match &self.path {
            PreviewPath::Repo { rel, .. } => rel.clone(),
            PreviewPath::External(p) => p.to_string_lossy().into_owned(),
        }
    }
}

/// Counts active hover previews so `ShortcutOverlay` suppresses its hold-⌘ cheatsheet while
/// the user is inspecting a preview card.
#[derive(Default)]
struct HoverPreviewActive(usize);
impl Global for HoverPreviewActive {}

/// Whether any hover preview is currently open in the app.
pub fn is_active(cx: &App) -> bool {
    cx.try_global::<HoverPreviewActive>()
        .is_some_and(|a| a.0 > 0)
}

fn inc_active(cx: &mut App) {
    cx.default_global::<HoverPreviewActive>().0 += 1;
}

fn dec_active(cx: &mut App) {
    if cx.has_global::<HoverPreviewActive>() {
        let a = cx.global_mut::<HoverPreviewActive>();
        a.0 = a.0.saturating_sub(1);
    }
}

/// Fits a natural `(w, h)` inside aspect-aware logical bounds (never upscaling):
/// landscape -> 380×250, portrait -> 250×360, square-ish -> 300×300.
pub(crate) fn fit_preview_size(w: u32, h: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (280, 180);
    }
    let ratio = w as f32 / h as f32;
    let (max_w, max_h): (f32, f32) = if ratio > 1.15 {
        (380., 250.)
    } else if ratio < 1.0 / 1.15 {
        (250., 360.)
    } else {
        (300., 300.)
    };
    let scale = (max_w / w as f32).min(max_h / h as f32).min(1.0);
    (
        (w as f32 * scale).round().max(1.) as u32,
        (h as f32 * scale).round().max(1.) as u32,
    )
}

/// How many storyboard frames to sample for a video of `bytes` size and `duration_secs` length.
/// Returns 1 for very large or very short videos (instant single poster frame).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn video_storyboard_count(bytes: u64, duration_secs: f64) -> usize {
    if !duration_secs.is_finite() || duration_secs < 1.5 || bytes > VIDEO_ANIM_MAX_BYTES {
        return 1;
    }
    if bytes <= VIDEO_FINE_ANIM_MAX_BYTES {
        8
    } else {
        5
    }
}

/// Formats seconds as `m:ss` or `h:mm:ss`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0. {
        return "0:00".into();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Decoded payload produced off the UI thread.
type HighlightRuns = Vec<(Range<usize>, HighlightStyle)>;

enum Decoded {
    Image {
        image: Arc<RenderImage>,
        display: (u32, u32),
        badge: Option<&'static str>,
        meta: String,
    },
    Animated {
        player: Player,
        display: (u32, u32),
        badge: &'static str,
        meta: String,
    },
    #[cfg(target_os = "macos")]
    VideoFrames {
        frames: Vec<Arc<RenderImage>>,
        display: (u32, u32),
        badge: &'static str,
        meta: String,
    },
    Code {
        lines: Vec<(u32, String, HighlightRuns)>,
        highlight: Option<u32>,
        meta: String,
    },
    Markdown {
        source: String,
        meta: String,
    },
    Info {
        badge: &'static str,
        meta: String,
    },
}

enum PreviewBody {
    Idle,
    Loading,
    Visual {
        image: Arc<RenderImage>,
        display: (u32, u32),
        frames: Vec<Arc<RenderImage>>,
        frame_idx: usize,
        badge: Option<&'static str>,
        meta: SharedString,
    },
    Code {
        lines: Vec<(u32, SharedString, HighlightRuns)>,
        highlight: Option<u32>,
        meta: SharedString,
    },
    Markdown {
        state: Entity<TextViewState>,
        meta: SharedString,
    },
    Info {
        badge: &'static str,
        meta: SharedString,
    },
}

pub struct HoverPreview {
    target: Option<PreviewTarget>,
    anchor: Point<Pixels>,
    body: PreviewBody,
    syntax: Option<Arc<HighlightTheme>>,
    player: Option<Player>,
    active_counted: bool,
    _load: Task<()>,
    _anim: Task<()>,
    _release: gpui_kit::Subscription,
    _live: Live,
}

impl HoverPreview {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let release = cx.on_release(|this: &mut Self, cx| {
            if this.active_counted {
                this.active_counted = false;
                dec_active(cx);
            }
            let imgs = this.take_images();
            if !imgs.is_empty() {
                cx.defer(move |cx| {
                    for img in imgs {
                        cx.drop_image(img, None);
                    }
                });
            }
        });
        HoverPreview {
            target: None,
            anchor: point(px(0.), px(0.)),
            body: PreviewBody::Idle,
            syntax: None,
            player: None,
            active_counted: false,
            _load: Task::ready(()),
            _anim: Task::ready(()),
            _release: release,
            _live: Live::new("HoverPreview"),
        }
    }

    pub fn is_showing(&self) -> bool {
        self.target.is_some()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.target.is_none() && !self.active_counted {
            return;
        }
        self.target = None;
        self.syntax = None;
        self._load = Task::ready(());
        self._anim = Task::ready(());
        self.player = None;
        self.drop_images(cx);
        self.body = PreviewBody::Idle;
        if self.active_counted {
            self.active_counted = false;
            dec_active(cx);
        }
        cx.notify();
    }

    /// Updates the hovered file and anchor point. Identical targets only reposition the card.
    pub fn set_target(
        &mut self,
        target: Option<PreviewTarget>,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target else {
            self.clear(cx);
            return;
        };
        let syntax = gitviber_ui::theme::syntax::current(cx);
        let same_syntax = !matches!(self.body, PreviewBody::Code { .. })
            || self
                .syntax
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, &syntax));
        if self.target.as_ref() == Some(&target) && same_syntax {
            if self.anchor != anchor {
                self.anchor = anchor;
                cx.notify();
            }
            return;
        }
        self.anchor = anchor;
        self.target = Some(target.clone());
        self.syntax = Some(syntax.clone());
        if !self.active_counted {
            self.active_counted = true;
            inc_active(cx);
        }
        self._anim = Task::ready(());
        self.player = None;
        self.drop_images(cx);
        self.body = PreviewBody::Loading;
        let svg_renderer = cx.svg_renderer();
        let wanted = target.clone();
        self._load = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let decoded = cx
                .background_executor()
                .spawn(async move { load_preview(&wanted, &svg_renderer, &syntax) })
                .await;
            _ = this.update(cx, |this, cx| {
                if this.target.as_ref() != Some(&target) {
                    if let Some(d) = decoded {
                        drop_decoded_images(d, cx);
                    }
                    return;
                }
                match decoded {
                    Some(Decoded::Image {
                        image,
                        display,
                        badge,
                        meta,
                    }) => {
                        this.body = PreviewBody::Visual {
                            image,
                            display,
                            frames: Vec::new(),
                            frame_idx: 0,
                            badge,
                            meta: meta.into(),
                        };
                    }
                    Some(Decoded::Animated {
                        player,
                        display,
                        badge,
                        meta,
                    }) => {
                        this.player = Some(player);
                        this.start_gif_loop(display, badge, meta.into(), cx);
                    }
                    #[cfg(target_os = "macos")]
                    Some(Decoded::VideoFrames {
                        frames,
                        display,
                        badge,
                        meta,
                    }) => {
                        if let Some(first) = frames.first().cloned() {
                            let multi = frames.len() > 1;
                            this.body = PreviewBody::Visual {
                                image: first,
                                display,
                                frames,
                                frame_idx: 0,
                                badge: Some(badge),
                                meta: meta.into(),
                            };
                            if multi {
                                this.start_storyboard_loop(cx);
                            }
                        } else {
                            this.body = PreviewBody::Info {
                                badge,
                                meta: meta.into(),
                            };
                        }
                    }
                    Some(Decoded::Code {
                        lines,
                        highlight,
                        meta,
                    }) => {
                        this.body = PreviewBody::Code {
                            lines: lines
                                .into_iter()
                                .map(|(n, s, runs)| (n, SharedString::from(s), runs))
                                .collect(),
                            highlight,
                            meta: meta.into(),
                        };
                    }
                    Some(Decoded::Markdown { source, meta }) => {
                        let state = cx.new(|cx| TextViewState::markdown(&source, cx));
                        this.body = PreviewBody::Markdown {
                            state,
                            meta: meta.into(),
                        };
                    }
                    Some(Decoded::Info { badge, meta }) => {
                        this.body = PreviewBody::Info {
                            badge,
                            meta: meta.into(),
                        };
                    }
                    None => {
                        this.clear(cx);
                        return;
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Renders this preview as a window-snapped deferred overlay when active.
    pub fn overlay(entity: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        let preview = entity.read(cx);
        preview.target.as_ref()?;
        let anchor = preview.anchor;
        Some(
            deferred(
                anchored()
                    .position(anchor)
                    .snap_to_window_with_margin(px(10.))
                    .child(entity.clone()),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn take_images(&mut self) -> Vec<Arc<RenderImage>> {
        let mut out = Vec::new();
        if let PreviewBody::Visual { image, frames, .. } =
            std::mem::replace(&mut self.body, PreviewBody::Idle)
        {
            out.push(image);
            out.extend(frames);
        }
        out
    }

    fn drop_images(&mut self, cx: &mut Context<Self>) {
        let imgs = self.take_images();
        if !imgs.is_empty() {
            cx.defer(move |cx| {
                for img in imgs {
                    cx.drop_image(img, None);
                }
            });
        }
    }

    fn start_gif_loop(
        &mut self,
        display: (u32, u32),
        badge: &'static str,
        meta: SharedString,
        cx: &mut Context<Self>,
    ) {
        self._anim = cx.spawn(async move |this, cx| {
            loop {
                let wait = this
                    .update(cx, |this, cx| {
                        let player = this.player.as_ref()?;
                        match player.next() {
                            Next::Frame(frame, delay) => {
                                let old = match &mut this.body {
                                    PreviewBody::Visual { image, .. } => {
                                        Some(std::mem::replace(image, frame))
                                    }
                                    _ => {
                                        this.body = PreviewBody::Visual {
                                            image: frame,
                                            display,
                                            frames: Vec::new(),
                                            frame_idx: 0,
                                            badge: Some(badge),
                                            meta: meta.clone(),
                                        };
                                        None
                                    }
                                };
                                if let Some(old) = old {
                                    cx.defer(move |cx| cx.drop_image(old, None));
                                }
                                cx.notify();
                                Some(delay)
                            }
                            Next::Wait => Some(ANIM_RETRY),
                            Next::Done => {
                                this.player = None;
                                None
                            }
                        }
                    })
                    .ok()
                    .flatten();
                let Some(wait) = wait else { break };
                cx.background_executor().timer(wait).await;
            }
        });
    }

    #[cfg(target_os = "macos")]
    fn start_storyboard_loop(&mut self, cx: &mut Context<Self>) {
        self._anim = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(VIDEO_FRAME_STEP).await;
                let keep = this
                    .update(cx, |this, cx| {
                        if let PreviewBody::Visual {
                            image,
                            frames,
                            frame_idx,
                            ..
                        } = &mut this.body
                            && frames.len() > 1
                        {
                            *frame_idx = (*frame_idx + 1) % frames.len();
                            *image = frames[*frame_idx].clone();
                            cx.notify();
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
    }
}

fn drop_decoded_images(d: Decoded, cx: &mut App) {
    match d {
        Decoded::Image { image, .. } => cx.defer(move |cx| cx.drop_image(image, None)),
        #[cfg(target_os = "macos")]
        Decoded::VideoFrames { frames, .. } => cx.defer(move |cx| {
            for img in frames {
                cx.drop_image(img, None);
            }
        }),
        Decoded::Animated { .. }
        | Decoded::Code { .. }
        | Decoded::Markdown { .. }
        | Decoded::Info { .. } => {}
    }
}

/// Runs off the UI thread to resolve, classify, and decode the preview payload.
fn load_preview(
    target: &PreviewTarget,
    svg_renderer: &SvgRenderer,
    syntax: &HighlightTheme,
) -> Option<Decoded> {
    let resolved = match &target.path {
        PreviewPath::Repo { root, rel } => gitviber_core::fs::resolve(root, rel).ok()?,
        PreviewPath::External(p) => p.canonicalize().ok()?,
    };
    let meta = std::fs::metadata(&resolved).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let size_label = raster::file_size(len);
    let path_str = resolved.to_string_lossy();
    let lower = path_str.to_ascii_lowercase();

    if lower.ends_with(".svg") {
        return Some(load_svg(&resolved, len, &size_label, svg_renderer));
    }
    match media_kind(&path_str) {
        Some(MediaKind::Image) => Some(load_raster(&resolved, len, &size_label)),
        Some(MediaKind::Video) => Some(load_video(&resolved, len, &size_label)),
        Some(MediaKind::Pdf) => Some(load_pdf(&resolved, &size_label)),
        Some(MediaKind::Audio) => Some(Decoded::Info {
            badge: "AUDIO",
            meta: size_label,
        }),
        None => Some(load_text(&resolved, len, &size_label, target.line, syntax)),
    }
}

fn load_raster(path: &Path, len: u64, size_label: &str) -> Decoded {
    if len > MAX_IMAGE_BYTES {
        return Decoded::Info {
            badge: "LARGE IMAGE",
            meta: size_label.to_string(),
        };
    }
    let Ok(bytes) = std::fs::read(path) else {
        return Decoded::Info {
            badge: "IMAGE",
            meta: size_label.to_string(),
        };
    };
    let Ok(probe) = raster::probe(&bytes) else {
        return Decoded::Info {
            badge: "IMAGE",
            meta: size_label.to_string(),
        };
    };
    let (w, h) = probe.size;
    let display = fit_preview_size(w, h);
    let target_px = (display.0.saturating_mul(2), display.1.saturating_mul(2));
    let meta = format!("{w} × {h} · {size_label}");
    if probe.animated {
        let ext_badge = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
        {
            "GIF"
        } else {
            "ANIMATED"
        };
        if let Some(player) = Player::start(Arc::from(bytes), target_px) {
            return Decoded::Animated {
                player,
                display,
                badge: ext_badge,
                meta,
            };
        }
        return Decoded::Info {
            badge: ext_badge,
            meta,
        };
    }
    match raster::whole(&bytes, target_px) {
        Ok(image) => Decoded::Image {
            image,
            display,
            badge: None,
            meta,
        },
        Err(_) => Decoded::Info {
            badge: "IMAGE",
            meta,
        },
    }
}

fn load_svg(path: &Path, len: u64, size_label: &str, renderer: &SvgRenderer) -> Decoded {
    if len > MAX_SVG_BYTES {
        return Decoded::Info {
            badge: "SVG",
            meta: size_label.to_string(),
        };
    }
    let Ok(bytes) = std::fs::read(path) else {
        return Decoded::Info {
            badge: "SVG",
            meta: size_label.to_string(),
        };
    };
    let text = String::from_utf8_lossy(&bytes);
    let (nw, nh) = crate::svg::root_size(&text)
        .map(|r| {
            (
                r.natural.0.round().max(1.) as u32,
                r.natural.1.round().max(1.) as u32,
            )
        })
        .unwrap_or((300, 200));
    let Ok(parsed) = renderer.parse_svg(&bytes) else {
        return Decoded::Info {
            badge: "SVG",
            meta: size_label.to_string(),
        };
    };
    let display = fit_preview_size(nw, nh);
    let target = size(
        DevicePixels((display.0 * 2) as i32),
        DevicePixels((display.1 * 2) as i32),
    );
    match renderer.render_parsed(&parsed, SvgSize::ExactSize(target)) {
        Ok(image) => Decoded::Image {
            image,
            display,
            badge: Some("SVG"),
            meta: format!("{nw} × {nh} · {size_label}"),
        },
        Err(_) => Decoded::Info {
            badge: "SVG",
            meta: size_label.to_string(),
        },
    }
}

fn load_video(path: &Path, len: u64, size_label: &str) -> Decoded {
    #[cfg(target_os = "macos")]
    {
        if let Some(decoded) = mac_media::video_preview(path, len, size_label) {
            return decoded;
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (path, len);
    Decoded::Info {
        badge: "VIDEO",
        meta: size_label.to_string(),
    }
}

fn load_pdf(path: &Path, size_label: &str) -> Decoded {
    #[cfg(target_os = "macos")]
    {
        if let Some(decoded) = mac_media::pdf_preview(path, size_label) {
            return decoded;
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
    Decoded::Info {
        badge: "PDF",
        meta: size_label.to_string(),
    }
}

fn load_text(
    path: &Path,
    len: u64,
    size_label: &str,
    focus_line: Option<u32>,
    syntax: &HighlightTheme,
) -> Decoded {
    let Ok(file) = File::open(path) else {
        return Decoded::Info {
            badge: "FILE",
            meta: size_label.to_string(),
        };
    };
    let mut buf = Vec::with_capacity((len as usize).min(MAX_TEXT_READ));
    if file
        .take(MAX_TEXT_READ as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return Decoded::Info {
            badge: "FILE",
            meta: size_label.to_string(),
        };
    }
    // Binary check in first 8 KiB.
    if buf.iter().take(8192).any(|&b| b == 0) {
        return Decoded::Info {
            badge: "BINARY",
            meta: size_label.to_string(),
        };
    }
    let text = String::from_utf8_lossy(&buf);
    let path_str = path.to_string_lossy();

    if gitviber_markdown::is_markdown(&path_str) && focus_line.is_none() {
        let source = prepare_markdown_preview(&text);
        if !source.trim().is_empty() {
            return Decoded::Markdown {
                source,
                meta: size_label.to_string(),
            };
        }
        // Frontmatter-only `.md` files fall through to highlighted source instead of `EMPTY`.
    }

    let line_spans = line_byte_spans(&text);
    if line_spans.is_empty() {
        return Decoded::Info {
            badge: "EMPTY",
            meta: size_label.to_string(),
        };
    }
    let start_idx = match focus_line {
        Some(l) if l > 0 => (l as usize)
            .saturating_sub(1)
            .saturating_sub(MAX_CODE_LINES / 2)
            .min(line_spans.len().saturating_sub(MAX_CODE_LINES)),
        _ => 0,
    };
    let end_idx = (start_idx + MAX_CODE_LINES).min(line_spans.len());
    let visible_spans = &line_spans[start_idx..end_idx];

    let normalized: Vec<(String, Vec<usize>)> = visible_spans
        .iter()
        .map(|&(s, e)| normalize_code_line(&text[s..e]))
        .collect();

    let lang = language_for(&path_str, Some(&text));
    let line_runs =
        highlight_visible_lines(&text, &line_spans, visible_spans, &normalized, lang, syntax);

    let lines: Vec<(u32, String, HighlightRuns)> = normalized
        .into_iter()
        .zip(line_runs)
        .enumerate()
        .map(|(i, ((trimmed, _), runs))| {
            let line_no = (start_idx + i + 1) as u32;
            (line_no, trimmed, runs)
        })
        .collect();
    let meta = match focus_line {
        Some(l) => format!("Line {l} · {size_label}"),
        None => size_label.to_string(),
    };
    Decoded::Code {
        lines,
        highlight: focus_line,
        meta,
    }
}

/// Byte `(start, end)` spans of every line in `text` (matching `str::lines()`, excluding `\r`/`\n`).
fn line_byte_spans(text: &str) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut start = 0;
    for raw in text.split('\n') {
        let raw_len = raw.len();
        let content_len = raw.strip_suffix('\r').map_or(raw_len, str::len);
        spans.push((start, start + content_len));
        start += raw_len + 1;
    }
    if text.ends_with('\n') {
        spans.pop();
    }
    spans
}

/// Expands tabs to two spaces and truncates to `MAX_CODE_LINE_CHARS` chars, returning
/// `(displayed, byte_map)` where `byte_map[raw_byte.min(last)]` is the UTF-8 char-boundary offset
/// in `displayed`. Stops once truncated so minified single-line files do not allocate megabytes.
fn normalize_code_line(raw: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(raw.len().min(MAX_CODE_LINE_CHARS * 2));
    let mut map = Vec::with_capacity(raw.len().min(MAX_CODE_LINE_CHARS * 4) + 1);
    let mut char_count = 0usize;

    for (_, ch) in raw.char_indices() {
        if char_count >= MAX_CODE_LINE_CHARS {
            break;
        }
        let out_start = out.len();
        if ch == '\t' {
            for _ in 0..2 {
                if char_count >= MAX_CODE_LINE_CHARS {
                    break;
                }
                out.push(' ');
                char_count += 1;
            }
        } else {
            out.push(ch);
            char_count += 1;
        }
        map.resize(map.len() + ch.len_utf8(), out_start);
    }
    map.push(out.len());
    (out, map)
}

/// Runs tree-sitter on a bounded slice (<= `MAX_HIGHLIGHT_BYTES`), extracts per-line highlight runs
/// mapped into the normalized display strings, and drops the parser/tree/rope before returning.
fn highlight_visible_lines(
    text: &str,
    line_spans: &[(usize, usize)],
    visible_spans: &[(usize, usize)],
    normalized: &[(String, Vec<usize>)],
    lang: &str,
    syntax: &HighlightTheme,
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let mut out = vec![Vec::new(); visible_spans.len()];
    if lang == "text" || visible_spans.is_empty() {
        return out;
    }
    let vis_start = visible_spans[0].0;
    let vis_end = visible_spans[visible_spans.len() - 1].1;
    if vis_start >= vis_end {
        return out;
    }

    let parse_base = if vis_end <= MAX_HIGHLIGHT_BYTES {
        0
    } else {
        let want = vis_start.saturating_sub(HIGHLIGHT_LOOKBACK_BYTES);
        let idx = line_spans.partition_point(|&(s, _)| s < want);
        line_spans
            .get(idx)
            .map_or(vis_start, |&(s, _)| s.min(vis_start))
    };
    let mut parse_end = vis_end.min(parse_base.saturating_add(MAX_HIGHLIGHT_BYTES));
    while parse_end > parse_base && !text.is_char_boundary(parse_end) {
        parse_end -= 1;
    }
    let query_start = vis_start.saturating_sub(parse_base);
    let query_end = vis_end.min(parse_end).saturating_sub(parse_base);
    if query_start >= query_end {
        return out;
    }

    let raw_styles = {
        let rope = Rope::from(&text[parse_base..parse_end]);
        let mut highlighter = SyntaxHighlighter::new(lang);
        highlighter.update(None, &rope, None);
        highlighter.styles(&(query_start..query_end), syntax)
    };

    for (range, style) in raw_styles {
        if style == HighlightStyle::default() || range.start >= range.end {
            continue;
        }
        let abs_start = parse_base + range.start;
        let abs_end = parse_base + range.end;
        let mut idx = visible_spans
            .partition_point(|&(s, _)| s <= abs_start)
            .saturating_sub(1);
        while idx < visible_spans.len() && visible_spans[idx].0 < abs_end {
            let (ls, le) = visible_spans[idx];
            if abs_end > ls && abs_start < le {
                let raw_a = abs_start.max(ls) - ls;
                let raw_b = abs_end.min(le) - ls;
                let byte_map = &normalized[idx].1;
                let max_idx = byte_map.len().saturating_sub(1);
                let a = byte_map[raw_a.min(max_idx)];
                let b = byte_map[raw_b.min(max_idx)];
                if b > a {
                    out[idx].push((a..b, style));
                }
            }
            idx += 1;
        }
    }

    for (runs, (display, _)) in out.iter_mut().zip(normalized.iter()) {
        *runs = sanitize_highlight_runs(std::mem::take(runs), display);
    }
    out
}

/// Ensures highlight ranges are valid UTF-8 char boundaries, sorted, and strictly non-overlapping.
fn sanitize_highlight_runs(
    runs: Vec<(Range<usize>, HighlightStyle)>,
    text: &str,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut runs: Vec<_> = runs
        .into_iter()
        .filter(|(r, s)| {
            *s != HighlightStyle::default()
                && r.start < r.end
                && r.end <= text.len()
                && text.is_char_boundary(r.start)
                && text.is_char_boundary(r.end)
        })
        .collect();
    runs.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = Vec::with_capacity(runs.len());
    let mut cursor = 0usize;
    for (r, style) in runs {
        let start = r.start.max(cursor);
        if start < r.end {
            out.push((start..r.end, style));
            cursor = r.end;
        }
    }
    out
}

/// Strips leading YAML frontmatter (`---\n...\n---\n`) when properly closed and shaped like YAML
/// (so a document starting with `---` horizontal rules is not eaten).
fn strip_yaml_frontmatter(text: &str) -> &str {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = if let Some(r) = text.strip_prefix("---\n") {
        r
    } else if let Some(r) = text.strip_prefix("---\r\n") {
        r
    } else {
        return text;
    };
    let mut offset = 0;
    let mut saw_yaml_key = false;
    for (line_idx, raw) in rest.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_end();
        let next_offset = offset + raw.len() + usize::from(offset + raw.len() < rest.len());
        if trimmed == "---" || trimmed == "..." {
            if saw_yaml_key {
                return rest[next_offset..].trim_start_matches(['\r', '\n']);
            }
            return text;
        }
        let leading = trimmed.trim_start();
        if leading.is_empty() {
            // A blank line right after `---` is a horizontal rule, not YAML frontmatter.
            if line_idx == 0 {
                return text;
            }
        } else if leading.starts_with('#') {
            // YAML comment inside frontmatter.
        } else if line.starts_with([' ', '\t']) || leading.starts_with("- ") {
            // Indented mapping/continuation or sequence item.
        } else if leading.contains(':') {
            saw_yaml_key = true;
        } else {
            return text;
        }
        offset = next_offset;
    }
    text
}

/// Tracks CommonMark fenced code blocks (` ``` ` / `~~~`) across lines.
fn update_fence_state(open: Option<(char, usize)>, line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return open;
    }
    match open {
        Some((ch, count)) => {
            let n = trimmed.bytes().take_while(|&b| b == ch as u8).count();
            if n >= count && trimmed[n..].trim().is_empty() {
                None
            } else {
                open
            }
        }
        None => {
            let first = trimmed.as_bytes().first().copied()?;
            if first == b'`' {
                let n = trimmed.bytes().take_while(|&b| b == b'`').count();
                if n >= 3 && !trimmed[n..].contains('`') {
                    return Some(('`', n));
                }
            } else if first == b'~' {
                let n = trimmed.bytes().take_while(|&b| b == b'~').count();
                if n >= 3 {
                    return Some(('~', n));
                }
            }
            None
        }
    }
}

/// Prepares a compact Markdown snippet for hover: strips YAML frontmatter, bounds to
/// `MAX_MD_PREVIEW_LINES` / `MAX_MD_PREVIEW_BYTES`, and closes any unclosed fenced code block.
fn prepare_markdown_preview(text: &str) -> String {
    let body = strip_yaml_frontmatter(text);
    let mut out = String::new();
    let mut open_fence: Option<(char, usize)> = None;

    for (line_idx, raw_line) in body.lines().enumerate() {
        if line_idx >= MAX_MD_PREVIEW_LINES {
            break;
        }
        let next_fence = update_fence_state(open_fence, raw_line);
        // Reserve the final line slot for a closing fence if we would otherwise end inside a fence.
        if line_idx + 1 == MAX_MD_PREVIEW_LINES && next_fence.is_some() {
            break;
        }
        let closing_reserve = next_fence.map_or(0, |(_, len)| 1 + len);
        let sep = usize::from(!out.is_empty());
        let needed = out.len() + sep + raw_line.len() + closing_reserve;
        if needed > MAX_MD_PREVIEW_BYTES {
            if out.is_empty() {
                if closing_reserve >= MAX_MD_PREVIEW_BYTES {
                    let mut end = raw_line.len().min(MAX_MD_PREVIEW_BYTES);
                    while end > 0 && !raw_line.is_char_boundary(end) {
                        end -= 1;
                    }
                    out.push_str(&raw_line[..end]);
                } else {
                    let budget = MAX_MD_PREVIEW_BYTES - closing_reserve;
                    let mut end = raw_line.len().min(budget);
                    while end > 0 && !raw_line.is_char_boundary(end) {
                        end -= 1;
                    }
                    out.push_str(&raw_line[..end]);
                    open_fence = next_fence;
                }
            }
            break;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(raw_line);
        open_fence = next_fence;
    }

    if let Some((ch, count)) = open_fence {
        if !out.is_empty() {
            out.push('\n');
        }
        for _ in 0..count {
            out.push(ch);
        }
    }
    out
}

fn hover_markdown_style(cx: &App) -> TextViewStyle {
    let t = cx.app_theme();
    let base_px = f32::from(t.scaled(11.5));
    let code_px = t.scaled(10.5);
    let heading_font = t.fonts.ui.clone();
    let heading_weight = t.semibold();
    let code_weight = t.fonts.code_weight;
    let ink = t.foreground;
    let mut table = StyleRefinement::default().text_size(code_px);
    table.overflow.x = Some(gpui_kit::Overflow::Scroll);
    TextViewStyle::from_theme(&gpui_kit::base::Theme::global(cx))
        .with_foreground(ink.opacity(0.9))
        .with_paragraph_gap(rems(0.45))
        .with_inline_code_scale(0.9)
        .with_inline_code(HighlightStyle {
            font_weight: Some(code_weight),
            ..Default::default()
        })
        .with_heading(move |level| {
            let scale = match level {
                1 => 1.35,
                2 => 1.2,
                3 => 1.08,
                _ => 1.0,
            };
            StyleRefinement::default()
                .font_family(heading_font.clone())
                .font_weight(heading_weight)
                .text_size(px(base_px * scale))
                .text_color(ink)
        })
        .with_code_block(
            StyleRefinement::default()
                .text_size(code_px)
                .font_weight(code_weight)
                .rounded(px(4.)),
        )
        .with_table(table)
}

impl Render for HoverPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(target) = self.target.as_ref() else {
            return div().into_any_element();
        };
        let t = cx.app_theme();
        let click_hint = if cfg!(target_os = "macos") {
            "⌘-click to open"
        } else {
            "Ctrl-click to open"
        };
        let label = target.label.clone();
        let file_path = target.icon_path();

        let (body_el, meta_text): (AnyElement, SharedString) = match &self.body {
            PreviewBody::Idle | PreviewBody::Loading => (
                div()
                    .w(px(220.))
                    .h(px(72.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(t.muted_foreground)
                    .child("Loading preview…")
                    .into_any_element(),
                SharedString::from(""),
            ),
            PreviewBody::Visual {
                image,
                display,
                frames,
                frame_idx,
                badge,
                meta,
            } => {
                let (w, h) = (display.0.max(64), display.1.max(48));
                let progress =
                    (frames.len() > 1).then(|| (*frame_idx + 1) as f32 / frames.len() as f32);
                let frame = div()
                    .relative()
                    .w(px(w as f32))
                    .h(px(h as f32))
                    .bg(t.code(t.background))
                    .rounded(px(4.))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Render(image.clone()))
                            .w(px(display.0 as f32))
                            .h(px(display.1 as f32))
                            .object_fit(ObjectFit::Contain),
                    )
                    .when_some(*badge, |d, b| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .right(px(6.))
                                .px(px(5.))
                                .py(px(1.5))
                                .rounded(px(4.))
                                .bg(t.background.opacity(0.84))
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(9.5))
                                .font_weight(t.medium())
                                .text_color(t.foreground)
                                .child(b),
                        )
                    })
                    .when_some(progress, |d, frac| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(2.5))
                                .bg(t.background.opacity(0.6))
                                .child(
                                    div()
                                        .h_full()
                                        .w(px((w as f32 * frac).max(4.)))
                                        .bg(t.primary),
                                ),
                        )
                    });
                (frame.into_any_element(), meta.clone())
            }
            PreviewBody::Code {
                lines,
                highlight,
                meta,
            } => {
                let code_box = div()
                    .w(px(380.))
                    .max_w(px(420.))
                    .bg(t.code(t.background))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.border.opacity(0.6))
                    .py(px(4.))
                    .font_family(t.fonts.code.clone())
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .overflow_hidden()
                    .children(lines.iter().map(|(no, text, runs)| {
                        let active = *highlight == Some(*no);
                        div()
                            .flex()
                            .items_center()
                            .px(px(6.))
                            .gap(px(8.))
                            .when(active, |d| d.bg(t.primary.opacity(0.18)))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(30.))
                                    .text_right()
                                    .text_color(if active { t.primary } else { t.subtle })
                                    .child(no.to_string()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_color(t.foreground)
                                    .child(if text.is_empty() {
                                        SharedString::from(" ").into_any_element()
                                    } else if !runs.is_empty() {
                                        StyledText::new(text.clone())
                                            .with_highlights(runs.clone())
                                            .into_any_element()
                                    } else {
                                        text.clone().into_any_element()
                                    }),
                            )
                    }));
                (code_box.into_any_element(), meta.clone())
            }
            PreviewBody::Markdown { state, meta } => {
                let style = hover_markdown_style(cx);
                let md_box = div()
                    .w(px(380.))
                    .max_w(px(420.))
                    .max_h(px(260.))
                    .overflow_hidden()
                    .px(px(10.))
                    .py(px(8.))
                    .bg(t.code(t.background))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.border.opacity(0.6))
                    .font_family(t.fonts.ui.clone())
                    .text_size(t.scaled(11.5))
                    .line_height(relative(1.45))
                    .font_weight(FontWeight::NORMAL)
                    .child(
                        TextView::new(state)
                            .style(style)
                            .selectable(false)
                            .scrollable(false)
                            .image_source(|_| {
                                ImageSource::Resource(Resource::Path(Arc::from(Path::new(""))))
                            }),
                    );
                (md_box.into_any_element(), meta.clone())
            }
            PreviewBody::Info { badge, meta } => {
                let info = div()
                    .w(px(260.))
                    .py(px(12.))
                    .px(px(10.))
                    .bg(t.code(t.background))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(FileIcon::file(&file_path))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(t.medium())
                                    .text_color(t.muted_foreground)
                                    .child(*badge),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.foreground)
                                    .truncate()
                                    .child(meta.clone()),
                            ),
                    );
                (info.into_any_element(), SharedString::from(""))
            }
        };

        div()
            .debug_selector(|| "hover-preview-card".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(6.))
            .rounded(px(8.))
            .bg(t.elevated)
            .border_1()
            .border_color(t.border)
            .shadow_lg()
            .child(body_el)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .max_w(px(420.))
                    .px(px(2.))
                    .child(FileIcon::file(&file_path))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.foreground)
                            .child(label),
                    )
                    .when(!meta_text.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(t.muted_foreground)
                                .child(meta_text),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(t.subtle)
                            .child(click_hint),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(target_os = "macos")]
mod mac_media {
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::sync::Arc;

    use gpui_kit::RenderImage;
    use objc2::encode::{Encode, Encoding, RefEncode};
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, rc::autoreleasepool};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSURL};

    use super::{
        Decoded, VIDEO_ANIM_MAX_BYTES, fit_preview_size, format_duration, video_storyboard_count,
    };

    #[repr(C)]
    struct CGImage {
        _private: [u8; 0],
    }

    // SAFETY: Matches CoreGraphics's opaque `CGImageRef` (`^{CGImage=}`) Objective-C encoding.
    unsafe impl RefEncode for CGImage {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGImageGetWidth(image: *const CGImage) -> usize;
        fn CGImageGetHeight(image: *const CGImage) -> usize;
        fn CGImageRelease(image: *const CGImage);
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextRelease(ctx: *mut c_void);
        fn CGContextSetRGBFillColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextFillRect(ctx: *mut c_void, rect: NSRect);
        fn CGContextDrawImage(ctx: *mut c_void, rect: NSRect, image: *const CGImage);
    }

    /// kCGBitmapByteOrder32Little (2 << 12) | kCGImageAlphaPremultipliedFirst (2) -> BGRA8.
    const BITMAP_BGRA: u32 = (2 << 12) | 2;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    // SAFETY: Matches CoreMedia's C `CMTime` struct layout and Objective-C encoding `{?=qiIq}`.
    unsafe impl Encode for CMTime {
        const ENCODING: Encoding = Encoding::Struct(
            "?",
            &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
        );
    }

    // SAFETY: `CMTime*` is a plain pointer to `CMTime`.
    unsafe impl RefEncode for CMTime {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
    }

    impl CMTime {
        fn from_seconds(secs: f64) -> Self {
            const SCALE: i32 = 600;
            CMTime {
                value: (secs.max(0.) * SCALE as f64).round() as i64,
                timescale: SCALE,
                flags: 1, // kCMTimeFlags_Valid
                epoch: 0,
            }
        }

        fn seconds(self) -> Option<f64> {
            let valid = (self.flags & 1) != 0 && (self.flags & 0b11100) == 0;
            (valid && self.timescale > 0).then(|| self.value as f64 / self.timescale as f64)
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGAffineTransform {
        a: f64,
        b: f64,
        c: f64,
        d: f64,
        tx: f64,
        ty: f64,
    }

    // SAFETY: Matches CoreGraphics's C `CGAffineTransform` layout and encoding.
    unsafe impl Encode for CGAffineTransform {
        const ENCODING: Encoding = Encoding::Struct(
            "CGAffineTransform",
            &[
                f64::ENCODING,
                f64::ENCODING,
                f64::ENCODING,
                f64::ENCODING,
                f64::ENCODING,
                f64::ENCODING,
            ],
        );
    }

    /// Converts a CoreGraphics `CGImageRef` (unowned; caller handles release if copied) to a GPUI
    /// BGRA `RenderImage`. Optionally fills an opaque white background first (for PDFs).
    unsafe fn cgimage_to_render_image(
        cg: *const CGImage,
        white_bg: bool,
    ) -> Option<Arc<RenderImage>> {
        if cg.is_null() {
            return None;
        }
        let w = unsafe { CGImageGetWidth(cg) };
        let h = unsafe { CGImageGetHeight(cg) };
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return None;
        }
        let bytes_per_row = w.checked_mul(4)?;
        let total = bytes_per_row.checked_mul(h)?;
        let mut buf = vec![0u8; total];
        let space = unsafe { CGColorSpaceCreateDeviceRGB() };
        if space.is_null() {
            return None;
        }
        let ctx = unsafe {
            CGBitmapContextCreate(
                buf.as_mut_ptr().cast(),
                w,
                h,
                8,
                bytes_per_row,
                space,
                BITMAP_BGRA,
            )
        };
        unsafe { CGColorSpaceRelease(space) };
        if ctx.is_null() {
            return None;
        }
        let rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(w as f64, h as f64));
        unsafe {
            if white_bg {
                CGContextSetRGBFillColor(ctx, 1., 1., 1., 1.);
                CGContextFillRect(ctx, rect);
            }
            CGContextDrawImage(ctx, rect, cg);
            CGContextRelease(ctx);
        }
        let rgba = image::RgbaImage::from_raw(w as u32, h as u32, buf)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
    }

    pub(super) fn video_preview(path: &Path, len: u64, size_label: &str) -> Option<Decoded> {
        autoreleasepool(|_| {
            let asset_cls = AnyClass::get(c"AVURLAsset")?;
            let gen_cls = AnyClass::get(c"AVAssetImageGenerator")?;
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // SAFETY: AVFoundation documented read-only inspection & frame extraction APIs.
            unsafe {
                let asset: Option<Retained<AnyObject>> =
                    msg_send![asset_cls, URLAssetWithURL: &*url, options: null_mut::<AnyObject>()];
                let asset = asset?;
                let media_type = NSString::from_str("vide");
                let tracks: Option<Retained<AnyObject>> =
                    msg_send![&*asset, tracksWithMediaType: &*media_type];
                let mut natural = (0u32, 0u32);
                if let Some(tracks) = tracks {
                    let count: usize = msg_send![&*tracks, count];
                    if count > 0 {
                        let track: Retained<AnyObject> = msg_send![&*tracks, objectAtIndex: 0usize];
                        let sz: NSSize = msg_send![&*track, naturalSize];
                        let tr: CGAffineTransform = msg_send![&*track, preferredTransform];
                        let tw = (sz.width * tr.a + sz.height * tr.c).abs();
                        let th = (sz.width * tr.b + sz.height * tr.d).abs();
                        if tw >= 1. && th >= 1. {
                            natural = (tw.round() as u32, th.round() as u32);
                        }
                    }
                }
                let dur: CMTime = msg_send![&*asset, duration];
                let dur_secs = dur.seconds().unwrap_or(0.);
                let display = fit_preview_size(natural.0, natural.1);

                let generator: Option<Retained<AnyObject>> =
                    msg_send![gen_cls, assetImageGeneratorWithAsset: &*asset];
                let generator = generator?;
                let _: () = msg_send![&*generator, setAppliesPreferredTrackTransform: true];
                let max_sz = NSSize::new((display.0 * 2) as f64, (display.1 * 2) as f64);
                let _: () = msg_send![&*generator, setMaximumSize: max_sz];
                // Keyframe tolerance keeps scrubbing fast even on large H.264/HEVC files.
                let tol = CMTime::from_seconds(0.75);
                let _: () = msg_send![&*generator, setRequestedTimeToleranceBefore: tol];
                let _: () = msg_send![&*generator, setRequestedTimeToleranceAfter: tol];

                let count = video_storyboard_count(len, dur_secs);
                let times: Vec<f64> = if count <= 1 {
                    vec![(dur_secs * 0.1).clamp(0., 1.0)]
                } else {
                    (0..count)
                        .map(|i| {
                            let frac = 0.06 + (i as f64 / (count - 1) as f64) * 0.84;
                            dur_secs * frac
                        })
                        .collect()
                };
                let mut frames = Vec::with_capacity(times.len());
                for t in times {
                    let mut err: *mut AnyObject = null_mut();
                    let cg: *const CGImage = msg_send![
                        &*generator,
                        copyCGImageAtTime: CMTime::from_seconds(t),
                        actualTime: null_mut::<CMTime>(),
                        error: &mut err as *mut *mut AnyObject
                    ];
                    if !cg.is_null() {
                        if let Some(img) = cgimage_to_render_image(cg, false) {
                            frames.push(img);
                        }
                        CGImageRelease(cg);
                    }
                }
                if frames.is_empty() && dur_secs > 0. {
                    let mut err: *mut AnyObject = null_mut();
                    let cg: *const CGImage = msg_send![
                        &*generator,
                        copyCGImageAtTime: CMTime::from_seconds(0.),
                        actualTime: null_mut::<CMTime>(),
                        error: &mut err as *mut *mut AnyObject
                    ];
                    if !cg.is_null() {
                        if let Some(img) = cgimage_to_render_image(cg, false) {
                            frames.push(img);
                        }
                        CGImageRelease(cg);
                    }
                }
                let mut parts = Vec::new();
                if natural.0 > 0 && natural.1 > 0 {
                    parts.push(format!("{} × {}", natural.0, natural.1));
                }
                if dur_secs > 0. {
                    parts.push(format_duration(dur_secs));
                }
                parts.push(size_label.to_string());
                let meta = parts.join(" · ");
                let badge = if len > VIDEO_ANIM_MAX_BYTES {
                    "LARGE VIDEO"
                } else {
                    "VIDEO"
                };
                if frames.is_empty() {
                    return Some(Decoded::Info { badge, meta });
                }
                // Refine display size from actual decoded frame if natural track size was missing.
                let display = if natural.0 == 0 || natural.1 == 0 {
                    let s = frames[0].size(0);
                    fit_preview_size(s.width.0.max(1) as u32, s.height.0.max(1) as u32)
                } else {
                    display
                };
                Some(Decoded::VideoFrames {
                    frames,
                    display,
                    badge,
                    meta,
                })
            }
        })
    }

    pub(super) fn pdf_preview(path: &Path, size_label: &str) -> Option<Decoded> {
        autoreleasepool(|_| {
            let doc_cls = AnyClass::get(c"PDFDocument")?;
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // SAFETY: PDFKit read-only document thumbnail API.
            unsafe {
                let alloc: Allocated<AnyObject> = msg_send![doc_cls, alloc];
                let doc: Option<Retained<AnyObject>> = msg_send![alloc, initWithURL: &*url];
                let doc = doc?;
                let pages: usize = msg_send![&*doc, pageCount];
                let meta = if pages == 1 {
                    format!("1 page · {size_label}")
                } else {
                    format!("{pages} pages · {size_label}")
                };
                if pages == 0 {
                    return Some(Decoded::Info { badge: "PDF", meta });
                }
                let page: Option<Retained<AnyObject>> = msg_send![&*doc, pageAtIndex: 0usize];
                let page = page?;
                let bounds: NSRect = msg_send![&*page, boundsForBox: 0isize];
                let display = fit_preview_size(
                    bounds.size.width.round().max(1.) as u32,
                    bounds.size.height.round().max(1.) as u32,
                );
                let thumb_sz = NSSize::new((display.0 * 2) as f64, (display.1 * 2) as f64);
                let ns_image: Option<Retained<AnyObject>> =
                    msg_send![&*page, thumbnailOfSize: thumb_sz, forBox: 0isize];
                let ns_image = ns_image?;
                let cg: *const CGImage = msg_send![
                    &*ns_image,
                    CGImageForProposedRect: null_mut::<NSRect>(),
                    context: null_mut::<AnyObject>(),
                    hints: null_mut::<AnyObject>()
                ];
                let image = cgimage_to_render_image(cg, true)?;
                Some(Decoded::Image {
                    image,
                    display,
                    badge: Some("PDF"),
                    meta,
                })
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn preview_box_adapts_to_landscape_portrait_square_and_small_media() {
        // Landscape 16:9 fits inside 380x250.
        let (w, h) = fit_preview_size(1920, 1080);
        assert_eq!(w, 380);
        assert!((210..=218).contains(&h), "{w}x{h}");
        // Portrait 9:16 fits inside 250x360.
        let (w, h) = fit_preview_size(1080, 1920);
        assert_eq!(h, 360);
        assert!((200..=206).contains(&w), "{w}x{h}");
        // Square fits inside 300x300.
        assert_eq!(fit_preview_size(1000, 1000), (300, 300));
        // Small icons are never upscaled.
        assert_eq!(fit_preview_size(64, 48), (64, 48));
    }

    #[test]
    fn video_storyboard_scales_down_for_large_videos() {
        assert_eq!(video_storyboard_count(5 << 20, 10.0), 8);
        assert_eq!(video_storyboard_count(60 << 20, 30.0), 5);
        assert_eq!(video_storyboard_count(250 << 20, 30.0), 1);
        assert_eq!(video_storyboard_count(5 << 20, 0.8), 1);
        assert_eq!(format_duration(14.2), "0:14");
        assert_eq!(format_duration(3725.0), "1:02:05");
    }

    #[test]
    fn text_preview_centers_around_requested_line() {
        let dir = gitviber_ui::test_support::temp_dir("hover-text");
        let file = dir.join("sample.rs");
        let body: String = (1..=30).map(|i| format!("let x{i} = {i};\n")).collect();
        std::fs::write(&file, body).unwrap();
        let syntax = gitviber_ui::theme::syntax::theme("dark-plus");
        let Decoded::Code {
            lines,
            highlight,
            meta,
        } = load_text(&file, 400, "400 B", Some(20), &syntax)
        else {
            panic!("expected code preview");
        };
        assert_eq!(highlight, Some(20));
        assert!(meta.contains("Line 20"));
        assert!(
            lines
                .iter()
                .any(|(n, s, _)| *n == 20 && s.contains("let x20"))
        );
        assert_eq!(lines.len(), MAX_CODE_LINES);
    }

    fn assert_valid_highlight_lines(lines: &[(u32, String, HighlightRuns)]) {
        let mut total_runs = 0usize;
        for (line_no, text, runs) in lines {
            assert!(
                text.chars().count() <= MAX_CODE_LINE_CHARS,
                "line {line_no} exceeded char cap"
            );
            assert!(!text.contains('\t'), "line {line_no} still contained a tab");
            for (range, style) in runs {
                assert_ne!(
                    *style,
                    HighlightStyle::default(),
                    "line {line_no} had default style"
                );
                assert!(
                    range.start < range.end && range.end <= text.len(),
                    "line {line_no} out-of-bounds range {range:?} for len {}",
                    text.len()
                );
                assert!(
                    text.is_char_boundary(range.start) && text.is_char_boundary(range.end),
                    "line {line_no} non-char-boundary range {range:?} in {text:?}"
                );
            }
            for pair in runs.windows(2) {
                assert!(
                    pair[0].0.end <= pair[1].0.start,
                    "line {line_no} unsorted or overlapping runs: {:?} then {:?}",
                    pair[0].0,
                    pair[1].0
                );
            }
            total_runs += runs.len();
        }
        assert!(total_runs > 0, "expected non-empty syntax highlight runs");
    }

    #[test]
    fn code_preview_highlights_rust_and_ts_with_safe_utf8_tab_and_truncation_ranges() {
        let dir = gitviber_ui::test_support::temp_dir("hover-code-highlight");
        let syntax = gitviber_ui::theme::syntax::theme("dark-plus");

        // Rust snippet with tabs, multibyte Turkish UTF-8, and a >86-char line.
        let rs_file = dir.join("sample.rs");
        let rs_src = concat!(
            "// Türkçe yorum: ğşıöçü ĞŞİÖÇÜ\n",
            "pub fn selamla(isim: &str) -> String {\n",
            "\tlet mesaj = \"Merhaba ğşıöçü — bu satır seksen altı karakterden çok daha uzun bir Rust dizgisidir!\";\n",
            "\tformat!(\"{mesaj}: {isim}\")\n",
            "}\n",
        );
        std::fs::write(&rs_file, rs_src).unwrap();
        let Decoded::Code { lines, .. } =
            load_text(&rs_file, rs_src.len() as u64, "220 B", None, &syntax)
        else {
            panic!("expected Decoded::Code for .rs");
        };
        assert_valid_highlight_lines(&lines);

        // TypeScript snippet with tabs, multibyte Turkish UTF-8, and a >86-char line.
        let ts_file = dir.join("sample.ts");
        let ts_src = concat!(
            "export interface Kullanici {\n",
            "\tad: string;\n",
            "\taciklama: string; // ğşıöçü açıklaması seksen altı karakter sınırını aşan uzun bir yorum satırıdır\n",
            "}\n",
            "export const selam = (k: Kullanici): string => `Merhaba ${k.ad} ğşıöçü`;\n",
        );
        std::fs::write(&ts_file, ts_src).unwrap();
        let Decoded::Code { lines, .. } =
            load_text(&ts_file, ts_src.len() as u64, "240 B", None, &syntax)
        else {
            panic!("expected Decoded::Code for .ts");
        };
        assert_valid_highlight_lines(&lines);

        // Deep :line beyond MAX_HIGHLIGHT_BYTES (exercises 16 KiB lookback window).
        let deep_file = dir.join("deep.rs");
        let mut deep_src = String::with_capacity(80 << 10);
        for i in 1..=2200 {
            deep_src.push_str(&format!(
                "pub fn func_{i}(arg: usize) -> usize {{ arg + {i} }} // ğşıöçü\n"
            ));
        }
        assert!(deep_src.len() > MAX_HIGHLIGHT_BYTES);
        std::fs::write(&deep_file, &deep_src).unwrap();
        let Decoded::Code {
            lines, highlight, ..
        } = load_text(
            &deep_file,
            deep_src.len() as u64,
            "120 KB",
            Some(2100),
            &syntax,
        )
        else {
            panic!("expected Decoded::Code for deep .rs");
        };
        assert_eq!(highlight, Some(2100));
        assert_valid_highlight_lines(&lines);
    }

    #[test]
    fn markdown_preview_routes_and_sanitizes_frontmatter_fences_and_bounds() {
        let dir = gitviber_ui::test_support::temp_dir("hover-md-preview");
        let syntax = gitviber_ui::theme::syntax::theme("dark-plus");

        // 1. `.md` without :line strips YAML frontmatter, closes an unclosed ``` fence, and stays bounded.
        let md_file = dir.join("README.md");
        let mut md_src = String::from(
            "---\ntitle: Frontmatter Title\ntags: [rust, gpui]\n---\n\n# Heading ğşıöçü\n\nIntro paragraph.\n\n```rust\n",
        );
        for i in 1..=45 {
            md_src.push_str(&format!(
                "let line_{i} = \"padding text to exercise line and byte limits ({i})\";\n"
            ));
        }
        std::fs::write(&md_file, &md_src).unwrap();

        let Decoded::Markdown { source, meta } =
            load_text(&md_file, md_src.len() as u64, "3 KB", None, &syntax)
        else {
            panic!("expected Decoded::Markdown for .md without :line");
        };
        assert_eq!(meta, "3 KB");
        assert!(!source.contains("Frontmatter Title"), "{source}");
        assert!(source.starts_with("# Heading"), "{source}");
        assert!(source.len() <= MAX_MD_PREVIEW_BYTES, "len={}", source.len());
        assert!(
            source.lines().count() <= MAX_MD_PREVIEW_LINES,
            "lines={}",
            source.lines().count()
        );
        assert!(source.ends_with("\n```"), "expected closed fence: {source}");

        // 2. Unclosed `~~~` fence is also closed cleanly within the 4 KiB cap.
        let mut tilde_md = String::from("~~~python\n");
        for i in 0..200 {
            tilde_md.push_str(&format!("print('row {i} — ğşıöçü padding line')\n"));
        }
        let prepared = prepare_markdown_preview(&tilde_md);
        assert!(prepared.len() <= MAX_MD_PREVIEW_BYTES);
        assert!(prepared.lines().count() <= MAX_MD_PREVIEW_LINES);
        assert!(
            prepared.ends_with("\n~~~"),
            "expected closed tilde fence: {prepared}"
        );

        // 2b. Huge first-line fence opener (> MAX_MD_PREVIEW_BYTES) stays strictly bounded.
        let huge_fence = "`".repeat(MAX_MD_PREVIEW_BYTES + 500);
        let prepared_huge = prepare_markdown_preview(&huge_fence);
        assert!(prepared_huge.len() <= MAX_MD_PREVIEW_BYTES);

        // 2c. Leading `---` horizontal rules are preserved (not eaten as YAML frontmatter).
        let hr_md = "---\n\n# Real Heading\n\nBody text\n\n---\n\nFooter\n";
        let prepared_hr = prepare_markdown_preview(hr_md);
        assert!(prepared_hr.contains("# Real Heading"), "{prepared_hr}");
        assert!(prepared_hr.contains("Body text"), "{prepared_hr}");

        // 2d. Frontmatter-only `.md` falls through to highlighted source instead of `EMPTY`.
        let fm_only = dir.join("meta-only.md");
        std::fs::write(&fm_only, "---\ntitle: Only Meta\n---\n").unwrap();
        assert!(matches!(
            load_text(&fm_only, 26, "26 B", None, &syntax),
            Decoded::Code { .. }
        ));

        // 2e. Minified single-line file bounds `normalize_code_line` byte_map allocation.
        let minified = "a".repeat(100_000);
        let (norm, map) = normalize_code_line(&minified);
        assert_eq!(norm.len(), MAX_CODE_LINE_CHARS);
        assert!(map.len() <= MAX_CODE_LINE_CHARS * 4 + 1);

        // 3. `.md` WITH :line stays Decoded::Code with Markdown syntax highlights.
        let Decoded::Code {
            lines,
            highlight,
            meta,
        } = load_text(&md_file, md_src.len() as u64, "3 KB", Some(6), &syntax)
        else {
            panic!("expected Decoded::Code for .md with :line");
        };
        assert_eq!(highlight, Some(6));
        assert!(meta.contains("Line 6"));
        assert_valid_highlight_lines(&lines);
    }

    #[gpui_kit::test]
    fn hover_preview_renders_highlighted_code_and_markdown_10_cycles_without_leaks(
        cx: &mut TestAppContext,
    ) {
        gitviber_ui::test_support::config_dir("hover-preview-code-md-leak");
        cx.update(gitviber_ui::init);
        let dir = gitviber_ui::test_support::temp_dir("hover-preview-code-md");
        let rs_path = dir.join("lib.rs");
        std::fs::write(
            &rs_path,
            "// ğşıöçü\npub fn add(a: i32, b: i32) -> i32 {\n\ta + b\n}\n",
        )
        .unwrap();
        let md_path = dir.join("GUIDE.md");
        std::fs::write(
            &md_path,
            concat!(
                "---\ntitle: Guide\n---\n\n",
                "# Guide\n\n",
                "- Item with `inline_code`\n",
                "- Another item\n\n",
                "```rust\nfn demo() { println!(\"ok\"); }\n```\n\n",
                "![remote](https://example.invalid/never-fetch.png)\n",
            ),
        )
        .unwrap();

        let (host, cx) = cx.add_window_view(|_, _| Host(None));
        let snapshot = cx.update(|_, cx| cx.leak_detector_snapshot());

        for _ in 0..10 {
            let preview = cx.update(|_, cx| cx.new(HoverPreview::new));
            host.update(cx, |h, cx| {
                h.0 = Some(preview.clone());
                cx.notify();
            });

            // 1. Highlighted Rust code preview.
            preview.update(cx, |p, cx| {
                p.set_target(
                    Some(PreviewTarget::external(
                        rs_path.clone(),
                        "lib.rs".into(),
                        Some(2),
                    )),
                    point(px(120.), px(120.)),
                    cx,
                );
            });
            cx.executor()
                .advance_clock(DEBOUNCE + Duration::from_millis(20));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(preview.read_with(cx, |p, _| matches!(
                &p.body,
                PreviewBody::Code { lines, .. } if lines.iter().any(|(_, _, r)| !r.is_empty())
            )));

            // 2. Styled Markdown preview (with blocked remote image link).
            preview.update(cx, |p, cx| {
                p.set_target(
                    Some(PreviewTarget::external(
                        md_path.clone(),
                        "GUIDE.md".into(),
                        None,
                    )),
                    point(px(140.), px(140.)),
                    cx,
                );
            });
            cx.executor()
                .advance_clock(DEBOUNCE + Duration::from_millis(20));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(preview.read_with(cx, |p, _| matches!(p.body, PreviewBody::Markdown { .. })));

            // 3. Clear & drop cleanly.
            preview.update(cx, |p, cx| p.clear(cx));
            assert!(!cx.update(|_, cx| is_active(cx)));
            host.update(cx, |h, cx| {
                h.0 = None;
                cx.notify();
            });
            drop(preview);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }

        cx.update(|_, cx| cx.assert_no_new_leaks(&snapshot));
    }

    struct Host(Option<Entity<HoverPreview>>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .children(self.0.as_ref().and_then(|p| HoverPreview::overlay(p, cx)))
        }
    }

    #[gpui_kit::test]
    fn hover_preview_decodes_png_and_releases_cleanly_without_leaks(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("hover-preview-leak");
        cx.update(gitviber_ui::init);
        let dir = gitviber_ui::test_support::temp_dir("hover-preview-png");
        let img_path = dir.join("shot.png");
        image::RgbaImage::from_pixel(640, 360, image::Rgba([40, 120, 220, 255]))
            .save(&img_path)
            .unwrap();

        let (host, cx) = cx.add_window_view(|_, _| Host(None));
        let snapshot = cx.update(|_, cx| cx.leak_detector_snapshot());

        for _ in 0..5 {
            let preview = cx.update(|_, cx| cx.new(HoverPreview::new));
            host.update(cx, |h, cx| {
                h.0 = Some(preview.clone());
                cx.notify();
            });
            preview.update(cx, |p, cx| {
                p.set_target(
                    Some(PreviewTarget::external(
                        img_path.clone(),
                        "shot.png".into(),
                        None,
                    )),
                    point(px(120.), px(120.)),
                    cx,
                );
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.update(|_, cx| is_active(cx)));
            cx.executor()
                .advance_clock(DEBOUNCE + Duration::from_millis(20));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(preview.read_with(cx, |p, _| matches!(p.body, PreviewBody::Visual { .. })));

            preview.update(cx, |p, cx| p.clear(cx));
            assert!(!cx.update(|_, cx| is_active(cx)));
            host.update(cx, |h, cx| {
                h.0 = None;
                cx.notify();
            });
            drop(preview);
            cx.run_until_parked();
        }

        cx.update(|_, cx| cx.assert_no_new_leaks(&snapshot));
    }

    #[gpui_kit::test]
    fn hover_preview_plays_animated_gif_and_renders_svg_without_leaks(cx: &mut TestAppContext) {
        use image::codecs::gif::GifEncoder;
        gitviber_ui::test_support::config_dir("hover-preview-gif-svg");
        cx.update(gitviber_ui::init);
        let dir = gitviber_ui::test_support::temp_dir("hover-preview-gif-svg-files");
        let gif_path = dir.join("anim.gif");
        {
            let mut enc = GifEncoder::new(File::create(&gif_path).unwrap());
            for c in [[255, 0, 0, 255], [0, 255, 0, 255]] {
                let frame = image::Frame::from_parts(
                    image::RgbaImage::from_pixel(40, 40, image::Rgba(c)),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(40, 1),
                );
                enc.encode_frame(frame).unwrap();
            }
        }
        let svg_path = dir.join("icon.svg");
        std::fs::write(
            &svg_path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80" fill="red"/></svg>"#,
        )
        .unwrap();

        let (host, cx) = cx.add_window_view(|_, _| Host(None));
        let snapshot = cx.update(|_, cx| cx.leak_detector_snapshot());
        let preview = cx.update(|_, cx| cx.new(HoverPreview::new));
        host.update(cx, |h, cx| {
            h.0 = Some(preview.clone());
            cx.notify();
        });

        // Animated GIF
        preview.update(cx, |p, cx| {
            p.set_target(
                Some(PreviewTarget::external(
                    gif_path.clone(),
                    "anim.gif".into(),
                    None,
                )),
                point(px(100.), px(100.)),
                cx,
            );
        });
        cx.executor()
            .advance_clock(DEBOUNCE + Duration::from_millis(20));
        cx.run_until_parked();
        for _ in 0..10 {
            cx.executor().advance_clock(Duration::from_millis(25));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(preview.read_with(cx, |p, _| matches!(
            p.body,
            PreviewBody::Visual {
                badge: Some("GIF"),
                ..
            }
        )));

        // SVG
        preview.update(cx, |p, cx| {
            p.set_target(
                Some(PreviewTarget::external(
                    svg_path.clone(),
                    "icon.svg".into(),
                    None,
                )),
                point(px(100.), px(100.)),
                cx,
            );
        });
        cx.executor()
            .advance_clock(DEBOUNCE + Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(preview.read_with(cx, |p, _| matches!(
            p.body,
            PreviewBody::Visual {
                badge: Some("SVG"),
                ..
            }
        )));

        preview.update(cx, |p, cx| p.clear(cx));
        host.update(cx, |h, cx| {
            h.0 = None;
            cx.notify();
        });
        drop(preview);
        cx.run_until_parked();
        cx.update(|_, cx| cx.assert_no_new_leaks(&snapshot));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pdf_and_video_previews_decode_cleanly() {
        let dir = gitviber_ui::test_support::temp_dir("hover-preview-mac-media");

        // 1. Minimal valid 1-page PDF (200x300 pt portrait)
        let pdf_path = dir.join("sample.pdf");
        let pdf = b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >> endobj\n\
xref\n0 4\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000058 00000 n \n\
0000000115 00000 n \n\
trailer << /Size 4 /Root 1 0 R >>\n\
startxref\n186\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();
        let decoded = mac_media::pdf_preview(&pdf_path, "250 B").expect("pdf_preview");
        match decoded {
            Decoded::Image {
                display,
                badge,
                meta,
                ..
            } => {
                assert_eq!(badge, Some("PDF"));
                assert!(meta.contains("1 page"), "{meta}");
                assert!(display.1 > display.0, "portrait PDF: {display:?}");
            }
            _ => panic!("expected Decoded::Image for PDF"),
        }

        // 2. Real landscape & portrait MP4s via ffmpeg (skipped on CI runners without ffmpeg).
        let ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            return;
        }
        let land = dir.join("land.mp4");
        let st = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=320x180:d=2.5",
                "-pix_fmt",
                "yuv420p",
                land.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(st.status.success(), "ffmpeg landscape failed");
        let len = std::fs::metadata(&land).unwrap().len();
        match mac_media::video_preview(&land, len, "12 KB").expect("landscape video") {
            Decoded::VideoFrames {
                frames,
                display,
                badge,
                meta,
            } => {
                assert_eq!(badge, "VIDEO");
                assert!(
                    frames.len() >= 2,
                    "expected storyboard frames, got {}",
                    frames.len()
                );
                assert!(display.0 > display.1, "landscape: {display:?}");
                assert!(meta.contains("320 × 180"), "{meta}");
            }
            _ => panic!("expected VideoFrames for landscape mp4"),
        }

        let port = dir.join("port.mp4");
        let st = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=180x320:d=2.0",
                "-pix_fmt",
                "yuv420p",
                port.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(st.status.success(), "ffmpeg portrait failed");
        let len = std::fs::metadata(&port).unwrap().len();
        match mac_media::video_preview(&port, len, "10 KB").expect("portrait video") {
            Decoded::VideoFrames {
                frames,
                display,
                badge,
                meta,
            } => {
                assert_eq!(badge, "VIDEO");
                assert!(!frames.is_empty());
                assert!(display.1 > display.0, "portrait: {display:?}");
                assert!(meta.contains("180 × 320"), "{meta}");
            }
            _ => panic!("expected VideoFrames for portrait mp4"),
        }
    }
}
