//! Events and synchronous prompt requests exchanged between business logic and the Ratatui loop.
use crate::harness::lane::Lane;
use crate::utils::style::Line;
use crate::utils::ui::{Message, Pick};

use std::sync::mpsc::{Receiver, SyncSender};

/// Which execution circuit an event or prompt belongs to.
///
/// PenPen runs three lanes in CODE mode (`Design`, `Plan`, `Build`), each with an
/// independent TUI buffer and prompt queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CircuitId {
    #[default]
    Design,
    Plan,
    Build,
}

impl CircuitId {
    pub const COUNT: usize = 3;
    pub const ALL: [Self; Self::COUNT] = [Self::Design, Self::Plan, Self::Build];

    pub fn index(self) -> usize {
        match self {
            Self::Design => 0,
            Self::Plan => 1,
            Self::Build => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Design => "Design",
            Self::Plan => "Plan",
            Self::Build => "Build",
        }
    }

    pub fn is_background(self) -> bool {
        self != Self::Design
    }
}

impl From<Lane> for CircuitId {
    fn from(lane: Lane) -> Self {
        match lane {
            Lane::Design => Self::Design,
            Lane::Plan => Self::Plan,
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
    Diff {
        title: String,
        lines: Vec<String>,
        reply: SyncSender<Option<()>>,
    },
    Viewer {
        title: String,
        lines: Vec<String>,
        reply: SyncSender<Option<()>>,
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
            Self::Diff { title, .. } | Self::Viewer { title, .. } => title,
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
            Self::Diff { reply, .. } | Self::Viewer { reply, .. } => {
                let _ = reply.send(None);
            }
        }
    }
}

/// Everything the business logic sends to the TUI event loop.
#[derive(Debug)]
pub enum TuiEvent {
    /// A message typed or submitted by the user (or passed via CLI `first_message`).
    UserMessage {
        circuit: CircuitId,
        text: String,
    },
    /// Marks a circuit as busy/idle (e.g. while a command or turn is running).
    Busy {
        circuit: CircuitId,
        busy: bool,
    },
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
    /// Sets or clears a non-blocking diff preview window for `circuit` (e.g. beside edit approval).
    DiffPreview {
        circuit: CircuitId,
        preview: Option<(String, Vec<String>)>,
    },
    /// Marks the most recent running tool call on `circuit` as finished.
    ToolEnd {
        circuit: CircuitId,
    },
    /// Switches the active TUI circuit tab (e.g. back to `Design` after closing a feature).
    SelectCircuit {
        circuit: CircuitId,
    },
    /// Clears all entries from `circuit` (e.g. when switching or resuming a session).
    Clear {
        circuit: CircuitId,
    },
    /// Opens the next queued Build prompt modal (triggered by `:answer`).
    OpenBuildPrompt,
    /// Signals the TUI event loop to exit cleanly and restore the terminal.
    Shutdown,
    /// Temporarily hands the terminal back to an external interactive process (editor).
    Suspend {
        ready: SyncSender<()>,
        resume: Receiver<()>,
    },
}
