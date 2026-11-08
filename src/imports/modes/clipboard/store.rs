//! The clipboard history itself (no rendering or wayland), plus saving/loading it as a file.
//!
//! The daemon owns the history and rewrites the file after every copy. The clipboard UI only reads it.
//! The file lives in the runtime dir (a tmpfs), so it never touches disk and is wiped on logout.
//!
//! File format: a magic line, then for each entry (newest first) a header line `<unix_seconds> <num_bytes>`,
//! the raw text bytes, and a newline. Entries are length-prefixed (rather than separated) because copied text
//! can contain anything, including newlines.

use std::collections::VecDeque;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::imports;
use imports::config as cfg;
use imports::icons::ReservedIcon;
use imports::xdg_pathing::runtime_dir;

// The version is part of the magic, so a changed format is read as 'empty' instead of garbage
const FILE_MAGIC: &[u8] = b"applauncher-clipboard-v1\n";

/// What a copied piece of text looks like, so entries can be shown (and later filtered) by kind
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EntryKind {
    SmallText,
    LargeText,
    Url,
    Path,
}

impl EntryKind {
    /// Guesses the kind from the text alone. To keep this predictable, only text without any
    /// whitespace can be a URL or path (so a path containing a space is just text for now).
    fn classify(text_str: &str) -> Self {
        let trimmed_str = text_str.trim();

        // Early spaces imply text. We check this first to shortcut other checks
        // -> especially file paths, which can confuse us otherwise (e.g. '// This' can look like a file path)
        if trimmed_str.is_empty()
            || trimmed_str
                .get(..200)
                .unwrap_or(trimmed_str)
                .contains(char::is_whitespace)
        {
            return check_text_type(trimmed_str);
        }

        // Check if the string starts like a path (have to do this before urls to catch 'file' protocol)
        // -> Note this doesn't check if the path is valid on the current system!
        let is_path = ["file://", "/", "~/", "./", "../"]
            .iter()
            .any(|prefix_str| trimmed_str.starts_with(prefix_str));
        if is_path {
            return EntryKind::Path;
        }

        // Check if the first few characters look like <protocol>://<address>
        if let Some((scheme_str, rest_str)) = trimmed_str.get(..10).unwrap_or(trimmed_str).split_once("://")
            && is_url_scheme(scheme_str)
            && !rest_str.is_empty()
        {
            return EntryKind::Url;
        }

        // If we get this far, assume it's text
        check_text_type(trimmed_str)
    }

    /// The icon drawn at the left of the entry's row
    pub fn get_icon(self) -> ReservedIcon {
        match self {
            EntryKind::SmallText => ReservedIcon::CBSmallText,
            EntryKind::LargeText => ReservedIcon::CBLargeText,
            EntryKind::Url => ReservedIcon::CBUrl,
            EntryKind::Path => ReservedIcon::CBPath,
        }
    }
}

/// A URL scheme starts with a letter, followed by letters, digits, '+', '-' or '.'
fn is_url_scheme(scheme_str: &str) -> bool {
    let mut char_iter = scheme_str.chars();
    char_iter.next().is_some_and(|c| c.is_ascii_alphabetic())
        && char_iter.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Helper used to (quickly) check for large vs small text entries
fn check_text_type(s: &str) -> EntryKind {
    if s.len() > cfg::CLIPBOARD_LARGE_TEXT_THRESHOLD || s.as_bytes().contains(&b'\n') {
        return EntryKind::LargeText;
    }
    EntryKind::SmallText
}

/// Current time as unix seconds (0 if the system clock is somehow set before 1970)
pub fn get_unix_seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub struct ClipboardEntry {
    pub text_str: String,
    pub kind: EntryKind, // Not saved to file, it's re-worked out from the text when loading
    pub timestamp: u64,  // Unix seconds
}

impl ClipboardEntry {
    fn new(text_str: &str, timestamp: u64) -> Self {
        Self {
            text_str: text_str.to_string(),
            kind: EntryKind::classify(text_str),
            timestamp,
        }
    }
}

/// Where the daemon saves the history. None if there's no runtime dir (`XDG_RUNTIME_DIR` unset)
pub fn get_history_path() -> Option<PathBuf> {
    runtime_dir().map(|dir_path| {
        dir_path
            .join(cfg::CLIPBOARD_HISTORY_DIR_NAME)
            .join(cfg::CLIPBOARD_HISTORY_FILE_NAME)
    })
}

/// Past copies, newest first
pub struct ClipboardStore {
    entries: VecDeque<ClipboardEntry>,
}

impl ClipboardStore {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(cfg::CLIPBOARD_MAX_ENTRIES + 1),
        }
    }

    pub fn get_entries(&self) -> &VecDeque<ClipboardEntry> {
        &self.entries
    }

    /// Records a new copy as the newest entry.
    /// Copying text that's already in the history moves it to the top instead of duplicating it.
    pub fn add_entry(&mut self, text_str: &str) {
        self.entries.retain(|entry| entry.text_str != text_str);
        self.entries
            .push_front(ClipboardEntry::new(text_str, get_unix_seconds_now()));
        self.entries.truncate(cfg::CLIPBOARD_MAX_ENTRIES);
    }

    /// Loads the history from the daemon's file. Gives an empty history if there's no file (e.g. no daemon is running)
    pub fn load_from_history_file() -> Self {
        match get_history_path() {
            Some(history_path) => Self::load_from_file(&history_path),
            None => Self::new(),
        }
    }

    /// Loads history from the given file. Missing/unreadable/corrupt files give an empty (or shortened) history
    pub fn load_from_file(file_path: &Path) -> Self {
        match fs::read(file_path) {
            Ok(file_bytes) => Self::from_bytes(&file_bytes),
            Err(_) => Self::new(),
        }
    }

    /// Writes the history to `file_path`, replacing any previous version. The new version is written to a side
    /// file first and then renamed over the real one, so a reader never sees a half-written file.
    /// Note: Only the user can access the file, since clipboard contents can be sensitive
    pub fn save_to_file(&self, file_path: &Path) -> io::Result<()> {
        if let Some(dir_path) = file_path.parent() {
            DirBuilder::new().recursive(true).mode(0o700).create(dir_path)?;
        }

        let temp_path = file_path.with_extension("tmp");
        let mut temp_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp_path)?;
        temp_file.write_all(&self.to_bytes())?;
        drop(temp_file);
        fs::rename(&temp_path, file_path)
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out_bytes = Vec::with_capacity(FILE_MAGIC.len() + self.entries.len() * 64);
        out_bytes.extend_from_slice(FILE_MAGIC);
        for entry in &self.entries {
            // Note: Writing to a Vec can't fail, so the result is ignored
            let _ = writeln!(out_bytes, "{} {}", entry.timestamp, entry.text_str.len());
            out_bytes.extend_from_slice(entry.text_str.as_bytes());
            out_bytes.push(b'\n');
        }
        out_bytes
    }

    /// Reads entries until the end of the data or the first bad entry (anything after that can't be trusted)
    fn from_bytes(bytes: &[u8]) -> Self {
        let mut store = Self::new();
        let Some(mut remaining_bytes) = bytes.strip_prefix(FILE_MAGIC) else {
            return store;
        };
        while let Some((entry, rest_bytes)) = parse_entry(remaining_bytes) {
            store.entries.push_back(entry);
            remaining_bytes = rest_bytes;
        }
        store.entries.truncate(cfg::CLIPBOARD_MAX_ENTRIES);
        store
    }
}

/// Reads one entry from the start of `bytes`. Returns the entry and the bytes after it, or None if
/// there's nothing (valid) left to read
fn parse_entry(bytes: &[u8]) -> Option<(ClipboardEntry, &[u8])> {
    let header_end_idx = bytes.iter().position(|&byte| byte == b'\n')?;
    let header_str = std::str::from_utf8(&bytes[..header_end_idx]).ok()?;
    let (timestamp_str, num_bytes_str) = header_str.split_once(' ')?;
    let timestamp: u64 = timestamp_str.parse().ok()?;
    let num_bytes: usize = num_bytes_str.parse().ok()?;

    let body_bytes = &bytes[header_end_idx + 1..];
    let text_bytes = body_bytes.get(..num_bytes)?;
    let rest_bytes = body_bytes.get(num_bytes..)?.strip_prefix(b"\n")?;
    let text_str = std::str::from_utf8(text_bytes).ok()?;
    Some((ClipboardEntry::new(text_str, timestamp), rest_bytes))
}

#[cfg(test)]
mod tests {
    use super::{ClipboardStore, EntryKind, FILE_MAGIC};
    use crate::imports::config as cfg;

    #[test]
    fn classifies_urls() {
        for url_str in [
            "https://example.com",
            "http://localhost:8080/a?b=c",
            "ssh://git@host/repo.git",
        ] {
            assert_eq!(EntryKind::classify(url_str), EntryKind::Url, "'{url_str}'");
        }
        // Surrounding whitespace (e.g. a trailing newline from a terminal copy) doesn't matter
        assert_eq!(EntryKind::classify("https://example.com\n"), EntryKind::Url);
    }

    #[test]
    fn classifies_paths() {
        for path_str in ["/usr/bin/env", "~/notes.txt", "./run.sh", "../up", "file:///tmp/a.png"] {
            assert_eq!(EntryKind::classify(path_str), EntryKind::Path, "'{path_str}'");
        }
    }

    #[test]
    fn everything_else_is_text() {
        for text_str in [
            "",
            "   ",
            "hello",
            "hello world",
            "see https://example.com",
            "/ is the root",
            "://nothing",
            "1http://x",
            "http://",
        ] {
            assert_eq!(EntryKind::classify(text_str), EntryKind::SmallText, "'{text_str}'");
        }
    }

    fn get_text_strs(store: &ClipboardStore) -> Vec<&str> {
        store
            .get_entries()
            .iter()
            .map(|entry| entry.text_str.as_str())
            .collect()
    }

    #[test]
    fn add_entry_puts_newest_first_and_dedups() {
        let mut store = ClipboardStore::new();
        for text_str in ["b", "a", "a", "c"] {
            store.add_entry(text_str);
        }
        assert_eq!(get_text_strs(&store), ["c", "a", "b"]);
    }

    #[test]
    fn add_entry_respects_cap() {
        let mut store = ClipboardStore::new();
        for copy_idx in 0..cfg::CLIPBOARD_MAX_ENTRIES + 5 {
            store.add_entry(&format!("entry {copy_idx}"));
        }
        assert_eq!(store.get_entries().len(), cfg::CLIPBOARD_MAX_ENTRIES);
        assert_eq!(store.get_entries().back().unwrap().text_str, "entry 5");
    }

    #[test]
    fn bytes_round_trip_including_awkward_text() {
        let mut store = ClipboardStore::new();
        for text_str in [
            "plain",
            "two\nlines\n",
            "ends with newline\n",
            "tabs\tand  spaces",
            "ünï 🦀",
            "1 2\n3 4",
        ] {
            store.add_entry(text_str);
        }
        let loaded_store = ClipboardStore::from_bytes(&store.to_bytes());
        assert_eq!(get_text_strs(&loaded_store), get_text_strs(&store));
        for (loaded, original) in loaded_store.get_entries().iter().zip(store.get_entries()) {
            assert_eq!(loaded.timestamp, original.timestamp);
            assert_eq!(loaded.kind, original.kind);
        }
    }

    #[test]
    fn bad_data_gives_empty_or_shortened_history() {
        assert!(ClipboardStore::from_bytes(b"").get_entries().is_empty());
        assert!(ClipboardStore::from_bytes(b"not our format").get_entries().is_empty());

        let mut store = ClipboardStore::new();
        for text_str in ["first copy", "second copy"] {
            store.add_entry(text_str);
        }
        let good_bytes = store.to_bytes();

        // Cut off part way through the last entry: the earlier entry is kept
        let truncated_store = ClipboardStore::from_bytes(&good_bytes[..good_bytes.len() - 5]);
        assert_eq!(get_text_strs(&truncated_store), ["second copy"]);

        // A length that points past the end of the data
        let mut bad_bytes = FILE_MAGIC.to_vec();
        bad_bytes.extend_from_slice(b"123 9999\nshort\n");
        assert!(ClipboardStore::from_bytes(&bad_bytes).get_entries().is_empty());
    }

    #[test]
    fn saves_and_loads_from_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let history_path = temp_dir.path().join("nested").join("history");

        // Nothing saved yet
        assert!(ClipboardStore::load_from_file(&history_path).get_entries().is_empty());

        let mut store = ClipboardStore::new();
        store.add_entry("hello\nworld");
        store.save_to_file(&history_path).unwrap();
        store.add_entry("newer");
        store.save_to_file(&history_path).unwrap(); // Replacing an existing file works too

        let loaded_store = ClipboardStore::load_from_file(&history_path);
        assert_eq!(get_text_strs(&loaded_store), ["newer", "hello\nworld"]);
    }
}
