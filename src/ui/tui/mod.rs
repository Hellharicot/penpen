//! Ratatui multi-circuit terminal UI: event bridge, buffers, input, modals, and rendering.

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

pub use self::runner::run;
