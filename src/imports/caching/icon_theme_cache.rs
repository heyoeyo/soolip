//! One file holding the result of scanning the icon themes: the sorted list of folders to search for icons (and the
//! order of the themes they came from). Later launches can then skip reading and parsing every `index.theme`.
//!
//! The file is only used if it's still fresh. Two things decide that:
//! - The 'config key': the text of everything we can know without touching the file system (theme name, icon size, the
//!   folders themes are looked for in). It has to match exactly.
//! - The file's age (its last-modified time): once it's older than the maximum age, the themes are scanned again.
//!
//! Note: Nothing on disk is checked, so a theme change is only noticed once the file is old (or after clearing caches).
//!
//! Layout (all numbers little-endian): magic, format version (u32), then in order: the config key (its length as a u32,
//! then its bytes), and the folders and theme order columns. A column is stored as its number of strings (u32), its
//! text length (u32) and then `write_column`'s bytes.

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use crate::imports;
use imports::caching::binary_io::{
    ByteReader, get_cache_file_path, read_column, read_file_bytes, remove_file_if_exists, write_column, write_u32,
};
use imports::config::shared as sconf;
use imports::packed_string::PackedString;

const MAGIC: [u8; 5] = *b"LOIP\n";
const FORMAT_VERSION: u32 = 1; // Increase whenever the layout of the file changes

/// What a theme scan finds
pub struct ThemeScanData {
    pub folders: PackedString,     // Folders to search, best first
    pub theme_order: PackedString, // Theme names in search order
}

/// Removes the saved scan. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_icon_theme_cache_file() -> io::Result<bool> {
    match get_cache_file_path(sconf::ICON_THEME_CACHE_FILE_NAME) {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// Saves `data` to `file_path`. The new file replaces any old one in one step, so a reader never sees half a file.
pub fn save_theme_cache(file_path: &Path, config_key: &str, data: &ThemeScanData) -> io::Result<()> {
    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }
    let temp_path = file_path.with_extension("tmp");
    fs::write(&temp_path, build_file_bytes(config_key, data))?;
    fs::rename(&temp_path, file_path)
}

/// Loads the saved scan from `file_path`. Returns None if there's no usable file: it can't be read, is older than
/// `max_age`, was saved with a different format or config key, or is damaged
pub fn load_theme_cache(file_path: &Path, config_key: &str, max_age: Duration) -> Option<ThemeScanData> {
    // Note: A modified time in the future (e.g. the clock was changed) counts as new, which is harmless
    let age = fs::metadata(file_path)
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .unwrap_or_default();
    if age > max_age {
        return None;
    }
    parse_file_bytes(&read_file_bytes(file_path)?, config_key)
}

fn build_file_bytes(config_key: &str, data: &ThemeScanData) -> Vec<u8> {
    let mut out_bytes = Vec::new();
    out_bytes.extend_from_slice(&MAGIC);
    write_u32(&mut out_bytes, FORMAT_VERSION);
    write_text(&mut out_bytes, config_key);
    for column in [&data.folders, &data.theme_order] {
        write_u32(&mut out_bytes, column.get_num_strings() as u32);
        write_u32(&mut out_bytes, column.get_num_string_bytes() as u32);
        write_column(&mut out_bytes, column);
    }
    out_bytes
}

/// Reads the data from a file's contents. Returns None if the config key differs, or the file is damaged or cut off
fn parse_file_bytes(file_bytes: &[u8], config_key: &str) -> Option<ThemeScanData> {
    let mut reader = ByteReader::new(file_bytes);
    if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
        return None;
    }
    if read_text(&mut reader)? != config_key {
        return None;
    }
    let folders = read_sized_column(&mut reader)?;
    let theme_order = read_sized_column(&mut reader)?;
    if reader.get_remaining_len() != 0 {
        return None;
    }
    Some(ThemeScanData { folders, theme_order })
}

fn write_text(out_bytes: &mut Vec<u8>, text: &str) {
    write_u32(out_bytes, text.len() as u32);
    out_bytes.extend_from_slice(text.as_bytes());
}

fn read_text<'a>(reader: &mut ByteReader<'a>) -> Option<&'a str> {
    let text_len = reader.read_u32()? as usize;
    std::str::from_utf8(reader.read_bytes(text_len)?).ok()
}

/// Reads a column that's preceded by its number of strings and text length
fn read_sized_column(reader: &mut ByteReader<'_>) -> Option<PackedString> {
    let num_items = reader.read_u32()? as usize;
    let text_len = reader.read_u32()? as usize;
    read_column(reader, num_items, text_len)
}

#[cfg(test)]
mod tests {
    use super::{ThemeScanData, load_theme_cache, parse_file_bytes, save_theme_cache};
    use crate::imports::packed_string::PackedString;
    use std::time::{Duration, SystemTime};

    const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

    fn make_column(items: &[&str]) -> PackedString {
        let mut column = PackedString::with_capacity(items.len(), 0);
        for item in items {
            column.push(item);
        }
        column
    }

    fn make_data() -> ThemeScanData {
        ThemeScanData {
            folders: make_column(&["/icons/a/32x32/apps", "/icons/a/48x48/apps", ""]),
            theme_order: make_column(&["a", "hicolor"]),
        }
    }

    #[test]
    fn saved_scan_is_loaded_while_fresh() {
        let dir_path = std::env::temp_dir().join(format!("loip_theme_cache_test_{}", std::process::id()));
        let file_path = dir_path.join("nested").join("themes.bin");

        let data = make_data();
        save_theme_cache(&file_path, "key", &data).unwrap();
        assert!(!file_path.with_extension("tmp").exists());

        let loaded = load_theme_cache(&file_path, "key", MAX_AGE).unwrap();
        assert_eq!(loaded.folders, data.folders);
        assert_eq!(loaded.theme_order, data.theme_order);

        // A different key, or a missing file, isn't usable
        assert!(load_theme_cache(&file_path, "another key", MAX_AGE).is_none());
        assert!(load_theme_cache(&dir_path.join("missing.bin"), "key", MAX_AGE).is_none());

        // A file older than the maximum age isn't usable
        let old_time = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&file_path)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        assert!(load_theme_cache(&file_path, "key", MAX_AGE).is_none());
        let _ = std::fs::remove_dir_all(&dir_path);
    }

    #[test]
    fn damaged_files_are_refused() {
        let file_bytes = super::build_file_bytes("key", &make_data());
        assert!(parse_file_bytes(&file_bytes, "key").is_some());

        // Cut off anywhere, or with extra bytes on the end
        for len in 0..file_bytes.len() {
            assert!(parse_file_bytes(&file_bytes[..len], "key").is_none(), "cut at {len}");
        }
        let mut extended = file_bytes.clone();
        extended.push(0);
        assert!(parse_file_bytes(&extended, "key").is_none());

        // Wrong magic
        let mut wrong_magic = file_bytes;
        wrong_magic[0] ^= 0xff;
        assert!(parse_file_bytes(&wrong_magic, "key").is_none());
    }
}
