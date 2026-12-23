//! The tools that find code by symbol, so that agents see the scope of their work without
//! reading whole files. Answered by the language servers that the user lists.
mod client;
mod rename;
mod server;
mod symbols;
mod tools;

pub use self::server::real_path;
pub use self::tools::{
    CODE_TOOLS, ServersGuard, describe_code_tools, eval_code_tool, has_configured_language_servers,
    is_code_tool, prepare_rename,
};
