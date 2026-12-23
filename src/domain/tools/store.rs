//! Port for loading custom tool declarations and toolkit manifests.
use crate::domain::tools::registry::{Functions, Toolkits};

use anyhow::Result;

use std::fmt::Debug;

/// Port for reading custom tool declarations and toolkit definitions.
pub trait ToolStore: Debug + Send + Sync {
    /// Loads all external tool declarations from storage.
    fn load_functions(&self) -> Result<Functions>;

    /// Loads toolkit definitions from storage.
    fn load_toolkits(&self) -> Result<Toolkits>;
}
