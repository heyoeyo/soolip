//! A file holding already-loaded icons (as raw pixels), so later launches can skip finding, decoding and scaling them.
//!
//! The file is only ever read whole and replaced whole, so it's kept simple: all numbers are little-endian and
//! everything is bounds-checked when the file is opened, so a damaged file is just treated as 'no cache'.
//! Icons are identified by name (the `Icon=` value), and a name can be recorded as missing (it was looked for but
//! never found), which stops us from searching for it again.
//!
//! Layout:
//! - Header (`HEADER_LEN` bytes): magic, format version (u32), bytes per icon (u32), build time in unix seconds (u64),
//!   entry count (u32), key length (u32), strings length (u32)
//! - Key: caller-defined text, which must match exactly for the file to be used (e.g. the icon theme and size)
//! - Index: one `RECORD_LEN` record per entry, sorted by name bytes (so lookups are a binary search). Each is the
//!   name's offset in the strings (u32), the name's length (u32), a state (u32), and the pixels' slot number (u32)
//! - Strings: the names, back to back
//! - Pixels: the loaded icons' pixels, back to back, `bytes per icon` each

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::imports;
use imports::caching::binary_io::{get_cache_file_path, remove_file_if_exists};
use imports::config::appsearch as appconf;

const MAGIC: [u8; 8] = *b"LOIPICN\0";
const FORMAT_VERSION: u32 = 1; // Increase whenever the layout (or the meaning of any field) changes
const HEADER_LEN: usize = 36;
const RECORD_LEN: usize = 16;
const STATE_MISSING: u32 = 0;
const STATE_LOADED: u32 = 1;

/// Where the app icon cache is stored (None if there's no cache directory to put it in)
pub fn get_icon_cache_path() -> Option<PathBuf> {
    get_cache_file_path(appconf::ICON_CACHE_FILE_NAME)
}

/// Removes the app icon cache file. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_icon_cache_file() -> io::Result<bool> {
    match get_icon_cache_path() {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// What the cache knows about one icon name
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedIcon<'a> {
    Missing,          // The icon was looked for but couldn't be found (or used)
    Loaded(&'a [u8]), // The icon's pixels
}

/// Reads one little-endian u32 from `bytes` at `offset` (None if that's out of bounds)
fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let field_bytes = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(field_bytes.try_into().ok()?))
}

/// Reads one little-endian u64 from `bytes` at `offset` (None if that's out of bounds)
fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let field_bytes = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes(field_bytes.try_into().ok()?))
}

/// A cache file that has been read into memory and checked, ready for looking up icons
pub struct IconCacheReader {
    file_bytes: Vec<u8>,
    bytes_per_icon: usize,
    built_secs: u64,    // When the file was written (unix seconds)
    entry_count: usize, // Number of records in the index
    index_start: usize, // Where (in the file) the index starts
    strings_start: usize,
    strings_len: usize,
    pixels_start: usize,
}

impl IconCacheReader {
    /// Reads the cache file at `file_path`. Returns None if it can't be read or isn't usable (see `from_bytes`)
    pub fn open(file_path: &Path, key_str: &str, bytes_per_icon: usize) -> Option<Self> {
        Self::from_bytes(fs::read(file_path).ok()?, key_str, bytes_per_icon)
    }

    /// Checks the file's contents and returns None if they can't be used. That's if anything is damaged (every
    /// offset is checked here, so lookups later can't go out of bounds), or if the file was made for different
    /// settings: another format version, icon size, or `key_str`
    pub fn from_bytes(file_bytes: Vec<u8>, key_str: &str, bytes_per_icon: usize) -> Option<Self> {
        if file_bytes.get(..MAGIC.len())? != MAGIC
            || read_u32(&file_bytes, 8)? != FORMAT_VERSION
            || read_u32(&file_bytes, 12)? as usize != bytes_per_icon
            || bytes_per_icon == 0
        {
            return None;
        }
        let built_secs = read_u64(&file_bytes, 16)?;
        let entry_count = read_u32(&file_bytes, 24)? as usize;
        let key_len = read_u32(&file_bytes, 28)? as usize;
        let strings_len = read_u32(&file_bytes, 32)? as usize;

        let key_end = HEADER_LEN.checked_add(key_len)?;
        if file_bytes.get(HEADER_LEN..key_end)? != key_str.as_bytes() {
            return None;
        }
        let index_start = key_end;
        let strings_start = index_start.checked_add(entry_count.checked_mul(RECORD_LEN)?)?;
        let pixels_start = strings_start.checked_add(strings_len)?;
        if pixels_start > file_bytes.len() {
            return None;
        }

        let reader = Self {
            file_bytes,
            bytes_per_icon,
            built_secs,
            entry_count,
            index_start,
            strings_start,
            strings_len,
            pixels_start,
        };
        // Check every record up front. Note: This is cheap (a few microseconds for hundreds of icons)
        for record_idx in 0..entry_count {
            let (name_bytes, _) = reader.get_record(record_idx)?;
            std::str::from_utf8(name_bytes).ok()?;
        }
        Some(reader)
    }

    /// When the file was written, in unix seconds
    pub fn get_built_secs(&self) -> u64 {
        self.built_secs
    }

    pub fn get_entry_count(&self) -> usize {
        self.entry_count
    }

    /// What the cache has for the icon `name`, or None if it was never recorded
    pub fn get_icon(&self, name: &str) -> Option<CachedIcon<'_>> {
        let (mut low_idx, mut high_idx) = (0, self.entry_count);
        while low_idx < high_idx {
            let mid_idx = low_idx + (high_idx - low_idx) / 2;
            let (name_bytes, icon) = self.get_record(mid_idx)?;
            match name_bytes.cmp(name.as_bytes()) {
                Ordering::Equal => return Some(icon),
                Ordering::Less => low_idx = mid_idx + 1,
                Ordering::Greater => high_idx = mid_idx,
            }
        }
        None
    }

    /// Every recorded icon, in name order
    pub fn iter(&self) -> impl Iterator<Item = (&str, CachedIcon<'_>)> {
        (0..self.entry_count).filter_map(|record_idx| {
            let (name_bytes, icon) = self.get_record(record_idx)?;
            Some((std::str::from_utf8(name_bytes).ok()?, icon))
        })
    }

    /// The name and icon of the record at `record_idx`. Returns None if the record is damaged (anything out of bounds)
    fn get_record(&self, record_idx: usize) -> Option<(&[u8], CachedIcon<'_>)> {
        let record_start = self.index_start + record_idx * RECORD_LEN;
        let name_offset = read_u32(&self.file_bytes, record_start)? as usize;
        let name_len = read_u32(&self.file_bytes, record_start + 4)? as usize;
        let state = read_u32(&self.file_bytes, record_start + 8)?;
        let pixel_slot = read_u32(&self.file_bytes, record_start + 12)? as usize;

        // The name has to be inside the strings (not just inside the file)
        if name_offset.checked_add(name_len)? > self.strings_len {
            return None;
        }
        let name_start = self.strings_start + name_offset;
        let name_bytes = self.file_bytes.get(name_start..name_start + name_len)?;

        let icon = match state {
            STATE_MISSING => CachedIcon::Missing,
            STATE_LOADED => {
                let pixels_start = self
                    .pixels_start
                    .checked_add(pixel_slot.checked_mul(self.bytes_per_icon)?)?;
                let pixels_end = pixels_start.checked_add(self.bytes_per_icon)?;
                CachedIcon::Loaded(self.file_bytes.get(pixels_start..pixels_end)?)
            }
            _ => return None,
        };
        Some((name_bytes, icon))
    }
}

/// Builds the contents of a cache file from the given icons, in any order. If a name is given more than once, only
/// the first is kept. Loaded icons must be exactly `bytes_per_icon` long, and any that aren't are left out.
pub fn serialize_icon_cache(
    key_str: &str,
    bytes_per_icon: usize,
    built_secs: u64,
    icons: &[(&str, CachedIcon<'_>)],
) -> Vec<u8> {
    let mut sorted_icons: Vec<&(&str, CachedIcon<'_>)> = icons
        .iter()
        .filter(|(_, icon)| match icon {
            CachedIcon::Loaded(pixels) => pixels.len() == bytes_per_icon,
            CachedIcon::Missing => true,
        })
        .collect();
    // Note: The sort is stable, so for repeated names the first one given is the one that's kept
    sorted_icons.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    sorted_icons.dedup_by(|later, earlier| later.0 == earlier.0);

    let mut index_bytes: Vec<u8> = Vec::with_capacity(sorted_icons.len() * RECORD_LEN);
    let mut strings_bytes: Vec<u8> = Vec::new();
    let mut pixels_bytes: Vec<u8> = Vec::new();
    let mut num_loaded: u32 = 0;
    for (name, icon) in sorted_icons.iter().map(|entry| (entry.0, entry.1)) {
        let (state, pixel_slot) = match icon {
            CachedIcon::Missing => (STATE_MISSING, 0),
            CachedIcon::Loaded(pixels) => {
                pixels_bytes.extend_from_slice(pixels);
                num_loaded += 1;
                (STATE_LOADED, num_loaded - 1)
            }
        };
        index_bytes.extend_from_slice(&(strings_bytes.len() as u32).to_le_bytes());
        index_bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        index_bytes.extend_from_slice(&state.to_le_bytes());
        index_bytes.extend_from_slice(&pixel_slot.to_le_bytes());
        strings_bytes.extend_from_slice(name.as_bytes());
    }

    let total_len = HEADER_LEN + key_str.len() + index_bytes.len() + strings_bytes.len() + pixels_bytes.len();
    let mut file_bytes = Vec::with_capacity(total_len);
    file_bytes.extend_from_slice(&MAGIC);
    file_bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    file_bytes.extend_from_slice(&(bytes_per_icon as u32).to_le_bytes());
    file_bytes.extend_from_slice(&built_secs.to_le_bytes());
    file_bytes.extend_from_slice(&(sorted_icons.len() as u32).to_le_bytes());
    file_bytes.extend_from_slice(&(key_str.len() as u32).to_le_bytes());
    file_bytes.extend_from_slice(&(strings_bytes.len() as u32).to_le_bytes());
    file_bytes.extend_from_slice(key_str.as_bytes());
    file_bytes.extend_from_slice(&index_bytes);
    file_bytes.extend_from_slice(&strings_bytes);
    file_bytes.extend_from_slice(&pixels_bytes);
    file_bytes
}

#[cfg(test)]
mod tests {
    use super::{CachedIcon, IconCacheReader, serialize_icon_cache};
    use crate::imports::caching::binary_io::write_file_atomic;

    const KEY_STR: &str = "theme=default;size=2";
    const BYTES_PER_ICON: usize = 4; // Tiny 'icons' (a single pixel) keep the tests readable

    fn make_test_file_bytes() -> Vec<u8> {
        // Note: Deliberately not in name order
        let icons = [
            ("firefox", CachedIcon::Loaded(&[1, 2, 3, 4])),
            ("broken-icon", CachedIcon::Missing),
            ("alacritty", CachedIcon::Loaded(&[5, 6, 7, 8])),
        ];
        serialize_icon_cache(KEY_STR, BYTES_PER_ICON, 1234, &icons)
    }

    #[test]
    fn icons_round_trip_in_name_order() {
        let reader = IconCacheReader::from_bytes(make_test_file_bytes(), KEY_STR, BYTES_PER_ICON).unwrap();
        assert_eq!(reader.get_built_secs(), 1234);
        assert_eq!(reader.get_entry_count(), 3);

        assert_eq!(reader.get_icon("firefox"), Some(CachedIcon::Loaded(&[1, 2, 3, 4])));
        assert_eq!(reader.get_icon("alacritty"), Some(CachedIcon::Loaded(&[5, 6, 7, 8])));
        assert_eq!(reader.get_icon("broken-icon"), Some(CachedIcon::Missing));
        assert_eq!(reader.get_icon("never-seen"), None);
        assert_eq!(reader.get_icon(""), None);

        let names: Vec<&str> = reader.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["alacritty", "broken-icon", "firefox"]);
    }

    #[test]
    fn empty_cache_round_trips() {
        let file_bytes = serialize_icon_cache(KEY_STR, BYTES_PER_ICON, 0, &[]);
        let reader = IconCacheReader::from_bytes(file_bytes, KEY_STR, BYTES_PER_ICON).unwrap();
        assert_eq!(reader.get_entry_count(), 0);
        assert_eq!(reader.get_icon("anything"), None);
    }

    #[test]
    fn repeated_names_keep_the_first_and_wrong_sized_icons_are_dropped() {
        let icons = [
            ("a", CachedIcon::Missing),
            ("a", CachedIcon::Loaded(&[1, 2, 3, 4])),
            ("b", CachedIcon::Loaded(&[1, 2, 3])),
        ];
        let file_bytes = serialize_icon_cache(KEY_STR, BYTES_PER_ICON, 0, &icons);
        let reader = IconCacheReader::from_bytes(file_bytes, KEY_STR, BYTES_PER_ICON).unwrap();
        assert_eq!(reader.get_entry_count(), 1);
        assert_eq!(reader.get_icon("a"), Some(CachedIcon::Missing));
        assert_eq!(reader.get_icon("b"), None);
    }

    #[test]
    fn a_file_for_different_settings_is_not_used() {
        let file_bytes = make_test_file_bytes();
        assert!(IconCacheReader::from_bytes(file_bytes.clone(), "theme=other;size=2", BYTES_PER_ICON).is_none());
        assert!(IconCacheReader::from_bytes(file_bytes.clone(), "theme=default;size=", BYTES_PER_ICON).is_none());
        assert!(IconCacheReader::from_bytes(file_bytes.clone(), KEY_STR, BYTES_PER_ICON * 4).is_none());
        assert!(IconCacheReader::from_bytes(file_bytes, KEY_STR, BYTES_PER_ICON).is_some());
    }

    #[test]
    fn wrong_magic_or_version_is_not_used() {
        let mut bad_magic_bytes = make_test_file_bytes();
        bad_magic_bytes[0] = b'X';
        assert!(IconCacheReader::from_bytes(bad_magic_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        let mut bad_version_bytes = make_test_file_bytes();
        bad_version_bytes[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert!(IconCacheReader::from_bytes(bad_version_bytes, KEY_STR, BYTES_PER_ICON).is_none());
    }

    #[test]
    fn truncated_files_are_not_used() {
        let file_bytes = make_test_file_bytes();
        for len in 0..file_bytes.len() {
            let truncated_bytes = file_bytes[..len].to_vec();
            assert!(
                IconCacheReader::from_bytes(truncated_bytes, KEY_STR, BYTES_PER_ICON).is_none(),
                "a file cut to {len} bytes was accepted"
            );
        }
    }

    #[test]
    fn damaged_records_are_not_used() {
        // The index starts right after the header and key. Offsets within a record: name offset 0, name length 4,
        // state 8, pixel slot 12
        let index_start = 36 + KEY_STR.len();

        let mut long_name_bytes = make_test_file_bytes();
        long_name_bytes[index_start + 4..index_start + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(IconCacheReader::from_bytes(long_name_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        let mut bad_state_bytes = make_test_file_bytes();
        bad_state_bytes[index_start + 8..index_start + 12].copy_from_slice(&7u32.to_le_bytes());
        assert!(IconCacheReader::from_bytes(bad_state_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        let mut bad_slot_bytes = make_test_file_bytes();
        // Note: The first record is 'alacritty', which is a loaded icon
        bad_slot_bytes[index_start + 12..index_start + 16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(IconCacheReader::from_bytes(bad_slot_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        // A huge entry count must fail cleanly, rather than trying to read that many records
        let mut huge_count_bytes = make_test_file_bytes();
        huge_count_bytes[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(IconCacheReader::from_bytes(huge_count_bytes, KEY_STR, BYTES_PER_ICON).is_none());
    }

    #[test]
    fn files_are_written_and_read_back() {
        let dir_path = std::env::temp_dir().join(format!("loip_icon_cache_test_{}", std::process::id()));
        let file_path = dir_path.join("nested").join("icons.bin");

        let file_bytes = make_test_file_bytes();
        write_file_atomic(&file_path, &file_bytes).unwrap();
        // Writing again replaces the file
        write_file_atomic(&file_path, &file_bytes).unwrap();
        let reader = IconCacheReader::open(&file_path, KEY_STR, BYTES_PER_ICON).unwrap();
        assert_eq!(reader.get_entry_count(), 3);
        assert!(!file_path.with_extension("tmp").exists());

        assert!(IconCacheReader::open(&dir_path.join("missing.bin"), KEY_STR, BYTES_PER_ICON).is_none());
        let _ = std::fs::remove_dir_all(&dir_path);
    }
}
