//! The socket of an editor that PenPen works for, as with `penpen acp`. A conversation that has
//! one shows there what it does, and asks there what the terminal would be asked.
use crate::base::AbortSignal;
use crate::domain::client::ToolCall;

use serde_json::{Value, json};

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

/// What an editor is shown.
#[derive(Debug)]
pub enum Shown<'a> {
    Text(&'a str),
    Thought(&'a str),
    /// The model reached its limit.
    Cut,
    ToolStarted(&'a ToolCall),
    /// The one that started last, as they run one after the other.
    ToolEnded(&'a Value),
}

/// What needs a yes.
#[derive(Debug)]
pub enum Proposal {
    /// `before` is `None` for a new file, `after` for a deleted one.
    Edit {
        path: PathBuf,
        before: Option<String>,
        after: Option<String>,
        /// Why it is more than an edit that Git can undo.
        risk: Option<String>,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
        risk: Option<String>,
    },
    /// A change of several files at once, such as the rename of a symbol.
    Change {
        details: String,
        /// All those that change.
        paths: Vec<PathBuf>,
        risk: Option<String>,
    },
    Command {
        line: String,
        cwd: PathBuf,
        reason: String,
    },
    /// A tool of the user.
    Tool { name: String, arguments: Value },
}

#[async_trait::async_trait]
pub trait Editor: Debug + Send + Sync {
    fn show(&self, shown: Shown<'_>);

    /// Only an explicit yes is one: not an error, and not a stop.
    async fn approve(&self, proposal: Proposal, abort_signal: &AbortSignal) -> bool;
}

/// Asks the editor. Returns what the model is told when the answer is no.
pub async fn ask_editor(
    editor: &Arc<dyn Editor>,
    proposal: Proposal,
    abort_signal: Option<&AbortSignal>,
) -> Option<Value> {
    let signal = abort_signal
        .cloned()
        .unwrap_or_else(crate::base::create_abort_signal);
    if editor.approve(proposal, &signal).await && !signal.aborted() {
        return None;
    }
    Some(json!({
        "error": "denied by the user. Do not try to get the same result with another command \
                  or tool: go on without it, or say that you are blocked"
    }))
}

/// For an agent that another one called: what it does is shown, not what it says, as only its
/// answer goes back.
#[derive(Debug)]
pub struct Delegated(pub Arc<dyn Editor>);

#[async_trait::async_trait]
impl Editor for Delegated {
    fn show(&self, shown: Shown<'_>) {
        if !matches!(shown, Shown::Text(_) | Shown::Thought(_)) {
            self.0.show(shown);
        }
    }

    async fn approve(&self, proposal: Proposal, abort_signal: &AbortSignal) -> bool {
        self.0.approve(proposal, abort_signal).await
    }
}
