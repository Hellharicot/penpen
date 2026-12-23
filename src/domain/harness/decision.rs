//! What the user decided about the work of an agent.

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// `is_changed` if the user changed files while they were asked, `viewed` if they
    /// opened the diff, `asked` unless there was nothing to commit.
    Commit {
        is_changed: bool,
        viewed: bool,
        asked: bool,
    },
    /// With what they want to be different.
    SendBack(String),
    Stop,
}
