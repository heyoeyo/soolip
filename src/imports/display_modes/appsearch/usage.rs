//! How often each app was launched, and which apps the user pinned (no rendering or wayland), plus saving/loading it.
//!
//! Apps are identified by their desktop file ID (e.g. `firefox.desktop`), so entries survive path changes (and
//! apps that get uninstalled just fade away as the counts are halved).
//!
//! File format: plain text with one app per line, `<launch_count>\t<id>`, with a further `\t*` on pinned apps.
//! Pinned apps come first, the most recently pinned on top, which is how the pin order is remembered. After them
//! come the other apps, most launched first.

use std::collections::HashMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::imports;
use imports::config::{appsearch as appconf, shared as sconf};
use imports::xdg_pathing::cache_home;

const PINNED_MARK: &str = "*";

/// Where the usage is saved. None if there's no cache dir (neither `XDG_CACHE_HOME` nor `HOME` set)
pub fn get_usage_path() -> Option<PathBuf> {
    cache_home().map(|dir_path| {
        dir_path
            .join(sconf::DIR_SAVE_NAME)
            .join(appconf::USAGE_FILTER_FILE_NAME)
    })
}

/// Ids are written as file fields, so anything that would break the format can't be stored
fn is_storable_id(app_id: &str) -> bool {
    !app_id.is_empty() && !app_id.contains(['\t', '\n'])
}

/// What's remembered about one app
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct UsageEntry {
    launch_count: u32,
    pin_order: u32, // 0 if not pinned, otherwise higher numbers were pinned more recently
}

/// How apps rank in the unfiltered list: compared as a pair, so pinned apps (newest pin first) come before apps with
/// a higher launch count, and the highest rank is listed first
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct UsageRank {
    pub pin_order: u32,    // 0 if not pinned
    pub launch_count: u32, // Used as the tiebreaker between apps with the same pin order (so, between unpinned apps)
}

impl UsageRank {
    pub fn is_pinned(self) -> bool {
        self.pin_order > 0
    }
}

pub struct AppUsage {
    entries: HashMap<String, UsageEntry>,
    next_pin_order: u32, // The pin order the next pinned app gets
    is_dirty: bool,      // True if there are changes that aren't saved yet
}

impl AppUsage {
    pub fn new() -> Self {
        Self { entries: HashMap::new(), next_pin_order: 1, is_dirty: false }
    }

    /// Loads the usage from the cache dir. Gives an empty usage if there's no file yet (or it can't be read)
    pub fn load() -> Self {
        let file_bytes = get_usage_path().and_then(|usage_path| fs::read(usage_path).ok());
        match file_bytes {
            Some(bytes) => Self::from_text(&String::from_utf8_lossy(&bytes)),
            None => Self::new(),
        }
    }

    /// The rank for sorting the app with this id. Apps that aren't known have the lowest rank
    pub fn get_rank(&self, app_id: &str) -> UsageRank {
        self.entries
            .get(app_id)
            .map(|entry| UsageRank { pin_order: entry.pin_order, launch_count: entry.launch_count })
            .unwrap_or_default()
    }

    /// Counts one more launch of the app. Once the counts add up to more than `halve_threshold`, all of them are
    /// halved, and any (unpinned) app that falls to zero is forgotten
    pub fn record_launch(&mut self, app_id: &str, halve_threshold: u32) {
        if !is_storable_id(app_id) {
            return;
        }
        let entry = self.entries.entry(app_id.to_string()).or_default();
        entry.launch_count = entry.launch_count.saturating_add(1);
        self.is_dirty = true;

        let total_count: u64 = self.entries.values().map(|entry| entry.launch_count as u64).sum();
        if total_count > halve_threshold as u64 {
            for entry in self.entries.values_mut() {
                entry.launch_count /= 2;
            }
            self.forget_unused_entries();
        }
    }

    /// Pins the app above every other app, including ones that are already pinned. So pinning an app again moves it
    /// to the top, which is how pins are re-ordered
    pub fn pin(&mut self, app_id: &str) {
        if !is_storable_id(app_id) {
            return;
        }
        self.is_dirty = true;
        let entry = self.entries.entry(app_id.to_string()).or_default();
        entry.pin_order = self.next_pin_order;
        self.next_pin_order += 1;
    }

    /// Removes the app's pin (keeping its launch count)
    #[allow(dead_code)] // Not hooked up to a key yet
    pub fn unpin(&mut self, app_id: &str) {
        if let Some(entry) = self.entries.get_mut(app_id) {
            if entry.pin_order > 0 {
                entry.pin_order = 0;
                self.is_dirty = true;
                self.forget_unused_entries();
            }
        }
    }

    /// Drops the entries that are neither launched nor pinned, since they hold nothing
    fn forget_unused_entries(&mut self) {
        self.entries
            .retain(|_, entry| entry.launch_count > 0 || entry.pin_order > 0);
    }

    /// Writes the usage to its file if anything changed since it was loaded (or last saved). Failures are reported
    /// but otherwise ignored, since the usage is only a convenience
    pub fn save_if_changed(&self) {
        if !self.is_dirty {
            return;
        }
        let Some(usage_path) = get_usage_path() else {
            return;
        };
        if let Err(err) = self.save_to_file(&usage_path) {
            eprintln!("Failed to save the app usage: {err}");
        }
    }

    /// Writes the usage to `file_path`, replacing any previous version. The new version is written to a side file
    /// first and then renamed over the real one, so a reader never sees a half-written file
    fn save_to_file(&self, file_path: &Path) -> io::Result<()> {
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
        temp_file.write_all(self.to_text().as_bytes())?;
        drop(temp_file);
        fs::rename(&temp_path, file_path)
    }

    /// Pinned apps (newest pin first), then the rest (most launched first). Ties are broken by id, so the same
    /// usage always gives the same text
    fn to_text(&self) -> String {
        let mut sorted_entries: Vec<(&String, &UsageEntry)> = self.entries.iter().collect();
        sorted_entries.sort_by(|(id_a, a), (id_b, b)| {
            b.pin_order
                .cmp(&a.pin_order)
                .then(b.launch_count.cmp(&a.launch_count))
                .then(id_a.cmp(id_b))
        });

        let mut out_str = String::with_capacity(sorted_entries.len() * 32);
        for (app_id, entry) in sorted_entries {
            let pinned_suffix = if entry.pin_order > 0 {
                format!("\t{PINNED_MARK}")
            } else {
                String::new()
            };
            out_str.push_str(&format!("{}\t{app_id}{pinned_suffix}\n", entry.launch_count));
        }
        out_str
    }

    /// Reads the usage from text in the file format. Lines that don't make sense are skipped
    fn from_text(text_str: &str) -> Self {
        let mut usage = Self::new();
        let mut pinned_ids: Vec<&str> = Vec::new(); // In file order, so newest pin first

        for line_str in text_str.lines() {
            let mut fields = line_str.splitn(3, '\t');
            let (Some(count_str), Some(app_id)) = (fields.next(), fields.next()) else {
                continue;
            };
            let Ok(launch_count) = count_str.parse::<u32>() else {
                continue;
            };
            if !is_storable_id(app_id) || usage.entries.contains_key(app_id) {
                continue;
            }
            let is_pinned = fields.next() == Some(PINNED_MARK);
            if is_pinned {
                pinned_ids.push(app_id);
            }
            usage
                .entries
                .insert(app_id.to_string(), UsageEntry { launch_count, pin_order: 0 });
        }

        // The first pinned line is the newest pin, so it gets the highest order
        let num_pinned = pinned_ids.len() as u32;
        for (line_idx, app_id) in pinned_ids.into_iter().enumerate() {
            if let Some(entry) = usage.entries.get_mut(app_id) {
                entry.pin_order = num_pinned - line_idx as u32;
            }
        }
        usage.next_pin_order = num_pinned + 1;
        usage.forget_unused_entries();
        usage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THRESHOLD: u32 = 100;

    #[test]
    fn unknown_apps_have_the_lowest_rank() {
        let usage = AppUsage::new();
        assert_eq!(usage.get_rank("nothing.desktop"), UsageRank::default());
        assert!(!usage.get_rank("nothing.desktop").is_pinned());
    }

    #[test]
    fn launches_are_counted() {
        let mut usage = AppUsage::new();
        usage.record_launch("a.desktop", THRESHOLD);
        usage.record_launch("a.desktop", THRESHOLD);
        usage.record_launch("b.desktop", THRESHOLD);
        assert_eq!(usage.get_rank("a.desktop").launch_count, 2);
        assert!(usage.get_rank("a.desktop") > usage.get_rank("b.desktop"));
        assert!(usage.get_rank("b.desktop") > usage.get_rank("c.desktop"));
    }

    #[test]
    fn counts_halve_past_the_threshold_and_unused_entries_are_forgotten() {
        let mut usage = AppUsage::new();
        for _ in 0..9 {
            usage.record_launch("often.desktop", 10);
        }
        usage.record_launch("once.desktop", 10); // Total is 10, which isn't above the threshold yet
        assert_eq!(usage.get_rank("once.desktop").launch_count, 1);

        usage.record_launch("often.desktop", 10); // Total is 11, so: often 10 -> 5, once 1 -> 0 (forgotten)
        assert_eq!(usage.get_rank("often.desktop").launch_count, 5);
        assert!(!usage.entries.contains_key("once.desktop"));
    }

    #[test]
    fn pinned_apps_survive_halving_without_launches() {
        let mut usage = AppUsage::new();
        usage.pin("pinned.desktop");
        for _ in 0..11 {
            usage.record_launch("other.desktop", 10);
        }
        assert!(usage.get_rank("pinned.desktop").is_pinned());
    }

    #[test]
    fn the_newest_pin_ranks_above_older_pins_whatever_their_counts() {
        let mut usage = AppUsage::new();
        for _ in 0..50 {
            usage.record_launch("old.desktop", 1000);
        }
        usage.pin("old.desktop");
        usage.pin("new.desktop");
        assert!(usage.get_rank("new.desktop") > usage.get_rank("old.desktop"));
        assert!(usage.get_rank("old.desktop") > usage.get_rank("popular.desktop"));

        usage.record_launch("popular.desktop", 1000);
        for _ in 0..100 {
            usage.record_launch("popular.desktop", 1000);
        }
        assert!(usage.get_rank("old.desktop") > usage.get_rank("popular.desktop"));
    }

    #[test]
    fn unpinning_forgets_unused_apps_but_keeps_counts() {
        let mut usage = AppUsage::new();
        usage.pin("a.desktop");
        usage.unpin("a.desktop");
        assert!(usage.entries.is_empty());

        // An app with launches keeps its count when unpinned
        usage.record_launch("b.desktop", THRESHOLD);
        usage.pin("b.desktop");
        usage.unpin("b.desktop");
        assert_eq!(usage.get_rank("b.desktop").launch_count, 1);
        assert!(!usage.get_rank("b.desktop").is_pinned());
    }

    #[test]
    fn pinning_again_moves_the_app_to_the_top_of_the_pins() {
        let mut usage = AppUsage::new();
        usage.pin("a.desktop");
        usage.pin("b.desktop");
        assert!(usage.get_rank("b.desktop") > usage.get_rank("a.desktop"));
        usage.pin("a.desktop");
        assert!(usage.get_rank("a.desktop") > usage.get_rank("b.desktop"));
    }

    #[test]
    fn unstorable_ids_are_ignored() {
        let mut usage = AppUsage::new();
        usage.record_launch("", THRESHOLD);
        usage.record_launch("bad\tid", THRESHOLD);
        usage.pin("bad\nid");
        assert!(usage.entries.is_empty());
        assert!(!usage.is_dirty);
    }

    #[test]
    fn text_round_trips_including_pin_order() {
        let mut usage = AppUsage::new();
        usage.record_launch("a.desktop", THRESHOLD);
        usage.record_launch("a.desktop", THRESHOLD);
        usage.record_launch("b.desktop", THRESHOLD);
        usage.pin("b.desktop");
        usage.pin("c.desktop");

        let text_str = usage.to_text();
        assert_eq!(text_str, "0\tc.desktop\t*\n1\tb.desktop\t*\n2\ta.desktop\n");

        let loaded = AppUsage::from_text(&text_str);
        for id in ["a.desktop", "b.desktop", "c.desktop"] {
            assert_eq!(loaded.get_rank(id).launch_count, usage.get_rank(id).launch_count);
        }
        assert!(loaded.get_rank("c.desktop") > loaded.get_rank("b.desktop"));
        assert!(loaded.get_rank("b.desktop") > loaded.get_rank("a.desktop"));
        assert!(!loaded.get_rank("a.desktop").is_pinned());

        // A newly pinned app goes above the loaded pins
        let mut loaded = loaded;
        loaded.pin("a.desktop");
        assert!(loaded.get_rank("a.desktop") > loaded.get_rank("c.desktop"));
    }

    #[test]
    fn damaged_lines_are_skipped() {
        let usage = AppUsage::from_text("garbage\nx\tbad_count.desktop\n3\tgood.desktop\n\t\n5\t\n4\tgood.desktop\n");
        assert_eq!(usage.entries.len(), 1);
        assert_eq!(usage.get_rank("good.desktop").launch_count, 3); // The first of a repeated id is kept
    }

    #[test]
    fn saves_and_loads_from_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let usage_path = temp_dir.path().join("nested").join("usage");

        let mut usage = AppUsage::new();
        usage.record_launch("a.desktop", THRESHOLD);
        usage.pin("b.desktop");
        usage.save_to_file(&usage_path).unwrap();
        usage.save_to_file(&usage_path).unwrap(); // Replacing an existing file works too

        let loaded = AppUsage::from_text(&fs::read_to_string(&usage_path).unwrap());
        assert_eq!(loaded.get_rank("a.desktop").launch_count, 1);
        assert!(loaded.get_rank("b.desktop").is_pinned());
    }
}
