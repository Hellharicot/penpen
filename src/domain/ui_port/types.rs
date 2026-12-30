use crate::base::AbortSignal;
use crate::base::style::Line;

/// What its eye says. The penguin is drawn in profile: one eye does all the acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eye {
    Open,
    Closed,
    Happy,
    Surprised,
    KnockedOut,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "reserved mascot eye expression")
    )]
    Money,
    PokerFace,
    Annoyed,
}

impl Eye {
    pub fn char(self) -> char {
        match self {
            Eye::Open => 'o',
            Eye::Closed => '-',
            Eye::Happy => '^',
            Eye::Surprised => '@',
            Eye::KnockedOut => 'x',
            Eye::Money => '$',
            Eye::PokerFace => '⋅',
            Eye::Annoyed => '=',
        }
    }
}

/// Standing penguin with its mug and optional lines placed beside it.
/// Pure text formatting so commit signatures and UI renderers share one definition.
pub fn mascot_still(eye: Eye, side: &[&str]) -> Vec<String> {
    const SIDE: usize = 9;
    let head = format!("( {} >", eye.char());
    let art = ["*;;,", head.as_str(), "/u  )]", r"\ _/_"];
    (0..art.len())
        .map(|i| {
            let text = side.get(i).copied().unwrap_or_default();
            if text.is_empty() {
                art[i].to_string()
            } else {
                format!("{:<SIDE$}{text}", art[i])
            }
        })
        .collect()
}

/// What a note is about: it decides its icon, and its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something was done.
    Done,
    /// What happens next.
    Next,
    /// Something waits, for the user or for later.
    Paused,
    Warning,
    Failed,
    /// A detail, which can be skipped.
    Dim,
}

/// What the logic shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Note(Kind, String),
    /// Already laid out, such as a list or a diff: shown as it is.
    Text(String),
    /// Starts a part, such as a review that is finished.
    Heading(String),
    /// How PenPen feels about what happened, with what to say. `fallback` stands for it
    /// when the mascot is off.
    Mood {
        eye: Eye,
        fallback: char,
        text: String,
    },
    /// When PenPen starts.
    Hello(Vec<String>),
    /// A tool invocation: tool name on the first line, command/parameters indented below.
    ToolCall {
        name: String,
        detail: String,
    },
    /// A replayed user message from session history (`compressed` marks compacted history).
    HistoryUser {
        text: String,
        compressed: bool,
    },
    /// A replayed assistant reply from session history.
    HistoryAssistant {
        thinking: String,
        answer: String,
        compressed: bool,
    },
    /// A replayed tool invocation from session history.
    HistoryToolCall {
        name: String,
        detail: String,
        compressed: bool,
    },
    /// The state summary produced by session compression (`<session_state>` body).
    HistoryCompressedSummary(String),
    /// Section divider separating compressed history from active context.
    HistoryDivider {
        label: String,
        compressed: bool,
    },
}

/// A long list to choose from, which the user filters by typing.
#[derive(Debug, Clone, Default)]
pub struct Pick {
    pub title: String,
    /// As shown, with their colors and descriptions.
    pub items: Vec<String>,
    /// What typing filters on, and what is shown once chosen: one per item.
    pub names: Vec<String>,
    /// A line above the items, aligned with them.
    pub header: Option<String>,
    pub help: String,
    /// Where the cursor starts.
    pub start: usize,
}

/// Everything PenPen shows and asks goes through it.
pub trait Ui {
    fn show(&self, message: Message);
    /// From the background, about PenPen itself: shown in the pane the user looks at. Only the
    /// TUI has one.
    fn announce(&self, _kind: Kind, _text: &str) {}
    /// The index of the option chosen, or `None` when the user cancels.
    fn choose(&self, title: &str, options: &[String]) -> Option<usize>;
    /// The indexes of the options chosen, none or several, starting from `chosen`: `None`
    /// when the user cancels.
    fn choose_many(
        &self,
        title: &str,
        options: &[String],
        chosen: &[usize],
        help: &str,
    ) -> Option<Vec<usize>>;
    /// A secret, such as a key, which is not shown as it is typed: `None` when cancelled.
    fn secret(&self, prompt: &str, help: &str) -> Option<String>;
    /// The index of the item chosen in a long list: `None` when the user cancels.
    fn pick(&self, pick: &Pick) -> Option<usize>;
    /// `None` when the user cancels.
    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool>;
    /// A text to change, starting from `initial`: `None` when cancelled or empty.
    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String>;
    /// A free answer, which can be empty: `None` when it cannot be asked.
    fn answer(&self, prompt: &str) -> Option<String>;
    /// What follows starts on a line of its own, such as after a reply that streamed.
    fn start_line(&self) {}
    /// Whether a reply is shown as it streams: not for the build, which runs beside the
    /// design.
    fn shows_streams(&self) -> bool {
        true
    }
    /// Whether a full-screen TUI currently owns the terminal (stdin/stdout/alternate screen).
    fn is_tui(&self) -> bool {
        false
    }
    /// Whether this UI adapter can answer interactive prompts (`false` for headless adapters).
    fn is_interactive(&self) -> bool {
        true
    }
    /// Shows pre-styled lines (e.g. rendered Markdown). Returns `true` when handled by the UI.
    fn styled_lines(&self, _lines: &[Line]) -> bool {
        false
    }
    /// Streaming hooks used by full-screen UIs (keeps reasoning separate from answer text).
    fn stream_start(&self) {}
    fn stream_thinking(&self, _text: &str) {}
    fn stream_text(&self, _text: &str) {}
    fn stream_end(&self) {}
    /// Shows a formatted error. Returns `true` when handled by the UI.
    fn error(&self, _text: &str) -> bool {
        false
    }
    /// Updates or clears the activity indicator (`None` stops it). Returns `true` when handled.
    fn spinner(&self, _message: Option<&str>) -> bool {
        false
    }
    /// Starts an activity indicator and returns a guard whose drop stops it.
    /// Terminal adapters override this to draw a spinner and poll `abort_signal`.
    /// When this returns `None`, the registry falls back to `self.spinner(Some(message))`.
    fn start_spinner(&self, _message: &str, _abort_signal: &AbortSignal) -> Option<Box<dyn Send>> {
        None
    }
    /// Records a concise build step. Returns `true` when handled by the UI.
    fn step(&self, _text: &str) -> bool {
        false
    }
    /// Updates the mascot's current eye mood.
    fn set_mood(&self, _eye: Eye) {}
    /// Enables or disables the mascot.
    fn set_mascot(&self, _is_on: bool) {}
    /// Current mascot head text for status bars (empty when hidden).
    fn mascot_head(&self) -> String {
        String::new()
    }
    /// Whether the mascot is currently shown.
    fn is_mascot_shown(&self) -> bool {
        false
    }
    /// Cancels any queued plan prompts (e.g. on `:stop plan`).
    fn cancel_plan_prompts(&self) {}
    /// Cancels any queued build prompts (e.g. on `:stop`).
    fn cancel_build_prompts(&self) {}
    /// Temporarily leaves full-screen mode around an external interactive command (editor).
    fn suspend_external(&self, work: &mut dyn FnMut()) {
        work();
    }
    /// Opens a scrollable diff viewer window (blocking until the user closes it).
    /// Returns `true` when handled by the UI; when `false`, the caller prints inline.
    fn show_diff(&self, _title: &str, _lines: &[String]) -> bool {
        false
    }
    /// Opens a scrollable text viewer window (blocking until the user closes it).
    /// Returns `true` when handled by the UI; when `false`, the caller prints inline.
    fn show_window(&self, _title: &str, _lines: &[String]) -> bool {
        false
    }
    /// Sets or clears a non-blocking diff preview window (e.g. beside an edit approval menu).
    fn set_diff_preview(&self, _preview: Option<(&str, &[String])>) {}
    /// Marks the most recent running tool call on the current circuit as finished.
    fn tool_end(&self) {}
    /// Switches the active TUI tab back to Design (e.g. after merging/closing a feature).
    fn select_design(&self) {}
    /// Clears the active conversation buffer (e.g. when switching or resuming a session).
    fn clear_history(&self) {}
}
