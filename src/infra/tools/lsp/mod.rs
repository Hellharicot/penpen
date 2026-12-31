//! The tools that find code by symbol, so that agents see the scope of their work without
//! reading whole files. Answered by the language servers that the user lists.
mod client;
mod discovery;
mod format;
mod rename;
mod server;
mod symbols;
mod tools;

pub use self::discovery::{
    CODE_TOOLS, describe_code_tools, has_configured_language_servers, is_code_tool,
};
pub use self::server::real_path;
pub use self::tools::{ServersGuard, eval_code_tool, locate_symbols, prepare_rename};
