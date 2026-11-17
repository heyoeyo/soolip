//! A file holding the parsed app entries, so that later launches can skip finding and parsing every `.desktop` file.
//!
//! Whether a file is still good is decided by its 'key': text built from everything that decides what the entries
//! contain, including when each application directory was last changed. The file is only used if the key built at
//! start-up matches the one it was saved with exactly. Anything damaged is treated as 'no cache'.
//!
//! Layout (all numbers little-endian, see `binary_io` for the string encoding):
//! - Header: magic, format version (u32), entry count (u32), key (string)
//! - Entries, in the order given (which is the list's sorted order). Each is the strings: name, lowercase name,
//!   lowercase generic name, type indicator (optional), id, exec, comment (optional), icon name (optional), followed by
//!   one byte for 'needs terminal' (0 or 1)

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::imports;
use imports::caching::binary_io::{
    ByteReader, get_cache_file_path, remove_file_if_exists, write_file_atomic, write_opt_str, write_str, write_u32,
};
use imports::config::appsearch as appconf;
use imports::display_modes::appsearch::app_list::{AppDetails, AppEntry, ParsedEntry};

const MAGIC: [u8; 5] = *b"APPS\0";
const FORMAT_VERSION: u32 = 1; // Increase whenever the layout of the file changes
const PARSER_VERSION: u32 = 1; // Increase whenever `parse_desktop_entry` changes what it produces from a file
const MIN_ENTRY_LEN: usize = 8 * 4 + 1; // Eight strings (each at least a 4 byte length) and the 'needs terminal' byte

/// Where the app entry cache is stored (None if there's no cache directory to put it in)
pub fn get_entry_cache_path() -> Option<PathBuf> {
    get_cache_file_path(appconf::ENTRY_CACHE_FILE_NAME)
}

/// Removes the app entry cache file. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_entry_cache_file() -> io::Result<bool> {
    match get_entry_cache_path() {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// Builds the text that a saved file's key has to match for the file to be used. Anything that changes which
/// entries are found, or what's in them, has to be in here.
/// Note: A directory's modified time changes when files are added, removed or replaced in it (but not when a file in
/// it is edited in place). A directory that doesn't exist is included too, so that it appearing counts as a change.
pub fn build_cache_key(has_terminal: bool, app_dirs: &[PathBuf]) -> String {
    let dir_strs: Vec<String> = app_dirs
        .iter()
        .map(|dir_path| format!("{}@{}", dir_path.display(), describe_modified_time(dir_path)))
        .collect();
    format!(
        "parser={PARSER_VERSION};terminal={has_terminal};comment_chars={};dirs={}",
        appconf::MAX_COMMENT_CHARS,
        dir_strs.join("|")
    )
}

/// The directory's last-modified time as text (seconds and nanoseconds), or 'absent' if it can't be checked
fn describe_modified_time(dir_path: &Path) -> String {
    match fs::metadata(dir_path) {
        Ok(metadata) => format!("{}.{:09}", metadata.mtime(), metadata.mtime_nsec()),
        Err(_) => "absent".to_string(),
    }
}

/// Reads the entries saved in the file at `file_path`. Returns None if it can't be read or isn't usable (see
/// `parse_entries`)
pub fn read_entries(file_path: &Path, key_str: &str) -> Option<Vec<ParsedEntry>> {
    parse_entries(&fs::read(file_path).ok()?, key_str)
}

/// Saves the entries (in the order given) to the file at `file_path`, along with the key they were found with
pub fn write_entries(file_path: &Path, key_str: &str, entries: &[ParsedEntry]) -> io::Result<()> {
    write_file_atomic(file_path, &serialize_entries(key_str, entries))
}

/// Gets the entries from a file's contents. Returns None if the file isn't usable: it was saved with a different
/// key (or format version), or anything in it is damaged or cut off
fn parse_entries(file_bytes: &[u8], key_str: &str) -> Option<Vec<ParsedEntry>> {
    let mut reader = ByteReader::new(file_bytes);
    if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
        return None;
    }
    let entry_count = reader.read_u32()? as usize;
    if reader.read_str()? != key_str {
        return None;
    }

    // Note: The capacity is limited by what the file could actually hold, so a damaged count can't cause a huge
    // allocation. Entries that really are missing will make the loop below fail
    let mut entries = Vec::with_capacity(entry_count.min(reader.get_remaining_len() / MIN_ENTRY_LEN));
    for _ in 0..entry_count {
        entries.push(read_entry(&mut reader)?);
    }
    // Anything left over means the file isn't what we think it is
    if reader.get_remaining_len() != 0 {
        return None;
    }
    Some(entries)
}

fn read_entry(reader: &mut ByteReader<'_>) -> Option<ParsedEntry> {
    let name = reader.read_str()?.to_string();
    let name_lower = reader.read_str()?.to_string();
    let generic_name_lower = reader.read_str()?.to_string();
    let type_indicator = reader.read_opt_str()?.map(str::to_string);
    let id = reader.read_str()?.to_string();
    let exec = reader.read_str()?.to_string();
    let comment = reader.read_opt_str()?.map(str::to_string);
    let icon_name = reader.read_opt_str()?.map(str::to_string);
    let needs_terminal = match reader.read_u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    Some(ParsedEntry {
        entry: AppEntry { name, name_lower, generic_name_lower, type_indicator },
        details: AppDetails { id, exec, needs_terminal, comment },
        icon_name,
    })
}

/// Builds the contents of a cache file, holding the key and the entries (in the order given)
fn serialize_entries(key_str: &str, entries: &[ParsedEntry]) -> Vec<u8> {
    let mut file_bytes = Vec::with_capacity(entries.len() * 256 + key_str.len() + 64);
    file_bytes.extend_from_slice(&MAGIC);
    write_u32(&mut file_bytes, FORMAT_VERSION);
    write_u32(&mut file_bytes, entries.len() as u32);
    write_str(&mut file_bytes, key_str);
    for parsed in entries {
        write_str(&mut file_bytes, &parsed.entry.name);
        write_str(&mut file_bytes, &parsed.entry.name_lower);
        write_str(&mut file_bytes, &parsed.entry.generic_name_lower);
        write_opt_str(&mut file_bytes, parsed.entry.type_indicator.as_deref());
        write_str(&mut file_bytes, &parsed.details.id);
        write_str(&mut file_bytes, &parsed.details.exec);
        write_opt_str(&mut file_bytes, parsed.details.comment.as_deref());
        write_opt_str(&mut file_bytes, parsed.icon_name.as_deref());
        file_bytes.push(parsed.details.needs_terminal as u8);
    }
    file_bytes
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{FORMAT_VERSION, MAGIC, build_cache_key, parse_entries, serialize_entries};
    use crate::imports::display_modes::appsearch::app_list::{AppDetails, AppEntry, ParsedEntry};

    const KEY_STR: &str = "parser=1;terminal=true;dirs=/a@1.0";

    fn make_entry(name: &str, is_full: bool) -> ParsedEntry {
        ParsedEntry {
            entry: AppEntry {
                name: name.to_string(),
                name_lower: format!("{} terminal", name.to_lowercase()),
                generic_name_lower: if is_full {
                    "web browser".to_string()
                } else {
                    String::new()
                },
                type_indicator: is_full.then(|| "T".to_string()),
            },
            details: AppDetails {
                id: format!("org.example.{name}"),
                exec: format!("{name} --flag"),
                needs_terminal: is_full,
                comment: is_full.then(|| "Does a thing, with ünicode".to_string()),
            },
            icon_name: is_full.then(|| format!("{name}-icon")),
        }
    }

    fn make_test_entries() -> Vec<ParsedEntry> {
        vec![
            make_entry("Alpha", true),
            make_entry("Beta", false),
            make_entry("Gamma", true),
        ]
    }

    #[test]
    fn entries_round_trip_in_order() {
        let entries = make_test_entries();
        let file_bytes = serialize_entries(KEY_STR, &entries);
        let parsed = parse_entries(&file_bytes, KEY_STR).unwrap();
        assert_eq!(parsed, entries);
    }

    #[test]
    fn empty_lists_and_empty_strings_round_trip() {
        let file_bytes = serialize_entries(KEY_STR, &[]);
        assert_eq!(parse_entries(&file_bytes, KEY_STR).unwrap(), []);

        // An empty string and a missing string are different things, and have to stay that way
        let mut entry = make_entry("Delta", false);
        entry.details.comment = Some(String::new());
        entry.icon_name = None;
        let file_bytes = serialize_entries(KEY_STR, std::slice::from_ref(&entry));
        let parsed = parse_entries(&file_bytes, KEY_STR).unwrap();
        assert_eq!(parsed[0].details.comment, Some(String::new()));
        assert_eq!(parsed[0].icon_name, None);
    }

    #[test]
    fn a_file_with_a_different_key_is_not_used() {
        let file_bytes = serialize_entries(KEY_STR, &make_test_entries());
        assert!(parse_entries(&file_bytes, "parser=1;terminal=false;dirs=/a@1.0").is_none());
        assert!(parse_entries(&file_bytes, "parser=1;terminal=true;dirs=/a@1.1").is_none());
        assert!(parse_entries(&file_bytes, "").is_none());
    }

    #[test]
    fn wrong_magic_or_version_is_not_used() {
        let mut bad_magic_bytes = serialize_entries(KEY_STR, &make_test_entries());
        bad_magic_bytes[0] = b'X';
        assert!(parse_entries(&bad_magic_bytes, KEY_STR).is_none());

        let mut bad_version_bytes = serialize_entries(KEY_STR, &make_test_entries());
        bad_version_bytes[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
        assert!(parse_entries(&bad_version_bytes, KEY_STR).is_none());
    }

    #[test]
    fn truncated_files_and_extra_bytes_are_not_used() {
        let file_bytes = serialize_entries(KEY_STR, &make_test_entries());
        for len in 0..file_bytes.len() {
            assert!(
                parse_entries(&file_bytes[..len], KEY_STR).is_none(),
                "a file cut to {len} bytes was accepted"
            );
        }

        let mut extra_bytes = file_bytes.clone();
        extra_bytes.push(0);
        assert!(parse_entries(&extra_bytes, KEY_STR).is_none());
    }

    #[test]
    fn damaged_counts_and_flags_are_not_used() {
        // An entry count that's far too big for the file mustn't be trusted (or allocated for)
        let mut huge_count_bytes = serialize_entries(KEY_STR, &make_test_entries());
        huge_count_bytes[MAGIC.len() + 4..MAGIC.len() + 8].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
        assert!(parse_entries(&huge_count_bytes, KEY_STR).is_none());

        // A count that's too small leaves entries over
        let mut small_count_bytes = serialize_entries(KEY_STR, &make_test_entries());
        small_count_bytes[MAGIC.len() + 4..MAGIC.len() + 8].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_entries(&small_count_bytes, KEY_STR).is_none());

        // The 'needs terminal' flag is the very last byte, and can only be 0 or 1
        let mut bad_flag_bytes = serialize_entries(KEY_STR, &make_test_entries());
        *bad_flag_bytes.last_mut().unwrap() = 2;
        assert!(parse_entries(&bad_flag_bytes, KEY_STR).is_none());
    }

    #[test]
    fn the_key_depends_on_the_settings_and_marks_missing_directories() {
        let missing_dirs = [PathBuf::from("/definitely/not/a/real/dir")];
        let key_with_terminal = build_cache_key(true, &missing_dirs);
        assert_ne!(key_with_terminal, build_cache_key(false, &missing_dirs));
        assert!(key_with_terminal.contains("/definitely/not/a/real/dir@absent"));
        assert_ne!(key_with_terminal, build_cache_key(true, &[]));

        // A directory that exists is described by its modified time instead
        let real_dir_key = build_cache_key(true, &[std::env::temp_dir()]);
        assert!(!real_dir_key.contains("@absent"));
    }
}
