//! Inline terminal graphics: Kitty Graphics Protocol (`ESC _ G ... ESC \`) and iTerm2 Inline
//! Images (`ESC ] 1337;File=... BEL|ST`). Decoded images live as BGRA `gpui::RenderImage`s in a
//! bounded per-pane store; evicted or deleted textures are queued in `retired` so the UI thread
//! drops them from GPUI's atlas (`cx.drop_image`) and memory plateaus.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use gpui::RenderImage;

/// Maximum images kept per terminal pane before LRU eviction. A list of agents holds well over a
/// hundred small avatars; `MAX_MEMORY_BYTES` bounds the pixels.
const MAX_IMAGES: usize = 256;
/// Maximum virtual placements (for Unicode placeholders) kept per terminal pane.
const MAX_VIRTUAL_PLACEMENTS: usize = 512;
/// Maximum active placements kept per terminal pane.
const MAX_PLACEMENTS: usize = 128;
/// Maximum decoded BGRA pixel bytes kept per terminal pane (32 MiB).
const MAX_MEMORY_BYTES: usize = 32 * 1024 * 1024;
/// Maximum single image side in pixels.
const MAX_IMAGE_DIM: u32 = 4096;
/// Maximum raw payload bytes accepted for one transmission (16 MiB).
const MAX_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct CursorCtx {
    pub alt_screen: bool,
    /// Absolute line on main screen (`scrolled + cursor.line`), or screen row on alt screen.
    pub anchor_line: i64,
    pub col: usize,
    pub screen_cols: usize,
    pub screen_rows: usize,
    /// Cell size in device pixels (for sizing images when `c`/`r` are omitted).
    pub cell_px: (u16, u16),
}

/// Result of handling one graphics escape sequence.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Reply to write back to the PTY (e.g. `\x1b_Gi=31;OK\x1b\\`).
    pub reply: Option<String>,
    /// When `C=0` (cursor moves with the image), `(cols, rows)` the placement occupies.
    pub advance_cursor: Option<(usize, usize)>,
}

pub struct StoredImage {
    pub width: u32,
    pub height: u32,
    bgra: Vec<u8>,
    pub render: Arc<RenderImage>,
    last_used: u64,
}

#[derive(Clone)]
pub struct Placement {
    pub image_id: u32,
    pub placement_id: u32,
    pub alt_screen: bool,
    pub anchor_line: i64,
    pub col: usize,
    pub cols: usize,
    pub rows: usize,
    /// Sub-cell offset `(X, Y)` in device pixels.
    pub cell_offset: (u32, u32),
    pub z_index: i32,
    pub render: Arc<RenderImage>,
    pub pixel_size: (u32, u32),
}

/// A placement with `U=1`: nothing on screen by itself, only the box of cells that the image
/// fills where a program writes placeholders. It isn't anchored to a line.
struct VirtualPlacement {
    image_id: u32,
    placement_id: u32,
    cols: usize,
    rows: usize,
}

/// What a run of placeholders shows.
pub struct Picture {
    pub render: Arc<RenderImage>,
    pub size: (u32, u32),
    /// The placement's box, in columns and rows.
    pub cells: (usize, usize),
}

#[derive(Clone, Copy, Debug, Default)]
struct KittyParams {
    action: Option<u8>,
    format: Option<u32>,
    medium: Option<u8>,
    compression: Option<u8>,
    width: Option<u32>,
    height: Option<u32>,
    id: Option<u32>,
    image_number: Option<u32>,
    placement_id: Option<u32>,
    cols: Option<usize>,
    rows: Option<usize>,
    src_x: Option<u32>,
    src_y: Option<u32>,
    src_w: Option<u32>,
    src_h: Option<u32>,
    offset_x: Option<u32>,
    offset_y: Option<u32>,
    z_index: Option<i32>,
    no_cursor_move: bool,
    quiet: u8,
    more: bool,
    delete: Option<u8>,
    virtual_placement: bool,
}

impl KittyParams {
    fn parse(ctrl: &[u8]) -> Self {
        let mut p = Self::default();
        for part in ctrl.split(|&b| b == b',') {
            let Some(eq) = part.iter().position(|&b| b == b'=') else {
                continue;
            };
            let key = &part[..eq];
            let val = &part[eq + 1..];
            if key.len() != 1 {
                continue;
            }
            let num = || std::str::from_utf8(val).ok()?.parse::<u32>().ok();
            let inum = || std::str::from_utf8(val).ok()?.parse::<i32>().ok();
            let byte = || val.first().copied();
            match key[0] {
                b'a' => p.action = byte(),
                b'f' => p.format = num(),
                b't' => p.medium = byte(),
                b'o' => p.compression = byte(),
                b's' => p.width = num(),
                b'v' => p.height = num(),
                b'i' => p.id = num(),
                b'I' => p.image_number = num(),
                b'p' => p.placement_id = num(),
                b'c' => p.cols = num().map(|n| n as usize),
                b'r' => p.rows = num().map(|n| n as usize),
                b'x' => p.src_x = num(),
                b'y' => p.src_y = num(),
                b'w' => p.src_w = num(),
                b'h' => p.src_h = num(),
                b'X' => p.offset_x = num(),
                b'Y' => p.offset_y = num(),
                b'z' => p.z_index = inum(),
                b'C' => p.no_cursor_move = num() == Some(1),
                b'q' => p.quiet = num().unwrap_or(0).min(2) as u8,
                b'm' => p.more = num() == Some(1),
                b'd' => p.delete = byte(),
                b'U' => p.virtual_placement = num() == Some(1),
                _ => {}
            }
        }
        p
    }
}

struct PendingChunk {
    params: KittyParams,
    data: Vec<u8>,
    too_large: bool,
}

#[derive(Default)]
pub struct Graphics {
    images: HashMap<u32, StoredImage>,
    placements: Vec<Placement>,
    virtuals: Vec<VirtualPlacement>,
    pending: Option<PendingChunk>,
    next_id: u32,
    seq: u64,
    total_bytes: usize,
    /// GPU textures retired by deletion, replacement, eviction, or reset; drained on the UI thread.
    retired: Vec<Arc<RenderImage>>,
}

impl Graphics {
    pub fn placements(&self) -> &[Placement] {
        &self.placements
    }

    /// The image and box of a virtual placement, `placement_id` 0 for any of the image's. A
    /// picture asked for is on screen, so eviction takes others first.
    pub fn picture(&mut self, image_id: u32, placement_id: u32) -> Option<Picture> {
        let placed = self.virtuals.iter().rev().find(|v| {
            v.image_id == image_id && (placement_id == 0 || v.placement_id == placement_id)
        })?;
        let cells = (placed.cols, placed.rows);
        let img = self.images.get_mut(&image_id)?;
        self.seq = self.seq.wrapping_add(1);
        img.last_used = self.seq;
        Some(Picture {
            render: img.render.clone(),
            size: (img.width, img.height),
            cells,
        })
    }

    pub fn take_retired(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.retired)
    }

    /// Drops every image and placement, returning all `RenderImage` handles for atlas cleanup.
    pub fn clear_all(&mut self) -> Vec<Arc<RenderImage>> {
        self.reset();
        std::mem::take(&mut self.retired)
    }

    /// Resets the store (e.g. on terminal RIS `\x1bc`), queuing all textures in `retired` for the
    /// UI thread to drop from GPUI's atlas.
    pub fn reset(&mut self) {
        for (_, img) in self.images.drain() {
            self.retired.push(img.render);
        }
        for p in self.placements.drain(..) {
            self.retired.push(p.render);
        }
        self.virtuals.clear();
        self.pending = None;
        self.total_bytes = 0;
    }

    /// Clears placements on one screen (e.g. `CSI 2 J` or entering/leaving the alternate screen).
    pub fn clear_screen(&mut self, alt_screen: bool) {
        let mut i = 0;
        while i < self.placements.len() {
            if self.placements[i].alt_screen == alt_screen {
                let p = self.placements.swap_remove(i);
                self.retired.push(p.render);
            } else {
                i += 1;
            }
        }
    }

    /// Prunes main-screen placements that scrolled above the retained scrollback history.
    pub fn prune_scrollback(&mut self, oldest_kept_abs_line: i64) {
        let mut i = 0;
        while i < self.placements.len() {
            let p = &self.placements[i];
            if !p.alt_screen && p.anchor_line + p.rows as i64 <= oldest_kept_abs_line {
                let removed = self.placements.swap_remove(i);
                self.retired.push(removed.render);
            } else {
                i += 1;
            }
        }
    }

    /// Processes a single Kitty Graphics Protocol APC payload (the bytes between `ESC _ G` and `ST`).
    pub fn handle_kitty(&mut self, payload: &[u8], ctx: CursorCtx) -> Outcome {
        let (ctrl, data) = match payload.iter().position(|&b| b == b';') {
            Some(at) => (&payload[..at], &payload[at + 1..]),
            None => (payload, &[][..]),
        };
        let params = KittyParams::parse(ctrl);

        // Ongoing chunked transmission: accumulate base64 bytes until `m=0` (or omitted).
        if let Some(mut pending) = self.pending.take() {
            if !pending.too_large {
                if pending.data.len().saturating_add(data.len()) > MAX_PAYLOAD_BYTES {
                    pending.too_large = true;
                    pending.data.clear();
                } else {
                    pending.data.extend_from_slice(data);
                }
            }
            if params.more {
                self.pending = Some(pending);
                return Outcome::default();
            }
            if pending.too_large {
                return self.reply_err(pending.params, "EFBIG:image payload too large");
            }
            return self.execute_kitty(pending.params, &pending.data, ctx);
        }

        if params.more {
            let mut buf = Vec::with_capacity(data.len().min(MAX_PAYLOAD_BYTES));
            let too_large = data.len() > MAX_PAYLOAD_BYTES;
            if !too_large {
                buf.extend_from_slice(data);
            }
            self.pending = Some(PendingChunk {
                params,
                data: buf,
                too_large,
            });
            return Outcome::default();
        }

        self.execute_kitty(params, data, ctx)
    }

    /// Processes an iTerm2 Inline Images OSC payload (the bytes after `1337;File=`).
    pub fn handle_iterm(&mut self, payload: &[u8], ctx: CursorCtx) -> Outcome {
        let Some(colon) = payload.iter().position(|&b| b == b':') else {
            return Outcome::default();
        };
        let header = &payload[..colon];
        let b64 = &payload[colon + 1..];
        let mut inline = false;
        let mut req_cols = None;
        let mut req_rows = None;
        for part in header.split(|&b| b == b';') {
            let Some(eq) = part.iter().position(|&b| b == b'=') else {
                continue;
            };
            let k = &part[..eq];
            let v = std::str::from_utf8(&part[eq + 1..]).unwrap_or("");
            match k {
                b"inline" => inline = v == "1",
                b"width" => req_cols = parse_iterm_dim(v, ctx.screen_cols, ctx.cell_px.0),
                b"height" => req_rows = parse_iterm_dim(v, ctx.screen_rows, ctx.cell_px.1),
                _ => {}
            }
        }
        if !inline {
            return Outcome::default();
        }
        let Ok(raw) = decode_base64(b64) else {
            return Outcome::default();
        };
        let Ok((width, height, bgra)) = decode_encoded_image(&raw) else {
            return Outcome::default();
        };
        let id = self.alloc_id();
        let Ok(render) = build_render_image(width, height, &bgra) else {
            return Outcome::default();
        };
        self.insert_image(id, width, height, bgra, render.clone());
        let (cols, rows) = compute_cells(width, height, req_cols, req_rows, ctx.cell_px);
        self.push_placement(Placement {
            image_id: id,
            placement_id: 0,
            alt_screen: ctx.alt_screen,
            anchor_line: ctx.anchor_line,
            col: ctx.col,
            cols,
            rows,
            cell_offset: (0, 0),
            z_index: 0,
            render,
            pixel_size: (width, height),
        });
        Outcome {
            reply: None,
            advance_cursor: Some((cols, rows)),
        }
    }

    fn execute_kitty(&mut self, params: KittyParams, data: &[u8], ctx: CursorCtx) -> Outcome {
        let action = params.action.unwrap_or(b'T');
        match action {
            b'q' => {
                // Capability query: validate format/medium and always reply OK (ignoring q=1).
                let id = params.id.or(params.image_number).unwrap_or(1);
                match params.medium.unwrap_or(b'd') {
                    b'd' | b'f' | b't' => {}
                    _ => {
                        return self.reply_query(id, params.quiet, "ENOTSUP:unsupported medium");
                    }
                }
                match params.format.unwrap_or(32) {
                    24 | 32 | 100 => self.reply_query(id, params.quiet, "OK"),
                    _ => self.reply_query(id, params.quiet, "ENOTSUP:unsupported format"),
                }
            }
            b't' | b'T' => {
                let decoded = match decode_kitty_image(params, data) {
                    Ok(img) => img,
                    Err(msg) => return self.reply_err(params, &msg),
                };
                let (width, height, bgra) = decoded;
                let id = match params.id.filter(|&id| id > 0) {
                    Some(id) => id,
                    None => self.alloc_id(),
                };
                let render = match build_render_image(width, height, &bgra) {
                    Ok(r) => r,
                    Err(msg) => return self.reply_err(params, &msg),
                };
                self.insert_image(id, width, height, bgra, render);
                let mut advance = None;
                if action == b'T' && params.virtual_placement {
                    if let Err(msg) = self.place_virtual(id, params, ctx) {
                        return self.reply_err(params, &msg);
                    }
                } else if action == b'T' {
                    match self.place(id, params, ctx) {
                        Ok((cols, rows)) if !params.no_cursor_move => {
                            advance = Some((cols, rows));
                        }
                        Ok(_) => {}
                        Err(msg) => return self.reply_err(params, &msg),
                    }
                }
                Outcome {
                    reply: self.format_ok(id, params),
                    advance_cursor: advance,
                }
            }
            b'p' => {
                let Some(id) = params.id.filter(|&id| id > 0) else {
                    return self.reply_err(params, "EINVAL:missing image id");
                };
                if params.virtual_placement {
                    return match self.place_virtual(id, params, ctx) {
                        Ok(()) => Outcome {
                            reply: self.format_ok(id, params),
                            advance_cursor: None,
                        },
                        Err(msg) => self.reply_err(params, &msg),
                    };
                }
                match self.place(id, params, ctx) {
                    Ok((cols, rows)) => Outcome {
                        reply: self.format_ok(id, params),
                        advance_cursor: (!params.no_cursor_move).then_some((cols, rows)),
                    },
                    Err(msg) => self.reply_err(params, &msg),
                }
            }
            b'd' => {
                self.delete(params, ctx);
                Outcome::default()
            }
            _ => Outcome::default(),
        }
    }

    /// Keeps a virtual placement, over the one with the same ids. It shows the whole image: a
    /// source rectangle doesn't apply, and z is always under the cursor, as kitty draws it.
    fn place_virtual(
        &mut self,
        image_id: u32,
        params: KittyParams,
        ctx: CursorCtx,
    ) -> Result<(), String> {
        self.seq = self.seq.wrapping_add(1);
        let Some(img) = self.images.get_mut(&image_id) else {
            return Err(format!("ENOENT:no image with id {image_id}"));
        };
        img.last_used = self.seq;
        // A side left out is the image's own size in cells.
        let natural = compute_cells(img.width, img.height, None, None, ctx.cell_px);
        let side = |asked: Option<usize>, natural| asked.filter(|&n| n > 0).unwrap_or(natural);
        let placement_id = params.placement_id.unwrap_or(0);
        self.virtuals
            .retain(|v| v.image_id != image_id || v.placement_id != placement_id);
        if self.virtuals.len() >= MAX_VIRTUAL_PLACEMENTS {
            self.virtuals.remove(0);
        }
        self.virtuals.push(VirtualPlacement {
            image_id,
            placement_id,
            cols: side(params.cols, natural.0).min(512),
            rows: side(params.rows, natural.1).min(512),
        });
        Ok(())
    }

    fn place(
        &mut self,
        image_id: u32,
        params: KittyParams,
        ctx: CursorCtx,
    ) -> Result<(usize, usize), String> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let (img_w, img_h, render, pixel_size) = {
            let Some(img) = self.images.get_mut(&image_id) else {
                return Err(format!("ENOENT:no image with id {image_id}"));
            };
            img.last_used = seq;
            let (sx, sy, sw, sh) = (
                params.src_x.unwrap_or(0),
                params.src_y.unwrap_or(0),
                params.src_w.unwrap_or(0),
                params.src_h.unwrap_or(0),
            );
            let cropped =
                sx > 0 || sy > 0 || (sw > 0 && sw < img.width) || (sh > 0 && sh < img.height);
            if cropped {
                let cw = if sw == 0 {
                    img.width.saturating_sub(sx)
                } else {
                    sw.min(img.width.saturating_sub(sx))
                };
                let ch = if sh == 0 {
                    img.height.saturating_sub(sy)
                } else {
                    sh.min(img.height.saturating_sub(sy))
                };
                if cw == 0 || ch == 0 {
                    return Err("EINVAL:empty crop rectangle".into());
                }
                let sub = crop_bgra(&img.bgra, img.width, sx, sy, cw, ch);
                let r = build_render_image(cw, ch, &sub)?;
                (cw, ch, r, (cw, ch))
            } else {
                (
                    img.width,
                    img.height,
                    img.render.clone(),
                    (img.width, img.height),
                )
            }
        };
        let (cols, rows) = compute_cells(img_w, img_h, params.cols, params.rows, ctx.cell_px);
        let placement_id = params.placement_id.unwrap_or(0);
        // Replacing an explicit `(image_id, placement_id)` updates it in place per Kitty spec.
        if placement_id > 0 {
            let mut i = 0;
            while i < self.placements.len() {
                let p = &self.placements[i];
                if p.image_id == image_id && p.placement_id == placement_id {
                    let old = self.placements.swap_remove(i);
                    self.retired.push(old.render);
                } else {
                    i += 1;
                }
            }
        }
        self.push_placement(Placement {
            image_id,
            placement_id,
            alt_screen: ctx.alt_screen,
            anchor_line: ctx.anchor_line,
            col: ctx.col,
            cols,
            rows,
            cell_offset: (params.offset_x.unwrap_or(0), params.offset_y.unwrap_or(0)),
            z_index: params.z_index.unwrap_or(0),
            render,
            pixel_size,
        });
        Ok((cols, rows))
    }

    fn delete(&mut self, params: KittyParams, ctx: CursorCtx) {
        let sel = params.delete.unwrap_or(b'a');
        let free_data = sel.is_ascii_uppercase();
        let kind = sel.to_ascii_lowercase();
        let mut touched_ids = Vec::new();
        let mut i = 0;
        while i < self.placements.len() {
            let p = &self.placements[i];
            let on_screen = p.alt_screen == ctx.alt_screen;
            let matches = match kind {
                b'a' => on_screen,
                b'i' => {
                    let id_ok = params.id.is_some_and(|id| p.image_id == id);
                    let pid_ok = params
                        .placement_id
                        .filter(|&pid| pid > 0)
                        .is_none_or(|pid| p.placement_id == pid);
                    id_ok && pid_ok
                }
                b'p' => {
                    let id_ok = params.id.is_none_or(|id| p.image_id == id);
                    let pid_ok = params.placement_id.is_some_and(|pid| p.placement_id == pid);
                    id_ok && pid_ok
                }
                b'c' => {
                    on_screen
                        && ctx.col >= p.col
                        && ctx.col < p.col + p.cols
                        && ctx.anchor_line >= p.anchor_line
                        && ctx.anchor_line < p.anchor_line + p.rows as i64
                }
                b'x' => {
                    let col = params.src_x.unwrap_or(1).saturating_sub(1) as usize;
                    on_screen && col >= p.col && col < p.col + p.cols
                }
                b'y' => {
                    let row = params.src_y.unwrap_or(1).saturating_sub(1) as i64;
                    on_screen && row >= p.anchor_line && row < p.anchor_line + p.rows as i64
                }
                b'z' => on_screen && p.z_index == params.z_index.unwrap_or(0),
                b'r' => {
                    let from = params.src_x.unwrap_or(0);
                    let to = params.src_y.unwrap_or(u32::MAX);
                    p.image_id >= from && p.image_id <= to
                }
                _ => false,
            };
            if matches {
                let removed = self.placements.swap_remove(i);
                touched_ids.push(removed.image_id);
                self.retired.push(removed.render);
            } else {
                i += 1;
            }
        }
        // Virtual placements are nowhere on screen: only a delete that names the image takes them.
        self.virtuals.retain(|v| {
            let named = match kind {
                b'i' => {
                    params.id == Some(v.image_id)
                        && params
                            .placement_id
                            .filter(|&pid| pid > 0)
                            .is_none_or(|pid| v.placement_id == pid)
                }
                b'r' => {
                    let from = params.src_x.unwrap_or(0);
                    let to = params.src_y.unwrap_or(u32::MAX);
                    v.image_id >= from && v.image_id <= to
                }
                _ => false,
            };
            if named {
                touched_ids.push(v.image_id);
            }
            !named
        });
        if free_data {
            if kind == b'i'
                && let Some(id) = params.id
                && !self.placed(id)
            {
                self.remove_image(id);
            } else if kind == b'a' {
                let unused: Vec<u32> = self
                    .images
                    .keys()
                    .copied()
                    .filter(|&id| !self.placed(id))
                    .collect();
                for id in unused {
                    self.remove_image(id);
                }
            } else {
                for id in touched_ids {
                    if !self.placed(id) {
                        self.remove_image(id);
                    }
                }
            }
        }
    }

    fn placed(&self, id: u32) -> bool {
        self.placements.iter().any(|p| p.image_id == id)
            || self.virtuals.iter().any(|v| v.image_id == id)
    }

    fn alloc_id(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if !self.images.contains_key(&self.next_id) {
                return self.next_id;
            }
        }
    }

    fn insert_image(
        &mut self,
        id: u32,
        width: u32,
        height: u32,
        bgra: Vec<u8>,
        render: Arc<RenderImage>,
    ) {
        self.remove_image(id);
        let bytes = bgra.len();
        self.seq = self.seq.wrapping_add(1);
        self.images.insert(
            id,
            StoredImage {
                width,
                height,
                bgra,
                render,
                last_used: self.seq,
            },
        );
        self.total_bytes += bytes;
        self.evict_if_needed(id);
    }

    fn remove_image(&mut self, id: u32) {
        if let Some(old) = self.images.remove(&id) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bgra.len());
            self.retired.push(old.render);
            // Sent again under its id, or evicted: the protocol drops its placements.
            self.virtuals.retain(|v| v.image_id != id);
        }
    }

    fn evict_if_needed(&mut self, keep_id: u32) {
        while self.images.len() > MAX_IMAGES || self.total_bytes > MAX_MEMORY_BYTES {
            let victim = self
                .images
                .iter()
                .filter(|&(&id, _)| id != keep_id)
                .min_by_key(|(_, img)| img.last_used)
                .map(|(&id, _)| id);
            let Some(victim) = victim else {
                break;
            };
            self.remove_image(victim);
            let mut i = 0;
            while i < self.placements.len() {
                if self.placements[i].image_id == victim {
                    let removed = self.placements.swap_remove(i);
                    self.retired.push(removed.render);
                } else {
                    i += 1;
                }
            }
        }
    }

    fn push_placement(&mut self, placement: Placement) {
        if self.placements.len() >= MAX_PLACEMENTS {
            let oldest = self.placements.remove(0);
            self.retired.push(oldest.render);
        }
        self.placements.push(placement);
    }

    fn format_ok(&self, id: u32, params: KittyParams) -> Option<String> {
        if params.quiet >= 1 {
            return None;
        }
        // Only reply when the caller gave an image id/number (or transmitted a new image).
        if params.id.is_some() || params.image_number.is_some() {
            Some(format_kitty_reply(id, params.placement_id, "OK"))
        } else {
            None
        }
    }

    fn reply_err(&self, params: KittyParams, msg: &str) -> Outcome {
        if params.quiet >= 2 {
            return Outcome::default();
        }
        let id = params.id.or(params.image_number).unwrap_or(0);
        Outcome {
            reply: Some(format_kitty_reply(id, params.placement_id, msg)),
            advance_cursor: None,
        }
    }

    fn reply_query(&self, id: u32, quiet: u8, msg: &str) -> Outcome {
        if quiet >= 2 {
            return Outcome::default();
        }
        Outcome {
            reply: Some(format_kitty_reply(id, None, msg)),
            advance_cursor: None,
        }
    }
}

fn format_kitty_reply(id: u32, placement_id: Option<u32>, msg: &str) -> String {
    match (id, placement_id.filter(|&p| p > 0)) {
        (0, _) => format!("\x1b_G;{msg}\x1b\\"),
        (i, Some(p)) => format!("\x1b_Gi={i},p={p};{msg}\x1b\\"),
        (i, None) => format!("\x1b_Gi={i};{msg}\x1b\\"),
    }
}

fn decode_base64(input: &[u8]) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(&clean)
        .map_err(|_| "EINVAL:invalid base64 payload".to_string())
}

fn decode_kitty_image(params: KittyParams, data: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let medium = params.medium.unwrap_or(b'd');
    let raw = match medium {
        b'd' => decode_base64(data)?,
        b'f' | b't' => {
            let path_bytes = decode_base64(data)?;
            let path_str = std::str::from_utf8(&path_bytes)
                .map_err(|_| "EINVAL:invalid file path".to_string())?;
            let path = Path::new(path_str);
            let meta = std::fs::symlink_metadata(path)
                .map_err(|_| "ENOENT:image file not found".to_string())?;
            if !meta.is_file() {
                return Err("EINVAL:not a regular file".into());
            }
            if meta.len() > MAX_PAYLOAD_BYTES as u64 {
                return Err("EFBIG:image file too large".into());
            }
            let bytes =
                std::fs::read(path).map_err(|_| "EIO:failed to read image file".to_string())?;
            if medium == b't' && is_kitty_temp_file(path) {
                let _ = std::fs::remove_file(path);
            }
            bytes
        }
        _ => return Err("ENOTSUP:unsupported transmission medium".into()),
    };

    let raw = match params.compression {
        None => raw,
        Some(b'z') => {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&raw, MAX_MEMORY_BYTES)
                .map_err(|_| "EINVAL:invalid zlib payload".to_string())?
        }
        Some(_) => return Err("ENOTSUP:unsupported compression".into()),
    };

    match params.format.unwrap_or(32) {
        100 => decode_encoded_image(&raw),
        32 => {
            let (w, h) = check_dims(params.width, params.height)?;
            let need = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or_else(|| "EINVAL:dimensions overflow".to_string())?;
            if raw.len() != need {
                return Err(format!(
                    "ENODATA:expected {need} RGBA bytes, got {}",
                    raw.len()
                ));
            }
            let mut bgra = raw;
            rgba_to_bgra(&mut bgra);
            Ok((w, h, bgra))
        }
        24 => {
            let (w, h) = check_dims(params.width, params.height)?;
            let need = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(3))
                .ok_or_else(|| "EINVAL:dimensions overflow".to_string())?;
            if raw.len() != need {
                return Err(format!(
                    "ENODATA:expected {need} RGB bytes, got {}",
                    raw.len()
                ));
            }
            let mut bgra = Vec::with_capacity((w as usize) * (h as usize) * 4);
            for rgb in raw.as_chunks::<3>().0 {
                bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
            Ok((w, h, bgra))
        }
        _ => Err("ENOTSUP:unsupported pixel format".into()),
    }
}

fn is_kitty_temp_file(path: &Path) -> bool {
    let name_ok = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains("tty-graphics-protocol"));
    if !name_ok {
        return false;
    }
    let temp = std::env::temp_dir();
    path.starts_with(&temp) || path.starts_with("/tmp") || path.starts_with("/var/tmp")
}

fn check_dims(w: Option<u32>, h: Option<u32>) -> Result<(u32, u32), String> {
    let (Some(w), Some(h)) = (w, h) else {
        return Err("EINVAL:missing image dimensions".into());
    };
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return Err("EINVAL:image dimensions out of range".into());
    }
    Ok((w, h))
}

fn decode_encoded_image(raw: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let img = image::load_from_memory(raw).map_err(|_| "EINVAL:invalid image data".to_string())?;
    let (w, h) = (img.width(), img.height());
    check_dims(Some(w), Some(h))?;
    let mut bgra = img.to_rgba8().into_raw();
    rgba_to_bgra(&mut bgra);
    Ok((w, h, bgra))
}

fn rgba_to_bgra(bytes: &mut [u8]) {
    for px in bytes.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

fn crop_bgra(src: &[u8], src_w: u32, sx: u32, sy: u32, cw: u32, ch: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
    let stride = (src_w as usize) * 4;
    let row_bytes = (cw as usize) * 4;
    for row in 0..ch as usize {
        let start = (sy as usize + row) * stride + (sx as usize) * 4;
        if start + row_bytes <= src.len() {
            out.extend_from_slice(&src[start..start + row_bytes]);
        }
    }
    out
}

fn build_render_image(width: u32, height: u32, bgra: &[u8]) -> Result<Arc<RenderImage>, String> {
    let buf = image::RgbaImage::from_raw(width, height, bgra.to_vec())
        .ok_or_else(|| "EINVAL:invalid pixel buffer".to_string())?;
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn compute_cells(
    img_w: u32,
    img_h: u32,
    req_cols: Option<usize>,
    req_rows: Option<usize>,
    cell_px: (u16, u16),
) -> (usize, usize) {
    let cw = f64::from(cell_px.0.max(1));
    let ch = f64::from(cell_px.1.max(1));
    let w = f64::from(img_w.max(1));
    let h = f64::from(img_h.max(1));
    let (cols, rows) = match (req_cols.filter(|&c| c > 0), req_rows.filter(|&r| r > 0)) {
        (Some(c), Some(r)) => (c, r),
        (Some(c), None) => {
            let r = ((c as f64 * cw * h / w) / ch).ceil().max(1.0) as usize;
            (c, r)
        }
        (None, Some(r)) => {
            let c = ((r as f64 * ch * w / h) / cw).ceil().max(1.0) as usize;
            (c, r)
        }
        (None, None) => (
            (w / cw).ceil().max(1.0) as usize,
            (h / ch).ceil().max(1.0) as usize,
        ),
    };
    (cols.min(512), rows.min(512))
}

fn parse_iterm_dim(raw: &str, screen_cells: usize, cell_px: u16) -> Option<usize> {
    if raw.is_empty() || raw == "auto" {
        return None;
    }
    if let Some(pct) = raw.strip_suffix('%').and_then(|s| s.parse::<f64>().ok()) {
        return Some(((screen_cells as f64 * pct / 100.0).round() as usize).max(1));
    }
    if let Some(px) = raw.strip_suffix("px").and_then(|s| s.parse::<f64>().ok()) {
        return Some(((px / f64::from(cell_px.max(1))).ceil() as usize).max(1));
    }
    raw.parse::<usize>().ok().filter(|&n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CursorCtx {
        CursorCtx {
            alt_screen: false,
            anchor_line: 10,
            col: 2,
            screen_cols: 80,
            screen_rows: 24,
            cell_px: (16, 32),
        }
    }

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 10, 20, 255]));
        let mut out = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut out);
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn kitty_query_replies_ok_and_stores_no_image() {
        let mut g = Graphics::default();
        let out = g.handle_kitty(b"i=31,s=1,v=1,a=q,t=d,f=24;AAAA", ctx());
        assert_eq!(out.reply.as_deref(), Some("\x1b_Gi=31;OK\x1b\\"));
        assert!(g.placements().is_empty());
        assert!(g.images.is_empty());
    }

    #[test]
    fn chunked_png_transmit_and_delete_round_trips_and_retires_textures() {
        let mut g = Graphics::default();
        let png = sample_png(32, 32);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let mid = b64.len() / 2;

        let p1 = format!("a=T,t=d,f=100,i=7,c=4,r=2,C=1,q=2,m=1;{}", &b64[..mid]);
        let p2 = format!("m=0,q=2;{}", &b64[mid..]);
        assert_eq!(g.handle_kitty(p1.as_bytes(), ctx()), Outcome::default());
        assert!(g.placements().is_empty());

        let out = g.handle_kitty(p2.as_bytes(), ctx());
        assert_eq!(
            out,
            Outcome::default(),
            "q=2 suppresses reply and C=1 keeps cursor"
        );
        assert_eq!(g.placements().len(), 1);
        let p = &g.placements()[0];
        assert_eq!(
            (p.image_id, p.col, p.cols, p.rows, p.anchor_line),
            (7, 2, 4, 2, 10)
        );

        // Move placement (d=i keeps data, a=p places again).
        g.handle_kitty(b"a=d,d=i,i=7,q=2;", ctx());
        assert!(g.placements().is_empty());
        assert!(g.images.contains_key(&7));

        let moved = CursorCtx {
            col: 10,
            anchor_line: 14,
            ..ctx()
        };
        g.handle_kitty(b"a=p,i=7,c=5,r=3,C=1,q=2;", moved);
        assert_eq!(g.placements().len(), 1);
        assert_eq!(
            (g.placements()[0].col, g.placements()[0].anchor_line),
            (10, 14)
        );

        // Uppercase I frees image data too and retires RenderImages for atlas drop.
        g.handle_kitty(b"a=d,d=I,i=7,q=2;", ctx());
        assert!(g.placements().is_empty());
        assert!(g.images.is_empty());
        assert!(!g.take_retired().is_empty());
    }

    #[test]
    fn raw_rgb_and_zlib_payloads_decode_to_bgra() {
        let mut g = Graphics::default();
        // 1x1 red pixel in RGB (255, 0, 0) -> BGRA (0, 0, 255, 255).
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&[255, 0, 0], 6);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&compressed);
        let cmd = format!("a=T,f=24,s=1,v=1,o=z,i=3;{b64}");
        let out = g.handle_kitty(cmd.as_bytes(), ctx());
        assert_eq!(out.reply.as_deref(), Some("\x1b_Gi=3;OK\x1b\\"));
        assert_eq!(out.advance_cursor, Some((1, 1)));
        assert_eq!(g.images.get(&3).unwrap().bgra, vec![0, 0, 255, 255]);
    }

    #[test]
    fn local_file_and_iterm_inline_images_render_and_bound_memory() {
        let mut g = Graphics::default();
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "gitviber-tty-graphics-protocol-{}.png",
            std::process::id()
        ));
        let png = sample_png(16, 16);
        std::fs::write(&path, &png).unwrap();
        let b64_path =
            base64::engine::general_purpose::STANDARD.encode(path.to_string_lossy().as_bytes());
        let cmd = format!("a=T,t=t,f=100,i=9,c=2,r=1,C=1;{b64_path}");
        let out = g.handle_kitty(cmd.as_bytes(), ctx());
        assert_eq!(out.reply.as_deref(), Some("\x1b_Gi=9;OK\x1b\\"));
        assert!(!path.exists(), "t=t removes kitty temp file after reading");
        assert_eq!(g.placements().len(), 1);

        // iTerm2 inline image
        let b64_png = base64::engine::general_purpose::STANDARD.encode(&png);
        let iterm = format!("inline=1;width=3;height=2:{b64_png}");
        let out = g.handle_iterm(iterm.as_bytes(), ctx());
        assert_eq!(out.advance_cursor, Some((3, 2)));
        assert_eq!(g.placements().len(), 2);

        // Scrollback pruning removes old main-screen placements.
        g.prune_scrollback(15);
        assert!(g.placements().is_empty());
        assert!(!g.take_retired().is_empty());
    }

    /// Sends a 1x1 image `id` without placing it.
    fn send(g: &mut Graphics, id: u32) {
        let cmd = format!("a=t,f=32,s=1,v=1,i={id},q=2;AAAAAA==");
        g.handle_kitty(cmd.as_bytes(), ctx());
    }

    #[test]
    fn a_virtual_placement_is_kept_in_both_forms_and_moves_nothing() {
        let mut g = Graphics::default();
        let b64 = base64::engine::general_purpose::STANDARD.encode(sample_png(40, 70));
        let out = g.handle_kitty(
            format!("a=T,f=100,U=1,i=7,c=12,r=6;{b64}").as_bytes(),
            ctx(),
        );
        assert_eq!(out.reply.as_deref(), Some("\x1b_Gi=7;OK\x1b\\"));
        assert_eq!(out.advance_cursor, None);
        assert!(g.placements().is_empty());
        let picture = g.picture(7, 0).unwrap();
        assert_eq!((picture.cells, picture.size), ((12, 6), (40, 70)));

        send(&mut g, 8);
        assert!(g.picture(8, 0).is_none(), "sent, not placed");
        let out = g.handle_kitty(b"a=p,U=1,i=8,p=3,c=6,r=3", ctx());
        assert_eq!(out.reply.as_deref(), Some("\x1b_Gi=8,p=3;OK\x1b\\"));
        assert_eq!(out.advance_cursor, None);
        assert_eq!(g.picture(8, 3).unwrap().cells, (6, 3));
        assert!(g.picture(8, 4).is_none());

        // The same ids replace it; others are placements beside it.
        g.handle_kitty(b"a=p,U=1,i=8,p=3,c=4,r=2,q=2", ctx());
        g.handle_kitty(b"a=p,U=1,i=8,p=4,c=9,r=1,q=2", ctx());
        assert_eq!(g.virtuals.len(), 3);
        assert_eq!(g.picture(8, 3).unwrap().cells, (4, 2));
        assert_eq!(g.picture(8, 4).unwrap().cells, (9, 1));

        // A side left out is the image's own size in 16x32 cells.
        g.handle_kitty(b"a=p,U=1,i=7,q=2", ctx());
        assert_eq!(g.picture(7, 0).unwrap().cells, (3, 3));

        let out = g.handle_kitty(b"a=p,U=1,i=99,c=1,r=1", ctx());
        assert!(out.reply.unwrap().contains("ENOENT"));
        assert!(g.picture(99, 0).is_none());
    }

    #[test]
    fn only_a_delete_that_names_it_removes_a_virtual_placement() {
        let mut g = Graphics::default();
        for id in [1, 2, 3] {
            send(&mut g, id);
            g.handle_kitty(format!("a=p,U=1,i={id},p=5,c=2,r=1,q=2").as_bytes(), ctx());
        }
        for d in ["a", "c", "z", "x,x=3", "y,y=11", "p,p=5", "A"] {
            g.handle_kitty(format!("a=d,d={d}").as_bytes(), ctx());
        }
        g.clear_screen(false);
        g.clear_screen(true);
        g.prune_scrollback(i64::MAX);
        assert_eq!(g.virtuals.len(), 3);
        assert_eq!(g.images.len(), 3, "d=A frees no image that is placed");

        g.handle_kitty(b"a=d,d=i,i=1,p=6", ctx());
        assert!(g.picture(1, 0).is_some(), "another placement id");
        g.handle_kitty(b"a=d,d=i,i=1", ctx());
        assert!(g.picture(1, 0).is_none() && g.images.contains_key(&1));
        g.handle_kitty(b"a=d,d=I,i=2", ctx());
        assert!(g.picture(2, 0).is_none() && !g.images.contains_key(&2));
        g.handle_kitty(b"a=d,d=R,x=3,y=3", ctx());
        assert!(g.virtuals.is_empty() && !g.images.contains_key(&3));

        // Sent again, an image starts with no placement.
        g.handle_kitty(b"a=p,U=1,i=1,c=2,r=1,q=2", ctx());
        send(&mut g, 1);
        assert!(g.picture(1, 0).is_none());
        // A reset takes everything.
        g.handle_kitty(b"a=p,U=1,i=1,c=2,r=1,q=2", ctx());
        g.reset();
        assert!(g.virtuals.is_empty() && g.images.is_empty());
    }

    #[test]
    fn pictures_in_sight_outlive_the_rest_and_stay_bounded() {
        let mut g = Graphics::default();
        let avatar = |g: &mut Graphics, id| {
            send(g, id);
            g.handle_kitty(format!("a=p,U=1,i={id},c=6,r=3,q=2").as_bytes(), ctx());
        };
        for id in 1..=MAX_IMAGES as u32 {
            avatar(&mut g, id);
        }
        assert!(g.picture(1, 0).is_some(), "a roster's worth is all kept");
        for id in 0..20 {
            assert!(g.picture(1, 0).is_some(), "drawn each frame");
            avatar(&mut g, 1000 + id);
        }
        assert!(g.picture(1, 0).is_some());
        assert!(g.picture(2, 0).is_none(), "the longest unseen went");
        assert_eq!(g.images.len(), MAX_IMAGES);
        assert_eq!(g.virtuals.len(), MAX_IMAGES, "gone with their images");
        assert_eq!(g.take_retired().len(), 20);

        for p in 1..=MAX_VIRTUAL_PLACEMENTS as u32 + 10 {
            g.handle_kitty(format!("a=p,U=1,i=1,p={p},q=2").as_bytes(), ctx());
        }
        assert_eq!(g.virtuals.len(), MAX_VIRTUAL_PLACEMENTS);
    }

    #[test]
    fn lru_eviction_caps_image_count_and_memory() {
        let mut g = Graphics::default();
        let b64 = base64::engine::general_purpose::STANDARD.encode([10, 20, 30, 255]);
        for id in 1..=(MAX_IMAGES as u32 + 10) {
            let cmd = format!("a=t,f=32,s=1,v=1,i={id},q=2;{b64}");
            g.handle_kitty(cmd.as_bytes(), ctx());
        }
        assert!(g.images.len() <= MAX_IMAGES);
        assert!(!g.take_retired().is_empty());
    }
}
