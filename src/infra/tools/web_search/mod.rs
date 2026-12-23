//! `web_search`: the same results whichever provider is used, but the options of each. What
//! they share has the same name for all.
//!
//! Adding a provider: what the model is told in `assets/search/`, a file here with its `Api`,
//! and a name in `SearchProvider`.
mod api;
mod arguments;
mod linkup;
mod search;
mod staan;
mod tavily;

pub use self::search::{
    WEB_SEARCH, describe_web_search, eval_web_search, search_provider, web_search_declaration,
    web_search_title,
};
