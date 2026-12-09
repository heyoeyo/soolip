//! Re-uses earlier search results when the query is edited, instead of re-scanning every item each time.
//!
//! This relies on one property of the matching in `query_match`: if a query doesn't match an item, then that query with
//! more text added at the end can't match it either. So when the new query starts with an earlier one, only the items
//! that matched the earlier one need to be checked. A few earlier results are kept, so deleting text can go back to
//! them without any scanning (e.g. results for "f", "fi", "fir" are kept while typing, then backspacing is free).

/// Index of an item in the list being searched. Note: Switch this to u32 if a list could pass 65535 items
pub type CandidateIdx = u16;

const MAX_LEVELS: usize = 8; // How many earlier queries are kept, this is how far deleting can go back for free

/// The items that matched one (lowercase) query
struct Level {
    query_lower: String,
    candidate_idxs: Vec<CandidateIdx>, // Ascending
}

pub struct QueryNarrowing {
    levels: Vec<Level>,       // Oldest first, each query starts with the one before it
    spare_levels: Vec<Level>, // Dropped levels, kept so their storage can be re-used
}

impl QueryNarrowing {
    pub fn new() -> Self {
        Self {
            levels: Vec::with_capacity(MAX_LEVELS),
            spare_levels: Vec::with_capacity(MAX_LEVELS),
        }
    }

    /// Returns the (ascending) indices of the items matching `query_lower`, from `0..num_items`, where `is_match` says
    /// if one item matches. Only the best earlier result that can be re-used is scanned (all items if there's none),
    /// and the result is kept for later calls.
    /// Note: Results are only valid for the same items, so call `invalidate` whenever the items (or the way they're
    /// matched) change. An empty query should be handled by the caller, since it matches everything.
    pub fn narrow(
        &mut self,
        query_lower: &str,
        num_items: usize,
        mut is_match: impl FnMut(CandidateIdx) -> bool,
    ) -> &[CandidateIdx] {
        // Earlier levels that this query doesn't extend can't be used (and aren't on the path back to earlier queries)
        while self
            .levels
            .last()
            .is_some_and(|level| !query_lower.starts_with(&level.query_lower))
        {
            let dropped_level = self.levels.pop().expect("checked by the loop condition");
            self.spare_levels.push(dropped_level);
        }

        // The same query again (e.g. after a tab switch), nothing to do
        if self.levels.last().is_some_and(|level| level.query_lower == query_lower) {
            return &self.levels.last().expect("checked above").candidate_idxs;
        }

        let mut new_level = self
            .spare_levels
            .pop()
            .unwrap_or_else(|| Level { query_lower: String::new(), candidate_idxs: Vec::new() });
        new_level.query_lower.clear();
        new_level.query_lower.push_str(query_lower);
        new_level.candidate_idxs.clear();
        match self.levels.last() {
            Some(prior_level) => new_level
                .candidate_idxs
                .extend(prior_level.candidate_idxs.iter().copied().filter(|&idx| is_match(idx))),
            None => {
                let num_items = CandidateIdx::try_from(num_items).expect("more items than `CandidateIdx` can index");
                new_level
                    .candidate_idxs
                    .extend((0..num_items).filter(|&idx| is_match(idx)));
            }
        }

        // Note: Dropping the oldest level is safe, it just means a later (shorter) query has to scan more
        if self.levels.len() >= MAX_LEVELS {
            let dropped_level = self.levels.remove(0);
            self.spare_levels.push(dropped_level);
        }
        self.levels.push(new_level);
        &self.levels.last().expect("just pushed").candidate_idxs
    }

    /// Forgets all results, for when the items (or the way they're matched) have changed
    pub fn invalidate(&mut self) {
        self.spare_levels.append(&mut self.levels);
    }

    #[cfg(test)]
    fn get_num_levels(&self) -> usize {
        self.levels.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{CandidateIdx, MAX_LEVELS, QueryNarrowing};

    const ITEMS: [&str; 5] = ["apple", "apricot", "banana", "grape", "pineapple"];

    /// Narrows over `ITEMS` with a substring match, also reports how many items were checked
    fn narrow_items(narrowing: &mut QueryNarrowing, query_lower: &str) -> (Vec<CandidateIdx>, usize) {
        let mut num_checked = 0;
        let found = narrowing
            .narrow(query_lower, ITEMS.len(), |idx| {
                num_checked += 1;
                ITEMS[idx as usize].contains(query_lower)
            })
            .to_vec();
        (found, num_checked)
    }

    #[test]
    fn first_query_checks_everything() {
        let mut narrowing = QueryNarrowing::new();
        assert_eq!(narrow_items(&mut narrowing, "ap"), (vec![0, 1, 3, 4], 5));
    }

    #[test]
    fn extended_query_only_checks_prior_matches() {
        let mut narrowing = QueryNarrowing::new();
        narrow_items(&mut narrowing, "ap");
        assert_eq!(narrow_items(&mut narrowing, "app"), (vec![0, 4], 4));
        assert_eq!(narrow_items(&mut narrowing, "appl"), (vec![0, 4], 2));
    }

    #[test]
    fn deleting_goes_back_to_prior_results_without_checking() {
        let mut narrowing = QueryNarrowing::new();
        for query in ["a", "ap", "app"] {
            narrow_items(&mut narrowing, query);
        }
        assert_eq!(narrow_items(&mut narrowing, "ap"), (vec![0, 1, 3, 4], 0));
        assert_eq!(narrow_items(&mut narrowing, "a"), (vec![0, 1, 2, 3, 4], 0));
    }

    #[test]
    fn unrelated_edit_scans_everything() {
        let mut narrowing = QueryNarrowing::new();
        narrow_items(&mut narrowing, "app");
        assert_eq!(narrow_items(&mut narrowing, "pp"), (vec![0, 4], 5));
        // Also true for editing the middle of a query
        narrow_items(&mut narrowing, "ana");
        assert_eq!(narrow_items(&mut narrowing, "an"), (vec![2], 5));
    }

    #[test]
    fn same_query_again_checks_nothing() {
        let mut narrowing = QueryNarrowing::new();
        narrow_items(&mut narrowing, "gr");
        assert_eq!(narrow_items(&mut narrowing, "gr"), (vec![3], 0));
    }

    #[test]
    fn oldest_level_is_dropped_past_the_limit() {
        let mut narrowing = QueryNarrowing::new();
        // Each query extends the last ("p", "pp", ...), one more than the limit
        for num_chars in 1..=MAX_LEVELS + 1 {
            narrow_items(&mut narrowing, &"p".repeat(num_chars));
        }
        assert_eq!(narrowing.get_num_levels(), MAX_LEVELS);
        // "pp" is still kept, but "p" is gone so going back to it has to scan everything
        assert_eq!(narrow_items(&mut narrowing, "pp").1, 0);
        assert_eq!(narrow_items(&mut narrowing, "p").1, 5);
    }

    #[test]
    fn invalidating_forgets_everything() {
        let mut narrowing = QueryNarrowing::new();
        narrow_items(&mut narrowing, "ap");
        narrowing.invalidate();
        assert_eq!(narrowing.get_num_levels(), 0);
        assert_eq!(narrow_items(&mut narrowing, "app"), (vec![0, 4], 5));
    }
}
