use crate::imports;
use imports::caching::{appsearch_cache, icon_theme_cache};
use imports::config::{appsearch as appconf, shared as sconf};
use imports::display_modes::appsearch::app_list::{AppList, AppRow, AppRuntimeType, SearchField, find_desktop_file};
use imports::display_modes::appsearch::launch::LaunchRequest;
use imports::display_modes::appsearch::usage::AppUsage;
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};
use imports::icons::atlas::{IconAtlas, build_icon_key};
use imports::icons::loader::IconLoader;
use imports::layout::{ContentRegions, ListRowRegions, Rect};
use imports::list_selection::ListSelection;
use imports::redraw::{RedrawFlags, RowParts};
use imports::rendering::{InputBadge, ModeIndicator, Renderer};
use imports::system_access::{copy_to_clipboard, show_in_file_manager, show_notification};
use imports::text_rendering::{Overflow, pick_text_color};

const NAME_INK_PART: usize = 0; // The app name's index in a row's text slots (see `Renderer::row_text_slots`)
const INDICATOR_INK_PART: usize = 1; // The type indicator's index in a row's text slots
const ICON_PART: usize = 2; // The app icon's index in a row's text slots (tracked like text, so it can be copied)

/// Draws the app's icon, centered vertically in the row's icon cell
fn draw_app_icon(
    renderer: &mut Renderer,
    icons: &mut IconAtlas,
    row_slot: usize,
    icon_cell: Rect,
    app_index: usize,
    app: AppRow,
) {
    if !sconf::DRAW_ICONS {
        return;
    }
    // Note: The cell is narrowed to the icon's width, so the icon stays left-aligned
    let narrow_cell = Rect::new((icon_cell.x, icon_cell.y), (sconf::ICON_SIZE, icon_cell.h));
    let changed_rect =
        renderer.list.row_ink_slots[row_slot][ICON_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            let icon_pixels = icons.get_pixels(app_index, app.icon_name, &mut renderer.icon_loader);
            Some(buffer.draw_icon(icon_pixels, sconf::ICON_SIZE, narrow_cell))
        });
    renderer.overlay.add_damage_opt(changed_rect);
}

/// Draws the app's name (in the selected/unselected color) through the row's name slot, which clears the old name
fn draw_app_name(renderer: &mut Renderer, row_slot: usize, text_cell: Rect, app: AppRow, is_selected: bool) {
    if imports::config::debug::HIDE_APPNAMES {
        return;
    }
    let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
    let changed_rect =
        renderer.list.row_ink_slots[row_slot][NAME_INK_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            renderer
                .text
                .medium
                .draw_text(buffer, app.display_name, text_cell, txt_color, Overflow::Clip)
        });
    renderer.overlay.add_damage_opt(changed_rect);
}

/// Draws the app type indicator (e.g. flatpak/terminal) at the right of its cell, if the app has one
/// Note: It's tracked in a slot like the name is, so the damage covers just the indicator's ink
fn draw_app_indicator(renderer: &mut Renderer, row_slot: usize, indicator_cell: Rect, app: AppRow) {
    if !appconf::INDICATE_APP_TYPES {
        return;
    }
    if let Some(app_type) = app.runtime_type.get_indicator_label() {
        let changed_rect =
            renderer.list.row_ink_slots[row_slot][INDICATOR_INK_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
                renderer.text.medium.draw_text_right(
                    buffer,
                    app_type,
                    indicator_cell,
                    sconf::DIM_TXT_BGR,
                    Overflow::Clip,
                )
            });
        renderer.overlay.add_damage_opt(changed_rect);
    }
}

/// Where each part of an app row goes. Note: Everything stays inside the row's rect, so a row can be re-drawn alone
fn get_app_row_regions(list_row_rect: Rect) -> ListRowRegions {
    ListRowRegions::new(list_row_rect, sconf::DRAW_ICONS, appconf::INDICATOR_SLOT_W)
}

/// The default mode: the list of installed apps, filtered by the query, where Enter launches the selected one.
pub struct AppSearchMode {
    apps_list: AppList, // Re-filtered whenever the query changes
    icons: IconAtlas,   // App icons (the slot of each is its app's index), loaded on first use
    content_region: ContentRegions,
    usage: Option<AppUsage>, // None when usage filtering is disabled
}

impl AppSearchMode {
    pub fn new(renderer: &mut Renderer) -> Self {
        let (mut apps_list, icon_slots) = AppList::read_system_entries(
            appconf::TERMINAL_EXEC.is_some(),
            &build_icon_key(sconf::ICON_SIZE),
            IconAtlas::get_bytes_per_icon(sconf::ICON_SIZE),
        );

        let usage = appconf::USAGE_FILTER_ENABLED.then(AppUsage::load);
        if let Some(usage) = &usage {
            apps_list.set_usage(usage);
            apps_list.order_by_query("");
        }

        let icons = IconAtlas::new(sconf::ICON_SIZE, apps_list.get_num_apps(), icon_slots);
        Self {
            apps_list,
            icons,
            content_region: renderer.layout.get_content_regions(0),
            usage,
        }
    }

    /// Get total count of entries in the current (filtered) listing
    pub fn get_num_queried(&self) -> usize {
        self.apps_list.get_num_queried()
    }

    /// Prints (and shows a notification of) where the selected app's icon is
    pub fn debug_icon_path(&self, icon_loader: &mut IconLoader) {
        if let Some((app, _)) = self.apps_list.get_selection() {
            let icon_text = self.icons.get_icon_path(app.icon_name, icon_loader);
            println!("{} icon:\n{}", app.display_name, icon_text);
            show_notification(&format!("{} - Icon:", app.display_name), &icon_text, 15000);
        }
    }

    /// Opens the file manager at the selected app's desktop file. Returns true if it was opened
    pub fn show_desktop_file(&self) -> bool {
        let Some((app, details)) = self.apps_list.get_selection() else {
            return false;
        };
        let Some(desktop_path) = find_desktop_file(details.id) else {
            show_notification(app.display_name, "desktop file not found", 5000);
            return false;
        };
        if let Err(err) = show_in_file_manager(&desktop_path) {
            eprintln!("Failed to show {}: {err}", desktop_path.display());
            return false;
        }
        true
    }
}

impl Mode for AppSearchMode {
    /// Copies the selected app's exec command to the clipboard (and notifies)
    fn on_copy(&mut self) {
        let Some((_, details)) = self.apps_list.get_selection() else {
            return;
        };
        match copy_to_clipboard(details.exec) {
            Ok(()) => show_notification("Copied exec:", details.exec, 5000),
            Err(err) => eprintln!("Failed to copy exec to clipboard: {err}"),
        }
    }

    /// Saves the icons that were newly loaded this run, and the usage if it changed
    fn save_caches(&self) {
        self.icons.save_cache_if_changed();
        if let Some(usage) = &self.usage {
            usage.save_if_changed();
        }
    }

    /// 'Save' the currently highlighted app entry. This pins it to the top of the list on empty queries
    fn on_save(&mut self, _query_str: &str) -> bool {
        // Bail if usage is not being used (we can't record which apps are saved)
        let Some(usage) = &mut self.usage else {
            return false;
        };

        // Bail if there's no selected app (this can happen with a bad query input, for example)
        let Some((_, details)) = self.apps_list.get_selection() else {
            return false;
        };
        usage.pin(details.id);
        self.apps_list.set_usage(usage);
        true
    }

    /// Clears the selected app's pin and launch count, so it goes back to its regular (alphabetical) place
    fn on_hide(&mut self, query_str: &str) -> bool {
        let Some(usage) = &mut self.usage else {
            return false;
        };
        let Some((_, details)) = self.apps_list.get_selection() else {
            return false;
        };
        if !usage.forget(details.id) {
            return false;
        }
        self.apps_list.set_usage(usage);
        self.apps_list.order_by_query(query_str);
        true
    }

    /// Throws away the saved caches (and what was loaded from them), so everything is loaded again from scratch.
    /// Note: The app list itself isn't re-scanned until the next launch, only the icons are reloaded right away
    fn on_clear_caches(&mut self) -> bool {
        self.icons.clear_cache();
        if let Err(err) = appsearch_cache::clear_app_cache_file() {
            eprintln!("Failed to remove the app cache: {err}");
        }
        if let Err(err) = icon_theme_cache::clear_icon_theme_cache_file() {
            eprintln!("Failed to remove the icon theme cache: {err}");
        }
        true
    }

    fn on_alt_enter(&mut self, _query_str: &str) -> bool {
        // Reports the 'exec' command for the selected application
        if let Some((app, details)) = self.apps_list.get_selection() {
            println!();
            println!("{} exec:", app.display_name);
            println!("{}", details.exec);
            show_notification(app.display_name, details.exec, 10000);
        }
        false
    }

    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        self.apps_list.order_by_query(query_str);
        RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER
    }

    /// Tab switches which field the query is matched against (name, exec, ...)
    fn on_tab(&mut self, query_str: &str) -> RedrawFlags {
        let next_field = self.apps_list.get_search_field().get_next();
        if next_field.needs_extras() {
            // Note: Keywords & categories are only read from the cache file the first time they're needed
            self.apps_list.ensure_extras(self.icons.get_cache_slots());
        }
        self.apps_list.set_search_field(next_field);

        // Note: QUERY is what redraws the badge. With an empty query every field gives the same list, so it's left
        // alone (which also keeps the selection where it is)
        if query_str.is_empty() {
            return RedrawFlags::QUERY;
        }
        self.apps_list.order_by_query(query_str);
        RedrawFlags::QUERY | RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER
    }

    fn get_input_badge(&self) -> Option<InputBadge> {
        let search_field = self.apps_list.get_search_field();
        if search_field == SearchField::Name && !appconf::SHOW_DEFAULT_BADGE {
            return None;
        }
        Some(InputBadge {
            text_str: search_field.get_badge_label(),
            bg_color_bgra: appconf::SEARCH_FIELD_BADGE_BG_BGRA,
            txt_color_bgr: sconf::INPUT_BADGE_TXT_BGR,
        })
    }

    fn get_row_key(&self, slot: usize) -> Option<u32> {
        let (app_index, _, _) = self
            .apps_list
            .get_visible_row(slot, self.content_region.num_list_rows)?;
        Some(app_index as u32)
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        let num_rows = self.content_region.num_list_rows;
        let is_moved = self.apps_list.apply_selection_request(request, num_rows);
        (RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER).when(is_moved)
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some((app, details)) = self.apps_list.get_selection() else {
            return EnterAction::Stay;
        };
        let request = LaunchRequest {
            app_id: details.id.to_string(),
            display_name: app.display_name.to_string(),
            exec: details.exec.to_string(),
            needs_terminal: app.runtime_type == AppRuntimeType::Terminal,
        };
        // Note: Counted before the launcher runs the request (which may fail, rarely). Saved on exit (see
        // `save_caches`)
        if let Some(usage) = &mut self.usage {
            usage.record_launch(details.id, appconf::USAGE_FILTER_HALVING_THRESHOLD);
        }
        EnterAction::LaunchApp(request)
    }

    fn get_mode_indicator(&self) -> ModeIndicator<'_> {
        ModeIndicator::Glyph(ActiveMode::AppSearch.get_trigger())
    }

    fn get_placeholder(&self) -> &'static str {
        appconf::PLACEHOLDER_TEXT
    }

    fn get_content_regions(&self) -> ContentRegions {
        self.content_region
    }

    fn get_list_selection(&self) -> ListSelection {
        self.apps_list.get_list_selection()
    }

    fn get_total_rows(&self) -> usize {
        self.apps_list.get_num_rows()
    }

    fn get_num_visible_rows(&self) -> usize {
        self.apps_list.get_num_visible(self.content_region.num_list_rows)
    }

    fn draw_row_parts(&mut self, renderer: &mut Renderer, slot: usize, parts: RowParts) {
        let num_rows = self.content_region.num_list_rows;
        let Some((app_index, app, is_selected)) = self.apps_list.get_visible_row(slot, num_rows) else {
            return;
        };
        let row_regions = get_app_row_regions(self.content_region.get_list_row_rect(slot));
        if parts.contains(RowParts::STATIC) {
            draw_app_icon(renderer, &mut self.icons, slot, row_regions.icon, app_index, app);
            draw_app_indicator(renderer, slot, row_regions.indicator, app);
        }
        if parts.contains(RowParts::TEXT) {
            draw_app_name(renderer, slot, row_regions.text, app, is_selected);
        }
    }

    fn draw_footer(&mut self, renderer: &mut Renderer) {
        // Draw comment text into footer
        if let Some((_, details)) = self.apps_list.get_selection() {
            if !details.comment.is_empty() {
                renderer.draw_footer_text(details.comment, sconf::DIM_TXT_BGR, Overflow::EllipsisRight);
            }
        }
    }
}
