//! Top-level chat turn runner, wiring `delegate` into the tool loop without a cycle.
use crate::base::AbortSignal;
use crate::chat::delegate::delegate;
use crate::chat::turn::run_turn_with;
use crate::chat::{AppContext, Input, maybe_compress_session};

use anyhow::Result;

/// Sends the input, then the results of the tools it called until there are none.
pub async fn run_turn(config: &AppContext, abort_signal: AbortSignal, input: Input) -> Result<()> {
    if run_turn_with(config, abort_signal, input, Some(delegate)).await? {
        maybe_compress_session(config.clone());
    }
    Ok(())
}
