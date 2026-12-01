pub mod app_data_columns;
pub mod app_list;
mod launch;

use crate::imports;
use app_list::{AppList, AppRow, AppRuntimeType, print_desktop_entry_info};
use imports::caching::{appsearch_cache, icon_theme_cache};
use imports::config::{appsearch as appconf, shared as sconf};
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};
use imports::icons::atlas::{IconAtlas, build_icon_key};
use imports::icons::loader::IconLoader;
use imports::layout::{ContentRegions, Rect};
use imports::list_selection::ListSelection;
use imports::redraw::RedrawFlags;
use imports::renderer::{ModeIndicator, Renderer};
use imports::system_access::show_notification;
use imports::text_rendering::{Overflow, pick_text_color};
use launch::launch;

/// Draws one app entry's content (icon, name and type indicator) inside `list_row_rect`.
/// Note: Everything stays inside the row's rect, so a row can be re-drawn alone
fn draw_app_row(
    renderer: &mut Renderer,
    icons: &mut IconAtlas,
    list_row_rect: Rect,
    app_index: usize,
    app: AppRow,
    is_selected: bool,
) {
    // Get inset region for drawing icon & text (+ divider line)
    let entry_draw_rect = list_row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);

    // Draw app icon on far left
    if appconf::DRAW_ICONS {
        let icon_y_cen = entry_draw_rect.y + (entry_draw_rect.h - sconf::ICON_SIZE) / 2;
        renderer.display_buffer.draw_icon(
            icons.get_pixels(app_index, app.icon_name, &mut renderer.icon_loader),
            sconf::ICON_SIZE,
            (entry_draw_rect.x, icon_y_cen),
        );
    }

    // Decide where to place app name text
    let icon_spacing = if appconf::DRAW_ICONS {
        sconf::ICON_SIZE + sconf::ICON_TEXT_GAP
    } else {
        0
    };

    // Draw app name (to the right of the icon)
    let name_rect = entry_draw_rect.skip_left(icon_spacing);
    if !imports::config::debug::HIDE_APPNAMES {
        let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
        renderer.list_text.draw_text(
            &mut renderer.display_buffer,
            app.display_name,
            name_rect,
            txt_color,
            Overflow::Clip,
        );
    }

    // Draw app type indicator (e.g. flatpak/terminal) if needed on far right
    if appconf::INDICATE_APP_TYPES {
        if let Some(app_type) = app.runtime_type.get_indicator_label() {
            renderer.list_text.draw_text_right(
                &mut renderer.display_buffer,
                app_type,
                name_rect,
                sconf::DIM_TXT_BGR,
                Overflow::Clip,
            );
        }
    }
}

/// The default mode: the list of installed apps, filtered by the query, where Enter launches the selected one.
pub struct AppSearchMode {
    apps_list: AppList, // Re-filtered whenever the query changes
    icons: IconAtlas,   // App icons (the slot of each is its app's index), loaded on first use
    content_region: ContentRegions,
}

impl AppSearchMode {
    pub fn new(renderer: &mut Renderer) -> Self {
        let (apps_list, icon_slots) = AppList::read_system_entries(
            appconf::TERMINAL_EXEC.is_some(),
            &build_icon_key(sconf::ICON_SIZE),
            IconAtlas::get_bytes_per_icon(sconf::ICON_SIZE),
        );

        let icons = IconAtlas::new(sconf::ICON_SIZE, apps_list.get_num_apps(), icon_slots);
        Self {
            apps_list,
            icons,
            content_region: renderer.layout.get_content_regions(0),
        }
    }

    /// Get total count of entries in the current (filtered) listing
    pub fn get_num_queried(&self) -> usize {
        self.apps_list.get_num_queried()
    }

    /// Prints (and shows a notification of) where the selected app's desktop file is
    pub fn debug_desktop_entry(&self, icon_loader: &mut IconLoader) {
        if let Some((app, details)) = self.apps_list.get_selection() {
            println!();
            println!("--- {} ---", app.display_name);
            let desktop_path = print_desktop_entry_info(details.id);
            self.icons.print_info(app.icon_name, icon_loader);
            let path_text =
                desktop_path.map_or_else(|| "desktop file not found".to_string(), |p| p.display().to_string());
            show_notification(app.display_name, &path_text, 15000);
        }
    }
}

impl Mode for AppSearchMode {
    /// Saves the icons that were newly loaded this run
    fn save_caches(&self) {
        self.icons.save_cache_if_changed();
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

    fn get_row_key(&self, slot: usize) -> Option<u32> {
        let (app_index, _, _) = self
            .apps_list
            .get_visible_row(slot, self.content_region.num_list_rows)?;
        Some(app_index as u32)
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        let num_rows = self.content_region.num_list_rows;
        let is_moved = match request {
            SelectionChangeRequest::JumpRows(delta) => self.apps_list.move_selection(delta, num_rows),
            SelectionChangeRequest::ToStart => self.apps_list.move_selection_to_start(num_rows),
            SelectionChangeRequest::ToEnd => self.apps_list.move_selection_to_end(num_rows),
            SelectionChangeRequest::ToVisibleStart => self.apps_list.move_selection_to_visible_start(num_rows),
            SelectionChangeRequest::ToVisibleEnd => self.apps_list.move_selection_to_visible_end(num_rows),
        };
        (RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER).when(is_moved)
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some((app, details)) = self.apps_list.get_selection() else {
            return EnterAction::Stay;
        };
        match launch(details, app.runtime_type == AppRuntimeType::Terminal) {
            Ok(()) => EnterAction::Exit,
            // Stay open so a broken entry doesn't make the launcher vanish silently.
            Err(err) => {
                eprintln!("Failed to launch {}: {err}", app.display_name);
                EnterAction::Stay
            }
        }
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

    fn draw_row_foreground(&mut self, renderer: &mut Renderer, slot: usize) {
        let num_rows = self.content_region.num_list_rows;
        let Some((app_index, app, is_selected)) = self.apps_list.get_visible_row(slot, num_rows) else {
            return;
        };
        let list_row_rect = self.content_region.get_list_row_rect(slot);
        draw_app_row(renderer, &mut self.icons, list_row_rect, app_index, app, is_selected);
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
