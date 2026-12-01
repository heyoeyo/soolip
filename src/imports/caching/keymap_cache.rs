//! A saved lookup table for the compositor's keyboard layout, so later launches can skip compiling the keymap with
//! kbvm (see `KeymapTable`). The table holds everything `keyboard.rs` needs per key press: the keysym, the utf8
//! text, and whether the key repeats.
//!
//! The file is for one keymap only, identified by its 'fingerprint' (the length and a hash of the keymap text that the
//! compositor sends us). A file saved for a different keymap isn't used, and gets replaced when we save. Note that the
//! fingerprint is not a perfect check (two different keymaps could in theory match), so clearing the caches is the
//! fallback if the wrong keys ever show up.
//!
//! The table only tracks the modifiers that can change what a key types: Shift, Lock (caps), Control, Mod2 (num lock)
//! and Mod5 (AltGr / level 3). Every combination of those is stored for every key and layout group ('combos').
//!
//! Layout (all numbers little-endian):
//! - Header: magic (8 bytes), format version (u32), keymap text length (u32), keymap text hash (u64), first keycode
//!   (u32), keycode count (u32), layout group count (u32), output count (u32), utf8 text length (u32)
//! - Repeat flags: one bit per keycode (first keycode in the lowest bit of the first byte)
//! - Entry outputs: one u16 per entry, which is the index of that entry's 'output'
//! - Keysyms: one u32 per output
//! - Utf8 offsets: one u32 per output, plus one more (see `PackedString`)
//! - Utf8 text: the bytes of every output's text, back to back
//!
//! An 'output' is a unique (keysym, utf8 text) pair. Most entries share an output (e.g. most keys type the same thing
//! with or without num lock), so each distinct pair is only stored once and entries just point at it.
//! Entries are ordered by keycode, then layout group, then combo.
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
use imports::caching::binary_io::{get_cache_file_path, remove_file_if_exists, write_column, write_u32, write_u64};
use imports::config::shared as sconf;
use imports::packed_string::{PackedString, PackedStringView};
use kbvm::xkb::Context;
use kbvm::xkb::Keymap;
use kbvm::xkb::diagnostic::{Severity, WriteToStderr};
use kbvm::{GroupIndex, Keycode, ModifierMask};

// Note: The file's numbers are used in place, so they have to already be in the machine's byte order
#[cfg(not(target_endian = "little"))]
compile_error!("The keymap cache file is little-endian and is not converted when loaded");

const MAGIC: [u8; 8] = *b"LOIP\n\0\0\0";
const FORMAT_VERSION: u32 = 4; // Increase whenever the layout of the file changes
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

/// Identifies a keymap by its text: the length and a hash of every byte. Used to tell if a saved table is still valid
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeymapFingerprint {
    text_len: u32,
    text_hash: u64,
}

impl KeymapFingerprint {
    /// Note: The hash reads 8 bytes per step (a multiply-and-xor hash, not a secure one) to keep the cost down
    pub fn new(keymap_text: &[u8]) -> Self {
        const MULTIPLIER: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut hash = keymap_text.len() as u64;
        let mut chunks = keymap_text.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_le_bytes(chunk.try_into().unwrap());
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(MULTIPLIER);
        }

        // Tail bytes that don't fill a whole word
        let mut tail_word = [0u8; 8];
        let tail = chunks.remainder();
        tail_word[..tail.len()].copy_from_slice(tail);
        hash = (hash.rotate_left(5) ^ u64::from_le_bytes(tail_word)).wrapping_mul(MULTIPLIER);

        Self { text_len: keymap_text.len() as u32, text_hash: hash }
    }
}

/// The table's contents as separate owned pieces, made by asking xkbcommon. This is only used to write the file
struct BuiltTable {
    first_keycode: u32,
    num_keycodes: usize,
    num_groups: usize,
    repeat_flags: Vec<u8>,       // One bit per keycode
    entry_output_idxs: Vec<u16>, // One per entry, pointing into `keysyms` and `utf8_texts`
    keysyms: Vec<u32>,           // One per unique output
    utf8_texts: PackedString,    // One per unique output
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
        let mut entry_output_idxs = vec![0u16; num_entries];
        let mut keysyms: Vec<u32> = Vec::new();
        let mut utf8_texts = PackedString::with_capacity(0, 0);
        let mut output_lookup: HashMap<(u32, String), u16> = HashMap::new(); // Finds outputs we've already stored
        let lookup_table = keymap.to_builder().build_lookup_table();
        for group_idx in 0..num_groups {
            for combo_idx in 0..NUM_COMBOS {
                let mods = ModifierMask(get_mods_from_combo_idx(combo_idx));
                for key_offset in 0..num_keycodes {
                    let keycode = Keycode::from_x11(first_keycode + key_offset as u32);
                    let entry_idx = (key_offset * num_groups + group_idx) * NUM_COMBOS + combo_idx;

                    // Note: Like xkbcommon's 'one sym', a key that gives several keysyms has no single keysym.
                    // Also like xkbcommon, the ctrl fallback (ctrl + a non-latin key giving another layout's latin
                    // key) only applies to the text, so the keysym is looked up without it
                    let lookup = lookup_table.lookup(GroupIndex(group_idx as u32), mods, keycode);
                    let keysym_props: Vec<_> = lookup.with_ctrl_fallback(false).into_iter().collect();
                    let keysym_raw = match keysym_props.as_slice() {
                        [only_props] => only_props.keysym().0,
                        _ => 0,
                    };
                    let output = (
                        keysym_raw,
                        lookup.into_iter().filter_map(|props| props.char()).collect::<String>(),
                    );
                    entry_output_idxs[entry_idx] = match output_lookup.entry(output) {
                        Entry::Occupied(found) => *found.get(),
                        Entry::Vacant(vacant) => {
                            let output_idx = u16::try_from(keysyms.len()).expect("keymap has too many unique outputs");
                            keysyms.push(vacant.key().0);
                            utf8_texts.push(&vacant.key().1);
                            vacant.insert(output_idx);
                            output_idx
                        }
                    };
                }
            }
        }

        Self {
            first_keycode,
            num_keycodes,
            num_groups,
            repeat_flags,
            entry_output_idxs,
            keysyms,
            utf8_texts,
        }
    }
}

/// Where each section of the file starts, counted in u32s from the start of the file. Worked out from the header's
/// counts, so the sizes can be checked against the real file size before anything is used.
struct Layout {
    repeat_flags_start: usize,
    entries_start: usize,
    keysyms_start: usize,
    utf8_offsets_start: usize,
    utf8_text_start: usize,
    total_words: usize,
}

impl Layout {
    /// None if the counts are impossible (so large that the sizes overflow)
    fn new(num_keycodes: usize, num_groups: usize, num_outputs: usize, utf8_text_len: usize) -> Option<Self> {
        let num_entries = num_keycodes.checked_mul(num_groups)?.checked_mul(NUM_COMBOS)?;
        let repeat_flags_start = HEADER_WORDS;
        let entries_start = repeat_flags_start.checked_add(num_keycodes.div_ceil(8).div_ceil(4))?;
        let keysyms_start = entries_start.checked_add(num_entries.checked_mul(size_of::<u16>())?.div_ceil(4))?;
        let utf8_offsets_start = keysyms_start.checked_add(num_outputs)?;
        let utf8_text_start = utf8_offsets_start.checked_add(num_outputs.checked_add(1)?)?;
        let total_words = utf8_text_start.checked_add(utf8_text_len.div_ceil(4))?;
        Some(Self {
            repeat_flags_start,
            entries_start,
            keysyms_start,
            utf8_offsets_start,
            utf8_text_start,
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
    utf8_text_len: usize,
}

impl KeymapTable {
    /// Builds the table by asking a compiled keymap about every key (so this is the slow path)
    pub fn from_keymap(keymap: &Keymap, fingerprint: &KeymapFingerprint) -> Self {
        let file_bytes = build_file_bytes(fingerprint, &BuiltTable::from_keymap(keymap));
        let words = get_words_from_bytes(&file_bytes).expect("a freshly built file is a whole number of words");
        parse_file_words(FileWords::Owned(words), fingerprint).expect("a freshly built file is valid")
    }

    /// The (raw keysym, utf8 text) that this key types with these modifiers (as sent by the compositor) and layout
    /// group held. None if the keycode isn't in the keymap (or if the saved data is damaged, which is reported)
    pub fn get_key_output(&self, keycode: u32, mods: u32, group: u32) -> Option<(u32, &str)> {
        let key_offset = keycode.checked_sub(self.first_keycode)? as usize;
        if key_offset >= self.num_keycodes {
            return None;
        }
        // Note: A group past the end wraps around, which is what xkbcommon does by default
        let group_idx = group as usize % self.num_groups;
        let entry_idx = (key_offset * self.num_groups + group_idx) * NUM_COMBOS + get_combo_idx(mods);
        let output = self
            .get_entry_output_idxs()
            .get(entry_idx)
            .and_then(|&output_idx| self.get_output(output_idx as usize));
        if output.is_none() {
            eprintln!(
                "The keymap cache is damaged (bad entry for keycode {keycode}), ignoring the key. \
                 Run with {} to remove it",
                sconf::CLEAR_CACHE_ARG
            );
        }
        output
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
        bytemuck::cast_slice(&self.file_words.as_slice()[self.layout.repeat_flags_start..self.layout.entries_start])
    }

    fn get_entry_output_idxs(&self) -> &[u16] {
        bytemuck::cast_slice(&self.file_words.as_slice()[self.layout.entries_start..self.layout.keysyms_start])
    }

    /// The (keysym, utf8 text) of an output, or None if the index or the text isn't valid
    fn get_output(&self, output_idx: usize) -> Option<(u32, &str)> {
        let words = self.file_words.as_slice();
        let keysyms = &words[self.layout.keysyms_start..self.layout.utf8_offsets_start];
        let utf8_offsets = &words[self.layout.utf8_offsets_start..self.layout.utf8_text_start];
        let utf8_text_bytes: &[u8] = bytemuck::cast_slice(&words[self.layout.utf8_text_start..]);
        let utf8_texts = PackedStringView::new(utf8_offsets, utf8_text_bytes.get(..self.utf8_text_len)?);
        Some((*keysyms.get(output_idx)?, utf8_texts.try_get(output_idx)?))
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
    write_u32(&mut file_bytes, table.utf8_texts.get_num_string_bytes() as u32);
    file_bytes.extend_from_slice(&table.repeat_flags);
    pad_to_word(&mut file_bytes);
    for &output_idx in &table.entry_output_idxs {
        file_bytes.extend_from_slice(&output_idx.to_le_bytes());
    }
    pad_to_word(&mut file_bytes);
    for &keysym in &table.keysyms {
        write_u32(&mut file_bytes, keysym);
    }
    write_column(&mut file_bytes, &table.utf8_texts); // The offsets (u32s), then the text
    pad_to_word(&mut file_bytes);
    file_bytes
}

/// Returns None if the file isn't usable: it has a different magic, format version or fingerprint, or its size
/// doesn't match what the header says (cut off, or extra bytes at the end).
/// Note: Only the header and the total size are checked here, so this doesn't take longer for a bigger file. The
/// contents of the sections are checked when they're used (see `get_output`).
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
    let num_outputs = words[9] as usize;
    let utf8_text_len = words[10] as usize;
    // Note: The output indices are u16s, and there has to be at least one output for the entries to point at
    if num_keycodes == 0 || num_groups == 0 || num_outputs == 0 || num_outputs > u16::MAX as usize + 1 {
        return None;
    }
    let layout = Layout::new(num_keycodes, num_groups, num_outputs, utf8_text_len)?;
    if layout.total_words != words.len() {
        return None;
    }
    Some(KeymapTable {
        file_words,
        layout,
        first_keycode,
        num_keycodes,
        num_groups,
        utf8_text_len,
    })
}

#[cfg(test)]
mod tests {
    use xkbcommon::xkb;

    use super::{
        ALT_MASK, COMBO_MASKS, CTRL_MASK, FORMAT_VERSION, FileWords, HEADER_WORDS, KeymapFingerprint, KeymapTable,
        LEVEL3_MASK, MAGIC, NUM_COMBOS, SHIFT_MASK, compile_keymap, get_combo_idx, get_mods_from_combo_idx,
        get_words_from_bytes, load_keymap_table_from, parse_file_words,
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
                        let Some((sym, utf8)) = table.get_key_output(keycode, mods, group) else {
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

                            // Note: Control characters aren't typed text (`action_from_keypress` skips them), and kbvm
                            // and xkbcommon pick different ones for ctrl + digit. They also differ on these (where
                            // kbvm gives text and xkbcommon doesn't): the XF86 'numeric' keys (which kbvm types as
                            // their digit) and ctrl + keypad keys (kbvm doesn't ctrl-transform those)
                            let get_typed_text = |text: String| {
                                if text.chars().any(char::is_control) {
                                    String::new()
                                } else {
                                    text
                                }
                            };
                            let is_known_text_difference = (0x1008_1200..=0x1008_120B).contains(&sym)
                                || (mods & CTRL_MASK != 0 && (0xFF80..=0xFFBF).contains(&sym));
                            if !is_known_text_difference {
                                let live_utf8 = xkb_state.key_get_utf8(live_keycode);
                                assert_eq!(get_typed_text(utf8.to_owned()), get_typed_text(live_utf8), "{context}");
                            }
                        }
                        assert_eq!(table.get_key_repeats(keycode), keymap.key_repeats(live_keycode));
                    }
                }
            }
        }
        assert!(table.get_key_output(first_keycode - 1, 0, 0).is_none());
        assert!(table.get_key_output(keymap.max_keycode().raw() + 1, 0, 0).is_none());
        assert!(!table.get_key_repeats(keymap.max_keycode().raw() + 1));
    }

    #[test]
    fn fingerprints_notice_any_change() {
        let text = b"xkb_keymap { some text that isn't a multiple of eight bytes long }".to_vec();
        let fingerprint = KeymapFingerprint::new(&text);
        assert_eq!(fingerprint, KeymapFingerprint::new(&text));
        for pos in 0..text.len() {
            let mut changed = text.clone();
            changed[pos] ^= 1;
            assert_ne!(fingerprint, KeymapFingerprint::new(&changed), "byte {pos}");
        }
        assert_ne!(fingerprint, KeymapFingerprint::new(&text[..text.len() - 1]));
        assert_ne!(KeymapFingerprint::new(b"a"), KeymapFingerprint::new(b"a\0"));
    }

    #[test]
    fn a_table_round_trips() {
        let table = make_table("us,de");
        let loaded = parse_file_bytes(table.get_file_bytes(), &make_fingerprint()).unwrap();
        assert_eq!(loaded.get_file_bytes(), table.get_file_bytes());
        assert_eq!(
            loaded.get_key_output(10, SHIFT_MASK, 1),
            table.get_key_output(10, SHIFT_MASK, 1)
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
                loaded.get_key_output(keycode, mods, group),
                table.get_key_output(keycode, mods, group)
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
        // The keycode count, the group count, the output count, then the utf8 text length
        let counts_pos = 7 * size_of::<u32>(); // After the magic, version, text length, hash and first keycode
        for field_pos in [counts_pos, counts_pos + 4, counts_pos + 8, counts_pos + 12] {
            let mut file_bytes = make_test_file_bytes();
            file_bytes[field_pos..field_pos + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(parse_file_bytes(&file_bytes, &make_fingerprint()).is_none());
        }
    }

    #[test]
    fn outputs_are_shared_between_entries() {
        let table = make_table("us");
        let num_outputs = table.layout.utf8_offsets_start - table.layout.keysyms_start;
        let entry_output_idxs = table.get_entry_output_idxs();
        assert!(num_outputs < entry_output_idxs.len() / 8);
        assert!(
            entry_output_idxs
                .iter()
                .all(|&output_idx| (output_idx as usize) < num_outputs)
        );

        // No two outputs are the same
        let mut outputs: Vec<(u32, &str)> = (0..num_outputs).map(|idx| table.get_output(idx).unwrap()).collect();
        outputs.sort();
        outputs.dedup();
        assert_eq!(outputs.len(), num_outputs);
    }

    #[test]
    fn a_damaged_entry_is_ignored_when_it_is_looked_up() {
        // Note: The sizes are fine so the file loads, but the first entry points at an output that doesn't exist
        let table = make_table("us");
        let mut file_bytes = table.get_file_bytes().to_vec();
        let entries_pos = table.layout.entries_start * size_of::<u32>();
        file_bytes[entries_pos..entries_pos + 2].copy_from_slice(&u16::MAX.to_le_bytes());

        let damaged = parse_file_bytes(&file_bytes, &make_fingerprint()).unwrap();
        assert!(damaged.get_key_output(table.first_keycode, 0, 0).is_none());
        assert!(table.get_key_output(table.first_keycode, 0, 0).is_some());
    }
}
