//! Floating control rail geometry, in logical pixels. Must match the
//! ControlPanel in app.slint.

/// Width of the transparent rail beside the mirror window.
///
/// Wide enough for an icon plus its visible label (116 px chip + 12 px padding),
/// so an action is named in words instead of a glyph alone.
pub const PANEL_WIDTH: f32 = 128.0;

/// Gap between the rail and the mirror window.
pub const PANEL_GAP: f32 = 6.0;
