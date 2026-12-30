//! Model choice entries presented when switching models.
use crate::domain::client::Model;

/// A model to switch to.
#[derive(Debug, Clone)]
pub struct ModelChoice {
    pub id: String,
    /// What it can do, in columns of the same width for all.
    pub icons: String,
    pub description: String,
    pub status: ModelStatus,
}

impl ModelChoice {
    /// The names of the columns of the descriptions.
    pub fn header() -> String {
        Model::description_header()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStatus {
    /// The one that answers now.
    Current,
    /// In the `models` of its client, in `clients.toml`.
    Active,
    /// Its provider has it, and it can be used all the same.
    Available,
}
