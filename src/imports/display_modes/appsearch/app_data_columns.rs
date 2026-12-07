use crate::imports;
use imports::display_modes::appsearch::app_list::{AppDetails, AppRow, AppRuntimeType, ParsedEntry};
use imports::packed_string::PackedString;

/// The most apps that can be held, since `AppList` stores app indices as `u16`
pub const MAX_APPS: usize = u16::MAX as usize;

/// How many of the columns hold text (everything except the runtime types)
pub const NUM_STRING_COLUMNS: usize = 7;

/// The rarely searched text of every app (see `SearchField`). It's kept apart from the main columns because it's
/// stored in its own section of the app cache file, which is only read when the user first searches by one of these.
/// Both columns are lowercase, with their `;` separated values turned into spaces (empty for apps without any).
pub struct AppExtras {
    pub keywords_lower: PackedString,
    pub categories_lower: PackedString,
}

/// How many columns `AppExtras` holds
pub const NUM_EXTRA_COLUMNS: usize = 2;

impl AppExtras {
    /// Extras for `num_apps` apps that have no keywords or categories at all
    pub fn empty(num_apps: usize) -> Self {
        let make_empty_column = || {
            let mut column = PackedString::with_capacity(num_apps, 0);
            for _ in 0..num_apps {
                column.push("");
            }
            column
        };
        Self {
            keywords_lower: make_empty_column(),
            categories_lower: make_empty_column(),
        }
    }

    /// The columns in a fixed order (the order the cache file stores them in)
    pub fn get_columns(&self) -> [&PackedString; NUM_EXTRA_COLUMNS] {
        [&self.keywords_lower, &self.categories_lower]
    }
}

/// The data of every installed app, stored as parallel columns (index `i` is the same app in all of them).
/// Each column is only read by the code that needs it: drawing uses `display_names`, `runtime_types` & `icon_names`,
/// filtering uses `names_lower`, `generics_lower` & `runtime_types`, and launching uses `ids` & `execs`
/// (and the footer `comments`).
///
/// The columns are private, so they always have the same length. Apps are only added by `from_parsed`.
pub struct AppDataColumns {
    display_names: PackedString,
    names_lower: PackedString,
    generics_lower: PackedString,
    runtime_types: Vec<AppRuntimeType>,
    ids: PackedString,
    execs: PackedString,
    comments: PackedString,    // Empty for apps without a comment
    icon_names: PackedString,  // Empty for apps without an icon
    extras: Option<AppExtras>, // None until loaded (they're only kept in memory right after a scan, or once needed)
}

impl AppDataColumns {
    /// Splits the parsed apps into columns, keeping their order.
    /// Panics if there are more than `MAX_APPS` apps (indices are stored as `u16`).
    pub fn from_parsed(parsed: Vec<ParsedEntry>) -> Self {
        let num_apps = parsed.len();
        assert!(num_apps <= MAX_APPS, "too many apps: {num_apps} (max {MAX_APPS})");

        // Total text size of each column, so each one is allocated exactly once
        let (mut display_bytes, mut name_bytes, mut generic_bytes) = (0, 0, 0);
        let (mut id_bytes, mut exec_bytes, mut comment_bytes) = (0, 0, 0);
        let mut icon_bytes = 0;
        let (mut keyword_bytes, mut category_bytes) = (0, 0);
        for p in &parsed {
            keyword_bytes += p.keywords_lower.len();
            category_bytes += p.categories_lower.len();
            display_bytes += p.display_name.len();
            name_bytes += p.name_lower.len();
            generic_bytes += p.generic_name_lower.len();
            id_bytes += p.id.len();
            exec_bytes += p.exec.len();
            comment_bytes += p.comment.len();
            icon_bytes += p.icon_name.as_deref().map_or(0, str::len);
        }

        let mut columns = Self {
            display_names: PackedString::with_capacity(num_apps, display_bytes),
            names_lower: PackedString::with_capacity(num_apps, name_bytes),
            generics_lower: PackedString::with_capacity(num_apps, generic_bytes),
            runtime_types: Vec::with_capacity(num_apps),
            ids: PackedString::with_capacity(num_apps, id_bytes),
            execs: PackedString::with_capacity(num_apps, exec_bytes),
            comments: PackedString::with_capacity(num_apps, comment_bytes),
            icon_names: PackedString::with_capacity(num_apps, icon_bytes),
            extras: None,
        };
        let mut extras = AppExtras {
            keywords_lower: PackedString::with_capacity(num_apps, keyword_bytes),
            categories_lower: PackedString::with_capacity(num_apps, category_bytes),
        };
        for p in parsed {
            extras.keywords_lower.push(&p.keywords_lower);
            extras.categories_lower.push(&p.categories_lower);
            columns.display_names.push(&p.display_name);
            columns.names_lower.push(&p.name_lower);
            columns.generics_lower.push(&p.generic_name_lower);
            columns.runtime_types.push(p.runtime_type);
            columns.ids.push(&p.id);
            columns.execs.push(&p.exec);
            columns.comments.push(&p.comment);
            // Note: A missing icon is stored as empty text (the parser never keeps an empty `Icon=` value)
            columns.icon_names.push(p.icon_name.as_deref().unwrap_or(""));
        }
        columns.extras = Some(extras);
        columns
    }

    /// Rebuilds the columns from the parts returned by `get_string_columns` and `get_runtime_types`.
    /// Returns `None` if they aren't all the same length, or there are more than `MAX_APPS` apps.
    pub fn from_columns(
        string_columns: [PackedString; NUM_STRING_COLUMNS],
        runtime_types: Vec<AppRuntimeType>,
    ) -> Option<Self> {
        let num_apps = runtime_types.len();
        if num_apps > MAX_APPS || string_columns.iter().any(|column| column.get_num_strings() != num_apps) {
            return None;
        }
        let [
            display_names,
            names_lower,
            generics_lower,
            ids,
            execs,
            comments,
            icon_names,
        ] = string_columns;
        Some(Self {
            display_names,
            names_lower,
            generics_lower,
            runtime_types,
            ids,
            execs,
            comments,
            icon_names,
            extras: None,
        })
    }

    /// The keywords and categories, or None if they haven't been loaded (see `set_extras`)
    pub fn get_extras(&self) -> Option<&AppExtras> {
        self.extras.as_ref()
    }

    /// Provides the keywords and categories. Ignored (returns false) unless they're for the same number of apps
    pub fn set_extras(&mut self, extras: AppExtras) -> bool {
        let num_apps = self.get_len();
        let is_matching = extras
            .get_columns()
            .iter()
            .all(|column| column.get_num_strings() == num_apps);
        if is_matching {
            self.extras = Some(extras);
        }
        is_matching
    }

    /// The string columns, in a fixed order (the order `from_columns` takes them in)
    pub fn get_string_columns(&self) -> [&PackedString; NUM_STRING_COLUMNS] {
        [
            &self.display_names,
            &self.names_lower,
            &self.generics_lower,
            &self.ids,
            &self.execs,
            &self.comments,
            &self.icon_names,
        ]
    }

    pub fn get_runtime_types(&self) -> &[AppRuntimeType] {
        &self.runtime_types
    }

    pub fn get_len(&self) -> usize {
        self.names_lower.get_num_strings()
    }

    pub fn get_name_lower(&self, app_idx: usize) -> &str {
        self.names_lower.get(app_idx)
    }

    pub fn get_generic_name_lower(&self, app_idx: usize) -> &str {
        self.generics_lower.get(app_idx)
    }

    /// The launch command of the app (without field codes), in its original case
    pub fn get_exec(&self, app_idx: usize) -> &str {
        self.execs.get(app_idx)
    }

    pub fn get_runtime_type(&self, app_idx: usize) -> AppRuntimeType {
        self.runtime_types[app_idx]
    }

    /// The icon name (a theme name or path) of the app, or `None` if it has no icon
    pub fn get_icon_name(&self, app_idx: usize) -> Option<&str> {
        Some(self.icon_names.get(app_idx)).filter(|icon_name| !icon_name.is_empty())
    }

    /// The app at `app_idx`, as needed for drawing
    pub fn get_row(&self, app_idx: usize) -> AppRow<'_> {
        AppRow {
            display_name: self.display_names.get(app_idx),
            runtime_type: self.runtime_types[app_idx],
            icon_name: self.get_icon_name(app_idx),
        }
    }

    /// The app at `app_idx`, as needed for launching and the footer
    pub fn get_details(&self, app_idx: usize) -> AppDetails<'_> {
        AppDetails {
            id: self.ids.get(app_idx),
            exec: self.execs.get(app_idx),
            comment: self.comments.get(app_idx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AppDataColumns, NUM_STRING_COLUMNS};
    use crate::imports::display_modes::appsearch::app_list::AppRuntimeType;
    use crate::imports::packed_string::PackedString;

    fn column_of(texts: &[&str]) -> PackedString {
        let mut column = PackedString::with_capacity(texts.len(), texts.iter().map(|text| text.len()).sum());
        for text in texts {
            column.push(text);
        }
        column
    }

    /// Two apps' worth of columns, where the text of column `c` for app `i` is "c{c}-{i}"
    fn make_string_columns() -> [PackedString; NUM_STRING_COLUMNS] {
        std::array::from_fn(|col| column_of(&[&format!("c{col}-0"), &format!("c{col}-1")]))
    }

    #[test]
    fn matching_columns_are_rebuilt_in_order() {
        let mut string_columns = make_string_columns();
        string_columns[6] = column_of(&["", "c6-1"]); // The first app has no icon
        let runtime_types = vec![AppRuntimeType::Normal, AppRuntimeType::Flatpak];
        let columns = AppDataColumns::from_columns(string_columns, runtime_types).unwrap();

        assert_eq!(columns.get_len(), 2);
        assert_eq!(columns.get_name_lower(0), "c1-0");
        assert_eq!(columns.get_generic_name_lower(1), "c2-1");
        assert_eq!(columns.get_runtime_type(1), AppRuntimeType::Flatpak);

        let row = columns.get_row(1);
        assert_eq!((row.display_name, row.icon_name), ("c0-1", Some("c6-1")));
        assert_eq!(columns.get_icon_name(0), None);

        let details = columns.get_details(0);
        assert_eq!((details.id, details.exec, details.comment), ("c3-0", "c4-0", "c5-0"));

        // Handing back the parts it gives out is a no-op
        let parts = columns.get_string_columns();
        assert_eq!(parts[0].get(1), "c0-1");
        assert_eq!(columns.get_runtime_types().len(), 2);

        // No apps at all is fine too
        let no_columns: [PackedString; NUM_STRING_COLUMNS] = std::array::from_fn(|_| column_of(&[]));
        assert_eq!(AppDataColumns::from_columns(no_columns, vec![]).unwrap().get_len(), 0);
    }

    #[test]
    fn columns_of_different_lengths_are_refused() {
        let runtime_types = vec![AppRuntimeType::Normal; 2];

        // Any one string column being the wrong length is enough
        for short_col in 0..NUM_STRING_COLUMNS {
            let mut string_columns = make_string_columns();
            string_columns[short_col] = column_of(&["only one"]);
            assert!(
                AppDataColumns::from_columns(string_columns, runtime_types.clone()).is_none(),
                "column {short_col} being too short was accepted"
            );
        }

        // And so is the runtime types being the wrong length
        for num_types in [0, 1, 3] {
            let wrong_types = vec![AppRuntimeType::Normal; num_types];
            assert!(AppDataColumns::from_columns(make_string_columns(), wrong_types).is_none());
        }
    }
}
