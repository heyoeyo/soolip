/// Where an icon's image comes from
pub enum IconSource {
    Named(String),           // Theme icon name or absolute path
    Embedded(&'static [u8]), // Icon bytes bundled into the binary
}
