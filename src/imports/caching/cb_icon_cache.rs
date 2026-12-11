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
use imports::caching::binary_io::{ByteReader, get_cache_file_path, read_file_bytes, remove_file_if_exists, write_u32};
use imports::config::shared as sconf;

const MAGIC: [u8; 7] = *b"SOOLIP\n";
const FORMAT_VERSION: u32 = 1; // Increase whenever the layout of the file changes
const HEADER_LEN: usize = MAGIC.len() + size_of::<u32>();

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

/// A loaded icon cache file, which has been checked to be usable
pub struct SavedIconPixels {
    file_bytes: Vec<u8>,
}

impl SavedIconPixels {
    /// All of the icons' pixels, back to back (borrowed from the loaded file, so they don't need copying out of it)
    pub fn get_pixels(&self) -> &[u8] {
        &self.file_bytes[HEADER_LEN..]
    }
}

/// Loads the saved icon pixels. Returns None if there's no usable file: it can't be read, was saved with a different
/// format, or doesn't hold exactly `expected_len` bytes of pixels
pub fn load_icon_pixels(expected_len: usize) -> Option<SavedIconPixels> {
    let file_bytes = read_file_bytes(&get_cache_file_path(sconf::CB_ICON_CACHE_FILE_NAME)?)?;
    check_file_bytes(&file_bytes, expected_len)?;
    Some(SavedIconPixels { file_bytes })
}

/// Returns None unless the file has the right header followed by exactly `expected_len` bytes of pixels
fn check_file_bytes(file_bytes: &[u8], expected_len: usize) -> Option<()> {
    let mut reader = ByteReader::new(file_bytes);
    if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
        return None;
    }
    (reader.get_remaining_len() == expected_len).then_some(())
}

#[cfg(test)]
mod tests {
    use super::{FORMAT_VERSION, HEADER_LEN, MAGIC, check_file_bytes};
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
        assert!(check_file_bytes(&file_bytes, 4).is_some());
        assert_eq!(&file_bytes[HEADER_LEN..], [1, 2, 3, 4]);
    }

    #[test]
    fn wrong_length_or_damaged_files_are_refused() {
        let file_bytes = make_file_bytes(&[1, 2, 3, 4]);
        assert!(check_file_bytes(&file_bytes, 8).is_none());
        assert!(check_file_bytes(&file_bytes, 3).is_none());
        assert!(check_file_bytes(&file_bytes[..3], 4).is_none());
        assert!(check_file_bytes(b"not a cache file", 4).is_none());
        assert!(check_file_bytes(&[], 0).is_none());
    }
}
