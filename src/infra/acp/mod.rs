//! `penpen acp`: CHAT for editors, with the Agent Client Protocol, version 1, on stdio.
//! See docs/acp.md.
//!
//! CODE mode is not there: it needs someone to decide, and a client can approve by itself.
mod connection;
mod prompt;
mod server;
mod session;
mod stdio;
mod updates;

pub use self::server::serve;
