//! Writing the preview text shown in each clipboard entry's row, one writer per entry kind (called from `EntryList`)
//! Note: Each writer replaces the contents of `out_buf`, so one buffer can be re-used for every entry

use crate::imports;
use imports::config::clipboard as cbconf;

const PREVIEW_LEADING_SPACES_MARKER_STR: &str = "\\s ";

/// Writes the leading-spaces indicator into `out_buf` and returns the text after the leading spaces
/// Note: A run of 2+ leading spaces becomes the marker (e.g. '\s Some text'), a single one is kept as is
fn write_leading_spaces_marker<'a>(out_buf: &mut String, text_str: &'a str) -> &'a str {
    let after_spaces_str = text_str.trim_start_matches(' ');
    let num_leading_spaces = text_str.len() - after_spaces_str.len();
    if num_leading_spaces >= 2 {
        out_buf.push_str(PREVIEW_LEADING_SPACES_MARKER_STR);
    } else if num_leading_spaces == 1 {
        out_buf.push(' ');
    }
    after_spaces_str
}

/// Writes preview text (e.g. text shown in a single row on UI) for a small (single line) text entry into `out_buf`
/// -> Indicators replace tabs and leading spaces for readability (e.g. literal '\t')
pub(super) fn write_small_text_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let num_chars_max = text_str.len().min(cbconf::PREVIEW_MAX_CHARS);
    let after_spaces_str = write_leading_spaces_marker(out_buf, text_str);

    // Add character to preview string, until we run out of space
    let mut num_charspace_remaining = num_chars_max.max(20) - out_buf.len();
    for ch in after_spaces_str.chars() {
        if ch == '\t' {
            if num_charspace_remaining >= 2 {
                out_buf.push_str("\\t");
                num_charspace_remaining -= 2;
            } else {
                break;
            }
        } else if num_charspace_remaining > 0 {
            // Regular character case (and we have space for it), just add to preview
            out_buf.push(ch);
            num_charspace_remaining -= 1;
        } else {
            // Case where we have no space remaining, so stop
            break;
        }
    }
}

/// Writes preview text for a large (usually multi-line) text entry
/// -> Like the small version, but the indentation after each newline is dropped and replaced with a single space,
///    e.g. 'a\n      b' becomes 'a\n b'
pub(super) fn write_large_text_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let num_chars_max = text_str.len().min(cbconf::PREVIEW_MAX_CHARS);
    let after_spaces_str = write_leading_spaces_marker(out_buf, text_str);

    // Add character to preview string, until we run out of space
    let mut ignore_following_spaces = false;
    let mut num_charspace_remaining = num_chars_max.max(20) - out_buf.len();
    for ch in after_spaces_str.chars() {
        let escaped_ch = match ch {
            '\t' => Some('t'),
            '\r' => Some('r'),
            '\n' => Some('n'),
            _ => None,
        };

        // Add character to preview string, until we run out of space
        if let Some(escaped_letter) = escaped_ch {
            if num_charspace_remaining >= 3 {
                // Add (escaped) character
                out_buf.push('\\');
                out_buf.push(escaped_letter);
                out_buf.push(' ');
                num_charspace_remaining -= 3;

                // After escaped characters, we ignore following spaces to help compact preview string
                ignore_following_spaces = true;
            } else {
                // Here we don't have enough space for the escaped character, so stop
                break;
            }
        } else if num_charspace_remaining > 0 {
            // We don't take spaces following escaped characters!
            if ignore_following_spaces && ch == ' ' {
                continue;
            }

            // Regular character case
            out_buf.push(ch);
            num_charspace_remaining -= 1;

            // Stop ignoring spaces once we get non-escaped character
            ignore_following_spaces = false;
        } else {
            // We get here if there's no space remaining to write to, so just stop
            break;
        }
    }
}

/// Writes preview text for a path entry. Unlike text previews, the end (file/folder name) of
/// the path is the important part, so if it's too long it's the start that gets dropped.
/// We also don't need to replace special characters (like \n or \t) for paths
pub(super) fn write_path_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    // Note: The nth-from-last char is where the final `PREVIEW_MAX_CHARS` chars start (if there are that
    // many)
    let trimmed_str = text_str.trim();
    let keep_from_byte = trimmed_str
        .char_indices()
        .rev()
        .nth(cbconf::PREVIEW_MAX_CHARS - 1)
        .map_or(0, |(char_idx, _)| char_idx);
    out_buf.push_str(&trimmed_str[keep_from_byte..]);
}

/// Writes preview for multiple-paths entries. Formatted as comma separated names (e.g. 'file1.txt, file2.jpg')
pub(super) fn write_multi_path_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let mut num_chars = 0;
    for line_str in text_str.lines().map(str::trim).filter(|line_str| !line_str.is_empty()) {
        // Note: The name is the last part of the path (ignoring a trailing slash on folders). The root has no name
        let name_str = line_str
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|name_str| !name_str.is_empty())
            .unwrap_or(line_str);

        let separator_str = if out_buf.is_empty() { "" } else { ", " };
        for ch in separator_str.chars().chain(name_str.chars()) {
            if num_chars >= cbconf::PREVIEW_MAX_CHARS {
                return;
            }
            out_buf.push(ch);
            num_chars += 1;
        }
    }
}

/// Writes preview text for a url entry. The start (scheme and domain) is the important part, so if it's too long it's
/// the end that gets dropped. We also don't need to replace special characters (like \n or \t) for urls
pub(super) fn write_url_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let trimmed_str = text_str.trim();
    let keep_until_byte = trimmed_str
        .char_indices()
        .nth(cbconf::PREVIEW_MAX_CHARS)
        .map_or(trimmed_str.len(), |(char_idx, _)| char_idx);
    out_buf.push_str(&trimmed_str[..keep_until_byte]);
}

#[cfg(test)]
mod tests {
    use super::{
        cbconf, write_large_text_preview, write_multi_path_preview, write_path_preview, write_small_text_preview,
        write_url_preview,
    };

    /// Runs one of the preview writers (starting from a dirty buffer, to check it's replaced) and returns the result
    fn make_preview(write_fn: fn(&mut String, &str), text_str: &str) -> String {
        let mut out_buf = String::from("old contents");
        write_fn(&mut out_buf, text_str);
        out_buf
    }

    #[test]
    fn url_preview_keeps_the_start() {
        assert_eq!(
            make_preview(write_url_preview, "https://example.com/a"),
            "https://example.com/a"
        );
        assert_eq!(
            make_preview(write_url_preview, "https://example.com\n"),
            "https://example.com"
        );

        // Too long: the end is dropped (on a char boundary), so the domain survives
        let long_url_str = format!("https://example.com/{}é", "a".repeat(cbconf::PREVIEW_MAX_CHARS * 2));
        let preview_str = make_preview(write_url_preview, &long_url_str);
        assert_eq!(preview_str.chars().count(), cbconf::PREVIEW_MAX_CHARS);
        assert!(preview_str.starts_with("https://example.com/a"));

        // Note: Exactly at the cap isn't cut
        let exact_url_str = format!("https://{}", "é".repeat(cbconf::PREVIEW_MAX_CHARS - 8));
        assert_eq!(make_preview(write_url_preview, &exact_url_str), exact_url_str);
    }

    #[test]
    fn path_preview_keeps_the_end() {
        assert_eq!(
            make_preview(write_path_preview, "/some/path/file.txt"),
            "/some/path/file.txt"
        );

        // Too long: the start is dropped (on a char boundary), so the file name survives
        let long_path_str = format!("/{}/é/file.txt", "a".repeat(cbconf::PREVIEW_MAX_CHARS * 2));
        let preview_str = make_preview(write_path_preview, &long_path_str);
        assert_eq!(preview_str.chars().count(), cbconf::PREVIEW_MAX_CHARS);
        assert!(preview_str.ends_with("/é/file.txt"));

        // Note: Exactly at the cap isn't cut
        let exact_path_str = format!("/{}", "é".repeat(cbconf::PREVIEW_MAX_CHARS - 1));
        assert_eq!(make_preview(write_path_preview, &exact_path_str), exact_path_str);
    }

    #[test]
    fn multi_path_preview_lists_the_names() {
        assert_eq!(
            make_preview(
                write_multi_path_preview,
                "/a/report.pdf\nfile:///b/photo.png\n~/notes.txt"
            ),
            "report.pdf, photo.png, notes.txt"
        );
        // Folders (with or without a trailing slash) show their name, the root has no name so shows as is
        assert_eq!(
            make_preview(write_multi_path_preview, "/a/dir/\n/b/\r\n/\n"),
            "dir, b, /"
        );

        // Too long: the end is dropped (on a char boundary), so the first names survive
        let long_paths_str = format!("/a/first\n/a/{}é\n/a/last", "é".repeat(cbconf::PREVIEW_MAX_CHARS));
        let preview_str = make_preview(write_multi_path_preview, &long_paths_str);
        assert_eq!(preview_str.chars().count(), cbconf::PREVIEW_MAX_CHARS);
        assert!(preview_str.starts_with("first, éé"));
    }

    #[test]
    fn large_preview_replaces_indentation_after_newlines() {
        let large_preview = |text_str| make_preview(write_large_text_preview, text_str);
        assert_eq!(large_preview("a\n      b"), "a\\n b");
        assert_eq!(large_preview("f {\n\tx;\r\n    y;"), "f {\\n \\t x;\\r \\n y;");
        // Note: Multiple newlines are kept, each followed by a single space
        assert_eq!(large_preview("a\n\n   b"), "a\\n \\n b");
        // Note: No trailing space at the end of the text
        assert_eq!(large_preview("end\n   "), "end\\n ");
        assert_eq!(large_preview("    a\n  b"), "\\s a\\n b");
    }

    #[test]
    fn preview_marks_leading_blank_space() {
        let small_preview = |text_str| make_preview(write_small_text_preview, text_str);
        assert_eq!(small_preview("plain"), "plain");
        assert_eq!(small_preview(""), "");
        // Note: Only a run of 2+ spaces is replaced, a single one is left as is
        assert_eq!(small_preview("    indented"), "\\s indented");
        assert_eq!(small_preview("  two"), "\\s two");
        assert_eq!(small_preview(" single"), " single");
        assert_eq!(small_preview("   "), "\\s ");
        // Note: Leading tabs and newlines are kept (escaped), and spaces after them aren't replaced
        assert_eq!(small_preview("\t\tindented"), "\\t\\tindented");
        assert_eq!(small_preview("\t    foo"), "\\t    foo");
    }

    #[test]
    fn preview_escapes_special_chars() {
        assert_eq!(make_preview(write_small_text_preview, "a\tb"), "a\\tb");
    }
}
