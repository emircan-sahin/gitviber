//! An image cache a view owns, so its images go with it: textures are dropped from the windows
//! when the cache is released. Still images on disk are decoded off the main thread and scaled
//! down to `max_side`, so a 6000px screenshot shown at 800px doesn't keep 140 MB of pixels.
//! SVG and animated GIF/WebP are decoded as gpui does; remote images take gpui's own loader.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder as _, ImageDecoder as _};

use gpui_kit::{
    App, AppContext as _, Entity, EntityId, Image, ImageCache, ImageCacheError, ImageCacheItem,
    ImageFormat, RenderImage, Resource, SvgRenderer, Task, WeakEntity, Window,
};

/// Past this many images the oldest go: a long page scrolled through holds a bounded set.
const MAX_IMAGES: usize = 64;

type Loaded = Result<Arc<RenderImage>, ImageCacheError>;

/// Reads an image's file in place of the disk; called off the main thread.
pub(crate) type ReadBytes = Arc<dyn Fn(&Path) -> Result<Vec<u8>, String> + Send + Sync>;

/// A file's length and modification time, as it was read.
type Stamp = (u64, Option<SystemTime>);

fn stamp(path: &Path) -> Option<Stamp> {
    std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

enum Entry {
    Gpui(ImageCacheItem),
    /// Decoded by us: a file on disk (a still image scaled down) or one the reader gives.
    Ours {
        result: Option<Loaded>,
        /// The file read from disk and its stamp then; None for the reader's bytes.
        disk: Option<(PathBuf, Option<Stamp>)>,
        waiting: Vec<EntityId>,
        _task: Task<()>,
    },
}

impl Entry {
    fn loaded(&self) -> Option<Loaded> {
        match self {
            Entry::Gpui(item) => item.get(),
            Entry::Ours { result, .. } => result.clone(),
        }
    }

    /// Failed, or its file changed on disk since it was read.
    fn stale(&self) -> bool {
        match self {
            Entry::Gpui(item) => matches!(item.get(), Some(Err(_))),
            Entry::Ours {
                result: Some(Err(_)),
                ..
            } => true,
            Entry::Ours {
                result: Some(Ok(_)),
                disk: Some((path, was)),
                ..
            } => stamp(path) != *was,
            Entry::Ours { .. } => false,
        }
    }
}

pub struct BoundedImageCache {
    me: WeakEntity<Self>,
    max_side: u32,
    entries: HashMap<u64, Entry>,
    /// Least recently shown first, for evicting.
    order: Vec<u64>,
    read: Option<ReadBytes>,
    _live: gitviber_ui::memory::Live,
}

impl BoundedImageCache {
    /// A cache whose still images are at most `max_side` pixels on their longer side.
    pub fn new(max_side: u32, cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|cx| BoundedImageCache {
            me: cx.weak_entity(),
            max_side: max_side.max(64),
            entries: HashMap::new(),
            order: Vec::new(),
            read: None,
            _live: gitviber_ui::memory::Live::new("BoundedImageCache"),
        });
        cx.observe_release(&cache, |cache, cx| {
            for (_, entry) in cache.entries.drain() {
                if let Some(Ok(image)) = entry.loaded() {
                    // Dropped once this update is over: the window it runs in is out of the app's
                    // list until then, and would keep the picture.
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
            }
        })
        .detach();
        cache
    }

    /// The longer side a view of `window`'s size wants: its device pixels, times two for zoom.
    pub fn display_side(window: &Window) -> u32 {
        let size = window.viewport_size();
        let longest = f32::from(size.width.max(size.height)) * window.scale_factor() * 2.0;
        (longest as u32).clamp(1024, 8192)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn loaded(&self) -> usize {
        self.entries
            .values()
            .filter(|e| matches!(e.loaded(), Some(Ok(_))))
            .count()
    }

    /// Drops every image, as when the file shown changed.
    pub fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.order.clear();
        for (_, entry) in self.entries.drain() {
            if let Some(Ok(image)) = entry.loaded() {
                cx.drop_image(image, Some(window));
            }
        }
    }

    /// Image files come from `read` instead of the disk (None: the disk again); what was
    /// loaded before is dropped.
    pub(crate) fn set_read(&mut self, read: Option<ReadBytes>, window: &mut Window, cx: &mut App) {
        self.read = read;
        self.clear(window, cx);
    }

    /// The document was read again: images that failed or whose file changed go, to be read
    /// again as they paint. Whether any went.
    pub(crate) fn refresh(&mut self, cx: &mut App) -> bool {
        let stale: Vec<u64> = self
            .entries
            .iter()
            .filter(|(_, e)| e.stale())
            .map(|(k, _)| *k)
            .collect();
        self.order.retain(|k| !stale.contains(k));
        for key in &stale {
            if let Some(Ok(image)) = self.entries.remove(key).and_then(|e| e.loaded()) {
                // Once this update is over: the window it runs in would keep the picture.
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        }
        !stale.is_empty()
    }

    fn evict(&mut self, window: &mut Window, cx: &mut App) {
        while self.order.len() > MAX_IMAGES {
            let key = self.order.remove(0);
            if let Some(entry) = self.entries.remove(&key)
                && let Some(Ok(image)) = entry.loaded()
            {
                cx.drop_image(image, Some(window));
            }
        }
    }
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// An animated GIF's or WebP's format, which gpui plays at full size; None for a still image.
fn animated(bytes: &[u8]) -> Option<ImageFormat> {
    let at = || Cursor::new(bytes);
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Gif => {
            let frames = GifDecoder::new(at()).ok()?.into_frames();
            (frames.take(2).filter(Result::is_ok).count() == 2).then_some(ImageFormat::Gif)
        }
        image::ImageFormat::WebP => WebPDecoder::new(at())
            .ok()?
            .has_animation()
            .then_some(ImageFormat::Webp),
        _ => None,
    }
}

fn key(resource: &Resource) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    resource.hash(&mut h);
    h.finish()
}

/// Decodes the file at `path`: a still image scaled to fit `max_side`, the rest as gpui does.
fn decode(path: &Path, bytes: Vec<u8>, max_side: u32, svg: SvgRenderer) -> Loaded {
    if is_svg(path) {
        return Ok(svg.render_single_frame(&bytes, 1.0)?);
    }
    match animated(&bytes) {
        Some(format) => Ok(Image::from_bytes(format, bytes).to_image_data(svg)?),
        None => decode_scaled(&bytes, max_side),
    }
}

/// Decodes `bytes`, turned as its orientation says (a phone's photo), and scales it to fit
/// `max_side`, as BGRA, which gpui draws.
pub fn decode_scaled(bytes: &[u8], max_side: u32) -> Loaded {
    let mut decoder = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let (w, h) = (image.width(), image.height());
    let image = if w.max(h) > max_side {
        let scale = max_side as f64 / w.max(h) as f64;
        let (nw, nh) = (
            ((w as f64 * scale).round() as u32).max(1),
            ((h as f64 * scale).round() as u32).max(1),
        );
        image.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let mut rgba = image.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

impl ImageCache for BoundedImageCache {
    fn load(&mut self, resource: &Resource, window: &mut Window, cx: &mut App) -> Option<Loaded> {
        let key = key(resource);
        // Least recently shown first, so a long page's visible images aren't the ones evicted.
        if let Some(i) = self.order.iter().position(|k| *k == key)
            && i + 1 < self.order.len()
        {
            let k = self.order.remove(i);
            self.order.push(k);
        }
        if let Some(entry) = self.entries.get_mut(&key) {
            return match entry {
                Entry::Gpui(item) => item.use_image(window),
                Entry::Ours {
                    result: Some(result),
                    ..
                } => Some(result.clone()),
                Entry::Ours {
                    result: None,
                    waiting,
                    ..
                } => {
                    let view = window.current_view();
                    if !waiting.contains(&view) {
                        waiting.push(view);
                    }
                    None
                }
            };
        }
        let entry = match resource {
            Resource::Path(path) => {
                let path = path.clone();
                let max_side = self.max_side;
                let read = self.read.clone();
                let svg = cx.svg_renderer();
                let waiting = vec![window.current_view()];
                let me = self.me.clone();
                let task = cx.spawn(async move |cx| {
                    let decoded = cx
                        .background_spawn(async move {
                            let (bytes, file) = match read {
                                Some(read) => (read(&path).map_err(std::io::Error::other), None),
                                None => {
                                    let was = stamp(&path);
                                    (std::fs::read(&path), Some((path.to_path_buf(), was)))
                                }
                            };
                            let decoded = bytes
                                .map_err(ImageCacheError::from)
                                .and_then(|b| decode(&path, b, max_side, svg));
                            (decoded, file)
                        })
                        .await;
                    let (decoded, file) = decoded;
                    cx.update(|cx| {
                        let views = me.update(cx, |cache, _| match cache.entries.get_mut(&key) {
                            Some(Entry::Ours {
                                result,
                                disk,
                                waiting,
                                ..
                            }) => {
                                *result = Some(decoded);
                                *disk = file;
                                std::mem::take(waiting)
                            }
                            _ => vec![],
                        });
                        for view in views.unwrap_or_default() {
                            cx.notify(view);
                        }
                    });
                });
                Entry::Ours {
                    result: None,
                    disk: None,
                    waiting,
                    _task: task,
                }
            }
            _ => Entry::Gpui(ImageCacheItem::new(resource, cx)),
        };
        let loaded = match &entry {
            Entry::Gpui(item) => item.use_image(window),
            Entry::Ours { .. } => None,
        };
        self.entries.insert(key, entry);
        self.order.push(key);
        self.evict(window, cx);
        loaded
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageEncoder as _, RgbaImage};

    use super::*;

    fn png(w: u32, h: u32, exif: Option<Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = image::codecs::png::PngEncoder::new(&mut out);
        if let Some(exif) = exif {
            enc.set_exif_metadata(exif).unwrap();
        }
        let pixels = RgbaImage::new(w, h);
        enc.write_image(&pixels, w, h, image::ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn side(image: &RenderImage) -> (i32, i32) {
        let s = image.size(0);
        (s.width.0, s.height.0)
    }

    #[test]
    fn a_sideways_photo_decodes_upright() {
        // A TIFF block with one tag: orientation 6, turn 90° clockwise to show.
        let exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        let image = decode_scaled(&png(40, 20, Some(exif)), 1024).unwrap();
        assert_eq!(side(&image), (20, 40));
    }

    #[test]
    fn a_still_webp_or_gif_is_scaled_and_an_animation_plays() {
        let pixels = RgbaImage::new(400, 300);
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .write_image(&pixels, 400, 300, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert!(animated(&webp).is_none());
        let image = decode_scaled(&webp, 100).unwrap();
        assert_eq!(side(&image), (100, 75));

        let gif = |frames: usize| {
            let mut out = Vec::new();
            let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
            for _ in 0..frames {
                enc.encode_frame(image::Frame::new(RgbaImage::new(8, 8)))
                    .unwrap();
            }
            drop(enc);
            out
        };
        assert!(animated(&gif(1)).is_none());
        assert_eq!(animated(&gif(2)), Some(ImageFormat::Gif));
    }
}
