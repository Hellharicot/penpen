//! What agents may run and change, and how it is checked and undone.

pub mod command_policy;
pub mod command_runner;
pub(in crate::harness) mod dotfiles;
pub mod edit;
pub mod lsp;
pub mod oracle;
pub(in crate::harness) mod reading_git;
pub mod snapshot;
pub mod test_scope;
pub mod tester;
