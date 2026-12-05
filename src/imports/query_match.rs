//! Shared query matching for the list modes (apps, clipboard, and later e.g. dmenu / file browser).
//!
//! The query is split on whitespace into tokens (so extra, leading or trailing spaces don't matter) and every token
//! must match the text, in any order. Matching is either exact (substring) or fuzzy (subsequence), and gives a score
//! where lower is better. Callers are expected to lowercase both the text and the query first.

// Per-token scores (lower is better). Anything contiguous always beats a fuzzy match
const SCORE_PREFIX: u16 = 0; // Text starts with the token
const SCORE_WORD_START: u16 = 5; // Token found contiguously at the start of a later word (fuzzy mode only)
const SCORE_CONTAINS: u16 = 10; // Token found contiguously somewhere else
const SCORE_FUZZY_BASE: u16 = 20; // Token only found as a scattered subsequence

// Extra fuzzy penalties
const FUZZY_GAP_PENALTY: u16 = 2; // Per text char skipped between the first and last matched char
const FUZZY_GAP_MAX_CHARS: u16 = 20; // Gap penalty stops growing here
const FUZZY_START_PENALTY: u16 = 1; // Per text char before the first matched char
const FUZZY_START_MAX_CHARS: u16 = 10; // Start penalty stops growing here

const SCORE_OUT_OF_ORDER: u16 = 1; // Added when a token matches before the previous token (tie-breaker only)

/// Scores how well `text_lower` matches `query_lower`, or `None` if it doesn't match. Lower scores are better.
/// An empty (or all whitespace) query matches everything with a score of 0.
pub fn get_match_score(text_lower: &str, query_lower: &str, is_fuzzy: bool) -> Option<u16> {
    let mut total_score = 0;
    let mut prev_pos = 0;
    for token_str in query_lower.split_whitespace() {
        let (token_score, token_pos) = get_token_score(text_lower, token_str, is_fuzzy)?;
        total_score = u16::saturating_add(total_score, token_score);
        if token_pos < prev_pos {
            total_score = u16::saturating_add(total_score, SCORE_OUT_OF_ORDER);
        }
        prev_pos = token_pos;
    }
    Some(total_score)
}

/// Score and byte position of where a single token matched in the text
fn get_token_score(text_lower: &str, token_str: &str, is_fuzzy: bool) -> Option<(u16, usize)> {
    if text_lower.starts_with(token_str) {
        return Some((SCORE_PREFIX, 0));
    }
    if !is_fuzzy {
        return text_lower.find(token_str).map(|pos| (SCORE_CONTAINS, pos));
    }

    // Prefer a contiguous match at the start of a word, otherwise any contiguous match
    let mut first_found: Option<usize> = None;
    for (pos, _) in text_lower.match_indices(token_str) {
        if text_lower[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_alphanumeric())
        {
            return Some((SCORE_WORD_START, pos));
        }
        first_found.get_or_insert(pos);
    }
    if let Some(pos) = first_found {
        return Some((SCORE_CONTAINS, pos));
    }
    get_subsequence_score(text_lower, token_str)
}

/// Matches `token_str`'s chars in order (not necessarily adjacent) using the earliest possible position for each
/// char. Note: Greedy, so it can pick a worse alignment than the optimal one, but it's cheap and good enough here.
fn get_subsequence_score(text_lower: &str, token_str: &str) -> Option<(u16, usize)> {
    let mut token_chars = token_str.chars();
    let mut wanted_char = token_chars.next()?;
    let mut first_pos: Option<usize> = None;
    let mut num_start_chars = 0;
    let mut num_gap_chars = 0;
    for (pos, text_char) in text_lower.char_indices() {
        if text_char == wanted_char {
            first_pos.get_or_insert(pos);
            match token_chars.next() {
                Some(next_char) => wanted_char = next_char,
                None => {
                    let score = SCORE_FUZZY_BASE
                        + FUZZY_GAP_PENALTY * num_gap_chars.min(FUZZY_GAP_MAX_CHARS)
                        + FUZZY_START_PENALTY * num_start_chars.min(FUZZY_START_MAX_CHARS);
                    return Some((score, first_pos.unwrap_or(0)));
                }
            }
        } else if first_pos.is_some() {
            num_gap_chars = u16::saturating_add(num_gap_chars, 1);
        } else {
            num_start_chars = u16::saturating_add(num_start_chars, 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::get_match_score;

    #[test]
    fn empty_query_matches_everything() {
        for query_str in ["", "   "] {
            assert_eq!(get_match_score("anything", query_str, false), Some(0));
            assert_eq!(get_match_score("anything", query_str, true), Some(0));
        }
    }

    #[test]
    fn extra_spaces_are_ignored() {
        for is_fuzzy in [false, true] {
            let clean = get_match_score("text editor", "text editor", is_fuzzy);
            assert!(clean.is_some());
            assert_eq!(get_match_score("text editor", "text   editor", is_fuzzy), clean);
            assert_eq!(get_match_score("text editor", "  text editor  ", is_fuzzy), clean);
            assert!(get_match_score("text editor", "editor  ", is_fuzzy).is_some());
        }
    }

    #[test]
    fn tokens_match_in_any_order_but_in_order_is_better() {
        for is_fuzzy in [false, true] {
            let in_order = get_match_score("text editor", "text editor", is_fuzzy).unwrap();
            let reversed = get_match_score("text editor", "editor text", is_fuzzy).unwrap();
            assert!(in_order < reversed);
        }
    }

    #[test]
    fn exact_mode_requires_substrings() {
        assert!(get_match_score("firefox", "ffx", false).is_none());
        assert!(get_match_score("firefox", "fox", false).is_some());
        assert!(get_match_score("firefox", "fire fox", false).is_some());
        assert!(get_match_score("firefox", "fire x", false).is_some());
        assert!(get_match_score("firefox", "firefoxx", false).is_none());
    }

    #[test]
    fn exact_mode_prefix_beats_contains() {
        let prefix = get_match_score("firefox", "fire", false).unwrap();
        let contains = get_match_score("firefox", "fox", false).unwrap();
        assert!(prefix < contains);
    }

    #[test]
    fn fuzzy_mode_matches_subsequences() {
        assert!(get_match_score("firefox", "ffx", true).is_some());
        assert!(get_match_score("firefox", "xff", true).is_none()); // Order within a token matters
        assert!(get_match_score("text editor", "tex edt", true).is_some());
        assert!(get_match_score("firefox", "z", true).is_none());
    }

    #[test]
    fn fuzzy_mode_ranks_contiguous_before_scattered() {
        let prefix = get_match_score("firefox", "fire", true).unwrap();
        let contains = get_match_score("firefox", "fox", true).unwrap();
        let scattered = get_match_score("firefox", "ffx", true).unwrap();
        assert!(prefix < contains);
        assert!(contains < scattered);
    }

    #[test]
    fn fuzzy_mode_prefers_word_starts_and_tight_matches() {
        let word_start = get_match_score("text editor", "edit", true).unwrap();
        let mid_word = get_match_score("context", "tex", true).unwrap();
        assert!(word_start < mid_word + 10); // Sanity: both are contiguous matches
        assert!(
            get_match_score("my editor", "edit", true).unwrap() < get_match_score("mediator", "edit", true).unwrap()
        );

        let tight = get_match_score("abcde", "ace", true).unwrap();
        let loose = get_match_score("a--c--------e", "ace", true).unwrap();
        assert!(tight < loose);
    }
}
