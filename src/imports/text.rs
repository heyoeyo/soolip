use std::collections::HashMap;

use fontdue::{Font, FontSettings, LineMetrics, Metrics};

use crate::imports::pixel_buffer::{BYTES_PER_PIXEL, PixelBuffer};

const DEFAULT_COLOR_BGR: [u8; 3] = [255, 255, 255];

/// A font together with the pixel size it is rendered at, plus a cache of the
/// glyphs rasterized so far. The cache is keyed on `char` alone because the
/// size is fixed for the lifetime of the config.
pub struct FontConfig {
    font: Font,
    size: f32,
    cache: HashMap<char, (Metrics, Vec<u8>)>,
}

impl FontConfig {
    pub fn new(font_bytes: &[u8], size: f32) -> Self {
        let font = Font::from_bytes(font_bytes, FontSettings::default()).expect("Failed to parse embedded font");
        Self {
            font,
            size,
            cache: HashMap::new(),
        }
    }

    /// Returns the glyph's metrics and coverage bitmap, rasterizing it on the
    /// first request and re-using the stored result afterwards.
    pub fn rasterize(&mut self, ch: char) -> &(Metrics, Vec<u8>) {
        self.cache
            .entry(ch)
            .or_insert_with(|| self.font.rasterize(ch, self.size))
    }

    /// Font-wide ascent/descent at the configured size (independent of any text).
    pub fn line_metrics(&self) -> Option<LineMetrics> {
        self.font.horizontal_line_metrics(self.size)
    }
}

pub struct TextBoxDrawer {
    font: FontConfig,
    baseline: i32,
    margin_xy: (i32, i32),
    color_bgr: [u8; 3],
    _box_height: f32,
}

impl TextBoxDrawer {
    pub fn new(font: FontConfig, box_height: i32, margin_xy: (i32, i32)) -> Self {
        // Compute base-line offset (used to center text drawing within box)
        let bheight = box_height as f32;
        let line_metrics = font.line_metrics();
        let bline = if let Some(metrics) = line_metrics {
            (bheight + metrics.descent + metrics.ascent) * 0.5
        } else {
            bheight
        };

        return Self {
            font,
            baseline: bline.round() as i32,
            margin_xy: margin_xy,
            color_bgr: DEFAULT_COLOR_BGR,
            _box_height: box_height as f32,
        };
    }

    pub fn new_from_font_bytes(font_bytes: &[u8], size: f32, box_height: i32, margin_xy: (i32, i32)) -> Self {
        let cfg = FontConfig::new(font_bytes, size);
        return Self::new(cfg, box_height, margin_xy);
    }

    /// Width in pixels of `text`, advancing exactly as `draw_text` does.
    pub fn text_width(&mut self, text: &str) -> f32 {
        text.chars().map(|ch| self.font.rasterize(ch).0.advance_width).sum()
    }

    /// Screen x of the caret when `before_caret` is the text to its left.
    pub fn caret_x(&mut self, before_caret: &str) -> i32 {
        self.margin_xy.0 + self.text_width(before_caret).round() as i32
    }

    /// Screen y range (top inclusive, bottom exclusive) of the caret for a
    /// row starting at `y`, spanning the font's ascent to descent.
    pub fn caret_y_range(&self, y: i32) -> (i32, i32) {
        let base = y + self.baseline + self.margin_xy.1;
        match self.font.line_metrics() {
            Some(m) => (base - m.ascent.round() as i32, base - m.descent.round() as i32),
            None => (base - self.font.size as i32, base),
        }
    }

    pub fn draw_text(&mut self, buffer: &mut PixelBuffer, text: &str, xy: (i32, i32), color_bgr: Option<[u8; 3]>) {
        let txt_color = color_bgr.unwrap_or(self.color_bgr);
        let (buf_w, buf_h) = buffer.get_wh();

        let mut curr_x_pos: f32 = xy.0 as f32;
        for ch in text.chars() {
            let (metrics, coverage) = self.font.rasterize(ch);

            // fontdue's ymin is the distance from the baseline up to the bottom
            // of the bitmap, so the top edge on screen is baseline - height - ymin.
            let char_x = curr_x_pos.round() as i32 + metrics.xmin + self.margin_xy.0;
            let char_y = xy.1 + self.baseline - metrics.height as i32 - metrics.ymin + self.margin_xy.1;

            for row in 0..metrics.height {
                // Skip drawing if we go out of bounds
                let y_px = char_y + row as i32;
                if y_px >= buf_h {
                    break;
                }
                if y_px < 0 {
                    continue;
                }

                for col in 0..metrics.width {
                    // Skip drawing empty space
                    let alpha_u8 = coverage[row * metrics.width + col];
                    if alpha_u8 == 0 {
                        continue;
                    }

                    // Don't draw text out-of-bounds
                    let x_px = char_x + col as i32;
                    if x_px < 0 || x_px >= buf_w {
                        continue;
                    }

                    // Handle render with anti-aliasing
                    let alpha_u32 = alpha_u8 as u32;
                    let inv_a_u32 = (255 - alpha_u8) as u32;
                    let pidx_offset = ((y_px * buf_w + x_px) as usize) * BYTES_PER_PIXEL;
                    let dst = &mut buffer.pixels[pidx_offset..pidx_offset + BYTES_PER_PIXEL];
                    for channel in 0..3 {
                        let bg = dst[channel] as u32;
                        let fg = txt_color[channel] as u32;
                        dst[channel] = ((bg * inv_a_u32 + fg * alpha_u32) / 255) as u8;
                    }
                }
            }

            // Step forward so we don't draw characters on top of one another
            curr_x_pos += metrics.advance_width;
        }
    }
}
