use std::env;
use std::path::PathBuf;

const DEFAULT_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// Value of an env var, treating "set but empty" the same as unset (as the XDG spec requires).
fn env_nonempty(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}

pub fn home_dir() -> Option<PathBuf> {
    env_nonempty("HOME").map(PathBuf::from)
}

/// `$XDG_RUNTIME_DIR`, a per-login tmpfs directory (wiped on logout). The spec gives no default if it's unset.
pub fn runtime_dir() -> Option<PathBuf> {
    env_nonempty("XDG_RUNTIME_DIR").map(PathBuf::from)
}

/// `$XDG_DATA_HOME`, defaulting to `~/.local/share`.
pub fn data_home() -> Option<PathBuf> {
    env_nonempty("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".local/share")))
}

/// `$XDG_CACHE_HOME`, defaulting to `~/.cache`. Persistent, but only for data that's OK to lose.
pub fn cache_home() -> Option<PathBuf> {
    env_nonempty("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".cache")))
}

/// `$XDG_DATA_DIRS` entries in priority order, defaulting to `/usr/local/share:/usr/share`.
pub fn data_dirs() -> Vec<PathBuf> {
    parse_dirs(env_nonempty("XDG_DATA_DIRS").as_deref().unwrap_or(DEFAULT_DATA_DIRS))
}

/// Splits a colon-separated directory list, skipping empty entries.
fn parse_dirs(value: &str) -> Vec<PathBuf> {
    value.split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect()
}

/// `subdir` inside the user data dir, then inside each system data dir (highest priority first).
pub fn data_search_dirs(subdir: &str) -> Vec<PathBuf> {
    data_home()
        .into_iter()
        .chain(data_dirs())
        .map(|d| d.join(subdir))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::parse_dirs;
    use std::path::PathBuf;

    #[test]
    fn parse_dirs_splits_on_colons_and_skips_empty_entries() {
        assert_eq!(parse_dirs("/a::/b:"), [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert!(parse_dirs("").is_empty());
    }
}
