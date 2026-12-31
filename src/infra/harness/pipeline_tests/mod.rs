//! The whole pipeline, run on temporary repositories.

pub mod integration;
#[cfg(test)]
pub(in crate::infra::harness) mod outline;
#[cfg(all(test, unix))]
mod side_by_side;
