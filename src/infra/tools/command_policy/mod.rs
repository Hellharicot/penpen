//! Which commands may run without asking the user.
//!
//! A line is only accepted when all of it is understood and every program in it is
//! listed, here or in the user's config. The result is a [`Plan`]: programs and their
//! exact arguments, run without a shell, so nothing can read the line differently.

mod allowlist;
mod parse;
mod policy;
#[cfg(test)]
mod tests;

pub use self::allowlist::TRY_LISTED;
pub use self::parse::{Joint, Pipeline, Stream, parse_entries};
pub use self::policy::{CommandPolicy, Plan, Step};
