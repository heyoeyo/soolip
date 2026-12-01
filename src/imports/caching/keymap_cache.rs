//! A saved lookup table for the compositor's keyboard layout, so later launches can skip compiling the keymap with
//! xkbcommon (see `KeymapTable`). The table holds everything `keyboard.rs` needs per key press: the keysym, the utf8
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
//! - Header: magic, format version (u32), keymap text length (u32), keymap text hash (u64), first keycode (u32),
//!   keycode count (u32), layout group count (u32), output count (u32), utf8 text length (u32)
//! - Repeat flags: one bit per keycode (first keycode in the lowest bit of the first byte)
//! - Entry outputs: one u16 per entry, which is the index of that entry's 'output'
//! - Keysyms: one u32 per output
//! - Utf8: one packed string column, with one string per output
//!
//! An 'output' is a unique (keysym, utf8 text) pair. Most entries share an output (e.g. most keys type the same thing
//! with or without num lock), so each distinct pair is only stored once and entries just point at it.
//! Entries are ordered by keycode, then layout group, then combo.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs;
use std::io;

use crate::imports;
use imports::caching::binary_io::{
    ByteReader, get_cache_file_path, read_column, remove_file_if_exists, write_column, write_u32, write_u64,
};
use imports::config::shared as sconf;
use imports::packed_string::PackedString;
use xkbcommon::xkb;

const MAGIC: [u8; 5] = *b"LOIP\n";
const FORMAT_VERSION: u32 = 2; // Increase whenever the layout of the file changes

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

/// What every key gives for every layout group and combination of modifiers, plus which keys repeat
pub struct KeymapTable {
    first_keycode: u32,
    num_keycodes: usize,
    num_groups: usize,
    repeat_flags: Vec<u8>,       // One bit per keycode
    entry_output_idxs: Vec<u16>, // One per entry, pointing into `keysyms` and `utf8_texts`
    keysyms: Vec<u32>,           // One per unique output
    utf8_texts: PackedString,    // One per unique output
}

impl KeymapTable {
    /// Builds the table by asking a compiled keymap about every key (so this is the slow path)
    pub fn from_keymap(keymap: &xkb::Keymap) -> Self {
        let first_keycode = keymap.min_keycode().raw();
        let num_keycodes = (keymap.max_keycode().raw().saturating_sub(first_keycode) + 1) as usize;
        let num_groups = (keymap.num_layouts() as usize).max(1);

        // Which keys repeat
        let mut repeat_flags = vec![0u8; num_keycodes.div_ceil(8)];
        for key_offset in 0..num_keycodes {
            if keymap.key_repeats(xkb::Keycode::new(first_keycode + key_offset as u32)) {
                repeat_flags[key_offset / 8] |= 1 << (key_offset % 8);
            }
        }

        // What each key gives, for every group and combo
        let num_entries = num_keycodes * num_groups * NUM_COMBOS;
        let mut entry_output_idxs = vec![0u16; num_entries];
        let mut keysyms: Vec<u32> = Vec::new();
        let mut utf8_texts = PackedString::with_capacity(0, 0);
        let mut output_lookup: HashMap<(u32, String), u16> = HashMap::new(); // Finds outputs we've already stored
        let mut xkb_state = xkb::State::new(keymap);
        for group_idx in 0..num_groups {
            for combo_idx in 0..NUM_COMBOS {
                xkb_state.update_mask(get_mods_from_combo_idx(combo_idx), 0, 0, 0, 0, group_idx as u32);
                for key_offset in 0..num_keycodes {
                    let keycode = xkb::Keycode::new(first_keycode + key_offset as u32);
                    let entry_idx = (key_offset * num_groups + group_idx) * NUM_COMBOS + combo_idx;
                    let output = (
                        xkb_state.key_get_one_sym(keycode).raw(),
                        xkb_state.key_get_utf8(keycode),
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

    /// The (raw keysym, utf8 text) that this key types with these modifiers (as sent by the compositor) and layout
    /// group held. None if the keycode isn't in the keymap.
    pub fn get_key_output(&self, keycode: u32, mods: u32, group: u32) -> Option<(u32, &str)> {
        let key_offset = keycode.checked_sub(self.first_keycode)? as usize;
        if key_offset >= self.num_keycodes {
            return None;
        }
        // Note: A group past the end wraps around, which is what xkbcommon does by default
        let group_idx = group as usize % self.num_groups;
        let entry_idx = (key_offset * self.num_groups + group_idx) * NUM_COMBOS + get_combo_idx(mods);
        let output_idx = self.entry_output_idxs[entry_idx] as usize;
        Some((self.keysyms[output_idx], self.utf8_texts.get(output_idx)))
    }

    pub fn get_key_repeats(&self, keycode: u32) -> bool {
        let Some(key_offset) = keycode.checked_sub(self.first_keycode).map(|offset| offset as usize) else {
            return false;
        };
        self.repeat_flags
            .get(key_offset / 8)
            .is_some_and(|flags| key_offset < self.num_keycodes && flags & (1 << (key_offset % 8)) != 0)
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
    let file_bytes = fs::read(get_cache_file_path(sconf::KEYMAP_CACHE_FILE_NAME)?).ok()?;
    parse_file_bytes(&file_bytes, fingerprint)
}

/// Saves the table for the keymap with this fingerprint. The new file replaces any old one in one step, so a reader
/// never sees half a file.
pub fn save_keymap_table(fingerprint: &KeymapFingerprint, table: &KeymapTable) -> io::Result<()> {
    let Some(file_path) = get_cache_file_path(sconf::KEYMAP_CACHE_FILE_NAME) else {
        return Ok(());
    };
    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }

    let temp_path = file_path.with_extension("tmp");
    fs::write(&temp_path, build_file_bytes(fingerprint, table))?;
    fs::rename(&temp_path, file_path)
}

fn build_file_bytes(fingerprint: &KeymapFingerprint, table: &KeymapTable) -> Vec<u8> {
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
    for &output_idx in &table.entry_output_idxs {
        file_bytes.extend_from_slice(&output_idx.to_le_bytes());
    }
    for &keysym in &table.keysyms {
        write_u32(&mut file_bytes, keysym);
    }
    write_column(&mut file_bytes, &table.utf8_texts);
    file_bytes
}

/// Returns None if the file isn't usable: it has a different magic, format version or fingerprint, or anything in it
/// is damaged or cut off (including the file having extra bytes at the end)
/// Note: The fingerprint is checked before anything else is read, which is what makes a stale file cheap to skip.
/// Sizes are checked against the bytes that are really there *before* anything is allocated.
fn parse_file_bytes(file_bytes: &[u8], fingerprint: &KeymapFingerprint) -> Option<KeymapTable> {
    let mut reader = ByteReader::new(file_bytes);
    if reader.read_bytes(MAGIC.len())? != MAGIC || reader.read_u32()? != FORMAT_VERSION {
        return None;
    }
    if reader.read_u32()? != fingerprint.text_len || reader.read_u64()? != fingerprint.text_hash {
        return None;
    }

    let first_keycode = reader.read_u32()?;
    let num_keycodes = reader.read_u32()? as usize;
    let num_groups = reader.read_u32()? as usize;
    let num_outputs = reader.read_u32()? as usize;
    let utf8_text_len = reader.read_u32()? as usize;
    // Note: The output indices are u16s, and there has to be at least one output for the entries to point at
    if num_keycodes == 0 || num_groups == 0 || num_outputs == 0 || num_outputs > u16::MAX as usize + 1 {
        return None;
    }
    let num_entries = num_keycodes.checked_mul(num_groups)?.checked_mul(NUM_COMBOS)?;

    let repeat_flags = reader.read_bytes(num_keycodes.div_ceil(8))?.to_vec();
    let entry_output_idxs: Vec<u16> = reader
        .read_bytes(num_entries.checked_mul(size_of::<u16>())?)?
        .chunks_exact(size_of::<u16>())
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    if entry_output_idxs
        .iter()
        .any(|&output_idx| output_idx as usize >= num_outputs)
    {
        return None;
    }
    let keysyms: Vec<u32> = reader
        .read_bytes(num_outputs.checked_mul(size_of::<u32>())?)?
        .chunks_exact(size_of::<u32>())
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    let utf8_texts = read_column(&mut reader, num_outputs, utf8_text_len)?;
    if reader.get_remaining_len() != 0 {
        return None;
    }
    Some(KeymapTable {
        first_keycode,
        num_keycodes,
        num_groups,
        repeat_flags,
        entry_output_idxs,
        keysyms,
        utf8_texts,
    })
}

#[cfg(test)]
mod tests {
    use xkbcommon::xkb;

    use super::{
        ALT_MASK, COMBO_MASKS, CTRL_MASK, FORMAT_VERSION, KeymapFingerprint, KeymapTable, MAGIC, NUM_COMBOS,
        build_file_bytes, get_combo_idx, get_mods_from_combo_idx, parse_file_bytes,
    };

    fn make_keymap(layouts: &str) -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(&context, "", "", layouts, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("Failed to compile a keymap (are the xkb data files installed?)")
    }

    fn make_fingerprint() -> KeymapFingerprint {
        KeymapFingerprint::new(b"a keymap text that is longer than one word")
    }

    fn make_test_file_bytes() -> Vec<u8> {
        build_file_bytes(&make_fingerprint(), &KeymapTable::from_keymap(&make_keymap("us")))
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
    fn table_matches_live_xkb_for_every_key() {
        // Note: Two layouts, so that the layout group lookup is covered too
        let keymap = make_keymap("us,de");
        let table = KeymapTable::from_keymap(&keymap);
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
                        let (sym, utf8) = table.get_key_output(keycode, mods, group).unwrap();

                        // Note: Alt is deliberately not tracked. It's only known to matter for Print -> Sys_Req, and
                        // for ctrl+alt keypad keys giving the XF86 server-action keysyms (VT switching and the like)
                        let is_known_alt_difference = extra_mods != 0
                            && (live_sym == xkb::keysyms::KEY_Sys_Req
                                || (0x1008_FE00..=0x1008_FEFF).contains(&live_sym));
                        if !is_known_alt_difference {
                            assert_eq!(sym, live_sym);
                            assert_eq!(utf8, xkb_state.key_get_utf8(live_keycode));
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
        let table = KeymapTable::from_keymap(&make_keymap("us,de"));
        let file_bytes = build_file_bytes(&make_fingerprint(), &table);
        let loaded = parse_file_bytes(&file_bytes, &make_fingerprint()).unwrap();
        assert_eq!(build_file_bytes(&make_fingerprint(), &loaded), file_bytes);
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
        let header_len = MAGIC.len() + 7 * size_of::<u32>() + size_of::<u64>();
        assert!(parse_file_bytes(&file_bytes[..header_len], &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&[file_bytes.as_slice(), &[0]].concat(), &make_fingerprint()).is_none());
        assert!(parse_file_bytes(&[], &make_fingerprint()).is_none());
    }

    #[test]
    fn damaged_counts_are_not_used() {
        // The keycode count, the group count, the output count, then the utf8 text length
        let counts_pos = MAGIC.len() + 4 + 4 + 8 + 4;
        for field_pos in [counts_pos, counts_pos + 4, counts_pos + 8, counts_pos + 12] {
            let mut file_bytes = make_test_file_bytes();
            file_bytes[field_pos..field_pos + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(parse_file_bytes(&file_bytes, &make_fingerprint()).is_none());
        }
    }

    #[test]
    fn outputs_are_shared_between_entries() {
        let table = KeymapTable::from_keymap(&make_keymap("us"));
        assert!(table.keysyms.len() < table.entry_output_idxs.len() / 8);
        assert_eq!(table.keysyms.len(), table.utf8_texts.get_num_strings());

        // No two outputs are the same
        let mut outputs: Vec<(u32, &str)> = table.keysyms.iter().copied().zip(table.utf8_texts.iter()).collect();
        let num_outputs = outputs.len();
        outputs.sort();
        outputs.dedup();
        assert_eq!(outputs.len(), num_outputs);
    }

    #[test]
    fn an_entry_pointing_past_the_outputs_is_not_used() {
        let table = KeymapTable::from_keymap(&make_keymap("us"));
        let mut file_bytes = build_file_bytes(&make_fingerprint(), &table);
        let entries_pos = MAGIC.len() + 7 * size_of::<u32>() + size_of::<u64>() + table.repeat_flags.len();
        file_bytes[entries_pos..entries_pos + 2].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(parse_file_bytes(&file_bytes, &make_fingerprint()).is_none());
    }
}
