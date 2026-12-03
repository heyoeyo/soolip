use std::collections::HashMap;
use std::rc::Rc;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};

use crate::imports;
use imports::caching::glyph_cache::{EMBEDDED_FONT_KEY, GlyphCacheFile};
use imports::config::shared as sconf;
use imports::layout::Rect;
use imports::pixel_buffer::{BYTES_PER_PIXEL, PixelBuffer};

const ELLIPSIS_STR: &str = "...";

const ASCII_FIRST: u32 = 32; // Space, the first printable ASCII char
const ASCII_COUNT: usize = 95; // Printable ASCII is 32..=126
const REDRAW_Y_BOUNDS_PADDING_PX: i32 = 2; // Additional space (in y) to use for partial redraw regions

/// The per-glyph measurements we use, in a compact form that doesn't depend on the font crate.
/// Note: the bitmap is `width * height` bytes. `ymin` is the distance from the baseline up to the bitmap's bottom.
#[derive(Clone, Copy)]
pub struct GlyphMetrics {
    pub width: u16,
    pub height: u16,
    pub xmin: i16,
    pub ymin: i16,
    pub advance_width: f32,
}

/// Font-wide vertical measurements at a given size. Note: `descent` is negative (below the baseline).
#[derive(Clone, Copy)]
pub struct LineMetrics {
    pub ascent: f32,
    pub descent: f32,
}

impl GlyphMetrics {
    const SERIALIZED_LEN: usize = 12; // u16 + u16 + i16 + i16 + f32

    fn to_bytes(self) -> [u8; Self::SERIALIZED_LEN] {
        let mut bytes = [0u8; Self::SERIALIZED_LEN];
        bytes[0..2].copy_from_slice(&self.width.to_le_bytes());
        bytes[2..4].copy_from_slice(&self.height.to_le_bytes());
        bytes[4..6].copy_from_slice(&self.xmin.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.ymin.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.advance_width.to_le_bytes());
        bytes
    }

    fn from_bytes(bytes: [u8; Self::SERIALIZED_LEN]) -> Self {
        Self {
            width: u16::from_le_bytes([bytes[0], bytes[1]]),
            height: u16::from_le_bytes([bytes[2], bytes[3]]),
            xmin: i16::from_le_bytes([bytes[4], bytes[5]]),
            ymin: i16::from_le_bytes([bytes[6], bytes[7]]),
            advance_width: f32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        }
    }
}

/// Where an ASCII glyph's coverage bitmap lives within `AsciiGlyphStore::arena`
#[derive(Clone, Copy)]
struct GlyphSlot {
    metrics: GlyphMetrics,
    start: usize, // Byte offset of the bitmap in the arena (its length is metrics.width * metrics.height)
}

/// Coverage bitmaps for every printable ASCII glyph at one size, stored back to back in `arena`.
/// Note: Can be turned to/from bytes (for the on-disk cache). The slot starts aren't stored, since they follow from
/// the metrics (bitmaps are laid out in char order).
#[derive(Clone)]
pub struct AsciiGlyphStore {
    slots: [GlyphSlot; ASCII_COUNT], // Indexed by (char - ASCII_FIRST)
    arena: Vec<u8>,
}

impl AsciiGlyphStore {
    /// Rasterizes every printable ASCII glyph
    pub fn new_rasterized(font: &FontRef<'static>, scale: PxScale) -> Self {
        let mut arena = Vec::new();
        let slots = std::array::from_fn(|idx| {
            let ch = char::from_u32(ASCII_FIRST + idx as u32).unwrap();
            let (metrics, coverage) = rasterize_glyph(font, scale, ch);
            let start = arena.len();
            arena.extend_from_slice(&coverage);
            GlyphSlot { metrics, start }
        });
        Self { slots, arena }
    }

    /// Layout: every glyph's metrics (in char order), then the arena
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(ASCII_COUNT * GlyphMetrics::SERIALIZED_LEN + self.arena.len());
        for slot in &self.slots {
            bytes.extend_from_slice(&slot.metrics.to_bytes());
        }
        bytes.extend_from_slice(&self.arena);
        bytes
    }

    /// Returns None if `bytes` isn't exactly what `to_bytes` produces (e.g. truncated or corrupt data)
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (metrics_bytes, arena_bytes) = bytes.split_at_checked(ASCII_COUNT * GlyphMetrics::SERIALIZED_LEN)?;

        let mut next_start = 0;
        let slots = std::array::from_fn(|idx| {
            let chunk = &metrics_bytes[idx * GlyphMetrics::SERIALIZED_LEN..][..GlyphMetrics::SERIALIZED_LEN];
            let metrics = GlyphMetrics::from_bytes(chunk.try_into().unwrap());
            let start = next_start;
            next_start += metrics.width as usize * metrics.height as usize;
            GlyphSlot { metrics, start }
        });
        if next_start != arena_bytes.len() {
            return None;
        }
        Some(Self { slots, arena: arena_bytes.to_vec() })
    }

    /// `ascii_idx` must be below ASCII_COUNT
    fn get(&self, ascii_idx: usize) -> (&GlyphMetrics, &[u8]) {
        let slot = &self.slots[ascii_idx];
        let bitmap_len = slot.metrics.width as usize * slot.metrics.height as usize;
        (&slot.metrics, &self.arena[slot.start..slot.start + bitmap_len])
    }
}

/// A font at one fixed pixel size, which rasterizes glyphs on request and caches the results (so there is no need
/// to key on size). Also answers measurement questions that only depend on glyphs (advance widths, line metrics).
/// Printable ASCII glyphs are all rasterized up front into `ascii_store`. Any other char is rasterized lazily
/// through the `non_ascii_bitmaps` map.
pub struct GlyphCache {
    font: Rc<FontRef<'static>>, // Shared with the other sizes
    size: f32,                  // Pixels per em
    scale: PxScale,             // The pixel size converted to ab_glyph's scale
    line_metrics: LineMetrics,  // Computed once, since it only depends on the font and scale
    ascii_store: AsciiGlyphStore,
    non_ascii_bitmaps: HashMap<char, (GlyphMetrics, Vec<u8>)>,
}

/// Reads the font's table headers once, so it can be shared between every size we draw at
/// Note: ab_glyph parses glyph outlines lazily from `font_bytes`, which is why these must be 'static
pub fn load_font(font_bytes: &'static [u8]) -> Rc<FontRef<'static>> {
    Rc::new(FontRef::try_from_slice(font_bytes).expect("Failed to parse embedded font"))
}

/// The one font that all text is drawn with, plus its saved glyphs (see `GlyphCacheFile`). Make every drawer with
/// `make_drawer`, then call `save_glyph_cache` once with all of them, so a changed set of sizes is written in one go.
pub struct TextFonts {
    font: Rc<FontRef<'static>>,
    glyph_file: GlyphCacheFile,
}

impl TextFonts {
    pub fn new_embedded() -> Self {
        Self {
            font: load_font(sconf::FONT_BYTES),
            glyph_file: GlyphCacheFile::load(EMBEDDED_FONT_KEY),
        }
    }

    /// Like `new_embedded`, but with no saved glyphs (so tests don't depend on the cache file)
    #[cfg(test)]
    pub fn new_embedded_uncached() -> Self {
        Self {
            font: load_font(sconf::FONT_BYTES),
            glyph_file: GlyphCacheFile::new_empty(EMBEDDED_FONT_KEY),
        }
    }

    /// A drawer for text at `size` (pixels per em), using the saved glyphs for that size if there are any
    pub fn make_drawer(&self, size: f32) -> TextDrawer {
        TextDrawer::new(GlyphCache::new(
            self.font.clone(),
            size,
            self.glyph_file.find_store(size),
        ))
    }

    /// Saves the glyphs of `drawers` if their sizes differ from what was loaded. Failing to save isn't fatal
    pub fn save_glyph_cache(&self, drawers: &[&TextDrawer]) {
        let used_stores: Vec<(f32, &AsciiGlyphStore)> = drawers
            .iter()
            .map(|drawer| (drawer.font.get_size(), drawer.font.get_ascii_store()))
            .collect();
        if let Err(err) = self.glyph_file.save_if_changed(&used_stores) {
            eprintln!("Failed to save the glyph cache: {err}");
        }
    }
}

/// Rasterizes one glyph into a coverage bitmap (`width * height` bytes, row by row)
fn rasterize_glyph(font: &FontRef<'static>, scale: PxScale, ch: char) -> (GlyphMetrics, Vec<u8>) {
    let glyph_id = font.glyph_id(ch);
    let advance_width = font.as_scaled(scale).h_advance(glyph_id);
    let mut metrics = GlyphMetrics { width: 0, height: 0, xmin: 0, ymin: 0, advance_width };

    // Note: glyphs without an outline (e.g. space) have no bitmap
    let glyph = glyph_id.with_scale_and_position(scale, point(0.0, 0.0));
    let Some(outlined) = font.outline_glyph(glyph) else {
        return (metrics, Vec::new());
    };

    // The bounds are relative to the baseline with y pointing down, so the bitmap's bottom edge is max.y below it
    let bounds = outlined.px_bounds();
    let (width, height) = (bounds.width() as usize, bounds.height() as usize);
    metrics.width = width as u16;
    metrics.height = height as u16;
    metrics.xmin = bounds.min.x as i16;
    metrics.ymin = (-bounds.max.y) as i16;

    let mut bitmap = vec![0u8; width * height];
    outlined.draw(|x, y, coverage| {
        bitmap[y as usize * width + x as usize] = (coverage * 255.0).round() as u8;
    });
    (metrics, bitmap)
}

impl GlyphCache {
    /// `saved_store` is this font and size's ASCII glyphs from the glyph cache file, if it had them (if not, they're
    /// rasterized here)
    pub fn new(font: Rc<FontRef<'static>>, size: f32, saved_store: Option<&AsciiGlyphStore>) -> Self {
        // Note: ab_glyph's scale is the ascent-to-descent height in pixels, whereas `size` is pixels per em,
        // so convert to get the expected text size
        let scale = match font.units_per_em() {
            Some(units_per_em) => PxScale::from(size * font.height_unscaled() / units_per_em),
            None => PxScale::from(size),
        };
        let scaled_font = font.as_scaled(scale);
        let line_metrics = LineMetrics { ascent: scaled_font.ascent(), descent: scaled_font.descent() };
        let ascii_store = match saved_store {
            Some(store) => store.clone(),
            None => AsciiGlyphStore::new_rasterized(&font, scale),
        };
        Self {
            font,
            size,
            scale,
            line_metrics,
            ascii_store,
            non_ascii_bitmaps: HashMap::new(),
        }
    }

    pub fn get_size(&self) -> f32 {
        self.size
    }

    /// The ASCII glyphs, e.g. to save them in the glyph cache file
    pub fn get_ascii_store(&self) -> &AsciiGlyphStore {
        &self.ascii_store
    }

    /// Returns the glyph's metrics and coverage bitmap (non-ASCII glyphs are rasterized on the
    /// first request and re-used afterwards).
    pub fn rasterize(&mut self, ch: char) -> (&GlyphMetrics, &[u8]) {
        // Note: chars below ASCII_FIRST wrap around to huge values, so one comparison covers both ends
        let ascii_idx = (ch as u32).wrapping_sub(ASCII_FIRST) as usize;
        if ascii_idx >= ASCII_COUNT {
            let (metrics, coverage) = self
                .non_ascii_bitmaps
                .entry(ch)
                .or_insert_with(|| rasterize_glyph(&self.font, self.scale, ch));
            return (&*metrics, coverage.as_slice());
        }

        self.ascii_store.get(ascii_idx)
    }

    /// Number of cached glyphs and the total bytes of their coverage bitmaps (not counting table/map overhead)
    pub fn get_cache_stats(&self) -> (usize, usize) {
        let other_bytes: usize = self
            .non_ascii_bitmaps
            .values()
            .map(|(_, coverage)| coverage.len())
            .sum();
        (
            ASCII_COUNT + self.non_ascii_bitmaps.len(),
            self.ascii_store.arena.len() + other_bytes,
        )
    }

    /// Font-wide ascent/descent at the configured size (independent of any text).
    pub fn get_line_metrics(&self) -> LineMetrics {
        self.line_metrics
    }

    /// Offset from the top of a `height`-tall row down to the text baseline,
    /// placing the font's ascent-to-descent span in the middle of the row.
    pub fn get_baseline(&self, height: i32) -> i32 {
        let m = self.line_metrics;
        ((height as f32 + m.descent + m.ascent) * 0.5).round() as i32
    }

    /// Total advance width in pixels of `chars` drawn one after another
    pub fn get_chars_width(&mut self, chars: impl Iterator<Item = char>) -> f32 {
        chars.map(|ch| self.rasterize(ch).0.advance_width).sum()
    }

    /// Where drawing continues after `text` was drawn starting at `start_x`
    /// Note: Adds the advances one at a time in drawing order, so the result is exactly the position drawing has
    /// reached (a different order of float additions could round to a different pixel)
    pub fn get_advanced_x(&mut self, start_x: f32, text: &str) -> f32 {
        text.chars()
            .fold(start_x, |x, ch| x + self.rasterize(ch).0.advance_width)
    }
}

/// What to do with text that is wider than its rectangle
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Clip,          // Draw everything (only the buffer's edges clip it)
    ClipToRect,    // Draw everything, but cut off whatever is outside the rectangle's left & right edges
    EllipsisRight, // Drop the end of the text, e.g. "some very lo..."
    EllipsisLeft,  // Drop the start of the text, e.g. "...ery long text"
}

/// Text to draw as up to three pieces (so truncating never needs a new string)
struct FittedText<'a> {
    before: &'static str,
    kept: &'a str,
    after: &'static str,
}

impl FittedText<'_> {
    fn chars(&self) -> impl Iterator<Item = char> + '_ {
        self.before.chars().chain(self.kept.chars()).chain(self.after.chars())
    }
}

/// Draws single lines of text into rectangles: starting at the rectangle's left
/// edge and vertically centered in it. The rectangle only positions the text;
/// nothing is clipped to it (only to the buffer), so callers that want padding
/// pass an already-inset rectangle (see `Rect::pad_x`).
pub struct TextDrawer {
    font: GlyphCache,
}

impl TextDrawer {
    pub fn new(font: GlyphCache) -> Self {
        Self { font }
    }

    /// (cached glyph count, bitmap bytes) for this drawer's glyph cache
    pub fn get_cache_stats(&self) -> (usize, usize) {
        self.font.get_cache_stats()
    }

    /// Width in pixels of `text`, advancing exactly as `draw_text` does.
    pub fn text_width(&mut self, text: &str) -> f32 {
        self.font.get_chars_width(text.chars())
    }

    /// Splits `text` into the pieces to draw so it fits within `max_w_px`, according to `overflow`.
    /// Text that already fits is unchanged. If even the ellipsis doesn't fit, only the ellipsis remains.
    fn get_fitted_text<'a>(&mut self, text: &'a str, max_w_px: i32, overflow: Overflow) -> FittedText<'a> {
        let whole = FittedText { before: "", kept: text, after: "" };
        let max_w_px = max_w_px as f32;
        if matches!(overflow, Overflow::Clip | Overflow::ClipToRect) || self.text_width(text) <= max_w_px {
            return whole;
        }
        let budget = max_w_px - self.text_width(ELLIPSIS_STR);
        let mut used = 0.0;

        if overflow == Overflow::EllipsisLeft {
            // Keep chars (working backwards from the end) while there is still room for the ellipsis before them
            let mut keep_from_byte = text.len();
            for (idx, ch) in text.char_indices().rev() {
                used += self.font.rasterize(ch).0.advance_width;
                if used > budget {
                    break;
                }
                keep_from_byte = idx;
            }
            return FittedText {
                before: ELLIPSIS_STR,
                kept: text[keep_from_byte..].trim_start(),
                after: "",
            };
        }

        // Keep chars while there is still room for the ellipsis after them
        let mut keep_bytes = 0;
        for (idx, ch) in text.char_indices() {
            used += self.font.rasterize(ch).0.advance_width;
            if used > budget {
                break;
            }
            keep_bytes = idx + ch.len_utf8();
        }
        FittedText {
            before: "",
            kept: text[..keep_bytes].trim_end(),
            after: ELLIPSIS_STR,
        }
    }

    /// Width in pixels of the pieces of `fitted` drawn together
    fn get_fitted_width(&mut self, fitted: &FittedText) -> f32 {
        self.font.get_chars_width(fitted.chars())
    }

    /// Screen x of the caret when `before_caret` is the text to its left, for
    /// text drawn into `rect`.
    pub fn caret_x(&mut self, rect: Rect, before_caret: &str) -> i32 {
        rect.x + self.text_width(before_caret).round() as i32
    }

    /// The byte index in `text` of the character boundary closest to `x_offset_px` pixels from the text's left edge
    /// (the inverse of `caret_x`). Positions left of the text give 0, and right of it give the text's length
    pub fn get_char_boundary_at_x(&mut self, text: &str, x_offset_px: f32) -> usize {
        let mut char_start_x = 0.0;
        for (byte_idx, ch) in text.char_indices() {
            let advance = self.font.rasterize(ch).0.advance_width;
            // Note: Closer to this char's start than to its end (the next boundary) means this boundary
            if x_offset_px < char_start_x + advance / 2.0 {
                return byte_idx;
            }
            char_start_x += advance;
        }
        text.len()
    }

    /// Screen y range (top inclusive, bottom exclusive) of the caret for text
    /// drawn into `rect`, spanning the font's ascent to descent.
    pub fn caret_y_range(&self, rect: Rect) -> (i32, i32) {
        let base = rect.y + self.font.get_baseline(rect.h);
        let m = self.font.get_line_metrics();
        (base - m.ascent.round() as i32, base - m.descent.round() as i32)
    }

    /// Like `draw_text`, but the text ends at the right edge of `rect` instead
    /// of starting at the left. Text wider than `rect` is handled according to `overflow`.
    /// Like all the `draw_*` methods, this returns the ink (the rectangle around what was drawn, None if nothing)
    pub fn draw_text_right(
        &mut self,
        buffer: &mut PixelBuffer,
        text: &str,
        rect: Rect,
        color_bgr: [u8; 3],
        overflow: Overflow,
    ) -> Option<Rect> {
        let fitted = self.get_fitted_text(text, rect.w, overflow);
        let text_w = self.get_fitted_width(&fitted);
        let start_x = rect.right() as f32 - text_w;
        self.draw_fitted(
            buffer,
            &fitted,
            start_x,
            rect,
            color_bgr,
            overflow == Overflow::ClipToRect,
        )
    }

    /// Like `draw_text`, but the text is centered horizontally in `rect`. Text wider
    /// than `rect` starts at the left edge instead of overflowing on both sides.
    pub fn draw_text_center(
        &mut self,
        buffer: &mut PixelBuffer,
        text: &str,
        rect: Rect,
        color_bgr: [u8; 3],
    ) -> Option<Rect> {
        let text_w = self.text_width(text).round() as i32;
        let rect = Rect {
            x: rect.x + ((rect.w - text_w) / 2).max(0),
            w: text_w,
            ..rect
        };
        self.draw_text(buffer, text, rect, color_bgr, Overflow::Clip)
    }

    /// Draws `text` starting at the left of `rect`, handling text wider than `rect` according to `overflow`
    pub fn draw_text(
        &mut self,
        buffer: &mut PixelBuffer,
        text: &str,
        rect: Rect,
        color_bgr: [u8; 3],
        overflow: Overflow,
    ) -> Option<Rect> {
        let fitted = self.get_fitted_text(text, rect.w, overflow);
        self.draw_fitted(
            buffer,
            &fitted,
            rect.x as f32,
            rect,
            color_bgr,
            overflow == Overflow::ClipToRect,
        )
    }

    /// Draws only the part of `text` from byte `from_byte` on, exactly where `draw_text` (with `Overflow::ClipToRect`)
    /// would put those characters. Draws nothing for the characters before it, so those can be left as they are
    pub fn draw_text_from(
        &mut self,
        buffer: &mut PixelBuffer,
        text: &str,
        from_byte: usize,
        rect: Rect,
        color_bgr: [u8; 3],
    ) -> Option<Rect> {
        let start_x = self.font.get_advanced_x(rect.x as f32, &text[..from_byte]);
        let fitted = FittedText { before: "", kept: &text[from_byte..], after: "" };
        self.draw_fitted(buffer, &fitted, start_x, rect, color_bgr, true)
    }

    /// Get the rectangle that (roughly) surrounds a piece of text (e.g. like a text box)
    /// This is meant for use in clearing the background behind a piece of text, with a relatively tight fit.
    /// Note that the y-bounds are approximate, based on the font (e.g. it's not measured from the text directly)
    /// A byte offset can be given, which will skip the left-most characters when finding the rectangle
    pub fn get_bounding_rect(&mut self, text: &str, from_byte: usize, rect: Rect) -> Rect {
        // Horizontal: advance once over the unchanged prefix, then scan the remaining characters
        let mut x = self.font.get_advanced_x(rect.x as f32, &text[..from_byte]);
        let mut left_x = x.round() as i32;
        let mut right_x = left_x;
        for (idx, ch) in text[from_byte..].chars().enumerate() {
            let metrics = self.font.rasterize(ch).0;
            // Note: Only the first glyph can set the left edge, and it can reach left of its start (negative xmin)
            if idx == 0 {
                left_x += (metrics.xmin as i32).min(0);
            }
            right_x = right_x.max(x.round() as i32 + metrics.xmin as i32 + metrics.width as i32);
            x += metrics.advance_width;
        }
        right_x = right_x.max(x.round() as i32);

        // Vertical: the font's ascent-to-descent span, with a little slack since a glyph can overshoot it slightly
        let (caret_top_y, caret_bottom_y) = self.caret_y_range(rect);
        let top_y = (caret_top_y - REDRAW_Y_BOUNDS_PADDING_PX).max(rect.y);
        let bottom_y = (caret_bottom_y + REDRAW_Y_BOUNDS_PADDING_PX).min(rect.bottom());

        Rect {
            x: left_x,
            y: top_y,
            w: (right_x - left_x).max(0),
            h: (bottom_y - top_y).max(0),
        }
    }

    /// Draws `fitted` with its first character starting at `start_x` (and `rect` giving the vertical placement)
    /// If `is_clipped_to_rect`, pixels left or right of `rect` are cut off (otherwise only the buffer's edges clip)
    /// Returns the 'ink': the smallest rectangle (in window coordinates) around every glyph bitmap that was drawn,
    /// or None if nothing was
    fn draw_fitted(
        &mut self,
        buffer: &mut PixelBuffer,
        fitted: &FittedText,
        start_x: f32,
        rect: Rect,
        color_bgr: [u8; 3],
        is_clipped_to_rect: bool,
    ) -> Option<Rect> {
        let mut ink_rect: Option<Rect> = None;
        let (buf_w, buf_h) = buffer.get_wh();
        let (origin_x, origin_y) = buffer.get_origin();

        // The columns (in buffer coordinates) that can be drawn to
        let (clip_left_x, clip_right_x) = match is_clipped_to_rect {
            true => ((rect.x - origin_x).max(0), (rect.right() - origin_x).min(buf_w)),
            false => (0, buf_w),
        };
        let baseline = self.font.get_baseline(rect.h);

        let mut curr_x_pos: f32 = start_x;
        for ch in fitted.chars() {
            let (metrics, coverage) = self.font.rasterize(ch);

            // ymin is the distance from the baseline up to the bottom of the bitmap,
            // so the top edge on screen is baseline - height - ymin.
            let (glyph_w, glyph_h) = (metrics.width as usize, metrics.height as usize);
            // Note: These are in the buffer's own pixel coordinates (the rect and x-position are in window coordinates)
            let char_x = curr_x_pos.round() as i32 + metrics.xmin as i32 - origin_x;
            let char_y = rect.y - origin_y + baseline - glyph_h as i32 - metrics.ymin as i32;

            // Step forward so we don't draw characters on top of one another
            curr_x_pos += metrics.advance_width;

            // Clip the glyph to the buffer once, as the range of bitmap rows/cols that land on-screen
            // Note: a fully off-screen glyph gives an empty range (start >= end), so nothing is drawn
            let row_start = (-char_y).max(0) as usize;
            let row_end = ((buf_h - char_y).max(0) as usize).min(glyph_h);
            let col_start = (clip_left_x - char_x).max(0) as usize;
            let col_end = ((clip_right_x - char_x).max(0) as usize).min(glyph_w);
            if col_start >= col_end || row_start >= row_end {
                // Happens on every 'space' character
                continue;
            }

            // Grow the ink to include this glyph's visible part (converted back to window coordinates)
            let glyph_ink = Rect::new(
                (
                    origin_x + char_x + col_start as i32,
                    origin_y + char_y + row_start as i32,
                ),
                ((col_end - col_start) as i32, (row_end - row_start) as i32),
            );
            ink_rect = Some(ink_rect.map_or(glyph_ink, |ink| ink.get_union(glyph_ink)));

            // Draw character into output buffer
            for row in row_start..row_end {
                // Slice out just this row's visible bitmap pixels and the matching screen pixels
                let row_offset = row * glyph_w;
                let coverage_row = &coverage[row_offset + col_start..row_offset + col_end];
                let dst_start = ((char_y + row as i32) * buf_w + char_x + col_start as i32) as usize;
                let dst_start_byte = dst_start * BYTES_PER_PIXEL;
                let dst_row = &mut buffer.pixels[dst_start_byte..dst_start_byte + coverage_row.len() * BYTES_PER_PIXEL];
                blend_coverage_row(coverage_row, dst_row, color_bgr);
            }
        }
        ink_rect
    }
}

/// Remembers where a piece of text was last drawn (its 'ink', as returned by the `TextDrawer::draw_*` methods), so it
/// can be erased later by clearing just those pixels instead of the whole region it sits in
/// Note: Only for buffers that are transparent wherever nothing is drawn, and nothing else may draw into the ink
#[derive(Default)]
pub struct TextSlot {
    ink_rect: Option<Rect>, // None if nothing is drawn (so clearing is skipped)
}

impl TextSlot {
    /// Forgets the remembered ink without touching any pixels (for when the buffer was cleared some other way)
    pub fn forget(&mut self) {
        self.ink_rect = None;
    }

    /// Clears the remembered ink from `buffer` and forgets it. Returns the cleared area (None if there was nothing)
    pub fn clear(&mut self, buffer: &mut PixelBuffer) -> Option<Rect> {
        let cleared_rect = self.ink_rect.take()?;
        buffer.clear_rect(cleared_rect);
        Some(cleared_rect)
    }

    /// Clears the old ink, then calls `draw_fn` (which should draw the new text and return its ink, e.g. the result
    /// of `TextDrawer::draw_text`) and remembers what it drew
    /// Returns the area that changed (the old and new ink together), for damage tracking. None if neither drew anything
    pub fn redraw(
        &mut self,
        buffer: &mut PixelBuffer,
        draw_fn: impl FnOnce(&mut PixelBuffer) -> Option<Rect>,
    ) -> Option<Rect> {
        let cleared_rect = self.clear(buffer);
        self.ink_rect = draw_fn(buffer);
        match (cleared_rect, self.ink_rect) {
            (Some(old), Some(new)) => Some(old.get_union(new)),
            (old, new) => old.or(new),
        }
    }
}

/// Blends `color_bgr` into `dst_row` (premultiplied BGRA pixels), weighted by one row of glyph coverage values
/// Note: The destination can be transparent (the text then ends up as the text color scaled by its coverage)
fn blend_coverage_row(coverage_row: &[u8], dst_row: &mut [u8], color_bgr: [u8; 3]) {
    for (&alpha_u8, dst) in coverage_row.iter().zip(dst_row.chunks_exact_mut(BYTES_PER_PIXEL)) {
        // Skip drawing empty space
        if alpha_u8 == 0 {
            continue;
        }

        // Fully opaque pixels are just the text color (same result as the blend below)
        if alpha_u8 == 255 {
            dst[..3].copy_from_slice(&color_bgr);
            dst[3] = 255;
            continue;
        }

        // Handle render with anti-aliasing
        let alpha_u16 = alpha_u8 as u16;
        let inv_a_u16 = (255 - alpha_u8) as u16;
        for channel in 0..3 {
            let bg = dst[channel] as u16;
            let fg = color_bgr[channel] as u16;
            dst[channel] = ((bg * inv_a_u16 + fg * alpha_u16) / 255) as u8;
        }

        // Note: The text is a fully opaque source (scaled by coverage), so alpha blends like a white channel would
        dst[3] = ((255 * alpha_u16 + dst[3] as u16 * inv_a_u16) / 255) as u8;
    }
}

/// Helper used to choose between two (bgr) colors based on a boolean state
pub fn pick_text_color(color_a: [u8; 3], color_b: [u8; 3], use_color_a: bool) -> [u8; 3] {
    if use_color_a { color_a } else { color_b }
}

#[cfg(test)]
mod tests {
    use super::{Overflow, Rect, TextFonts, TextSlot, load_font};
    use crate::imports::config::shared as sconf;

    #[test]
    fn bounding_rect_covers_every_drawn_pixel() {
        use crate::imports::layout::Rect;
        use crate::imports::pixel_buffer::PixelBuffer;

        let mut drawer = TextFonts::new_embedded_uncached().make_drawer(sconf::LIST_FONT_SIZE_REGULAR);
        let rect = Rect::new((20, 10), (300, 30));
        let text_str = "jgy|(Té) WAVy";
        let from_byte = 3;

        // Draw only from `from_byte` on, and find which pixels got touched
        let mut buffer = PixelBuffer::new_anon((400, 60));
        drawer.draw_text_from(&mut buffer, text_str, from_byte, rect, [255, 255, 255]);
        let bounds = drawer.get_bounding_rect(text_str, from_byte, rect);
        let (buf_w, _) = buffer.get_wh();
        let mut num_drawn = 0;
        for (idx, px) in buffer.pixels.chunks_exact(4).enumerate() {
            if px[..3] != [0, 0, 0] {
                let (x, y) = (idx as i32 % buf_w, idx as i32 / buf_w);
                num_drawn += 1;
                assert!(
                    x >= bounds.x && x < bounds.right() && y >= bounds.y && y < bounds.bottom(),
                    "drawn pixel ({x}, {y}) is outside {bounds:?}"
                );
            }
        }
        assert!(num_drawn > 0);
        assert!(bounds.y >= rect.y && bounds.bottom() <= rect.bottom());
    }

    /// Asserts every non-transparent pixel of `buffer` is inside `ink_rect` (and there's some ink if anything is drawn)
    fn assert_pixels_are_inside_ink(buffer: &crate::imports::pixel_buffer::PixelBuffer, ink_rect: Option<Rect>) {
        let (buf_w, _) = buffer.get_wh();
        let mut num_drawn = 0;
        for (idx, px) in buffer.pixels.chunks_exact(4).enumerate() {
            if px != [0; 4] {
                let xy = (idx as i32 % buf_w, idx as i32 / buf_w);
                num_drawn += 1;
                assert!(
                    ink_rect.is_some_and(|ink| ink.contains_xy(xy)),
                    "pixel {xy:?} is outside {ink_rect:?}"
                );
            }
        }
        assert_eq!(
            num_drawn > 0,
            ink_rect.is_some(),
            "ink should exist exactly when something was drawn"
        );
    }

    #[test]
    fn ink_covers_every_drawn_pixel() {
        use crate::imports::pixel_buffer::PixelBuffer;

        let mut drawer = TextFonts::new_embedded_uncached().make_drawer(sconf::LIST_FONT_SIZE_REGULAR);
        let rect = Rect::new((20, 10), (150, 30)); // Narrower than the long text, so clipping & ellipses kick in
        let white = [255; 3];
        let long_str = "jgy|(Té) WAVy and some more text that is too long";

        for text_str in [long_str, "short", " ", ""] {
            let new_buffer = || PixelBuffer::new_anon((400, 60));
            let mut buffer = new_buffer();
            let ink = drawer.draw_text(&mut buffer, text_str, rect, white, Overflow::Clip);
            assert_pixels_are_inside_ink(&buffer, ink);

            let mut buffer = new_buffer();
            let ink = drawer.draw_text(&mut buffer, text_str, rect, white, Overflow::ClipToRect);
            assert_pixels_are_inside_ink(&buffer, ink);
            assert!(ink.is_none_or(|ink| ink.x >= rect.x && ink.right() <= rect.right()));

            let mut buffer = new_buffer();
            let ink = drawer.draw_text(&mut buffer, text_str, rect, white, Overflow::EllipsisRight);
            assert_pixels_are_inside_ink(&buffer, ink);

            let mut buffer = new_buffer();
            let ink = drawer.draw_text_right(&mut buffer, text_str, rect, white, Overflow::EllipsisLeft);
            assert_pixels_are_inside_ink(&buffer, ink);

            let mut buffer = new_buffer();
            let ink = drawer.draw_text_center(&mut buffer, text_str, rect, white);
            assert_pixels_are_inside_ink(&buffer, ink);

            let mut buffer = new_buffer();
            let ink = drawer.draw_text_from(&mut buffer, text_str, text_str.len().min(2), rect, white);
            assert_pixels_are_inside_ink(&buffer, ink);
        }
    }

    /// Re-drawing through a slot must leave exactly the pixels of drawing the new text from scratch, and every pixel
    /// that changed must be inside the area it reports
    #[test]
    fn slot_redraws_match_fresh_draws() {
        use crate::imports::pixel_buffer::PixelBuffer;

        let mut drawer = TextFonts::new_embedded_uncached().make_drawer(sconf::LIST_FONT_SIZE_REGULAR);
        let rect = Rect::new((20, 10), (300, 30));
        let mut slot = TextSlot::default();
        let mut buffer = PixelBuffer::new_anon((400, 60));

        // Wide to narrow, to empty, to blank & back again
        for text_str in ["a fairly wide piece of text", "hi", "", "WAVy jig", " ", "x"] {
            let pixels_before = buffer.pixels.to_vec();
            let damage = slot.redraw(&mut buffer, |buf| {
                drawer.draw_text(buf, text_str, rect, [255; 3], Overflow::Clip)
            });

            let mut fresh_buffer = PixelBuffer::new_anon((400, 60));
            drawer.draw_text(&mut fresh_buffer, text_str, rect, [255; 3], Overflow::Clip);
            assert!(
                buffer.pixels[..] == fresh_buffer.pixels[..],
                "{text_str:?}: differs from a fresh draw"
            );

            let (buf_w, _) = buffer.get_wh();
            for (idx, (old_px, new_px)) in pixels_before
                .chunks_exact(4)
                .zip(buffer.pixels.chunks_exact(4))
                .enumerate()
            {
                let xy = (idx as i32 % buf_w, idx as i32 / buf_w);
                assert!(
                    old_px == new_px || damage.is_some_and(|rect| rect.contains_xy(xy)),
                    "{text_str:?}: pixel {xy:?} changed outside {damage:?}"
                );
            }
        }
    }

    #[test]
    fn ascii_store_round_trips_through_bytes() {
        use super::{ASCII_COUNT, AsciiGlyphStore};
        use ab_glyph::PxScale;

        let font = load_font(sconf::FONT_BYTES);
        let store = AsciiGlyphStore::new_rasterized(&font, PxScale::from(17.0));
        let bytes = store.to_bytes();
        let loaded = AsciiGlyphStore::from_bytes(&bytes).unwrap();

        assert_eq!(loaded.arena, store.arena);
        for idx in 0..ASCII_COUNT {
            let (m_a, bitmap_a) = store.get(idx);
            let (m_b, bitmap_b) = loaded.get(idx);
            assert_eq!(m_a.to_bytes(), m_b.to_bytes());
            assert_eq!(bitmap_a, bitmap_b);
        }

        // Truncated or extended data is rejected
        assert!(AsciiGlyphStore::from_bytes(&bytes[..bytes.len() - 1]).is_none());
        assert!(AsciiGlyphStore::from_bytes(&[bytes.as_slice(), &[0]].concat()).is_none());
    }

    #[test]
    fn truncating_the_start_keeps_the_end() {
        let mut drawer = TextFonts::new_embedded_uncached().make_drawer(sconf::LIST_FONT_SIZE_REGULAR);
        let path_str = "/some/path/to/folder/filename.txt";
        let full_w = drawer.text_width(path_str).ceil() as i32;

        // Fits, so it's unchanged
        let fitted = drawer.get_fitted_text(path_str, full_w, Overflow::EllipsisLeft);
        assert_eq!((fitted.before, fitted.kept, fitted.after), ("", path_str, ""));

        // Doesn't fit, so only the end is kept (and it's still within the width)
        let fitted = drawer.get_fitted_text(path_str, full_w / 2, Overflow::EllipsisLeft);
        assert_eq!(fitted.before, "...");
        assert!(fitted.kept.ends_with("filename.txt"));
        assert!(fitted.kept.len() < path_str.len());
        assert!(drawer.get_fitted_width(&fitted) <= (full_w / 2) as f32);

        // Not even room for the ellipsis
        let fitted = drawer.get_fitted_text(path_str, 1, Overflow::EllipsisLeft);
        assert_eq!((fitted.before, fitted.kept, fitted.after), ("...", "", ""));
    }
}
