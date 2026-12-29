//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.

mod app;
mod transitions;

#[cfg(test)]
pub use self::app::drain_stream;
pub use self::app::{AppContext, NativeToolkit, NativeTools, ParallelGroup, ReplyRenderer};
