//! Ratatui terminal UI bridge, styled text conversion, and terminal lifecycle.
#![allow(dead_code, unused_imports)]

pub mod bridge;
pub mod event;
pub mod style;
pub mod terminal;

pub use self::bridge::{ActiveGuard, TuiHandle, TuiUi, activate, current_circuit};
pub use self::event::{CircuitId, PromptRequest, StreamChunk, TuiEvent};
pub use self::style::{
    ansi_to_lines, to_ratatui_color, to_ratatui_line, to_ratatui_lines, to_ratatui_span,
    to_ratatui_style,
};
pub use self::terminal::TuiTerminal;
