//! The category tabs above the clipboard entries: the kinds they filter by, and how they're drawn
//! Note: Tab drawing is stateless — the mode passes in its active tab and query focus, so this module stays a leaf

use super::store::EntryKind;
use super::ui_icons::{CBUiIcons, UiIconData};

use crate::imports;
use imports::config::{clipboard as cbconf, shared as sconf};
use imports::layout::{ContentRegions, Rect};
use imports::rendering::Renderer;
use imports::text_rendering::{Overflow, pick_text_color};

/// The category filters shown as tabs above the entries. Declared in display order (left to right)
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ClipboardTab {
    Favorite,
    All,
    File,
    Url,
    Text,
}

impl ClipboardTab {
    pub(super) const TABS: [ClipboardTab; 5] = [
        ClipboardTab::Favorite,
        ClipboardTab::All,
        ClipboardTab::File,
        ClipboardTab::Url,
        ClipboardTab::Text,
    ];

    fn get_label(self) -> &'static str {
        match self {
            ClipboardTab::Favorite => "*",
            ClipboardTab::All => "All",
            ClipboardTab::File => "Files",
            ClipboardTab::Url => "URLs",
            ClipboardTab::Text => "Text",
        }
    }

    /// The icon drawn in place of the label, for tabs that have one
    fn get_icon(self, ui_icons: &CBUiIcons) -> Option<&UiIconData> {
        match self {
            ClipboardTab::Favorite => Some(ui_icons.get_favorite_icon()),
            _ => None,
        }
    }

    /// Whether entries of this kind (from the list this tab shows) are shown under this tab
    /// Note: Favorites aren't split up by kind, so all of them are shown
    pub(super) fn matches_kind(self, kind: EntryKind) -> bool {
        match self {
            ClipboardTab::Favorite => true,
            ClipboardTab::All => true,
            ClipboardTab::File => matches!(kind, EntryKind::Path | EntryKind::MultiPath),
            ClipboardTab::Url => matches!(kind, EntryKind::Url),
            ClipboardTab::Text => matches!(kind, EntryKind::SmallText | EntryKind::LargeText),
        }
    }
}

/// The area of one tab, as columns inset inside the header
pub(super) fn get_tab_rect(content_region: ContentRegions, tab_idx: usize) -> Rect {
    let num_tabs = ClipboardTab::TABS.len() as i32;
    let tab_idx_i32 = tab_idx as i32;
    let inset_header_rect = content_region
        .header_rect
        .inset_xy(cbconf::TAB_INSET_X, cbconf::TAB_INSET_Y);
    let tab_x1 = inset_header_rect.x + (inset_header_rect.w * tab_idx_i32) / num_tabs;
    let tab_x2 = inset_header_rect.x + (inset_header_rect.w * (tab_idx_i32 + 1)) / num_tabs;
    Rect { x: tab_x1, w: tab_x2 - tab_x1, ..inset_header_rect }
}

/// Draws one tab over the header's background (clearing whatever was in its area first)
pub(super) fn draw_tab(
    renderer: &mut Renderer,
    tab: ClipboardTab,
    tab_rect: Rect,
    active_tab: ClipboardTab,
    is_query_focused: bool,
    ui_icons: &CBUiIcons,
) {
    renderer.overlay.buffer.fill_rect(tab_rect, cbconf::TAB_BAR_BG_BGRA);

    // Draw the active tab's highlight
    let is_tab_selected = tab == active_tab;
    if is_tab_selected {
        renderer.overlay.buffer.fill_rect(tab_rect, cbconf::TAB_FOCUSED_BG_BGRA);
        renderer.overlay.buffer.draw_rect_outline(
            tab_rect,
            cbconf::TAB_FOCUSED_OUTLINE_THICKNESS,
            cbconf::TAB_FOCUSED_OUTLINE_BGRA,
        );
    }

    // Draw tab text label or icon (tinted to match text)
    let txt_color = pick_text_color(sconf::QUERY_TXT_BGR, sconf::DIM_TXT_BGR, is_tab_selected);

    // Draw left/right arrows on the active tab while the tabs have focus (e.g. left/right switches tabs)
    if is_tab_selected && !is_query_focused {
        let arrow_size_px = cbconf::TAB_ARROW_ICON_SIZE;
        let left_arrow_x = tab_rect.x + cbconf::TAB_ARROW_INSET_X;
        let right_arrow_x = tab_rect.right() - cbconf::TAB_ARROW_INSET_X - arrow_size_px;
        // Note: Each cell is exactly the arrow's width, so the arrow is only centered vertically
        let left_cell = Rect::new((left_arrow_x, tab_rect.y), (arrow_size_px, tab_rect.h));
        let right_cell = Rect::new((right_arrow_x, tab_rect.y), (arrow_size_px, tab_rect.h));
        let left_arrow = ui_icons.get_arrow_left_icon();
        let right_arrow = ui_icons.get_arrow_right_icon();
        renderer
            .overlay
            .buffer
            .draw_icon_tinted(left_arrow.get_pixels(), arrow_size_px, left_cell, txt_color);
        renderer
            .overlay
            .buffer
            .draw_icon_tinted(right_arrow.get_pixels(), arrow_size_px, right_cell, txt_color);
    }

    match tab.get_icon(ui_icons) {
        Some(icon) => {
            let icon_size_px = icon.get_size_px();
            renderer
                .overlay
                .buffer
                .draw_icon_tinted(icon.get_pixels(), icon_size_px, tab_rect, txt_color);
        }
        None => {
            renderer.text.medium.draw_text_center(
                &mut renderer.overlay.buffer,
                tab.get_label(),
                tab_rect,
                txt_color,
                Overflow::Clip,
            );
        }
    }
}
