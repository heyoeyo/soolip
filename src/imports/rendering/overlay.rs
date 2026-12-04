use crate::imports;
use imports::layout::Rect;
use imports::pixel_buffer::PixelBuffer;

#[cfg(test)]
use imports::pixel_buffer::BYTES_PER_PIXEL;

/// The layer drawn over the background and selection highlight, covering just the inside of the border. It's
/// transparent wherever nothing is drawn, so "erasing" means clearing to transparent. Also tracks which parts of it
/// changed (the damage), so the compositor only re-reads those. The buffer is public so modes can draw into it
pub struct OverlayLayer {
    pub buffer: PixelBuffer,
    damage_rects: Vec<Rect>, // Parts of the layer changed since the last present
    is_full_damage: bool,    // True once the whole layer is damaged (so `damage_rects` is just that rect)
}

impl OverlayLayer {
    pub fn new(buffer: PixelBuffer) -> Self {
        Self {
            buffer,
            damage_rects: Vec::with_capacity(8),
            is_full_damage: false,
        }
    }

    /// Marks a part of the layer as changed (in window coordinates), so the compositor knows to re-read it on the next
    /// present
    /// Note: Pixels written without being damaged may not show up on screen. Over-damaging is always safe
    /// Rects that lie inside one that's already damaged are skipped (e.g. a row's text after its whole list area)
    pub fn add_damage(&mut self, rect: Rect) {
        if !self.is_full_damage && !self.damage_rects.iter().any(|damaged| damaged.contains_rect(rect)) {
            self.damage_rects.push(rect);
        }
    }

    /// Like `add_damage`, but does nothing for None (e.g. the area a text slot reports when it drew & cleared nothing)
    pub fn add_damage_opt(&mut self, rect: Option<Rect>) {
        if let Some(rect) = rect {
            self.add_damage(rect);
        }
    }

    /// Marks the whole layer as changed (replacing any smaller rects, which it covers)
    pub fn add_full_damage(&mut self) {
        self.damage_rects.clear();
        self.damage_rects.push(self.buffer.get_rect());
        self.is_full_damage = true;
    }

    /// The parts of the layer changed since the last `clear_damage`
    pub fn get_damage_rects(&self) -> &[Rect] {
        &self.damage_rects
    }

    /// Forgets the recorded damage (call once it's been handed to the compositor)
    pub fn clear_damage(&mut self) {
        self.damage_rects.clear();
        self.is_full_damage = false;
    }

    /// The first pixel (in window coordinates) of the layer that differs from `old_pixels` (a copy of its pixels from
    /// earlier) without being inside the damage, if there is one
    /// Note: This is the dangerous failure mode of damage tracking (changed pixels that never reach the screen)
    #[cfg(test)]
    pub fn find_undamaged_change(&self, old_pixels: &[u8]) -> Option<(i32, i32)> {
        let buffer_rect = self.buffer.get_rect();
        let row_len = buffer_rect.w as usize * BYTES_PER_PIXEL;
        let new_rows = self.buffer.pixels.chunks_exact(row_len);
        for (row_idx, (old_row, new_row)) in old_pixels.chunks_exact(row_len).zip(new_rows).enumerate() {
            // Note: Whole unchanged rows are skipped with a fast compare, since nearly everything is unchanged
            if old_row == new_row {
                continue;
            }
            let pixel_pairs = old_row
                .chunks_exact(BYTES_PER_PIXEL)
                .zip(new_row.chunks_exact(BYTES_PER_PIXEL));
            for (col_idx, (old_px, new_px)) in pixel_pairs.enumerate() {
                let xy = (buffer_rect.x + col_idx as i32, buffer_rect.y + row_idx as i32);
                if old_px != new_px && !self.damage_rects.iter().any(|rect| rect.contains_xy(xy)) {
                    return Some(xy);
                }
            }
        }
        None
    }
}
