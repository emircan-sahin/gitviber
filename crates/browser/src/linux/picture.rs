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
    let rgba = crop_bgra_to_rgba(&shot, x, y, w, h);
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
        std::thread::spawn(move || {
            let url = shot.and_then(|s| jpeg_data_url(&s));
            done(url);
        });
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
        std::thread::spawn(move || {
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
/// one size), as PNGs or JPEGs.
pub fn agent_stitch(
    tiles: &[Vec<u8>],
    pieces: &[(Vec<Cut>, u32)],
    jpeg: bool,
) -> Res<Vec<Vec<u8>>> {
    const FAILED: &str = "Couldn't put the page's pictures together.";
    let mut decoded: Vec<RgbaImage> = Vec::with_capacity(tiles.len());
    for png in tiles {
        let img = image::load_from_memory(png)
            .map_err(|_| FAILED.to_string())?
            .to_rgba8();
        decoded.push(img);
    }
    let width = decoded.first().ok_or(FAILED)?.width();
    let mut out = Vec::with_capacity(pieces.len());
    for (cuts, height) in pieces {
        let h = (*height).max(1);
        let mut canvas = RgbaImage::from_pixel(width, h, image::Rgba([255, 255, 255, 255]));
        for cut in cuts {
            let Some(tile) = decoded.get(cut.tile) else {
                continue;
            };
            let rows = cut
                .rows
                .min(tile.height().saturating_sub(cut.src))
                .min(h.saturating_sub(cut.dst));
            let copy_w = width.min(tile.width());
            for dy in 0..rows {
                let sy = cut.src + dy;
                let ty = cut.dst + dy;
                let src_row = &tile.as_raw()[(sy * tile.width() * 4) as usize..];
                let dst_row =
                    &mut canvas.as_flat_samples_mut().samples[(ty * width * 4) as usize..];
                let n = (copy_w * 4) as usize;
                dst_row[..n].copy_from_slice(&src_row[..n]);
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
    if shot.width == 0 || shot.height == 0 {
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
    let cropped_raw = crop_bgra_to_rgba(shot, cx, cy, cw, ch);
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

fn crop_bgra_to_rgba(shot: &Snapshot, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y..y + h {
        let start = (row as usize * shot.width as usize + x as usize) * 4;
        for [b, g, r, a] in shot.bgra[start..start + w as usize * 4].as_chunks::<4>().0 {
            let alpha = *a as u32;
            let un = |c: u8| {
                (c as u32 * 255 + alpha / 2)
                    .checked_div(alpha)
                    .map_or(0, |v| v.min(255) as u8)
            };
            rgba.extend_from_slice(&[un(*r), un(*g), un(*b), *a]);
        }
    }
    rgba
}

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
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
    let mut out = Vec::new();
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
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for [r, g, b, a] in img.as_raw().as_chunks::<4>().0 {
        let alpha = *a as u32;
        let inv = 255 - alpha;
        let blend = |c: u8| ((c as u32 * alpha + 255 * inv + 127) / 255) as u8;
        rgb.extend_from_slice(&[blend(*r), blend(*g), blend(*b)]);
    }
    RgbImage::from_raw(w, h, rgb).expect("rgb buffer size")
}

fn jpeg_data_url(shot: &Snapshot) -> Option<String> {
    if shot.width == 0 || shot.height == 0 {
        return None;
    }
    let rgba_raw = crop_bgra_to_rgba(shot, 0, 0, shot.width, shot.height);
    let rgba = RgbaImage::from_raw(shot.width, shot.height, rgba_raw)?;
    let bytes = encode_jpeg_rgb(&rgba_to_rgb_on_white(&rgba), 70)?;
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
        let mut cx = tx.round() as i32 + 2;
        let cy = ty.round() as i32 + 2;
        for ch in chars {
            draw_glyph(img, cx, cy, ch, white);
            cx += 6;
        }
    }
}

fn fill_rect(img: &mut RgbaImage, x: f64, y: f64, w: f64, h: f64, color: image::Rgba<u8>) {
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
}
