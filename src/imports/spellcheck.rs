use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::imports;
use imports::config as cfg;

/// What `hunspell` made of one word.
#[derive(Debug, PartialEq, Eq)]
enum SpellCheck {
    Correct,
    Suggestions(Vec<String>),
    NoSuggestions,
    Unavailable(String), // hunspell couldn't be run or gave output we don't understand
}

/// The word to spell-check if the query starts or ends with `?`: the last word
/// of the text around it. A `?` anywhere else, or with no text beside it, isn't a trigger.
pub fn spell_query_word(query: &str) -> Option<&str> {
    let query = query.trim();
    let text = query.strip_prefix('?').or_else(|| query.strip_suffix('?'))?;
    text.split_whitespace().last()
}

/// Reads the answer for a single word from `hunspell -a` (ispell pipe mode) output:
/// a banner line starting with `@`, then `*` (correct), `+` (correct via a root
/// word), `-` (correct as a compound), `&` (misspelled, with suggestions after the
/// colon) or `#` (misspelled, nothing to suggest). `None` if no such line is found.
fn parse_hunspell_output(output: &str) -> Option<SpellCheck> {
    let line = output.lines().find(|l| !l.is_empty() && !l.starts_with('@'))?;
    match line.chars().next()? {
        '*' | '+' | '-' => Some(SpellCheck::Correct),
        '&' => {
            let (_, suggestions) = line.split_once(": ")?;
            Some(SpellCheck::Suggestions(
                suggestions.split(", ").map(str::to_string).collect(),
            ))
        }
        '#' => Some(SpellCheck::NoSuggestions),
        _ => None,
    }
}

/// Asks a fresh `hunspell` process about `word`. Blocks until it answers.
fn check_word(word: &str) -> SpellCheck {
    let spawned = Command::new("hunspell")
        .args(["-a", "-d", cfg::SPELLCHECK_LOCALE])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => return SpellCheck::Unavailable(format!("Couldn't run hunspell: {err}")),
    };

    // In ispell mode a line starting with `*`, `&`, `+` etc. is a command, and `^`
    // says "treat the rest as text". Dropping stdin afterwards ends hunspell's input.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "^{word}");
    }

    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(err) => return SpellCheck::Unavailable(format!("hunspell failed: {err}")),
    };
    parse_hunspell_output(&String::from_utf8_lossy(&output.stdout)).unwrap_or_else(|| {
        SpellCheck::Unavailable(format!(
            "No answer from hunspell (is the {} dictionary installed?)",
            cfg::SPELLCHECK_LOCALE
        ))
    })
}

/// The rows shown in spell-check mode: the suggestions for one word (or the word
/// itself, if it's already correct), with a selected row.
pub struct SpellList {
    rows: Vec<String>,
    selected: usize,
    note: Option<String>, // Explains an empty list, shown in the footer
}

impl SpellList {
    /// Checks `word` with hunspell and builds the list from the answer.
    pub fn for_word(word: &str) -> Self {
        let start = Instant::now();
        let check = check_word(word);
        if cfg::SHOW_LOAD_TIME {
            println!("Spell-checked '{word}' in {} us", start.elapsed().as_micros());
        }
        Self::from_check(word, check)
    }

    fn from_check(word: &str, check: SpellCheck) -> Self {
        let mut list = Self {
            rows: Vec::new(),
            selected: 0,
            note: None,
        };
        match check {
            SpellCheck::Correct => list.rows.push(word.to_string()),
            SpellCheck::Suggestions(mut suggestions) => {
                suggestions.truncate(cfg::NUM_ROWS);
                list.rows = suggestions;
            }
            SpellCheck::NoSuggestions => list.note = Some(format!("No suggestions for '{word}'")),
            SpellCheck::Unavailable(message) => list.note = Some(message),
        }
        list
    }

    /// Every row's text, and whether it is the selected one.
    pub fn rows(&self) -> impl Iterator<Item = (&str, bool)> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.as_str(), i == self.selected))
    }

    /// The highlighted text, or `None` if there are no rows.
    pub fn selection(&self) -> Option<&str> {
        self.rows.get(self.selected).map(String::as_str)
    }

    /// A message for the footer, set when there are no rows to show.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Moves the selection by `delta` rows (negative is up). Like the app list,
    /// single steps wrap around and bigger jumps stop at the ends.
    /// Returns true if the selection changed.
    pub fn move_selection(&mut self, delta: isize) -> bool {
        let len = self.rows.len() as isize;
        if len < 2 {
            return false;
        }
        let target = self.selected as isize + delta;
        let new_selected = if delta.abs() == 1 {
            (target + len) % len
        } else {
            target.clamp(0, len - 1)
        } as usize;
        self.select(new_selected)
    }

    pub fn move_selection_to_start(&mut self) -> bool {
        self.select(0)
    }

    pub fn move_selection_to_end(&mut self) -> bool {
        self.select(self.rows.len().saturating_sub(1))
    }

    fn select(&mut self, index: usize) -> bool {
        let changed = index != self.selected;
        self.selected = index;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::{SpellCheck, SpellList, parse_hunspell_output, spell_query_word};

    #[test]
    fn question_mark_at_either_end_picks_the_last_word() {
        assert_eq!(spell_query_word("teh?"), Some("teh"));
        assert_eq!(spell_query_word("?teh"), Some("teh"));
        assert_eq!(spell_query_word("  some teh ?  "), Some("teh"));
    }

    #[test]
    fn no_trigger_without_an_outer_question_mark_or_a_word() {
        assert_eq!(spell_query_word("teh"), None);
        assert_eq!(spell_query_word("te?h"), None);
        assert_eq!(spell_query_word("?"), None);
        assert_eq!(spell_query_word(" ? "), None);
    }

    const BANNER: &str = "@(#) International Ispell Version 3.2.06 (but really Hunspell 1.7.2)\n";

    #[test]
    fn parses_each_kind_of_hunspell_answer() {
        let correct = format!("{BANNER}*\n\n");
        assert_eq!(parse_hunspell_output(&correct), Some(SpellCheck::Correct));

        let wrong = format!("{BANNER}& teh 3 0: the, tech, tea\n\n");
        assert_eq!(
            parse_hunspell_output(&wrong),
            Some(SpellCheck::Suggestions(vec!["the".into(), "tech".into(), "tea".into()]))
        );

        let none = format!("{BANNER}# qzxv 0\n\n");
        assert_eq!(parse_hunspell_output(&none), Some(SpellCheck::NoSuggestions));
    }

    #[test]
    fn unrecognized_or_empty_output_is_none() {
        assert_eq!(parse_hunspell_output(""), None);
        assert_eq!(parse_hunspell_output(BANNER), None);
        assert_eq!(parse_hunspell_output("Can't open affix or dictionary files\n"), None);
    }

    fn suggestions(words: &[&str]) -> SpellList {
        let words = words.iter().map(|w| w.to_string()).collect();
        SpellList::from_check("teh", SpellCheck::Suggestions(words))
    }

    #[test]
    fn correct_word_is_the_only_row() {
        let list = SpellList::from_check("the", SpellCheck::Correct);
        assert_eq!(list.rows().collect::<Vec<_>>(), [("the", true)]);
    }

    #[test]
    fn empty_results_explain_themselves_in_the_note() {
        let list = SpellList::from_check("qzxv", SpellCheck::NoSuggestions);
        assert_eq!(list.selection(), None);
        assert_eq!(list.note(), Some("No suggestions for 'qzxv'"));
    }

    #[test]
    fn single_steps_wrap_and_big_jumps_clamp() {
        let mut list = suggestions(&["a", "b", "c"]);
        assert!(list.move_selection(-1));
        assert_eq!(list.selection(), Some("c"));
        assert!(list.move_selection(1));
        assert_eq!(list.selection(), Some("a"));
        assert!(list.move_selection(5));
        assert_eq!(list.selection(), Some("c"));
        assert!(!list.move_selection(5));
        assert!(list.move_selection_to_start());
        assert!(!list.move_selection_to_start());
    }
}
