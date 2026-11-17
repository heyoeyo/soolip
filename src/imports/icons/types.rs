/// Where an icon's image comes from
pub enum IconSource {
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
