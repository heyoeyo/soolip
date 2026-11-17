mod app_list;
mod launch;

use crate::imports;
use app_list::{AppList, print_desktop_entry_info};
use imports::config::{appsearch as appconf, shared as sconf};
use imports::display_modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::icons::icon_set::IconSet;
use imports::icons::loader::IconLoader;
use imports::layout::ContentRegions;
use imports::renderer::Renderer;
use imports::system_access::show_notification;
use launch::launch;

/// The default mode: the list of installed apps, filtered by the query, where Enter launches the selected one.
pub struct AppSearchMode {
    apps_list: AppList,          // Re-filtered whenever the query changes
    icons: IconSet,              // App icons, loaded on first use
    icon_atlas_start_idx: usize, // Index of the first icon data entry belonging to apps
    content_region: ContentRegions,
}

impl AppSearchMode {
    pub fn new(renderer: &mut Renderer) -> Self {
        let (apps_list, icon_names) = AppList::read_system_entries(appconf::TERMINAL_EXEC.is_some());
        let mut icons = IconSet::new(sconf::ICON_SIZE);
        let icon_atlas_start_idx = icons.append_app_names(icon_names);

        Self {
            apps_list,
            icons,
            icon_atlas_start_idx,
            content_region: renderer.layout.get_content_regions(0),
        }
    }

    /// Get total count of entries in the current (filtered) listing
    pub fn get_num_queried(&self) -> usize {
        self.apps_list.get_num_queried()
    }

    /// Prints (and shows a notification of) where the selected app's desktop file is
    pub fn debug_desktop_entry(&self, icon_loader: &mut IconLoader) {
        if let Some((app_index, app, details)) = self.apps_list.get_selection() {
            println!();
            println!("--- {} ---", app.name);
            let desktop_path = print_desktop_entry_info(&details.id);
            self.icons
                .print_info(self.icon_atlas_start_idx + app_index, icon_loader);
            let path_text =
                desktop_path.map_or_else(|| "desktop file not found".to_string(), |p| p.display().to_string());
            show_notification(&app.name, &path_text, 15000);
        }
    }
}

impl Mode for AppSearchMode {
    fn on_alt_enter(&mut self, _query_str: &str) -> bool {
        // Reports the 'exec' command for the selected application
        if let Some((_, app, details)) = self.apps_list.get_selection() {
            println!();
            println!("{} exec:", app.name);
            println!("{}", details.exec);
            show_notification(&app.name, &details.exec, 10000);
        }
        false
    }

    fn on_query_changed(&mut self, query_str: &str) {
        self.apps_list.order_by_query(query_str);
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> bool {
        let num_rows = self.content_region.num_list_rows;
        match request {
            SelectionChangeRequest::JumpRows(delta) => self.apps_list.move_selection(delta, num_rows),
            SelectionChangeRequest::ToStart => self.apps_list.move_selection_to_start(num_rows),
            SelectionChangeRequest::ToEnd => self.apps_list.move_selection_to_end(num_rows),
        }
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some((_, app, details)) = self.apps_list.get_selection() else {
            return EnterAction::Stay;
        };
        match launch(details) {
            Ok(()) => EnterAction::Exit,
            // Stay open so a broken entry doesn't make the launcher vanish silently.
            Err(err) => {
                eprintln!("Failed to launch {}: {err}", app.name);
                EnterAction::Stay
            }
        }
    }

    fn draw(&mut self, renderer: &mut Renderer) {
        let visible_entries = self.apps_list.get_visible_entries(self.content_region.num_list_rows);
        for (row_idx, (app_index, app, is_selected)) in visible_entries.enumerate() {
            // Get inset region for drawing icon & text (+ divider line)
            let list_row_rect = self.content_region.get_list_row_rect(row_idx);
            let entry_draw_rect = list_row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
            renderer.draw_list_row_background(list_row_rect, is_selected);

            // Draw app icon on far left
            let icon_y_cen = entry_draw_rect.y + (entry_draw_rect.h - sconf::ICON_SIZE) / 2;
            renderer.display_buffer.draw_icon(
                self.icons
                    .get_pixels(self.icon_atlas_start_idx + app_index, &mut renderer.icon_loader),
                sconf::ICON_SIZE,
                (entry_draw_rect.x, icon_y_cen),
            );

            // Draw app name (to the right of the icon)
            let name_rect = entry_draw_rect.skip_left(sconf::ICON_SIZE + sconf::ICON_TEXT_GAP);
            renderer
                .list_text
                .draw_text(&mut renderer.display_buffer, &app.name, name_rect, None);

            // Draw app type indicator (e.g. flatpak/terminal) if needed on far right
            if appconf::INDICATE_APP_TYPES {
                if let Some(app_type) = &app.type_indicator {
                    renderer.list_text.draw_text_right(
                        &mut renderer.display_buffer,
                        app_type,
                        name_rect,
                        Some(sconf::DIM_TXT_BGR),
                    );
                }
            }
        }

        // Draw comment text into footer
        if let Some((_, _, details)) = self.apps_list.get_selection() {
            if let Some(comment) = &details.comment {
                let footer_text_rect = renderer.layout.footer.inset_xy(sconf::FOOTER_PADDING_X, 0);
                // Shorten the comment to fit the footer (only the selected one, so it's cheap)
                let comment_trunc = renderer
                    .footer_text
                    .truncate_to_width_from_right(comment, footer_text_rect.w);
                renderer.footer_text.draw_text(
                    &mut renderer.display_buffer,
                    &comment_trunc,
                    footer_text_rect,
                    Some(sconf::DIM_TXT_BGR),
                );
            }
        }
    }
}
