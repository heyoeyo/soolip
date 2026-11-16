use crate::imports;
use imports::config::clipboard as cbconf;
use imports::config::shared as sconf;

/// Where an icon's image comes from
pub(super) enum IconSource {
    Named(String),           // Theme icon name or absolute path
    Embedded(&'static [u8]), // Icon bytes bundled into the binary
}

/// Everything needed to load one slot's icon
pub(super) struct IconSpec {
    pub(super) source: IconSource,
    pub(super) draw_size_px: i32, // At most the slot size. If smaller, the icon is centered in the slot
}

impl IconSpec {
    /// An icon that fills its whole slot (like all app icons)
    pub(super) fn new_named(name: String, slot_size_px: i32) -> Self {
        Self { source: IconSource::Named(name), draw_size_px: slot_size_px }
    }

    /// Name shown in load logs
    pub(super) fn get_label(&self) -> &str {
        match &self.source {
            IconSource::Named(name) => name,
            IconSource::Embedded(_) => "<embedded>",
        }
    }
}

/// Icons with a fixed slot at the start of the atlas (before any app icons), used by the launcher UI itself
#[derive(Clone, Copy)]
pub enum ReservedIcon {
    CBMode,
    CBSmallText,
    CBLargeText,
    CBUrl,
    CBPath,
    CBMultiPath,
    CBFavorite,
}

impl ReservedIcon {
    pub(super) const ALL: [ReservedIcon; 7] = [
        ReservedIcon::CBMode,
        ReservedIcon::CBSmallText,
        ReservedIcon::CBLargeText,
        ReservedIcon::CBUrl,
        ReservedIcon::CBPath,
        ReservedIcon::CBMultiPath,
        ReservedIcon::CBFavorite,
    ];

    /// Where to get the icon from and how big to draw it
    pub(super) fn get_spec(self) -> IconSpec {
        let named = |name: &str| IconSource::Named(name.to_string());
        let (source, draw_size_px) = match self {
            ReservedIcon::CBMode => (named(cbconf::MODE_ICON_NAME), sconf::MODE_ICON_SIZE),
            ReservedIcon::CBSmallText => (named(cbconf::KIND_ICON_SMALL_TEXT_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBLargeText => (named(cbconf::KIND_ICON_LARGE_TEXT_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBUrl => (named(cbconf::KIND_ICON_URL_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBPath => (named(cbconf::KIND_ICON_PATH_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBMultiPath => (named(cbconf::KIND_ICON_MULTI_PATH_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBFavorite => (IconSource::Embedded(cbconf::FAVICON_BYTES), cbconf::FAVORITE_ICON_SIZE),
        };
        IconSpec { source, draw_size_px }
    }

    pub fn get_slot(self) -> usize {
        self as usize
    }
}
