//! One file holding the parsed app entries and, for each app, its (already loaded) icon pixels. Later launches can then
//! skip finding and parsing every `.desktop` file, and skip finding, decoding and scaling every icon.
//!
//! The icon pixels have a fixed place: the icon of the app at position `i` of the entries always lives at slot `i`.
//! The whole file (including every slot) is made at the start, but its pixel region is a 'hole' until icons are saved,
//! so it takes little disk space. Icons are saved by writing their slot in place, which means the file is not replaced
//! when only icons change. Whether a file is still good is decided by its 'key': one text made of everything that
//! decides what the entries and icons would be (see `build_app_key`). The file is only used if the key built at
//! start-up matches the saved one exactly, so any change (e.g. a new app) just starts a fresh file.
//!
//! Layout (all numbers little-endian):
//! - Header (`HEADER_LEN` bytes): magic, format version (u32), bytes per icon (u32), entry count (u32), key length
//!   (u32), app section length (u32), then the text length in bytes (u32) of each string column
//! - Key: the text described above
//! - Slot states: one byte per entry (`STATE_NOT_LOADED`, `STATE_LOADED` or `STATE_MISSING`)
//! - Apps: the app data as columns (see `AppDataColumns`). First each string column in turn: its offsets (entry count +
//!   1 u32s, starting at 0) then its text. After those, one byte per entry for the runtime type. A missing comment or
//!   icon name is an empty string
//! - Pixels: `bytes per icon` for each entry, in entry order (the pixels of slots that aren't loaded are zeros)
//!
//! The columns are stored the way they are in memory, so loading them is a few bulk copies (plus checking them)
//! instead of making a string for every field of every app.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use memmap2::Mmap;

use crate::imports;
use imports::caching::binary_io::{ByteReader, get_cache_file_path, remove_file_if_exists, write_u32};
use imports::config::appsearch as appconf;
use imports::display_modes::appsearch::app_data_columns::{AppDataColumns, NUM_STRING_COLUMNS};
use imports::display_modes::appsearch::app_list::AppRuntimeType;
use imports::packed_string::PackedString;

const MAGIC: [u8; 5] = *b"LOIP\n";
const FORMAT_VERSION: u32 = 5; // Increase whenever the layout of the file changes
const PARSER_VERSION: u32 = 2; // Increase whenever `parse_desktop_entry` changes what it produces from a file
const HEADER_LEN: usize = MAGIC.len() + (5 + NUM_STRING_COLUMNS) * size_of::<u32>();
const STATE_NOT_LOADED: u8 = 0;
const STATE_LOADED: u8 = 1;
const STATE_MISSING: u8 = 2;

/// Where the app cache is stored (None if there's no cache directory to put it in)
pub fn get_app_cache_path() -> Option<PathBuf> {
    get_cache_file_path(appconf::APP_CACHE_FILE_NAME)
}

/// Removes the app cache file. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_app_cache_file() -> io::Result<bool> {
    match get_app_cache_path() {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// Builds the part of the key that comes from the apps: anything that changes which entries are found, or what's in
/// them, has to be in here.
/// Note: A directory's modified time changes when files are added, removed or replaced in it (but not when a file in
/// it is edited in place). A directory that doesn't exist is included too, so that it appearing counts as a change.
pub fn build_app_key(has_terminal: bool, app_dirs: &[PathBuf]) -> String {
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

/// What the file knows about one app's icon
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    NotLoaded, // Nothing saved yet
    Loaded,    // The slot holds the icon's pixels
    Missing,   // The icon was looked for but couldn't be found (or used)
}

impl SlotState {
    fn from_byte(state_byte: u8) -> Option<Self> {
        match state_byte {
            STATE_NOT_LOADED => Some(Self::NotLoaded),
            STATE_LOADED => Some(Self::Loaded),
            STATE_MISSING => Some(Self::Missing),
            _ => None,
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::NotLoaded => STATE_NOT_LOADED,
            Self::Loaded => STATE_LOADED,
            Self::Missing => STATE_MISSING,
        }
    }
}

/// The icon slots of an app cache file: reads what was saved by earlier runs, and saves new icons in place.
/// Note: The file is memory-mapped, so reads borrow from it directly, and slots saved with `save_slot` show up in
/// later reads too (the caller doesn't need them though, since it already has the pixels it just loaded)
pub struct IconSlots {
    file_bytes: Mmap,
    file: File,
    bytes_per_icon: usize,
    num_icons: usize,
    state_byte_offset: usize, // Offset into cache file, where icon load state storage begins
    pixel_byte_offset: usize, // Offset into cache file, where icon pixel data storage begins
}

impl IconSlots {
    fn new(file_bytes: Mmap, file: File, bytes_per_icon: usize, layout: SlotLayout) -> Self {
        Self {
            file_bytes,
            file,
            bytes_per_icon,
            num_icons: layout.num_icons,
            state_byte_offset: layout.state_byte_offset,
            pixel_byte_offset: layout.pixel_byte_offset,
        }
    }

    pub fn get_num_icons(&self) -> usize {
        self.num_icons
    }

    /// What was saved for the icon at `slot` (`NotLoaded` for a slot that doesn't exist)
    pub fn get_state(&self, slot: usize) -> SlotState {
        if slot >= self.num_icons {
            return SlotState::NotLoaded;
        }
        // Note: Every state byte was checked when the file was opened
        self.file_bytes
            .get(self.state_byte_offset + slot)
            .and_then(|&state_byte| SlotState::from_byte(state_byte))
            .unwrap_or(SlotState::NotLoaded)
    }

    /// The pixels saved for the icon at `slot`, borrowed straight from the file's bytes. None unless it's `Loaded`
    pub fn get_pixels(&self, slot: usize) -> Option<&[u8]> {
        if self.get_state(slot) != SlotState::Loaded {
            return None;
        }
        let start = self.pixel_byte_offset + slot * self.bytes_per_icon;
        self.file_bytes.get(start..start + self.bytes_per_icon)
    }

    /// Saves the icon at `slot` into the file: its pixels (or `None` to record that it's missing). The pixels are
    /// written before the state, so a slot that was only partly written still reads as not loaded.
    pub fn save_slot(&self, slot: usize, pixels: Option<&[u8]>) -> io::Result<()> {
        if slot >= self.num_icons || pixels.is_some_and(|pixels| pixels.len() != self.bytes_per_icon) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "bad icon slot or pixel length",
            ));
        }
        let state = match pixels {
            Some(pixels) => {
                self.file
                    .write_all_at(pixels, (self.pixel_byte_offset + slot * self.bytes_per_icon) as u64)?;
                SlotState::Loaded
            }
            None => SlotState::Missing,
        };
        self.file
            .write_all_at(&[state.to_byte()], (self.state_byte_offset + slot) as u64)
    }
}

/// What a usable cache file gives back
pub struct OpenedAppCache {
    pub columns: AppDataColumns, // In list order
    pub icon_slots: IconSlots,   // Slot `i` is for app `i` of `columns`
}

/// Reads the app cache at `file_path`. Returns None if it can't be read or isn't usable (see `parse_file_bytes`)
pub fn open_app_cache(file_path: &Path, key_str: &str, bytes_per_icon: usize) -> Option<OpenedAppCache> {
    let file = File::options().read(true).write(true).open(file_path).ok()?;
    let file_bytes = map_file(&file).ok()?;

    let (columns, layout) = parse_file_bytes(&file_bytes, key_str, bytes_per_icon)?;
    let icon_slots = IconSlots::new(file_bytes, file, bytes_per_icon, layout);
    Some(OpenedAppCache { columns, icon_slots })
}

/// Writes a new app cache file at `file_path` holding `columns`, with every icon slot not loaded yet, and returns
/// its slots (ready for `save_slot`). The new file replaces any old one in one step, so a reader never sees half a
/// file.
pub fn create_app_cache(
    file_path: &Path,
    key_str: &str,
    bytes_per_icon: usize,
    columns: &AppDataColumns,
) -> io::Result<IconSlots> {
    let (head_bytes, layout) = build_head_bytes(key_str, bytes_per_icon, columns);
    let total_len = layout.pixel_byte_offset + columns.get_len() * bytes_per_icon;
    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }

    // Note: Only the head is written. Making the file longer leaves the pixel region as a hole (reads as zeros)
    let temp_path = file_path.with_extension("tmp");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temp_path)?;
    file.write_all_at(&head_bytes, 0)?;
    file.set_len(total_len as u64)?;
    fs::rename(&temp_path, file_path)?;

    let file_bytes = map_file(&file)?;
    Ok(IconSlots::new(file_bytes, file, bytes_per_icon, layout))
}

/// Maps the whole file into memory (read-only), so its bytes can be used without copying them first. Pages are only
/// loaded from the file as they're touched.
fn map_file(file: &File) -> io::Result<Mmap> {
    // Safety: A mapping is only a problem if the file gets shorter while it's mapped (touching the missing part would
    // crash the process). We never shorten the file, and replacing or removing it (as we do) leaves existing mappings
    // alone, so only something else editing the file in place could cause that
    unsafe { Mmap::map(file) }
}

/// Where the slot sections of a file are, worked out from its header
struct SlotLayout {
    num_icons: usize,
    state_byte_offset: usize,
    pixel_byte_offset: usize,
}

impl SlotLayout {
    fn new(key_len: usize, entry_count: usize, apps_len: usize) -> Option<Self> {
        let states_start = HEADER_LEN.checked_add(key_len)?;
        let pixels_start = states_start.checked_add(entry_count)?.checked_add(apps_len)?;
        Some(Self {
            num_icons: entry_count,
            state_byte_offset: states_start,
            pixel_byte_offset: pixels_start,
        })
    }
}

/// Builds everything in a new file except the pixels: the header, key, slot states (all not loaded) and apps
fn build_head_bytes(key_str: &str, bytes_per_icon: usize, columns: &AppDataColumns) -> (Vec<u8>, SlotLayout) {
    let num_apps = columns.get_len();
    let string_columns = columns.get_string_columns();

    // Apps: each string column, then the runtime types
    let apps_len: usize = string_columns
        .iter()
        .map(|column| (column.get_num_strings() + 1) * size_of::<u32>() + column.get_num_string_bytes())
        .sum::<usize>()
        + num_apps;
    let mut apps_bytes = Vec::with_capacity(apps_len);
    for column in string_columns {
        write_column(&mut apps_bytes, column);
    }
    apps_bytes.extend(
        columns
            .get_runtime_types()
            .iter()
            .map(|runtime_type| runtime_type.to_u8()),
    );

    let mut head_bytes = Vec::with_capacity(HEADER_LEN + key_str.len() + num_apps + apps_bytes.len());
    let header = Header {
        bytes_per_icon,
        entry_count: num_apps,
        key_len: key_str.len(),
        apps_len: apps_bytes.len(),
        text_lens: std::array::from_fn(|i| string_columns[i].get_num_string_bytes()),
    };
    header.write(&mut head_bytes);
    head_bytes.extend_from_slice(key_str.as_bytes());
    head_bytes.resize(head_bytes.len() + num_apps, STATE_NOT_LOADED);
    head_bytes.extend_from_slice(&apps_bytes);

    let layout = SlotLayout::new(key_str.len(), num_apps, apps_bytes.len())
        .expect("a file that's held in memory can't have sections too big for usize");
    (head_bytes, layout)
}

/// The fixed-size start of a file (see the layout in the module docs). The key itself comes right after it
/// Note: `write` and `read` are the only places that know the order of the fields
struct Header {
    bytes_per_icon: usize,
    entry_count: usize,
    key_len: usize,
    apps_len: usize,                        // Length of the whole app section
    text_lens: [usize; NUM_STRING_COLUMNS], // Text length in bytes of each string column
}

impl Header {
    fn write(&self, out_bytes: &mut Vec<u8>) {
        out_bytes.extend_from_slice(&MAGIC);
        write_u32(out_bytes, FORMAT_VERSION);
        write_u32(out_bytes, self.bytes_per_icon as u32);
        write_u32(out_bytes, self.entry_count as u32);
        write_u32(out_bytes, self.key_len as u32);
        write_u32(out_bytes, self.apps_len as u32);
        for &text_len in &self.text_lens {
            write_u32(out_bytes, text_len as u32);
        }
    }

    /// Returns None if the header is cut off or has the wrong magic or format version
    fn read(reader: &mut ByteReader<'_>) -> Option<Self> {
        if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
            return None;
        }
        let bytes_per_icon = reader.read_u32()? as usize;
        let entry_count = reader.read_u32()? as usize;
        let key_len = reader.read_u32()? as usize;
        let apps_len = reader.read_u32()? as usize;
        let mut text_lens = [0usize; NUM_STRING_COLUMNS];
        for text_len in &mut text_lens {
            *text_len = reader.read_u32()? as usize;
        }
        Some(Self { bytes_per_icon, entry_count, key_len, apps_len, text_lens })
    }
}

/// Reads the app section, which has to be used up exactly. Returns None if it's damaged or cut off
/// Note: Every read is checked against the bytes that are really in the section *before* anything is allocated,
/// so a damaged count or length can't cause a huge allocation
fn read_apps(apps_bytes: &[u8], header: &Header) -> Option<AppDataColumns> {
    let mut apps_reader = ByteReader::new(apps_bytes);
    let string_columns: Vec<PackedString> = header
        .text_lens
        .iter()
        .map(|&text_len| read_column(&mut apps_reader, header.entry_count, text_len))
        .collect::<Option<_>>()?;
    let runtime_types: Vec<AppRuntimeType> = apps_reader
        .read_bytes(header.entry_count)?
        .iter()
        .map(|&type_byte| AppRuntimeType::from_u8(type_byte))
        .collect::<Option<_>>()?;
    if apps_reader.get_remaining_len() != 0 {
        return None;
    }
    AppDataColumns::from_columns(string_columns.try_into().ok()?, runtime_types)
}

/// Gets the app data and slot layout from a file's contents. Returns None if the file isn't usable: it was saved with
/// a different key, format version or icon size, or anything in it is damaged or cut off
fn parse_file_bytes(file_bytes: &[u8], key_str: &str, bytes_per_icon: usize) -> Option<(AppDataColumns, SlotLayout)> {
    let mut reader = ByteReader::new(file_bytes);
    let header = Header::read(&mut reader)?;
    if header.bytes_per_icon != bytes_per_icon || bytes_per_icon == 0 {
        return None;
    }
    if reader.read_bytes(header.key_len)? != key_str.as_bytes() {
        return None;
    }
    let layout = SlotLayout::new(header.key_len, header.entry_count, header.apps_len)?;

    // Slot states: every one has to be a known value
    let state_bytes = reader.read_bytes(header.entry_count)?;
    if state_bytes
        .iter()
        .any(|&state_byte| SlotState::from_byte(state_byte).is_none())
    {
        return None;
    }

    // Apps
    let columns = read_apps(reader.read_bytes(header.apps_len)?, &header)?;

    // Pixels: exactly one slot for each entry, and nothing after them
    if reader.get_remaining_len() != header.entry_count.checked_mul(bytes_per_icon)? {
        return None;
    }
    Some((columns, layout))
}

/// Writes a string column as it is in memory: its offsets (u32s), then its text
fn write_column(out_bytes: &mut Vec<u8>, column: &PackedString) {
    let (offsets, text) = column.get_parts();
    for &offset in offsets {
        write_u32(out_bytes, offset);
    }
    out_bytes.extend_from_slice(text.as_bytes());
}

/// Reads a column written by `write_column`, holding `num_items` strings and `text_len` bytes of text.
/// Returns None if the bytes run out or don't make a valid column
fn read_column(reader: &mut ByteReader<'_>, num_items: usize, text_len: usize) -> Option<PackedString> {
    let offset_bytes = reader.read_bytes(num_items.checked_add(1)?.checked_mul(size_of::<u32>())?)?;
    let offsets: Vec<u32> = offset_bytes
        .chunks_exact(size_of::<u32>())
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    let text = std::str::from_utf8(reader.read_bytes(text_len)?).ok()?.to_string();
    PackedString::from_parts(offsets, text)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        FORMAT_VERSION, HEADER_LEN, MAGIC, SlotState, build_app_key, build_head_bytes, create_app_cache,
        open_app_cache, parse_file_bytes,
    };
    use crate::imports::display_modes::appsearch::app_data_columns::AppDataColumns;
    use crate::imports::display_modes::appsearch::app_list::{AppRuntimeType, ParsedEntry};

    const KEY_STR: &str = "parser=1;terminal=true;dirs=/a@1.0";
    const BYTES_PER_ICON: usize = 4;

    fn make_entry(name: &str, is_full: bool) -> ParsedEntry {
        ParsedEntry {
            display_name: name.to_string(),
            name_lower: name.to_lowercase(),
            generic_name_lower: if is_full {
                "web browser".to_string()
            } else {
                String::new()
            },
            runtime_type: if is_full {
                AppRuntimeType::Terminal
            } else {
                AppRuntimeType::Normal
            },
            id: format!("org.example.{name}"),
            exec: format!("{name} --flag"),
            comment: if is_full {
                "Does a thing, with ünicode".to_string()
            } else {
                String::new()
            },
            icon_name: is_full.then(|| format!("{name}-icon")),
        }
    }

    fn make_test_columns() -> AppDataColumns {
        AppDataColumns::from_parsed(vec![
            make_entry("Alpha", true),
            make_entry("Beta", false),
            make_entry("Gamma", true),
        ])
    }

    /// Everything the columns hold for each app, as text (so two sets of columns can be compared)
    fn summarize(columns: &AppDataColumns) -> Vec<String> {
        (0..columns.get_len())
            .map(|i| {
                format!(
                    "{:?} {:?} {} {}",
                    columns.get_row(i),
                    columns.get_details(i),
                    columns.get_name_lower(i),
                    columns.get_generic_name_lower(i)
                )
            })
            .collect()
    }

    /// What a freshly made file contains: the head, then a (zeroed) slot for every entry
    fn make_test_file_bytes(columns: &AppDataColumns) -> Vec<u8> {
        let (mut file_bytes, _) = build_head_bytes(KEY_STR, BYTES_PER_ICON, columns);
        file_bytes.resize(file_bytes.len() + columns.get_len() * BYTES_PER_ICON, 0);
        file_bytes
    }

    #[test]
    fn entries_round_trip_in_order() {
        let columns = make_test_columns();
        let file_bytes = make_test_file_bytes(&columns);
        let (parsed, layout) = parse_file_bytes(&file_bytes, KEY_STR, BYTES_PER_ICON).unwrap();
        assert_eq!(summarize(&parsed), summarize(&columns));
        assert_eq!(parsed.get_icon_name(0), Some("Alpha-icon"));
        assert_eq!(parsed.get_icon_name(1), None);
        assert_eq!(layout.num_icons, 3);
        assert_eq!(layout.state_byte_offset, HEADER_LEN + KEY_STR.len());
        assert_eq!(file_bytes.len() - layout.pixel_byte_offset, 3 * BYTES_PER_ICON);
    }

    #[test]
    fn empty_lists_and_empty_strings_round_trip() {
        let file_bytes = make_test_file_bytes(&AppDataColumns::from_parsed(vec![]));
        assert_eq!(
            parse_file_bytes(&file_bytes, KEY_STR, BYTES_PER_ICON)
                .unwrap()
                .0
                .get_len(),
            0
        );

        // Apps without a comment or icon hold empty text
        let columns = AppDataColumns::from_parsed(vec![make_entry("Delta", false), make_entry("Epsilon", false)]);
        let file_bytes = make_test_file_bytes(&columns);
        let parsed = parse_file_bytes(&file_bytes, KEY_STR, BYTES_PER_ICON).unwrap().0;
        assert_eq!(parsed.get_details(0).comment, "");
        assert_eq!(parsed.get_icon_name(1), None);
        assert_eq!(summarize(&parsed), summarize(&columns));
    }

    #[test]
    fn a_file_for_different_settings_is_not_used() {
        let file_bytes = make_test_file_bytes(&make_test_columns());
        assert!(parse_file_bytes(&file_bytes, "parser=1;terminal=false;dirs=/a@1.0", BYTES_PER_ICON).is_none());
        assert!(parse_file_bytes(&file_bytes, "parser=1;terminal=true;dirs=/a@1.1", BYTES_PER_ICON).is_none());
        assert!(parse_file_bytes(&file_bytes, "", BYTES_PER_ICON).is_none());
        assert!(parse_file_bytes(&file_bytes, KEY_STR, BYTES_PER_ICON * 2).is_none());
        assert!(parse_file_bytes(&file_bytes, KEY_STR, 0).is_none());
    }

    #[test]
    fn wrong_magic_or_version_is_not_used() {
        let mut bad_magic_bytes = make_test_file_bytes(&make_test_columns());
        bad_magic_bytes[0] = b'X';
        assert!(parse_file_bytes(&bad_magic_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        let mut bad_version_bytes = make_test_file_bytes(&make_test_columns());
        bad_version_bytes[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
        assert!(parse_file_bytes(&bad_version_bytes, KEY_STR, BYTES_PER_ICON).is_none());
    }

    #[test]
    fn truncated_files_and_extra_bytes_are_not_used() {
        let file_bytes = make_test_file_bytes(&make_test_columns());
        for len in 0..file_bytes.len() {
            assert!(
                parse_file_bytes(&file_bytes[..len], KEY_STR, BYTES_PER_ICON).is_none(),
                "a file cut to {len} bytes was accepted"
            );
        }

        let mut extra_bytes = file_bytes.clone();
        extra_bytes.push(0);
        assert!(parse_file_bytes(&extra_bytes, KEY_STR, BYTES_PER_ICON).is_none());
    }

    #[test]
    fn damaged_counts_and_states_are_not_used() {
        // An entry count that's far too big for the file mustn't be trusted (or allocated for)
        // Note: The entry count is the 4th header number, right after the magic, version and bytes per icon
        const COUNT_POS: usize = MAGIC.len() + 3 * 4;
        let mut huge_count_bytes = make_test_file_bytes(&make_test_columns());
        huge_count_bytes[COUNT_POS..COUNT_POS + 4].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
        assert!(parse_file_bytes(&huge_count_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        // A count that's too small leaves bytes over
        let mut small_count_bytes = make_test_file_bytes(&make_test_columns());
        small_count_bytes[COUNT_POS..COUNT_POS + 4].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_file_bytes(&small_count_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        // A slot state has to be one of the known values
        let mut bad_state_bytes = make_test_file_bytes(&make_test_columns());
        bad_state_bytes[HEADER_LEN + KEY_STR.len()] = 3;
        assert!(parse_file_bytes(&bad_state_bytes, KEY_STR, BYTES_PER_ICON).is_none());
    }

    #[test]
    fn damaged_columns_are_not_used() {
        let file_bytes = make_test_file_bytes(&make_test_columns());
        let (_, layout) = parse_file_bytes(&file_bytes, KEY_STR, BYTES_PER_ICON).unwrap();
        let apps_start = layout.state_byte_offset + layout.num_icons;
        let text_len_pos = MAGIC.len() + 5 * 4; // The first string column's text length, in the header

        // A text length that doesn't match the column's offsets (or the rest of the section)
        for new_len in [0u32, 1, 9999] {
            let mut bad_len_bytes = file_bytes.clone();
            bad_len_bytes[text_len_pos..text_len_pos + 4].copy_from_slice(&new_len.to_le_bytes());
            assert!(parse_file_bytes(&bad_len_bytes, KEY_STR, BYTES_PER_ICON).is_none());
        }

        // Offsets have to start at 0
        let mut bad_offset_bytes = file_bytes.clone();
        bad_offset_bytes[apps_start] = 1;
        assert!(parse_file_bytes(&bad_offset_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        // The runtime types (the last bytes of the apps section) have to be known values
        let mut bad_type_bytes = file_bytes.clone();
        bad_type_bytes[layout.pixel_byte_offset - 1] = 99;
        assert!(parse_file_bytes(&bad_type_bytes, KEY_STR, BYTES_PER_ICON).is_none());

        // Text that isn't valid utf8 (the first byte of the first column's text)
        let mut bad_text_bytes = file_bytes.clone();
        bad_text_bytes[apps_start + (layout.num_icons + 1) * 4] = 0xff;
        assert!(parse_file_bytes(&bad_text_bytes, KEY_STR, BYTES_PER_ICON).is_none());
    }

    #[test]
    fn the_key_depends_on_the_settings_and_marks_missing_directories() {
        let missing_dirs = [PathBuf::from("/definitely/not/a/real/dir")];
        let key_with_terminal = build_app_key(true, &missing_dirs);
        assert_ne!(key_with_terminal, build_app_key(false, &missing_dirs));
        assert!(key_with_terminal.contains("/definitely/not/a/real/dir@absent"));
        assert_ne!(key_with_terminal, build_app_key(true, &[]));

        // A directory that exists is described by its modified time instead
        let real_dir_key = build_app_key(true, &[std::env::temp_dir()]);
        assert!(!real_dir_key.contains("@absent"));
    }

    #[test]
    fn saved_icons_are_found_when_the_file_is_opened_again() {
        let dir_path = std::env::temp_dir().join(format!("loip_app_cache_test_{}", std::process::id()));
        let file_path = dir_path.join("nested").join("apps.bin");
        let columns = make_test_columns();

        // A new file has every slot empty
        let slots = create_app_cache(&file_path, KEY_STR, BYTES_PER_ICON, &columns).unwrap();
        assert!(!file_path.with_extension("tmp").exists());
        assert_eq!(slots.get_num_icons(), 3);
        assert_eq!(slots.get_state(0), SlotState::NotLoaded);
        assert_eq!(slots.get_pixels(0), None);

        // Saving works for pixels and for 'missing', and bad requests are refused
        slots.save_slot(2, Some(&[9, 8, 7, 6])).unwrap();
        slots.save_slot(0, None).unwrap();
        assert!(slots.save_slot(3, None).is_err());
        assert!(slots.save_slot(1, Some(&[1, 2])).is_err());

        let opened = open_app_cache(&file_path, KEY_STR, BYTES_PER_ICON).unwrap();
        assert_eq!(summarize(&opened.columns), summarize(&columns));
        let slots = opened.icon_slots;
        assert_eq!(slots.get_state(0), SlotState::Missing);
        assert_eq!(slots.get_state(1), SlotState::NotLoaded);
        assert_eq!(slots.get_state(2), SlotState::Loaded);
        assert_eq!(slots.get_pixels(2), Some(&[9, 8, 7, 6][..]));
        assert_eq!(slots.get_pixels(0), None);
        assert_eq!(slots.get_state(99), SlotState::NotLoaded);

        assert!(open_app_cache(&file_path, "another key", BYTES_PER_ICON).is_none());
        assert!(open_app_cache(&dir_path.join("missing.bin"), KEY_STR, BYTES_PER_ICON).is_none());
        let _ = std::fs::remove_dir_all(&dir_path);
    }
}
