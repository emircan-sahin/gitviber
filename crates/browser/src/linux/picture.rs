//! Screenshots, thumbnails, label drawing and full-page stitching on Linux, using the `image`
//! crate (already in the tree with PNG and JPEG) instead of AppKit's NSImage.

use super::engine::{self, Snapshot};
use super::{crashes, main_reply, pages};
use crate::marks::{picture_size, place_tag, Cut, Label, Picture, Taken};
use crate::picks;
use crate::Handle;
use gitviber_core::Res;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ExtendedColorType, ImageEncoder as _, RgbImage, RgbaImage};
use std::time::Duration;

const GONE: &str = "The page is gone.";
/// Upper safety bounds for a single stitched output piece to prevent unbounded OOM allocations.
const MAX_STITCH_DIM: u32 = 16_384;
const MAX_STITCH_PIXELS: u64 = 64 * 1024 * 1024;

/// The picked element's part of the page's picture (with a margin), as a PNG.
pub(super) fn pick_png(
    shot: Snapshot,
    bounds: picks::Bounds,
    zoom: f64,
    size: Option<(f64, f64)>,
) -> Option<Vec<u8>> {
    let size = size?;
    let r = picks::picture_rect(bounds, zoom, size, picks::MARGIN)?;
    let scale = shot.width as f64 / size.0.max(1.);
    let x = (r.x * scale).round().max(0.) as u32;
    let y = (r.y * scale).round().max(0.) as u32;
    let w = ((r.w * scale).round() as u32).min(shot.width.saturating_sub(x));
    let h = ((r.h * scale).round() as u32).min(shot.height.saturating_sub(y));
    if w == 0 || h == 0 {
        return None;
    }
    let rgba = crop_bgra_to_rgba(&shot, x, y, w, h)?;
    encode_png(&rgba, w, h)
}

/// The page as it shows, as a JPEG data URL, waiting up to 2 s.
pub fn snapshot(_app: &Handle, id: String) -> Res<Option<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    take_jpeg_data_url(&id, move |shot| {
        let _ = tx.send(shot);
    });
    Ok(rx.recv_timeout(Duration::from_secs(2)).ok().flatten())
}

/// The page as it shows, as a JPEG data URL, handed to `done` on the main thread.
pub fn snapshot_then(id: &str, done: impl FnOnce(Option<String>) + 'static) {
    let Ok(reply) = main_reply(Box::new(done), || None) else {
        return;
    };
    take_jpeg_data_url(id, move |shot| reply.send(shot));
}

/// Takes a JPEG data URL of page `id` on a worker thread (using WebKit's snapshot or the page's
/// latest rendered frame as fallback).
pub(super) fn take_jpeg_data_url(id: &str, done: impl FnOnce(Option<String>) + Send + 'static) {
    let found = pages()
        .lock()
        .unwrap()
        .get(id)
        .map(|p| (p.num, p.slot.last_snapshot()));
    let Some((num, fallback)) = found else {
        return done(None);
    };
    engine::snapshot(num, move |shot| {
        let shot = shot.or(fallback);
        let spawned = std::thread::Builder::new()
            .name("browser-picture".into())
            .spawn(move || {
                let url = shot.and_then(|s| jpeg_data_url(&s));
                done(url);
            });
        if spawned.is_err() {
            // `done` was moved into the closure and dropped if spawn fails; no panic on GLib thread.
        }
    });
}

/// An agent's screenshot: `rect` of the viewport, kept inside the view, resized to the requested
/// scale (capped at MOST_SIDE), with ref labels drawn on, encoded as PNG or JPEG.
pub fn agent_picture(id: &str, picture: Picture, done: Box<dyn FnOnce(Option<Taken>)>) -> Res<()> {
    crashes::check(id)?;
    let (num, zoom, size, fallback) = {
        let list = pages().lock().unwrap();
        let p = list.get(id).ok_or(GONE)?;
        let size = p.view_size();
        (p.num, p.effective_zoom(), size, p.slot.last_snapshot())
    };
    let Some(points) = picks::picture_rect(picture.rect, zoom, size, 0.0) else {
        done(None);
        return Ok(());
    };
    let (x, y) = (points.x / zoom, points.y / zoom);
    let (w, h, scale) = picture_size(points.w / zoom, points.h / zoom, picture.scale);
    let labels: Vec<Label> = picture
        .labels
        .into_iter()
        .map(|l| Label {
            x: (l.x - x) * scale,
            y: (l.y - y) * scale,
            w: l.w * scale,
            h: l.h * scale,
            ..l
        })
        .collect();
    let jpeg = picture.jpeg;
    let reply = main_reply(done, || None)?;
    engine::snapshot(num, move |shot| {
        let shot = shot.or(fallback);
        let _ = std::thread::Builder::new()
            .name("browser-picture".into())
            .spawn(move || {
                let taken = shot.and_then(|s| {
                    let bytes = render_picture(&s, points, size, (w, h), &labels, jpeg)?;
                    Some(Taken {
                        bytes,
                        size: (w, h),
                        scale,
                    })
                });
                reply.send(taken);
            });
    });
    Ok(())
}

/// A full page's pictures, each `(its cuts, its height in pixels)` drawn from `tiles` (PNGs of
/// one size), as PNGs or JPEGs. Decodes each referenced tile lazily and drops it after its last
/// referencing piece to bound peak memory.
pub fn agent_stitch(
    tiles: &[Vec<u8>],
    pieces: &[(Vec<Cut>, u32)],
    jpeg: bool,
) -> Res<Vec<Vec<u8>>> {
    const FAILED: &str = "Couldn't put the page's pictures together.";
    if tiles.is_empty() {
        return Err(FAILED.into());
    }
    let mut last_use: Vec<Option<usize>> = vec![None; tiles.len()];
    for (piece_idx, (cuts, _)) in pieces.iter().enumerate() {
        for cut in cuts {
            if let Some(slot) = last_use.get_mut(cut.tile) {
                *slot = Some(piece_idx);
            }
        }
    }
    let first = image::load_from_memory(&tiles[0])
        .map_err(|_| FAILED.to_string())?
        .to_rgba8();
    let width = first.width();
    if width == 0 || width > MAX_STITCH_DIM {
        return Err(FAILED.into());
    }
    let mut decoded: Vec<Option<RgbaImage>> = (0..tiles.len()).map(|_| None).collect();
    if last_use[0].is_some() {
        decoded[0] = Some(first);
    }
    let mut out = Vec::with_capacity(pieces.len());
    for (piece_idx, (cuts, height)) in pieces.iter().enumerate() {
        let h = (*height).max(1);
        if h > MAX_STITCH_DIM || u64::from(width).saturating_mul(u64::from(h)) > MAX_STITCH_PIXELS {
            return Err(FAILED.into());
        }
        let mut canvas = RgbaImage::from_pixel(width, h, image::Rgba([255, 255, 255, 255]));
        for cut in cuts {
            let Some(tile_bytes) = tiles.get(cut.tile) else {
                continue;
            };
            if decoded[cut.tile].is_none() {
                let img = image::load_from_memory(tile_bytes)
                    .map_err(|_| FAILED.to_string())?
                    .to_rgba8();
                decoded[cut.tile] = Some(img);
            }
            let Some(tile) = decoded[cut.tile].as_ref() else {
                continue;
            };
            let rows = cut
                .rows
                .min(tile.height().saturating_sub(cut.src))
                .min(h.saturating_sub(cut.dst));
            let copy_w = width.min(tile.width()) as usize;
            let tile_stride = tile.width() as usize * 4;
            let canvas_stride = width as usize * 4;
            let row_bytes = copy_w * 4;
            let src_raw = tile.as_raw();
            let dst_raw = &mut canvas.as_flat_samples_mut().samples;
            for dy in 0..rows {
                let sy = (cut.src + dy) as usize;
                let ty = (cut.dst + dy) as usize;
                let src_off = sy * tile_stride;
                let dst_off = ty * canvas_stride;
                dst_raw[dst_off..dst_off + row_bytes]
                    .copy_from_slice(&src_raw[src_off..src_off + row_bytes]);
            }
        }
        for (tile_idx, slot) in decoded.iter_mut().enumerate() {
            if last_use[tile_idx] == Some(piece_idx) {
                *slot = None;
            }
        }
        let encoded = encode_rgba(&canvas, jpeg).ok_or(FAILED)?;
        out.push(encoded);
    }
    Ok(out)
}

fn render_picture(
    shot: &Snapshot,
    points: picks::Bounds,
    view_size: (f64, f64),
    target: (u32, u32),
    labels: &[Label],
    jpeg: bool,
) -> Option<Vec<u8>> {
    if shot.width == 0 || shot.height == 0 || target.0 == 0 || target.1 == 0 {
        return None;
    }
    if !points.x.is_finite()
        || !points.y.is_finite()
        || !points.w.is_finite()
        || !points.h.is_finite()
    {
        return None;
    }
    let sx = shot.width as f64 / view_size.0.max(1.0);
    let sy = shot.height as f64 / view_size.1.max(1.0);
    let cx = (points.x * sx).round().max(0.0) as u32;
    let cy = (points.y * sy).round().max(0.0) as u32;
    let cw = ((points.w * sx).round().max(1.0) as u32).min(shot.width.saturating_sub(cx));
    let ch = ((points.h * sy).round().max(1.0) as u32).min(shot.height.saturating_sub(cy));
    if cw == 0 || ch == 0 {
        return None;
    }
    // Fast path: unscaled JPEG without ref overlays converts premultiplied BGRA directly to RGB
    // on white without allocating an intermediate full-frame RgbaImage.
    if jpeg && (cw, ch) == target && labels.is_empty() {
        let rgb = crop_bgra_to_rgb_on_white(shot, cx, cy, cw, ch)?;
        return encode_jpeg_rgb(&rgb, 85);
    }
    let cropped_raw = crop_bgra_to_rgba(shot, cx, cy, cw, ch)?;
    let cropped = RgbaImage::from_raw(cw, ch, cropped_raw)?;
    let mut img = if (cw, ch) == target {
        cropped
    } else {
        image::imageops::resize(&cropped, target.0, target.1, FilterType::Triangle)
    };
    if !labels.is_empty() {
        draw_labels(&mut img, labels);
    }
    encode_rgba(&img, jpeg)
}

fn valid_crop(shot: &Snapshot, x: u32, y: u32, w: u32, h: u32) -> bool {
    let Some(end_x) = x.checked_add(w) else {
        return false;
    };
    let Some(end_y) = y.checked_add(h) else {
        return false;
    };
    if end_x > shot.width || end_y > shot.height {
        return false;
    }
    let Some(needed) = (shot.width as usize)
        .checked_mul(shot.height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    shot.bgra.len() >= needed
}

fn crop_bgra_to_rgba(shot: &Snapshot, x: u32, y: u32, w: u32, h: u32) -> Option<Vec<u8>> {
    if !valid_crop(shot, x, y, w, h) {
        return None;
    }
    let out_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut rgba = vec![0u8; out_len];
    let src_stride = shot.width as usize * 4;
    let dst_stride = w as usize * 4;
    let x_off = x as usize * 4;
    for dy in 0..h as usize {
        let src_start = (y as usize + dy) * src_stride + x_off;
        let src_row = &shot.bgra[src_start..src_start + dst_stride];
        let dst_row = &mut rgba[dy * dst_stride..(dy + 1) * dst_stride];
        for (src, dst) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let [b, g, r, a] = *src;
            *dst = match a {
                // Opaque (the vast majority of pixels): no division needed.
                255 => [r, g, b, 255],
                0 => [0, 0, 0, 0],
                _ => {
                    let alpha = a as u32;
                    let half = alpha >> 1;
                    let un = |c: u8| ((c as u32 * 255 + half) / alpha).min(255) as u8;
                    [un(r), un(g), un(b), a]
                }
            };
        }
    }
    Some(rgba)
}

/// Converts premultiplied BGRA directly to opaque RGB composited over white in one pass.
fn crop_bgra_to_rgb_on_white(shot: &Snapshot, x: u32, y: u32, w: u32, h: u32) -> Option<RgbImage> {
    if !valid_crop(shot, x, y, w, h) {
        return None;
    }
    let out_len = (w as usize).checked_mul(h as usize)?.checked_mul(3)?;
    let mut rgb = vec![0u8; out_len];
    let src_stride = shot.width as usize * 4;
    let src_row_bytes = w as usize * 4;
    let dst_stride = w as usize * 3;
    let x_off = x as usize * 4;
    for dy in 0..h as usize {
        let src_start = (y as usize + dy) * src_stride + x_off;
        let src_row = &shot.bgra[src_start..src_start + src_row_bytes];
        let dst_row = &mut rgb[dy * dst_stride..(dy + 1) * dst_stride];
        for (src, dst) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
        {
            let [b, g, r, a] = *src;
            *dst = match a {
                255 => [r, g, b],
                0 => [255, 255, 255],
                _ => {
                    let inv = 255 - a;
                    [
                        r.saturating_add(inv),
                        g.saturating_add(inv),
                        b.saturating_add(inv),
                    ]
                }
            };
        }
    }
    RgbImage::from_raw(w, h, rgb)
}

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((w as usize * h as usize / 8).max(4096));
    PngEncoder::new(&mut out)
        .write_image(rgba, w, h, ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

fn encode_rgba(img: &RgbaImage, jpeg: bool) -> Option<Vec<u8>> {
    if !jpeg {
        return encode_png(img.as_raw(), img.width(), img.height());
    }
    encode_jpeg_rgb(&rgba_to_rgb_on_white(img), 85)
}

fn encode_jpeg_rgb(rgb: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((rgb.width() as usize * rgb.height() as usize / 16).max(4096));
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

fn rgba_to_rgb_on_white(img: &RgbaImage) -> RgbImage {
    let (w, h) = (img.width(), img.height());
    let mut rgb = vec![0u8; w as usize * h as usize * 3];
    for (src, dst) in img
        .as_raw()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgb.as_chunks_mut::<3>().0.iter_mut())
    {
        let [r, g, b, a] = *src;
        *dst = match a {
            255 => [r, g, b],
            0 => [255, 255, 255],
            _ => {
                let alpha = a as u32;
                let inv = 255 * (255 - alpha);
                let blend = |c: u8| ((c as u32 * alpha + inv + 127) / 255) as u8;
                [blend(r), blend(g), blend(b)]
            }
        };
    }
    RgbImage::from_raw(w, h, rgb).expect("rgb buffer size")
}

fn jpeg_data_url(shot: &Snapshot) -> Option<String> {
    if shot.width == 0 || shot.height == 0 {
        return None;
    }
    let rgb = crop_bgra_to_rgb_on_white(shot, 0, 0, shot.width, shot.height)?;
    let bytes = encode_jpeg_rgb(&rgb, 70)?;
    Some(format!("data:image/jpeg;base64,{}", base64_encode(&bytes)))
}

/// Standard RFC 4648 base64 encoder, zero external crate needed.
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Draws each ref's magenta 2px outline and white-on-magenta tag (`place_tag`), matching macOS.
fn draw_labels(img: &mut RgbaImage, labels: &[Label]) {
    let mark = image::Rgba([230, 0, 125, 255]);
    let white = image::Rgba([255, 255, 255, 255]);
    let (iw, ih) = (img.width() as f64, img.height() as f64);
    for l in labels {
        stroke_rect(img, l.x, l.y, l.w, l.h, 2, mark);
        let chars: Vec<char> = l.text.chars().collect();
        let tag_w = (chars.len() as f64 * 6.0 + 4.0).max(10.0);
        let tag_h = 11.0;
        let (tx, ty) = place_tag((l.x, l.y), (tag_w, tag_h), (iw, ih));
        fill_rect(img, tx, ty, tag_w, tag_h, mark);
        let mut cx = (tx.round() as i32).saturating_add(2);
        let cy = (ty.round() as i32).saturating_add(2);
        let max_x = img.width() as i32;
        for ch in chars {
            if cx >= max_x {
                break;
            }
            draw_glyph(img, cx, cy, ch, white);
            cx = cx.saturating_add(6);
        }
    }
}

fn fill_rect(img: &mut RgbaImage, x: f64, y: f64, w: f64, h: f64, color: image::Rgba<u8>) {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let x0 = x.round().max(0.0) as u32;
    let y0 = y.round().max(0.0) as u32;
    let x1 = ((x + w).round().max(0.0) as u32).min(img.width());
    let y1 = ((y + h).round().max(0.0) as u32).min(img.height());
    for py in y0..y1 {
        for px in x0..x1 {
            img.put_pixel(px, py, color);
        }
    }
}

fn stroke_rect(
    img: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    thickness: u32,
    color: image::Rgba<u8>,
) {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let t = f64::from(thickness);
    fill_rect(img, x, y, w, t, color);
    fill_rect(img, x, (y + h - t).max(y), w, t, color);
    fill_rect(img, x, y, t, h, color);
    fill_rect(img, (x + w - t).max(x), y, t, h, color);
}

/// Crisp 5×7 bitmap glyphs for ref tags (`e1`, `e12`, digits, letters, `-`, `_`).
fn draw_glyph(img: &mut RgbaImage, ox: i32, oy: i32, ch: char, color: image::Rgba<u8>) {
    let rows = glyph(ch);
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..5 {
            if (bits >> (4 - rx)) & 1 != 0 {
                let px = ox + rx;
                let py = oy + ry as i32;
                if px >= 0 && py >= 0 && (px as u32) < img.width() && (py as u32) < img.height() {
                    img.put_pixel(px as u32, py as u32, color);
                }
            }
        }
    }
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_lowercase() {
        '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        '1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        '2' => [0x0e, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1f],
        '3' => [0x1e, 0x01, 0x01, 0x0e, 0x01, 0x01, 0x1e],
        '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        '5' => [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
        '6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        '7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        '9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
        'a' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'b' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        'c' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        'd' => [0x1c, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1c],
        'e' => [0x00, 0x00, 0x0e, 0x11, 0x1f, 0x10, 0x0e],
        'f' => [0x06, 0x08, 0x1e, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0f],
        'h' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'i' => [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e],
        'j' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0c],
        'k' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'l' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        'm' => [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11],
        'n' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'o' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'p' => [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10],
        'q' => [0x0e, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0d],
        'r' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        's' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        't' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'u' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'v' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04],
        'w' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1b, 0x11],
        'x' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        'y' => [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04],
        'z' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f],
        '-' => [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        _ => [0x0e, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn agent_stitch_combines_tiles_into_png_and_jpeg() {
        let red = RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]));
        let blue = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]));
        let t0 = encode_png(red.as_raw(), 4, 4).unwrap();
        let t1 = encode_png(blue.as_raw(), 4, 4).unwrap();
        let make_cuts = || {
            vec![
                Cut {
                    tile: 0,
                    src: 0,
                    dst: 0,
                    rows: 4,
                },
                Cut {
                    tile: 1,
                    src: 2,
                    dst: 4,
                    rows: 2,
                },
            ]
        };
        let pngs = agent_stitch(&[t0.clone(), t1.clone()], &[(make_cuts(), 6)], false).unwrap();
        assert_eq!(pngs.len(), 1);
        let stitched = image::load_from_memory(&pngs[0]).unwrap().to_rgba8();
        assert_eq!((stitched.width(), stitched.height()), (4, 6));
        assert_eq!(*stitched.get_pixel(0, 0), image::Rgba([255, 0, 0, 255]));
        assert_eq!(*stitched.get_pixel(0, 4), image::Rgba([0, 0, 255, 255]));

        let jpegs = agent_stitch(&[t0, t1], &[(make_cuts(), 6)], true).unwrap();
        assert_eq!(jpegs.len(), 1);
        assert_eq!(&jpegs[0][..2], &[0xff, 0xd8]);
    }

    #[test]
    fn render_picture_crops_resizes_and_draws_labels() {
        let mut bgra = Vec::with_capacity(100 * 100 * 4);
        for _ in 0..100 * 100 {
            bgra.extend_from_slice(&[255, 255, 255, 255]);
        }
        let shot = Snapshot {
            width: 100,
            height: 100,
            bgra,
        };
        let label = Label {
            text: "e1".into(),
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 20.0,
        };
        let png = render_picture(
            &shot,
            picks::Bounds {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            (100.0, 100.0),
            (100, 100),
            &[label],
            false,
        )
        .unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (100, 100));
        // Border pixel at (10, 20) should be magenta.
        assert_eq!(*img.get_pixel(10, 20), image::Rgba([230, 0, 125, 255]));
    }

    #[test]
    fn crop_and_render_reject_short_buffers_and_non_finite_bounds() {
        let short = Snapshot {
            width: 10,
            height: 10,
            bgra: vec![0; 12],
        };
        assert!(crop_bgra_to_rgba(&short, 0, 0, 10, 10).is_none());
        assert!(crop_bgra_to_rgb_on_white(&short, 0, 0, 10, 10).is_none());
        assert!(jpeg_data_url(&short).is_none());
        assert!(render_picture(
            &short,
            picks::Bounds {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0
            },
            (10.0, 10.0),
            (10, 10),
            &[],
            false,
        )
        .is_none());

        let valid = Snapshot {
            width: 4,
            height: 4,
            bgra: vec![255; 4 * 4 * 4],
        };
        assert!(render_picture(
            &valid,
            picks::Bounds {
                x: f64::NAN,
                y: 0.0,
                w: 4.0,
                h: 4.0
            },
            (4.0, 4.0),
            (4, 4),
            &[],
            true,
        )
        .is_none());
        assert!(render_picture(
            &valid,
            picks::Bounds {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0
            },
            (4.0, 4.0),
            (0, 4),
            &[],
            false,
        )
        .is_none());
    }

    #[test]
    fn premultiplied_bgra_to_rgb_on_white_matches_alpha_compositing() {
        // 3 pixels: opaque red (BGRA = 0,0,255,255), transparent (0,0,0,0),
        // 50%-ish blue premultiplied (a=128, b_pm=128 -> over white: r=127,g=127,b=255).
        let shot = Snapshot {
            width: 3,
            height: 1,
            bgra: vec![
                0, 0, 255, 255, // opaque red
                0, 0, 0, 0, // fully transparent -> white
                128, 0, 0, 128, // premultiplied blue at alpha 128
            ],
        };
        let rgb = crop_bgra_to_rgb_on_white(&shot, 0, 0, 3, 1).unwrap();
        assert_eq!(*rgb.get_pixel(0, 0), image::Rgb([255, 0, 0]));
        assert_eq!(*rgb.get_pixel(1, 0), image::Rgb([255, 255, 255]));
        assert_eq!(*rgb.get_pixel(2, 0), image::Rgb([127, 127, 255]));

        let rgba = crop_bgra_to_rgba(&shot, 0, 0, 3, 1).unwrap();
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 0, 0, 0]);
        assert_eq!(&rgba[8..12], &[0, 0, 255, 128]);
    }

    #[test]
    fn agent_stitch_rejects_empty_tiles_and_excessive_dimensions() {
        assert!(agent_stitch(&[], &[], false).is_err());
        let tile = encode_png(&[255; 4 * 4 * 4], 4, 4).unwrap();
        // Absurdly huge canvas height must be rejected instead of OOM-aborting.
        assert!(agent_stitch(std::slice::from_ref(&tile), &[(vec![], u32::MAX)], false).is_err());
        // Out-of-bounds tile index and src/dst offsets are safely ignored/clamped.
        let cuts = vec![
            Cut {
                tile: 99,
                src: 0,
                dst: 0,
                rows: 4,
            },
            Cut {
                tile: 0,
                src: 100,
                dst: 0,
                rows: 4,
            },
        ];
        let out = agent_stitch(&[tile], &[(cuts, 4)], false).unwrap();
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn draw_labels_clips_edges_long_text_and_ignores_degenerate_boxes() {
        let mut img = RgbaImage::from_pixel(24, 24, image::Rgba([255, 255, 255, 255]));
        let labels = vec![
            // Near bottom-right edge with very long text.
            Label {
                text: "e1234567890_very_long_ref".into(),
                x: 20.0,
                y: 20.0,
                w: 10.0,
                h: 10.0,
            },
            // Zero/negative/NaN boxes should not panic or draw stray borders.
            Label {
                text: "e2".into(),
                x: 5.0,
                y: 5.0,
                w: 0.0,
                h: 10.0,
            },
            Label {
                text: "e3".into(),
                x: f64::NAN,
                y: 5.0,
                w: 10.0,
                h: 10.0,
            },
        ];
        draw_labels(&mut img, &labels);
        assert_eq!((img.width(), img.height()), (24, 24));
    }
}
