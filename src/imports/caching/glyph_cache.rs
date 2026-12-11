//! One file holding the rasterized ASCII glyphs of every text size we draw with, so later launches can skip rasterizing
//! them (see `AsciiGlyphStore`). It's shared by every mode, since they draw with the same font.
//!
//! The file is for one font only, named by its 'font key': `EMBEDDED_FONT_KEY` for the baked-in font, or something that
//! changes whenever the font file does (e.g. its path, modified time and length) for a font loaded from disk. A file
//! saved for a different font isn't used, and gets replaced when we save. Each entry is for one text size: the (f32)
//! size that the glyphs were made for.
//!
//! Layout (all numbers little-endian):
//! - Header: magic, format version (u32), font key length (u32), entry count (u32)
//! - Font key: the text described above
//! - Table: for each entry, its size bits (u32) and glyph data length (u32)
//! - Glyph data of each entry, in table order (as made by `AsciiGlyphStore::to_bytes`)

use std::fs;
use std::io;

use crate::imports;
use imports::caching::binary_io::{ByteReader, get_cache_file_path, read_file_bytes, remove_file_if_exists, write_u32};
use imports::config::shared as sconf;
use imports::text_rendering::AsciiGlyphStore;

const MAGIC: [u8; 7] = *b"SOOLIP\n";
const FORMAT_VERSION: u32 = 1; // Increase whenever the layout of the file changes (or of the glyph data inside it)
const TABLE_ENTRY_LEN: usize = 2 * size_of::<u32>();

/// The font key to use for the font that's baked into the program
pub const EMBEDDED_FONT_KEY: &str = "embedded";

/// Removes the glyph cache file. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_glyph_cache_file() -> io::Result<bool> {
    match get_cache_file_path(sconf::GLYPH_CACHE_FILE_NAME) {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// The saved glyphs of the current font, held in memory: load it once at start-up, look up the sizes needed, then save
/// once with the sizes that were used (which only writes if that differs from what was loaded).
pub struct GlyphCacheFile {
    font_key: String,
    entries: Vec<(u32, AsciiGlyphStore)>, // (size bits, glyphs)
}

impl GlyphCacheFile {
    /// Reads the file. If it can't be read, isn't usable, or is for a different font, this is just empty
    pub fn load(font_key: &str) -> Self {
        let entries = get_cache_file_path(sconf::GLYPH_CACHE_FILE_NAME)
            .and_then(|file_path| read_file_bytes(&file_path))
            .and_then(|file_bytes| parse_file_bytes(&file_bytes, font_key))
            .unwrap_or_default();
        Self { font_key: font_key.to_string(), entries }
    }

    /// A cache with nothing saved in it, for tests that shouldn't depend on the real file
    #[cfg(test)]
    pub fn new_empty(font_key: &str) -> Self {
        Self { font_key: font_key.to_string(), entries: Vec::new() }
    }

    /// The saved glyphs for this size, if there are any
    pub fn find_store(&self, size: f32) -> Option<&AsciiGlyphStore> {
        self.entries
            .iter()
            .find(|(size_bits, _)| *size_bits == size.to_bits())
            .map(|(_, store)| store)
    }

    /// Writes a file holding exactly the glyphs in `used_stores` (as (size, glyphs) pairs, which can repeat a size),
    /// unless that's what was loaded already. Sizes that were loaded but aren't used any more are dropped.
    /// The new file replaces any old one in one step, so a reader never sees half a file.
    pub fn save_if_changed(&self, used_stores: &[(f32, &AsciiGlyphStore)]) -> io::Result<()> {
        let mut unique_stores: Vec<(u32, &AsciiGlyphStore)> = Vec::with_capacity(used_stores.len());
        for &(size, store) in used_stores {
            if !unique_stores.iter().any(|(size_bits, _)| *size_bits == size.to_bits()) {
                unique_stores.push((size.to_bits(), store));
            }
        }
        let is_unchanged = unique_stores.len() == self.entries.len()
            && unique_stores
                .iter()
                .all(|(size_bits, _)| self.entries.iter().any(|(saved_bits, _)| saved_bits == size_bits));
        if is_unchanged {
            return Ok(());
        }

        let Some(file_path) = get_cache_file_path(sconf::GLYPH_CACHE_FILE_NAME) else {
            return Ok(());
        };
        if let Some(dir_path) = file_path.parent() {
            fs::create_dir_all(dir_path)?;
        }

        let temp_path = file_path.with_extension("tmp");
        fs::write(&temp_path, build_file_bytes(&self.font_key, &unique_stores))?;
        fs::rename(&temp_path, file_path)
    }
}

fn build_file_bytes(font_key: &str, stores: &[(u32, &AsciiGlyphStore)]) -> Vec<u8> {
    let store_bytes: Vec<Vec<u8>> = stores.iter().map(|(_, store)| store.to_bytes()).collect();

    let mut file_bytes = Vec::new();
    file_bytes.extend_from_slice(&MAGIC);
    write_u32(&mut file_bytes, FORMAT_VERSION);
    write_u32(&mut file_bytes, font_key.len() as u32);
    write_u32(&mut file_bytes, stores.len() as u32);
    file_bytes.extend_from_slice(font_key.as_bytes());
    for ((size_bits, _), store_bytes) in stores.iter().zip(&store_bytes) {
        write_u32(&mut file_bytes, *size_bits);
        write_u32(&mut file_bytes, store_bytes.len() as u32);
    }
    for store_bytes in &store_bytes {
        file_bytes.extend_from_slice(store_bytes);
    }
    file_bytes
}

/// Returns None if the file isn't usable: it has a different magic, format version or font key, or anything in it is
/// damaged or cut off (including the file having extra bytes at the end)
/// Note: The table is checked against the bytes that are really there *before* anything is allocated, so a damaged
/// count can't cause a huge allocation
fn parse_file_bytes(file_bytes: &[u8], font_key: &str) -> Option<Vec<(u32, AsciiGlyphStore)>> {
    let mut reader = ByteReader::new(file_bytes);
    if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
        return None;
    }
    let key_len = reader.read_u32()? as usize;
    let num_entries = reader.read_u32()? as usize;
    if key_len.checked_add(num_entries.checked_mul(TABLE_ENTRY_LEN)?)? > reader.get_remaining_len() {
        return None;
    }
    if reader.read_bytes(key_len)? != font_key.as_bytes() {
        return None;
    }

    // Table: (size bits, glyph data length) of each entry
    let mut table = Vec::with_capacity(num_entries);
    for _ in 0..num_entries {
        table.push((reader.read_u32()?, reader.read_u32()? as usize));
    }

    let mut entries = Vec::with_capacity(num_entries);
    for (size_bits, store_len) in table {
        entries.push((size_bits, AsciiGlyphStore::from_bytes(reader.read_bytes(store_len)?)?));
    }
    if reader.get_remaining_len() != 0 {
        return None;
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use ab_glyph::PxScale;

    use super::{EMBEDDED_FONT_KEY, FORMAT_VERSION, GlyphCacheFile, MAGIC, build_file_bytes, parse_file_bytes};
    use crate::imports::config::shared as sconf;
    use crate::imports::text_rendering::{AsciiGlyphStore, load_font};

    fn make_store(size: f32) -> AsciiGlyphStore {
        AsciiGlyphStore::new_rasterized(&load_font(sconf::FONT_BYTES), PxScale::from(size))
    }

    fn make_test_file_bytes() -> Vec<u8> {
        let (store_a, store_b) = (make_store(14.0), make_store(20.0));
        build_file_bytes(
            EMBEDDED_FONT_KEY,
            &[(14.0f32.to_bits(), &store_a), (20.0f32.to_bits(), &store_b)],
        )
    }

    #[test]
    fn entries_round_trip_in_order() {
        let entries = parse_file_bytes(&make_test_file_bytes(), EMBEDDED_FONT_KEY).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, 14.0f32.to_bits());
        assert_eq!(entries[1].0, 20.0f32.to_bits());
        assert_eq!(entries[0].1.to_bytes(), make_store(14.0).to_bytes());
        assert_eq!(entries[1].1.to_bytes(), make_store(20.0).to_bytes());
    }

    #[test]
    fn an_empty_file_round_trips() {
        let file_bytes = build_file_bytes(EMBEDDED_FONT_KEY, &[]);
        assert!(parse_file_bytes(&file_bytes, EMBEDDED_FONT_KEY).unwrap().is_empty());
    }

    #[test]
    fn a_file_for_a_different_font_is_not_used() {
        let file_bytes = make_test_file_bytes();
        assert!(parse_file_bytes(&file_bytes, "path=/some/font.ttf").is_none());
        assert!(parse_file_bytes(&file_bytes, "embedd").is_none());
    }

    #[test]
    fn wrong_magic_or_version_is_not_used() {
        let mut bad_magic = make_test_file_bytes();
        bad_magic[0] ^= 1;
        assert!(parse_file_bytes(&bad_magic, EMBEDDED_FONT_KEY).is_none());

        let mut bad_version = make_test_file_bytes();
        bad_version[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
        assert!(parse_file_bytes(&bad_version, EMBEDDED_FONT_KEY).is_none());
    }

    #[test]
    fn truncated_files_and_extra_bytes_are_not_used() {
        let file_bytes = make_test_file_bytes();
        assert!(parse_file_bytes(&file_bytes[..file_bytes.len() - 1], EMBEDDED_FONT_KEY).is_none());
        assert!(parse_file_bytes(&file_bytes[..MAGIC.len() + 4], EMBEDDED_FONT_KEY).is_none());
        assert!(parse_file_bytes(&[file_bytes.as_slice(), &[0]].concat(), EMBEDDED_FONT_KEY).is_none());
        assert!(parse_file_bytes(&[], EMBEDDED_FONT_KEY).is_none());
    }

    #[test]
    fn damaged_counts_are_not_used() {
        for field_pos in [MAGIC.len() + 4, MAGIC.len() + 8] {
            // The font key length, then the entry count
            let mut file_bytes = make_test_file_bytes();
            file_bytes[field_pos..field_pos + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(parse_file_bytes(&file_bytes, EMBEDDED_FONT_KEY).is_none());
        }
    }

    #[test]
    fn stores_are_found_by_size() {
        let cache_file = GlyphCacheFile {
            font_key: EMBEDDED_FONT_KEY.to_string(),
            entries: vec![(14.0f32.to_bits(), make_store(14.0))],
        };
        assert!(cache_file.find_store(14.0).is_some());
        assert!(cache_file.find_store(15.0).is_none());
    }

    #[test]
    fn saving_what_was_loaded_changes_nothing() {
        // Note: Nothing is written (so these can't touch the real cache) because the used sizes match the loaded ones
        let store = make_store(14.0);
        let cache_file = GlyphCacheFile {
            font_key: EMBEDDED_FONT_KEY.to_string(),
            entries: vec![(14.0f32.to_bits(), store.clone())],
        };
        assert!(cache_file.save_if_changed(&[(14.0, &store), (14.0, &store)]).is_ok());
    }
}
