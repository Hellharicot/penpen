//! Conventional commit types shared between backlog validation and Git commit formatting.
use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitType {
    Feat,
    Fix,
    Refactor,
    Perf,
    Test,
    Docs,
    Chore,
}

impl CommitType {
    pub fn as_str(&self) -> &'static str {
        match self {
            CommitType::Feat => "feat",
            CommitType::Fix => "fix",
            CommitType::Refactor => "refactor",
            CommitType::Perf => "perf",
            CommitType::Test => "test",
            CommitType::Docs => "docs",
            CommitType::Chore => "chore",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        let types = [
            Self::Feat,
            Self::Fix,
            Self::Refactor,
            Self::Perf,
            Self::Test,
            Self::Docs,
            Self::Chore,
        ];
        match types.into_iter().find(|v| v.as_str() == value) {
            Some(commit_type) => Ok(commit_type),
            None => bail!("`type` must be {}", types.map(|v| v.as_str()).join(", ")),
        }
    }
}
