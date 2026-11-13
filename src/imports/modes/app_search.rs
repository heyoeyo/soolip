mod app_list;
mod launch;

use crate::imports;
use app_list::{AppList, print_desktop_entry_info};
use imports::config as cfg;
use imports::icons::IconData;
use imports::modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::renderer::Renderer;
use imports::system_access::show_notification;
use launch::launch;

/// The default mode: the list of installed apps, filtered by the query, where Enter launches the selected one.
pub struct AppSearchMode {
    apps_list: AppList,          // Re-filtered whenever the query changes
    icon_atlas_start_idx: usize, // Index of the first icon data entry belonging to apps
}

impl AppSearchMode {
    pub fn new(renderer: &mut Renderer) -> Self {
        let (mut apps_list, icon_names) = AppList::read_system_entries(cfg::TERMINAL_EXEC);
        let icon_atlas_start_idx = renderer.icons.append_app_names(icon_names);

        // Comments are shortened to the footer's width once here, not on every draw.
        let footer_text_w = renderer.layout.footer.inset(cfg::FOOTER_PADDING_X, 0).w;
        apps_list.map_comments(|c| renderer.footer_text.truncate_to_width_from_right(c, footer_text_w));

        Self { apps_list, icon_atlas_start_idx }
    }

    /// Get total count of entries in the current (filtered) listing
    pub fn get_num_queried(&self) -> usize {
        self.apps_list.get_num_queried()
    }

    /// Prints (and shows a notification of) where the selected app's desktop file is
    pub fn debug_desktop_entry(&self, icons: &mut IconData) {
        if let Some((app_index, app, details)) = self.apps_list.get_selection() {
            println!();
            println!("--- {} ---", app.name);
            let desktop_path = print_desktop_entry_info(&details.id);
            icons.print_info(self.icon_atlas_start_idx + app_index);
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
        match request {
            SelectionChangeRequest::JumpRows(delta) => self.apps_list.move_selection(delta, cfg::NUM_ROWS),
            SelectionChangeRequest::ToStart => self.apps_list.move_selection_to_start(cfg::NUM_ROWS),
            SelectionChangeRequest::ToEnd => self.apps_list.move_selection_to_end(cfg::NUM_ROWS),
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
        for (row, (app_index, app, is_selected)) in self.apps_list.get_visible_entries(cfg::NUM_ROWS).enumerate() {
            let row_rect = renderer.layout.list_row(row);
            // Content is padded from the row itself, independent of the highlight's inset.
            let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            if is_selected {
                renderer.draw_selected_region(row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y));
            }

            // Icons load on first sight (visible rows only) and are cached.
            // Missing icons (including apps with no `Icon=`) draw the placeholder.
            let icon_y = content_rect.y + (content_rect.h - cfg::ICON_SIZE) / 2;
            renderer.display_buffer.draw_icon(
                renderer.icons.get_pixels(self.icon_atlas_start_idx + app_index),
                cfg::ICON_SIZE,
                (content_rect.x, icon_y),
            );

            // The text always leaves room for an icon so names line up
            // whether or not an icon was found.
            let name_rect = content_rect.skip_left(cfg::ICON_SIZE + cfg::ICON_TEXT_GAP);
            renderer
                .list_text
                .draw_text(&mut renderer.display_buffer, &app.name, name_rect, None);

            if cfg::INDICATE_APP_TYPES {
                if let Some(app_type) = &app.type_indicator {
                    renderer.list_text.draw_text_right(
                        &mut renderer.display_buffer,
                        app_type,
                        name_rect,
                        Some(cfg::DIM_TXT_COLOR_BGR),
                    );
                }
            }
        }

        // Draw comment text
        if let Some((_, _, details)) = self.apps_list.get_selection() {
            if let Some(comment) = &details.comment {
                let footer_text_rect = renderer.layout.footer.inset(cfg::FOOTER_PADDING_X, 0);
                renderer.footer_text.draw_text(
                    &mut renderer.display_buffer,
                    comment,
                    footer_text_rect,
                    Some(cfg::DIM_TXT_COLOR_BGR),
                );
            }
        }
    }
}
