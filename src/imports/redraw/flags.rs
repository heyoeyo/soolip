/// Which parts of the window need to be redrawn. Combining several requests (e.g. a burst of key presses between
/// frames) is just a bitwise or. Nothing set means no partial redraw is known to work, so it's treated as a full one.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct RedrawFlags(u8);

impl RedrawFlags {
    pub const NONE: Self = Self(0);
    pub const BORDER: Self = Self(1);
    pub const QUERY: Self = Self(2);
    pub const FOOTER: Self = Self(4);
    pub const HEADER: Self = Self(8);
    pub const PARTIAL_LIST_ROWS: Self = Self(16);
    pub const FULL_LIST_AREA: Self = Self(32);
    pub const FULL: Self = Self(128);

    // For debugging printouts
    const DEBUG_FLAG_NAME_LUT: &'static [(Self, &'static str)] = &[
        (Self::BORDER, "BORDER"),
        (Self::QUERY, "QUERY"),
        (Self::FOOTER, "FOOTER"),
        (Self::HEADER, "HEADER"),
        (Self::PARTIAL_LIST_ROWS, "PARTIAL_LIST_ROWS"),
        (Self::FULL_LIST_AREA, "FULL_LIST_AREA"),
        (Self::FULL, "FULL"),
    ];

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// True if something is flagged, but nothing that needs a full redraw (so parts can be redrawn individually)
    /// Note: This logic is a micro-optimization, relying on NONE being 0 and FULL being the highest flag (which is
    /// checked at compile time below)
    pub fn is_partial(self) -> bool {
        (self.0 > 0) && (self.0 < Self::FULL.0)
    }

    /// Helper used to select a flag if some condition is true
    /// Allows for nicer syntax, like:
    ///   let flags = HEADER.when(need_header_redraw) | FULL.when(need_full_redraw);
    /// Instead of:
    ///   let mut flags = RedrawFlags::None;
    ///   if need_header_redraw { flags |= HEADER; }
    ///   if need_full_redraw { flags |= FULL; }
    pub fn when(self, condition: bool) -> Self {
        if condition { self } else { Self::NONE }
    }

    pub fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

// Compile-time check of what `is_partial` relies on (for every flag in the name table, so new flags must be listed)
const _: () = {
    assert!(RedrawFlags::NONE.0 == 0);
    let mut idx = 0;
    while idx < RedrawFlags::DEBUG_FLAG_NAME_LUT.len() {
        assert!(RedrawFlags::DEBUG_FLAG_NAME_LUT[idx].0.0 <= RedrawFlags::FULL.0);
        idx += 1;
    }
};

impl std::ops::BitOr for RedrawFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for RedrawFlags {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl std::fmt::Debug for RedrawFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return f.write_str("NONE");
        }

        let mut set = f.debug_set();
        for &(flag, name) in Self::DEBUG_FLAG_NAME_LUT {
            if self.contains(flag) {
                set.entry(&name);
            }
        }
        set.finish()
    }
}
