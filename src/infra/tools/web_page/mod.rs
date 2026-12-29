//! A page that was fetched, kept for a while and read in parts.

mod cache;
mod find;
mod read;
mod request;
mod show;

pub use self::cache::{Cached, cached_page, keep_page};
pub use self::request::PageRequest;
pub use self::show::show_page;
