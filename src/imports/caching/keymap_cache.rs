//! A saved lookup table for the compositor's keyboard layout, so later launches can skip compiling the keymap with
//! kbvm (see `KeymapTable`). The table holds everything `keyboard.rs` needs per key press: the keysym, and whether the
//! key repeats. (The typed text isn't stored, `keyboard.rs` gets it from the keysym.)
//!
//! The file is for one keymap only, identified by its 'fingerprint' (the length and a hash of a sample of the keymap
//! text that the compositor sends us). A file saved for a different keymap isn't used, and gets replaced when we save.
//! Note that the fingerprint is not a perfect check (it only samples the text, so a small change could be missed), so
//! clearing the caches is the fallback if the wrong keys ever show up.
//!
//! The table only tracks the modifiers that can change what a key types: Shift, Lock (caps), Control, Mod2 (num lock)
//! and Mod5 (AltGr / level 3). Every combination of those is stored for every key and layout group ('combos').
//!
//! Layout (all numbers little-endian):
//! - Header: magic (8 bytes), format version (u32), keymap text length (u32), keymap text hash (u64), first keycode
//!   (u32), keycode count (u32), layout group count (u32), keysym count (u32), row count (u32)
//! - Repeat flags: one bit per keycode (first keycode in the lowest bit of the first byte)
//! - Key rows: one u16 per keycode, which is the index of that key's row
//! - Rows: the entries of every row, back to back. An entry is a u16, the index of its keysym in the keysym list
//! - Keysyms: one u32 per unique keysym
//!
//! A 'row' holds every entry for one key: one entry per layout group and combo, ordered by group then combo. Many
//! keys have identical rows (e.g. all the keycodes that the keymap doesn't use), so each distinct row is only stored
//! once and keys just point at it. In the same way, most entries share a keysym (e.g. most keys type the same thing
//! with or without num lock), so each distinct keysym is only stored once and entries just point at it.
//!
//! Every section starts on a 4-byte boundary (the ones that end early are padded with zeros). That is what lets us
//! map the file into memory (which is page-aligned) and use the sections in place, without copying them out (see
//! `Layout`). The sections are only checked for size when loading, so each lookup has to check that what it finds is
//! valid.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::{self, File};
use std::io;
use std::path::Path;

use memmap2::Mmap;

use crate::imports;
use imports::caching::binary_io::{get_cache_file_path, remove_file_if_exists, write_u32, write_u64};
use imports::config::shared as sconf;
use kbvm::xkb::Context;
use kbvm::xkb::Keymap;
use kbvm::xkb::diagnostic::{Severity, WriteToStderr};
use kbvm::{GroupIndex, Keycode, ModifierMask};

// Note: The file's numbers are used in place, so they have to already be in the machine's byte order
#[cfg(not(target_endian = "little"))]
compile_error!("The keymap cache file is little-endian and is not converted when loaded");

const MAGIC: [u8; 8] = *b"LOIP\n\0\0\0";
const FORMAT_VERSION: u32 = 6; // Increase whenever the layout of the file changes
const HEADER_WORDS: usize = 11; // Header size, in u32s
const MAX_FILE_BYTES: u64 = 1 << 24; // Just to avoid reading in something absurd. The real file is tens of KB

// The 'real' modifiers always sit at fixed bit positions in the masks that the compositor sends us
pub const SHIFT_MASK: u32 = 1 << 0;
pub const LOCK_MASK: u32 = 1 << 1;
pub const CTRL_MASK: u32 = 1 << 2;
pub const ALT_MASK: u32 = 1 << 3; // Mod1
pub const NUM_LOCK_MASK: u32 = 1 << 4; // Mod2
pub const LEVEL3_MASK: u32 = 1 << 7; // Mod5

/// The modifiers that change what a key types (alt is not one of them), in the order that they make up a 'combo'
const COMBO_MASKS: [u32; 5] = [SHIFT_MASK, LOCK_MASK, CTRL_MASK, NUM_LOCK_MASK, LEVEL3_MASK];
const NUM_COMBOS: usize = 1 << COMBO_MASKS.len();

/// Removes the keymap cache file. Returns true if there was a file to remove (not having one isn't an error)
pub fn clear_keymap_cache_file() -> io::Result<bool> {
    match get_cache_file_path(sconf::KEYMAP_CACHE_FILE_NAME) {
        Some(file_path) => remove_file_if_exists(&file_path),
        None => Ok(false),
    }
}

/// Compiles the keymap text that the compositor sends us (without the trailing NUL). Problems are printed to stderr
pub fn compile_keymap(keymap_text: &[u8]) -> Option<Keymap> {
    // Note: The keymap text is self-contained, so we never need include paths or env vars
    let mut context_builder = Context::builder();
    context_builder.enable_default_includes(false);
    context_builder.enable_environment(false);
    // Note: Warnings are off by default, since normal keymaps trigger a lot of them (e.g. for actions kbvm doesn't
    // implement)
    let min_severity = if imports::config::debug::PRINT_KEYMAP_WARNINGS {
        Severity::Warning
    } else {
        Severity::Error
    };
    let diagnostic_handler = (WriteToStderr, min_severity);
    context_builder
        .build()
        .keymap_from_bytes(diagnostic_handler, None, keymap_text)
        .ok()
}

/// Only every Nth 8-byte word of the keymap text goes into the fingerprint's hash (so one in every 128 bytes)
const FINGERPRINT_STRIDE_WORDS: usize = 16;

/// Identifies a keymap by its text: the length and a hash of a sample of its bytes. Used to tell if a saved table is
/// still valid. Note: Keymaps rarely change, so this trades some accuracy for speed. A change that only touches a few
/// bytes could be missed (a changed layout or option list changes far more than that, and the length too). Clearing
/// the caches is the fallback if the wrong keys ever show up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeymapFingerprint {
    text_len: u32,
    text_hash: u64,
}

impl KeymapFingerprint {
    /// Note: The hash reads 8 bytes per step (a multiply-and-xor hash, not a secure one) to keep the cost down.
    /// Samples are spread over the whole text, since the layout specific parts aren't at the start.
    pub fn new(keymap_text: &[u8]) -> Self {
        const MULTIPLIER: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut hash = keymap_text.len() as u64;
        for chunk in keymap_text.chunks_exact(8).step_by(FINGERPRINT_STRIDE_WORDS) {
            let word = u64::from_le_bytes(chunk.try_into().unwrap());
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(MULTIPLIER);
        }

        // Tail bytes that don't fill a whole word (always included, it's at most 7 bytes)
        let mut tail_word = [0u8; 8];
        let tail = keymap_text.chunks_exact(8).remainder();
        tail_word[..tail.len()].copy_from_slice(tail);
        hash = (hash.rotate_left(5) ^ u64::from_le_bytes(tail_word)).wrapping_mul(MULTIPLIER);

        Self { text_len: keymap_text.len() as u32, text_hash: hash }
    }
}

/// The table's contents as separate owned pieces, made by asking kbvm. This is only used to write the file
struct BuiltTable {
    first_keycode: u32,
    num_keycodes: usize,
    num_groups: usize,
    repeat_flags: Vec<u8>,  // One bit per keycode
    key_row_idxs: Vec<u16>, // One per keycode, pointing at a row
    num_rows: usize,
    row_entries: Vec<u16>, // Unique rows back to back, each `num_groups * NUM_COMBOS` long, pointing to keysyms
    keysyms: Vec<u32>,     // Unique keysyms
}

impl BuiltTable {
    /// Asks a compiled keymap about every key (so this is the slow path)
    fn from_keymap(keymap: &Keymap) -> Self {
        // The keycode range and group count come from the keys that the keymap defines
        let mut first_keycode = u32::MAX;
        let mut last_keycode = 0;
        let mut num_groups = 1;
        let mut repeating_keycodes: Vec<u32> = Vec::new();
        for key in keymap.keys() {
            let keycode = key.keycode().to_x11();
            first_keycode = first_keycode.min(keycode);
            last_keycode = last_keycode.max(keycode);
            num_groups = num_groups.max(key.groups().count());
            if key.repeats() {
                repeating_keycodes.push(keycode);
            }
        }
        if first_keycode > last_keycode {
            first_keycode = last_keycode; // No keys at all
        }
        let num_keycodes = (last_keycode - first_keycode + 1) as usize;

        // Which keys repeat
        let mut repeat_flags = vec![0u8; num_keycodes.div_ceil(8)];
        for keycode in repeating_keycodes {
            let key_offset = (keycode - first_keycode) as usize;
            repeat_flags[key_offset / 8] |= 1 << (key_offset % 8);
        }

        // What each key gives, for every group and combo
        let num_entries = num_keycodes * num_groups * NUM_COMBOS;
        let mut entry_keysym_idxs = vec![0u16; num_entries];
        let mut keysyms: Vec<u32> = Vec::new();
        let mut keysym_lookup: HashMap<u32, u16> = HashMap::new(); // Finds keysyms we've already stored
        let lookup_table = keymap.to_builder().build_lookup_table();
        for group_idx in 0..num_groups {
            for combo_idx in 0..NUM_COMBOS {
                let mods = ModifierMask(get_mods_from_combo_idx(combo_idx));
                for key_offset in 0..num_keycodes {
                    let keycode = Keycode::from_x11(first_keycode + key_offset as u32);
                    let entry_idx = (key_offset * num_groups + group_idx) * NUM_COMBOS + combo_idx;

                    // Note: A key that gives several keysyms has no single keysym (it's stored as 'no symbol').
                    // The ctrl fallback (ctrl + a non-latin key giving another layout's latin key) is off, so we
                    // get the key's own keysym
                    let keysym_props: Vec<_> = lookup_table
                        .lookup(GroupIndex(group_idx as u32), mods, keycode)
                        .with_ctrl_fallback(false)
                        .into_iter()
                        .collect();
                    let keysym_raw = match keysym_props.as_slice() {
                        [only_props] => only_props.keysym().0,
                        _ => 0,
                    };
                    entry_keysym_idxs[entry_idx] = match keysym_lookup.entry(keysym_raw) {
                        Entry::Occupied(found) => *found.get(),
                        Entry::Vacant(vacant) => {
                            let keysym_idx = u16::try_from(keysyms.len()).expect("keymap has too many unique keysyms");
                            keysyms.push(keysym_raw);
                            vacant.insert(keysym_idx);
                            keysym_idx
                        }
                    };
                }
            }
        }

        // Keys with the same row as an earlier key share it
        let row_len = num_groups * NUM_COMBOS;
        let mut key_row_idxs: Vec<u16> = Vec::with_capacity(num_keycodes);
        let mut row_entries: Vec<u16> = Vec::new();
        let mut row_lookup: HashMap<&[u16], u16> = HashMap::new(); // Finds rows we've already stored
        for key_row in entry_keysym_idxs.chunks_exact(row_len) {
            let row_idx = *row_lookup.entry(key_row).or_insert_with(|| {
                let new_row_idx = u16::try_from(row_entries.len() / row_len).expect("keymap has too many unique rows");
                row_entries.extend_from_slice(key_row);
                new_row_idx
            });
            key_row_idxs.push(row_idx);
        }

        Self {
            first_keycode,
            num_keycodes,
            num_groups,
            repeat_flags,
            key_row_idxs,
            num_rows: row_entries.len() / row_len,
            row_entries,
            keysyms,
        }
    }
}

/// Where each section of the file starts, counted in u32s from the start of the file. Worked out from the header's
/// counts, so the sizes can be checked against the real file size before anything is used.
struct Layout {
    repeat_flags_start: usize,
    key_rows_start: usize,
    rows_start: usize,
    keysyms_start: usize,
    total_words: usize,
}

impl Layout {
    /// None if the counts are impossible (so large that the sizes overflow)
    fn new(num_keycodes: usize, num_groups: usize, num_rows: usize, num_keysyms: usize) -> Option<Self> {
        let num_row_entries = num_rows.checked_mul(num_groups)?.checked_mul(NUM_COMBOS)?;
        let repeat_flags_start = HEADER_WORDS;
        let key_rows_start = repeat_flags_start.checked_add(num_keycodes.div_ceil(8).div_ceil(4))?;
        let rows_start = key_rows_start.checked_add(num_keycodes.checked_mul(size_of::<u16>())?.div_ceil(4))?;
        let keysyms_start = rows_start.checked_add(num_row_entries.checked_mul(size_of::<u16>())?.div_ceil(4))?;
        let total_words = keysyms_start.checked_add(num_keysyms)?;
        Some(Self {
            repeat_flags_start,
            key_rows_start,
            rows_start,
            keysyms_start,
            total_words,
        })
    }
}

/// The file's contents as u32s (so they're correctly aligned), either mapped from the file or built in memory
enum FileWords {
    Mapped(Mmap), // A page-aligned mapping, whose length was checked to be a whole number of u32s
    Owned(Vec<u32>),
}

impl FileWords {
    fn as_slice(&self) -> &[u32] {
        match self {
            FileWords::Mapped(mapped_bytes) => bytemuck::cast_slice(mapped_bytes),
            FileWords::Owned(words) => words,
        }
    }
}

/// What every key gives for every layout group and combination of modifiers, plus which keys repeat.
/// Note: This is just the file's contents. The sections are used in place
pub struct KeymapTable {
    file_words: FileWords,
    layout: Layout,
    first_keycode: u32,
    num_keycodes: usize,
    num_groups: usize,
    num_rows: usize,
}

impl KeymapTable {
    /// Builds the table by asking a compiled keymap about every key (so this is the slow path)
    pub fn from_keymap(keymap: &Keymap, fingerprint: &KeymapFingerprint) -> Self {
        let file_bytes = build_file_bytes(fingerprint, &BuiltTable::from_keymap(keymap));
        let words = get_words_from_bytes(&file_bytes).expect("a freshly built file is a whole number of words");
        parse_file_words(FileWords::Owned(words), fingerprint).expect("a freshly built file is valid")
    }

    /// The raw keysym that this key gives with these modifiers (as sent by the compositor) and layout group held.
    /// None if the keycode isn't in the keymap (or if the saved data is damaged, which is reported)
    pub fn get_key_sym(&self, keycode: u32, mods: u32, group: u32) -> Option<u32> {
        let key_offset = keycode.checked_sub(self.first_keycode)? as usize;
        if key_offset >= self.num_keycodes {
            return None;
        }
        // Note: A group past the end wraps around
        let group_idx = group as usize % self.num_groups;
        let entry_in_row_idx = group_idx * NUM_COMBOS + get_combo_idx(mods);
        let keysym = self
            .get_key_row_idxs()
            .get(key_offset)
            .and_then(|&row_idx| {
                let entry_idx = row_idx as usize * self.num_groups * NUM_COMBOS + entry_in_row_idx;
                self.get_row_entries().get(entry_idx)
            })
            .and_then(|&keysym_idx| self.get_keysyms().get(keysym_idx as usize).copied());
        if keysym.is_none() {
            eprintln!(
                "The keymap cache is damaged (bad entry for keycode {keycode}), ignoring the key. \
                 Run with {} to remove it",
                sconf::CLEAR_CACHE_ARG
            );
        }
        keysym
    }

    pub fn get_key_repeats(&self, keycode: u32) -> bool {
        let Some(key_offset) = keycode.checked_sub(self.first_keycode).map(|offset| offset as usize) else {
            return false;
        };
        self.get_repeat_flag_bytes()
            .get(key_offset / 8)
            .is_some_and(|flags| key_offset < self.num_keycodes && flags & (1 << (key_offset % 8)) != 0)
    }

    /// The whole file, as it's saved
    fn get_file_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(self.file_words.as_slice())
    }

    // Note: These slice the sections (and cast them without copying). The slicing can't go out of range because
    // `parse_file_words` made sure that the layout fits the words exactly
    fn get_repeat_flag_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.file_words.as_slice()[self.layout.repeat_flags_start..self.layout.key_rows_start])
    }

    /// One per keycode (without the padding that fills out the last word)
    fn get_key_row_idxs(&self) -> &[u16] {
        let key_row_idxs: &[u16] =
            bytemuck::cast_slice(&self.file_words.as_slice()[self.layout.key_rows_start..self.layout.rows_start]);
        &key_row_idxs[..self.num_keycodes]
    }

    /// The entries of all the rows back to back (without padding)
    fn get_row_entries(&self) -> &[u16] {
        let row_entries: &[u16] =
            bytemuck::cast_slice(&self.file_words.as_slice()[self.layout.rows_start..self.layout.keysyms_start]);
        &row_entries[..self.num_rows * self.num_groups * NUM_COMBOS]
    }

    fn get_keysyms(&self) -> &[u32] {
        &self.file_words.as_slice()[self.layout.keysyms_start..]
    }
}

/// Which combo (0..NUM_COMBOS) a modifier mask belongs to, ignoring every modifier that doesn't change what keys type
fn get_combo_idx(mods: u32) -> usize {
    COMBO_MASKS.iter().enumerate().fold(0, |combo_idx, (bit_idx, &mask)| {
        combo_idx | (((mods & mask != 0) as usize) << bit_idx)
    })
}

/// The modifier mask that stands for a combo (the opposite of `get_combo_idx`)
fn get_mods_from_combo_idx(combo_idx: usize) -> u32 {
    COMBO_MASKS
        .iter()
        .enumerate()
        .filter(|(bit_idx, _)| combo_idx & (1 << bit_idx) != 0)
        .fold(0, |mods, (_, &mask)| mods | mask)
}

/// Loads the saved table, if there is one and it's for the keymap with this fingerprint
pub fn load_keymap_table(fingerprint: &KeymapFingerprint) -> Option<KeymapTable> {
    load_keymap_table_from(&get_cache_file_path(sconf::KEYMAP_CACHE_FILE_NAME)?, fingerprint)
}

fn load_keymap_table_from(file_path: &Path, fingerprint: &KeymapFingerprint) -> Option<KeymapTable> {
    let file = File::open(file_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len % size_of::<u32>() as u64 != 0 || file_len > MAX_FILE_BYTES {
        return None;
    }

    // Safety: A mapping is only a problem if the file gets shorter while it's mapped (touching the missing part would
    // crash the process). We never edit the file in place: saving replaces it with a new file, which leaves existing
    // mappings alone (the same reasoning as the app cache's mapping)
    let mapped_bytes = unsafe { Mmap::map(&file) }.ok()?;
    // Note: The mapping starts on a page boundary, so this alignment check is just here to avoid a panic later
    bytemuck::try_cast_slice::<u8, u32>(&mapped_bytes).ok()?;
    parse_file_words(FileWords::Mapped(mapped_bytes), fingerprint)
}

/// Saves the table (which is for the keymap with the fingerprint it was made with). The new file replaces any old
/// one in one step, so a reader never sees half a file.
pub fn save_keymap_table(table: &KeymapTable) -> io::Result<()> {
    let Some(file_path) = get_cache_file_path(sconf::KEYMAP_CACHE_FILE_NAME) else {
        return Ok(());
    };
    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }

    let temp_path = file_path.with_extension("tmp");
    fs::write(&temp_path, table.get_file_bytes())?;
    fs::rename(&temp_path, file_path)
}

/// Zeros are added to the end of the bytes until they're a whole number of u32s long
fn pad_to_word(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(size_of::<u32>()), 0);
}

fn get_words_from_bytes(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() % size_of::<u32>() != 0 {
        return None;
    }
    Some(
        bytes
            .chunks_exact(size_of::<u32>())
            .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect(),
    )
}

fn build_file_bytes(fingerprint: &KeymapFingerprint, table: &BuiltTable) -> Vec<u8> {
    let mut file_bytes = Vec::new();
    file_bytes.extend_from_slice(&MAGIC);
    write_u32(&mut file_bytes, FORMAT_VERSION);
    write_u32(&mut file_bytes, fingerprint.text_len);
    write_u64(&mut file_bytes, fingerprint.text_hash);
    write_u32(&mut file_bytes, table.first_keycode);
    write_u32(&mut file_bytes, table.num_keycodes as u32);
    write_u32(&mut file_bytes, table.num_groups as u32);
    write_u32(&mut file_bytes, table.keysyms.len() as u32);
    write_u32(&mut file_bytes, table.num_rows as u32);
    file_bytes.extend_from_slice(&table.repeat_flags);
    pad_to_word(&mut file_bytes);
    for &row_idx in &table.key_row_idxs {
        file_bytes.extend_from_slice(&row_idx.to_le_bytes());
    }
    pad_to_word(&mut file_bytes);
    for &keysym_idx in &table.row_entries {
        file_bytes.extend_from_slice(&keysym_idx.to_le_bytes());
    }
    pad_to_word(&mut file_bytes);
    for &keysym in &table.keysyms {
        write_u32(&mut file_bytes, keysym);
    }
    file_bytes
}

/// Returns None if the file isn't usable: it has a different magic, format version or fingerprint, or its size
/// doesn't match what the header says (cut off, or extra bytes at the end).
/// Note: Only the header and the total size are checked here, so this doesn't take longer for a bigger file. The
/// contents of the sections are checked when they're used (see `get_key_sym`).
fn parse_file_words(file_words: FileWords, fingerprint: &KeymapFingerprint) -> Option<KeymapTable> {
    let words = file_words.as_slice();
    if words.len() < HEADER_WORDS {
        return None;
    }
    let magic_bytes: &[u8] = bytemuck::cast_slice(&words[..MAGIC.len() / size_of::<u32>()]);
    if magic_bytes != MAGIC || words[2] != FORMAT_VERSION {
        return None;
    }
    let text_hash = words[4] as u64 | (words[5] as u64) << 32;
    if words[3] != fingerprint.text_len || text_hash != fingerprint.text_hash {
        return None;
    }

    let first_keycode = words[6];
    let num_keycodes = words[7] as usize;
    let num_groups = words[8] as usize;
    let num_keysyms = words[9] as usize;
    let num_rows = words[10] as usize;
    // Note: The row and keysym indices are u16s, and there has to be at least one row and keysym to point at
    let max_count = u16::MAX as usize + 1;
    if num_keycodes == 0
        || num_groups == 0
        || num_keysyms == 0
        || num_keysyms > max_count
        || num_rows == 0
        || num_rows > max_count
    {
        return None;
    }
    let layout = Layout::new(num_keycodes, num_groups, num_rows, num_keysyms)?;
    if layout.total_words != words.len() {
        return None;
    }
    Some(KeymapTable {
        file_words,
        layout,
        first_keycode,
        num_keycodes,
        num_groups,
        num_rows,
    })
}

#[cfg(test)]
mod tests {
    use kbvm::Keysym;
    use xkbcommon::xkb;

    use crate::imports::keyboard::get_typed_char;

    use super::{
        ALT_MASK, COMBO_MASKS, CTRL_MASK, FINGERPRINT_STRIDE_WORDS, FORMAT_VERSION, FileWords, HEADER_WORDS,
        KeymapFingerprint, KeymapTable, LEVEL3_MASK, MAGIC, NUM_COMBOS, SHIFT_MASK, compile_keymap, get_combo_idx,
        get_mods_from_combo_idx, get_words_from_bytes, load_keymap_table_from, parse_file_words,
    };

    fn make_keymap(layouts: &str) -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(&context, "", "", layouts, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("Failed to compile a keymap (are the xkb data files installed?)")
    }

    /// The same keymap as `make_keymap`, but compiled by kbvm (through its text, like the compositor sends it)
    fn make_kbvm_keymap(layouts: &str) -> kbvm::xkb::Keymap {
        let keymap_text = make_keymap(layouts).get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        compile_keymap(keymap_text.as_bytes()).expect("kbvm failed to compile the keymap")
    }

    fn make_fingerprint() -> KeymapFingerprint {
        KeymapFingerprint::new(b"a keymap text that is longer than one word")
    }

    fn make_table(layouts: &str) -> KeymapTable {
        KeymapTable::from_keymap(&make_kbvm_keymap(layouts), &make_fingerprint())
    }

    fn make_test_file_bytes() -> Vec<u8> {
        make_table("us").get_file_bytes().to_vec()
    }

    fn parse_file_bytes(file_bytes: &[u8], fingerprint: &KeymapFingerprint) -> Option<KeymapTable> {
        parse_file_words(FileWords::Owned(get_words_from_bytes(file_bytes)?), fingerprint)
    }

    #[test]
    fn modifier_constants_match_xkb() {
        let keymap = make_keymap("us");
        assert_eq!(1 << keymap.mod_get_index(xkb::MOD_NAME_CTRL), CTRL_MASK);
        assert_eq!(1 << keymap.mod_get_index(xkb::MOD_NAME_ALT), ALT_MASK);
        assert_eq!(1 << keymap.mod_get_index(xkb::MOD_NAME_SHIFT), COMBO_MASKS[0]);
        assert_eq!(1 << keymap.mod_get_index(xkb::MOD_NAME_CAPS), COMBO_MASKS[1]);
        assert_eq!(1 << keymap.mod_get_index(xkb::MOD_NAME_NUM), COMBO_MASKS[3]);
    }

    #[test]
    fn combos_round_trip_and_ignore_other_modifiers() {
        for combo_idx in 0..NUM_COMBOS {
            assert_eq!(get_combo_idx(get_mods_from_combo_idx(combo_idx)), combo_idx);
        }
        assert_eq!(get_combo_idx(ALT_MASK | (1 << 6) | (1 << 5)), 0);
    }

    #[test]
    fn table_made_with_kbvm_matches_live_xkbcommon_for_every_key() {
        // Note: Two layouts, so that the layout group lookup is covered too
        let keymap = make_keymap("us,de");
        let table = make_table("us,de");
        let mut xkb_state = xkb::State::new(&keymap);
        let first_keycode = keymap.min_keycode().raw();

        for group in 0..2u32 {
            for combo_idx in 0..NUM_COMBOS {
                for extra_mods in [0, ALT_MASK] {
                    let mods = get_mods_from_combo_idx(combo_idx) | extra_mods;
                    xkb_state.update_mask(mods, 0, 0, 0, 0, group);
                    for keycode in first_keycode..=keymap.max_keycode().raw() {
                        let live_keycode = xkb::Keycode::new(keycode);
                        let live_sym = xkb_state.key_get_one_sym(live_keycode).raw();
                        // Note: The table only covers the keycodes that the keymap defines keys for
                        let Some(sym) = table.get_key_sym(keycode, mods, group) else {
                            assert_eq!(live_sym, xkb::keysyms::KEY_NoSymbol);
                            assert_eq!(xkb_state.key_get_utf8(live_keycode), "");
                            assert!(!keymap.key_repeats(live_keycode));
                            continue;
                        };

                        // Note: Alt is deliberately not tracked. It's only known to matter for Print -> Sys_Req, and
                        // for ctrl+alt keypad keys giving the XF86 server-action keysyms (VT switching and the like)
                        let is_known_alt_difference = extra_mods != 0
                            && (live_sym == xkb::keysyms::KEY_Sys_Req
                                || (0x1008_FE00..=0x1008_FEFF).contains(&live_sym));
                        if !is_known_alt_difference {
                            let context = format!("keycode {keycode}, mods {mods:#x}, group {group}");
                            assert_eq!(sym, live_sym, "{context}");

                            // The text that gets typed comes from the keysym (see `get_typed_char`). Text is never
                            // typed with ctrl held (xkbcommon gives control characters, or another layout's key)
                            if mods & CTRL_MASK == 0 {
                                let live_utf8 = xkb_state.key_get_utf8(live_keycode);
                                let live_typed_text = (!live_utf8.is_empty()
                                    && !live_utf8.chars().any(char::is_control))
                                .then_some(live_utf8);
                                let typed_text = get_typed_char(Keysym(sym), false).map(String::from);
                                assert_eq!(typed_text, live_typed_text, "{context} (sym {sym:#x})");
                            }
                        }
                        assert_eq!(table.get_key_repeats(keycode), keymap.key_repeats(live_keycode));
                    }
                }
            }
        }
        assert!(table.get_key_sym(first_keycode - 1, 0, 0).is_none());
        assert!(table.get_key_sym(keymap.max_keycode().raw() + 1, 0, 0).is_none());
        assert!(!table.get_key_repeats(keymap.max_keycode().raw() + 1));
    }

    #[test]
    fn fingerprints_notice_changes_to_sampled_bytes_and_to_the_length() {
        // Note: 1003 bytes, so there are many strides and the last few bytes don't fill a word
        let text: Vec<u8> = (0..1003u32).map(|n| (n * 7 % 251) as u8).collect();
        let fingerprint = KeymapFingerprint::new(&text);
        assert_eq!(fingerprint, KeymapFingerprint::new(&text));

        let tail_start = text.len() / 8 * 8;
        let mut num_sampled = 0;
        for pos in 0..text.len() {
            let is_sampled = pos >= tail_start || (pos / 8) % FINGERPRINT_STRIDE_WORDS == 0;
            if is_sampled {
                num_sampled += 1;
                let mut changed = text.clone();
                changed[pos] ^= 1;
                assert_ne!(fingerprint, KeymapFingerprint::new(&changed), "byte {pos}");
            }
        }
        assert!(num_sampled < text.len() / 8); // Most of the text isn't sampled

        assert_ne!(fingerprint, KeymapFingerprint::new(&text[..text.len() - 1]));
        assert_ne!(KeymapFingerprint::new(b"a"), KeymapFingerprint::new(b"a\0"));
    }

    #[test]
    fn a_table_round_trips() {
        let table = make_table("us,de");
        let loaded = parse_file_bytes(table.get_file_bytes(), &make_fingerprint()).unwrap();
        assert_eq!(loaded.get_file_bytes(), table.get_file_bytes());
        assert_eq!(
            loaded.get_key_sym(10, SHIFT_MASK, 1),
            table.get_key_sym(10, SHIFT_MASK, 1)
        );
    }

    #[test]
    fn a_mapped_file_gives_the_same_keys_as_the_table_it_was_saved_from() {
        let dir_path = std::env::temp_dir().join(format!("loip_keymap_cache_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir_path).unwrap();
        let file_path = dir_path.join("keymap.bin");

        let table = make_table("us,de");
        std::fs::write(&file_path, table.get_file_bytes()).unwrap();
        let loaded = load_keymap_table_from(&file_path, &make_fingerprint()).unwrap();
        assert!(matches!(loaded.file_words, FileWords::Mapped(_)));
        assert_eq!(loaded.get_file_bytes(), table.get_file_bytes());
        for (keycode, mods, group) in [(10, 0, 0), (10, SHIFT_MASK, 1), (38, LEVEL3_MASK, 1), (65, 0, 0)] {
            assert_eq!(
                loaded.get_key_sym(keycode, mods, group),
                table.get_key_sym(keycode, mods, group)
            );
        }

        // Other keymaps, empty files and missing files aren't used
        let other_fingerprint = KeymapFingerprint::new(b"some other keymap text");
        assert!(load_keymap_table_from(&file_path, &other_fingerprint).is_none());
        std::fs::write(&file_path, []).unwrap();
        assert!(load_keymap_table_from(&file_path, &make_fingerprint()).is_none());
        assert!(load_keymap_table_from(&dir_path.join("missing.bin"), &make_fingerprint()).is_none());
        let _ = std::fs::remove_dir_all(&dir_path);
    }

    #[test]
    fn a_file_for_a_different_keymap_is_not_used() {
        let other_fingerprint = KeymapFingerprint::new(b"some other keymap text");
        assert!(parse_file_bytes(&make_test_file_bytes(), &other_fingerprint).is_none());
    }

    #[test]
    fn wrong_magic_or_version_is_not_used() {
        let mut bad_magic = make_test_file_bytes();
        bad_magic[0] ^= 1;
        assert!(parse_file_bytes(&bad_magic, &make_fingerprint()).is_none());

        let mut bad_version = make_test_file_bytes();
        bad_version[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
        assert!(parse_file_bytes(&bad_version, &make_fingerprint()).is_none());
    }

    #[test]
    fn truncated_files_and_extra_bytes_are_not_used() {
        let file_bytes = make_test_file_bytes();
        assert!(parse_file_bytes(&file_bytes[..file_bytes.len() - 1], &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&file_bytes[..HEADER_WORDS * 4], &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&file_bytes[..file_bytes.len() - 4], &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&[file_bytes.as_slice(), &[0]].concat(), &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&[file_bytes.as_slice(), &[0; 4]].concat(), &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&[], &make_fingerprint()).is_none());
    }

    #[test]
    fn damaged_counts_are_not_used() {
        // The keycode count, the group count, the keysym count, then the row count
        let counts_pos = 7 * size_of::<u32>(); // After the magic, version, text length, hash and first keycode
        for field_pos in [counts_pos, counts_pos + 4, counts_pos + 8, counts_pos + 12] {
            let mut file_bytes = make_test_file_bytes();
            file_bytes[field_pos..field_pos + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(parse_file_bytes(&file_bytes, &make_fingerprint()).is_none());
        }
    }

    #[test]
    fn keysyms_are_shared_between_entries() {
        let table = make_table("us");
        let keysyms = table.get_keysyms();
        let row_entries = table.get_row_entries();
        assert!(keysyms.len() < row_entries.len() / 8);
        assert!(
            row_entries
                .iter()
                .all(|&keysym_idx| (keysym_idx as usize) < keysyms.len())
        );

        // No two keysyms are the same
        let mut sorted_keysyms = keysyms.to_vec();
        sorted_keysyms.sort();
        sorted_keysyms.dedup();
        assert_eq!(sorted_keysyms.len(), keysyms.len());
    }

    #[test]
    fn keys_with_identical_rows_share_them() {
        let table = make_table("us,de");
        let row_len = table.num_groups * NUM_COMBOS;
        let key_row_idxs = table.get_key_row_idxs();
        assert_eq!(key_row_idxs.len(), table.num_keycodes);
        assert!(key_row_idxs.iter().all(|&row_idx| (row_idx as usize) < table.num_rows));
        assert!(table.num_rows < table.num_keycodes * 3 / 4); // Unused keycodes (and a few others) share rows

        // No two rows are the same
        let mut rows: Vec<&[u16]> = table.get_row_entries().chunks_exact(row_len).collect();
        assert_eq!(rows.len(), table.num_rows);
        rows.sort();
        rows.dedup();
        assert_eq!(rows.len(), table.num_rows);
    }

    #[test]
    fn a_damaged_entry_is_ignored_when_it_is_looked_up() {
        // Note: The sizes are fine so the file loads, but the first entry points at a keysym that doesn't exist
        let table = make_table("us");
        let mut file_bytes = table.get_file_bytes().to_vec();
        let entries_pos = table.layout.rows_start * size_of::<u32>(); // The first entry of the first key's row
        file_bytes[entries_pos..entries_pos + 2].copy_from_slice(&u16::MAX.to_le_bytes());

        let damaged = parse_file_bytes(&file_bytes, &make_fingerprint()).unwrap();
        assert!(damaged.get_key_sym(table.first_keycode, 0, 0).is_none());
        assert!(table.get_key_sym(table.first_keycode, 0, 0).is_some());
    }
}
