// ---- Data / behavior ----

// Dictionaries available for spellcheck (must be installed on system, see: /usr/share/hunspell)
pub const LOCALES: &[&str] = &["en_US", "en_CA"];

// ---- Visuals ----

pub const PLACEHOLDER_TEXT: &str = "Spellcheck";
pub const SHOW_DEFAULT_BADGE: bool = false;
pub const LOCALE_BADGE_BG_BGRA: [u8; 4] = [90, 100, 80, 255];
