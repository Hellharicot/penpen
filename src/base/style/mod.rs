//! What PenPen draws: lines of styled spans, colored by role from a palette. They print as
//! terminal colors today, and map one-to-one to the `Line` and `Span` of Ratatui later.
//!
//! By default, each role is one of the 16 colors of the terminal, so PenPen takes the look of
//! the terminal's own theme. The `colors` section of `config.yaml` overrides any of them.

mod color;
mod palette;

#[cfg(unix)]
pub use self::color::set_detected_terminal_bg;
pub use self::color::{Color, Role, detected_terminal_bg, status_bar_bg};
#[cfg(test)]
pub use self::palette::strip_ansi;
pub use self::palette::{
    ColorsConfig, Line, Palette, Span, Style, color_text, dimmed_text, error_text, paint,
    paint_with, set_palette,
};
