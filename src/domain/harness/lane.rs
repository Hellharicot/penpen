//! Lane and actor identity types for CODE mode.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lane {
    /// The specs: the user talks to `_specifier`.
    #[default]
    Design,
    /// Audit and planning of a locked increment (`_auditor`, `_planner`).
    Plan,
    /// The deliverables, built and reviewed one at a time.
    Build,
}

impl Lane {
    pub const COUNT: usize = 3;

    pub fn index(self) -> usize {
        match self {
            Self::Design => 0,
            Self::Plan => 1,
            Self::Build => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::Plan => "plan",
            Self::Build => "build",
        }
    }

    pub fn is_background(self) -> bool {
        self != Self::Design
    }
}

/// Who is calling the blackboard. What it may change depends on it, so it is passed in.
#[derive(Debug, Clone, Default)]
pub struct Actor {
    pub lane: Lane,
    /// The increment that the Plan lane is working on, whoever calls.
    pub planning: Option<String>,
}
