//! Ratatui multi-circuit terminal UI: event bridge, buffers, input, modals, and rendering.
#![allow(dead_code, unused_imports)]

pub mod app;
pub mod bridge;
pub mod buffer;
pub mod event;
pub mod input;
pub mod modal;
pub mod runner;
pub mod style;
pub mod terminal;
pub mod view;

pub use self::bridge::{ActiveGuard, TuiHandle, TuiUi, activate, current_circuit};
pub use self::event::{ChatTabId, CircuitId, FIRST_CHAT_TAB, PromptRequest, StreamChunk, TuiEvent};
pub use self::runner::run;
pub use self::style::{
    ansi_to_lines, to_ratatui_color, to_ratatui_line, to_ratatui_lines, to_ratatui_span,
    to_ratatui_style,
};
pub use self::terminal::TuiTerminal;
