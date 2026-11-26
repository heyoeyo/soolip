//! One file holding the clipboard UI's rendered icons (premultiplied BGRA, all icons back to back), so later launches
//! can skip parsing and rasterizing the SVGs.
//!
//! Note: Nothing on disk is checked beyond the format and total length (so a size change is noticed). Editing an SVG
//! is only noticed after clearing caches.
//!
//! Layout (all numbers little-endian): magic, format version (u32), then the pixel bytes

use std::fs;
use std::io;

use crate::imports;
use imports::caching::binary_io::{ByteReader, get_cache_file_path, remove_file_if_exists, write_u32};
use imports::config::shared as sconf;

const MAGIC: [u8; 5] = *b"LOIP\n";
const FORMAT_VERSION: u32 = 1; // Increase whenever the layout of the file changes

/// Removes the saved icons. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_cb_icon_cache_file() -> io::Result<bool> {
    match get_cache_file_path(sconf::CB_ICON_CACHE_FILE_NAME) {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// Saves the icons' pixels. The new file replaces any old one in one step, so a reader never sees half a file.
pub fn save_icon_pixels(pixels: &[u8]) -> io::Result<()> {
    let Some(file_path) = get_cache_file_path(sconf::CB_ICON_CACHE_FILE_NAME) else {
        return Ok(());
    };
    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }

    let mut file_bytes = Vec::with_capacity(MAGIC.len() + size_of::<u32>() + pixels.len());
    file_bytes.extend_from_slice(&MAGIC);
    write_u32(&mut file_bytes, FORMAT_VERSION);
    file_bytes.extend_from_slice(pixels);

    let temp_path = file_path.with_extension("tmp");
    fs::write(&temp_path, file_bytes)?;
    fs::rename(&temp_path, file_path)
}

/// Loads the saved icon pixels. Returns None if there's no usable file: it can't be read, was saved with a different
/// format, or doesn't hold exactly `expected_len` bytes of pixels
pub fn load_icon_pixels(expected_len: usize) -> Option<Vec<u8>> {
    let file_bytes = fs::read(get_cache_file_path(sconf::CB_ICON_CACHE_FILE_NAME)?).ok()?;
    parse_file_bytes(&file_bytes, expected_len)
}

fn parse_file_bytes(file_bytes: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    let mut reader = ByteReader::new(file_bytes);
    if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
        return None;
    }
    if reader.get_remaining_len() != expected_len {
        return None;
    }
    Some(reader.read_bytes(expected_len)?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::{FORMAT_VERSION, MAGIC, parse_file_bytes};
    use crate::imports::caching::binary_io::write_u32;

    fn make_file_bytes(pixels: &[u8]) -> Vec<u8> {
        let mut file_bytes = MAGIC.to_vec();
        write_u32(&mut file_bytes, FORMAT_VERSION);
        file_bytes.extend_from_slice(pixels);
        file_bytes
    }

    #[test]
    fn pixels_of_the_expected_length_are_loaded() {
        let file_bytes = make_file_bytes(&[1, 2, 3, 4]);
        assert_eq!(parse_file_bytes(&file_bytes, 4), Some(vec![1, 2, 3, 4]));
    }

    #[test]
    fn wrong_length_or_damaged_files_are_refused() {
        let file_bytes = make_file_bytes(&[1, 2, 3, 4]);
        assert!(parse_file_bytes(&file_bytes, 8).is_none());
        assert!(parse_file_bytes(&file_bytes, 3).is_none());
        assert!(parse_file_bytes(&file_bytes[..3], 4).is_none());
        assert!(parse_file_bytes(b"not a cache file", 4).is_none());
        assert!(parse_file_bytes(&[], 0).is_none());
    }
}
