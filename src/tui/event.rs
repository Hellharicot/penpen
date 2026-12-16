//! Events and synchronous prompt requests exchanged between business logic and the Ratatui loop.
use crate::harness::lane::Lane;
use crate::utils::style::Line;
use crate::utils::ui::{Message, Pick};

use std::sync::mpsc::{Receiver, SyncSender};

/// Which execution circuit an event or prompt belongs to.
///
/// Today PenPen runs two lanes (`Design` and `Build`); the TUI stores one independent
/// buffer per circuit so a third `Plan` circuit (auditor/planner) plugs in without
/// changing the rendering model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CircuitId {
    #[default]
    Design,
    Build,
}

impl CircuitId {
    pub const ALL: [Self; 2] = [Self::Design, Self::Build];

    pub fn index(self) -> usize {
        match self {
            Self::Design => 0,
            Self::Build => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Design => "Design",
            Self::Build => "Build",
        }
    }
}

impl From<Lane> for CircuitId {
    fn from(lane: Lane) -> Self {
        match lane {
            Lane::Design => Self::Design,
            Lane::Build => Self::Build,
        }
    }
}

/// One piece of a streamed model reply, keeping reasoning separate from answer text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamChunk {
    Thinking(String),
    Text(String),
    Done,
}

/// A blocking question asked through `Ui`, answered by the TUI modal via a bounded channel.
///
/// Uses `std::sync::mpsc::SyncSender` (capacity 1) rather than `tokio::sync::oneshot` so
/// the caller can safely wait from any thread (including OS threads or Tokio workers)
/// without panicking, and the TUI sender never blocks.
#[derive(Debug)]
pub enum PromptRequest {
    Choose {
        title: String,
        options: Vec<String>,
        reply: SyncSender<Option<usize>>,
    },
    ChooseMany {
        title: String,
        options: Vec<String>,
        chosen: Vec<usize>,
        help: String,
        reply: SyncSender<Option<Vec<usize>>>,
    },
    Secret {
        prompt: String,
        help: String,
        reply: SyncSender<Option<String>>,
    },
    Pick {
        pick: Pick,
        reply: SyncSender<Option<usize>>,
    },
    Confirm {
        prompt: String,
        default_yes: bool,
        reply: SyncSender<Option<bool>>,
    },
    EditText {
        prompt: String,
        initial: String,
        reply: SyncSender<Option<String>>,
    },
    Answer {
        prompt: String,
        reply: SyncSender<Option<String>>,
    },
}

impl PromptRequest {
    pub fn title(&self) -> &str {
        match self {
            Self::Choose { title, .. } | Self::ChooseMany { title, .. } => title,
            Self::Secret { prompt, .. }
            | Self::Confirm { prompt, .. }
            | Self::EditText { prompt, .. }
            | Self::Answer { prompt, .. } => prompt,
            Self::Pick { pick, .. } => &pick.title,
        }
    }

    /// Cancels the prompt, unblocking the waiting caller with `None`.
    pub fn cancel(self) {
        match self {
            Self::Choose { reply, .. } | Self::Pick { reply, .. } => {
                let _ = reply.send(None);
            }
            Self::ChooseMany { reply, .. } => {
                let _ = reply.send(None);
            }
            Self::Secret { reply, .. }
            | Self::EditText { reply, .. }
            | Self::Answer { reply, .. } => {
                let _ = reply.send(None);
            }
            Self::Confirm { reply, .. } => {
                let _ = reply.send(None);
            }
        }
    }
}

/// Everything the business logic sends to the TUI event loop.
#[derive(Debug)]
pub enum TuiEvent {
    Show {
        circuit: CircuitId,
        message: Message,
    },
    StyledLines {
        circuit: CircuitId,
        lines: Vec<Line>,
    },
    StreamStart {
        circuit: CircuitId,
    },
    StreamChunk {
        circuit: CircuitId,
        chunk: StreamChunk,
    },
    StreamEnd {
        circuit: CircuitId,
    },
    /// `Some(message)` starts or updates the spinner/mascot walk; `None` stops it.
    Spinner {
        circuit: CircuitId,
        message: Option<String>,
    },
    /// A concise status step (e.g. from the build lane).
    Step {
        circuit: CircuitId,
        text: String,
    },
    StartLine {
        circuit: CircuitId,
    },
    Error {
        circuit: CircuitId,
        text: String,
    },
    Prompt {
        circuit: CircuitId,
        request: PromptRequest,
    },
    /// Cancels any queued prompts belonging to `circuit` (e.g. on `:stop`).
    CancelPrompts {
        circuit: CircuitId,
    },
    /// Temporarily hands the terminal back to an external interactive process (editor).
    Suspend {
        ready: SyncSender<()>,
        resume: Receiver<()>,
    },
}
