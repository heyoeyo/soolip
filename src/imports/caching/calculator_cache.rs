//! Saves the calculator's recent history to a small text file in the runtime dir (in RAM)
//! There's one line per entry, newest first, as: `expression<TAB>result`
//! Note: An empty expression is valid. The input never holds tabs/newlines, but they're skipped if seen

use std::fs;
use std::io;
use std::path::PathBuf;

use crate::imports;
use imports::config::{calculator as calcconf, shared as sconf};
use imports::xdg_pathing::runtime_dir;

const FIELD_SEPARATOR: char = '\t';
const LINE_SEPARATOR: char = '\n';

/// Where the history is saved. None if there's no runtime dir (`XDG_RUNTIME_DIR` unset)
fn get_cache_path() -> Option<PathBuf> {
    runtime_dir().map(|dir_path| dir_path.join(sconf::DIR_SAVE_NAME).join(calcconf::HISTORY_FILE_NAME))
}

/// Loads saved (expression, result) pairs, newest first. Anything missing or unreadable just gives fewer entries
pub fn load_entries() -> Vec<(String, String)> {
    let Some(file_str) = get_cache_path().and_then(|path| fs::read_to_string(path).ok()) else {
        return Vec::new();
    };
    file_str
        .split(LINE_SEPARATOR)
        .filter_map(|line_str| line_str.split_once(FIELD_SEPARATOR))
        .filter(|(_, result_str)| !result_str.is_empty())
        .take(calcconf::NUM_HISTORY)
        .map(|(expr_str, result_str)| (expr_str.to_string(), result_str.to_string()))
        .collect()
}

/// Saves (expression, result) pairs, newest first
pub fn save_entries(entries: &[(&str, &str)]) -> io::Result<()> {
    let Some(file_path) = get_cache_path() else {
        return Ok(());
    };

    // One line per entry
    let mut file_str = String::new();
    let is_separator = |c: char| c == FIELD_SEPARATOR || c == LINE_SEPARATOR;
    for (expr_str, result_str) in entries.iter().take(calcconf::NUM_HISTORY) {
        if expr_str.contains(is_separator) || result_str.contains(is_separator) {
            continue;
        }
        file_str.push_str(expr_str);
        file_str.push(FIELD_SEPARATOR);
        file_str.push_str(result_str);
        file_str.push(LINE_SEPARATOR);
    }

    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }
    fs::write(file_path, file_str)
}
