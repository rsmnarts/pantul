//! Floating control rail geometry, in logical pixels. Must match the
//! ControlPanel in app.slint.

/// Width of the full-label rail beside the mirror window (116 px chip + 12 px padding).
pub const PANEL_WIDTH: f32 = 128.0;

/// Width of the compact icon-only rail (40 px chip + 12 px padding).
pub const COMPACT_PANEL_WIDTH: f32 = 52.0;

/// Gap between the rail and the mirror window.
pub const PANEL_GAP: f32 = 6.0;

/// Returns the active rail width for `compact` mode.
pub fn panel_width(compact: bool) -> f32 {
    if compact {
        COMPACT_PANEL_WIDTH
    } else {
        PANEL_WIDTH
    }
}
