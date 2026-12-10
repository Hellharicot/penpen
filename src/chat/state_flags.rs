#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StateFlags(u32);

impl StateFlags {
    pub const ROLE: Self = Self(1 << 0);
    pub const SESSION_EMPTY: Self = Self(1 << 1);
    pub const SESSION: Self = Self(1 << 2);
    pub const RAG: Self = Self(1 << 3);
    pub const AGENT: Self = Self(1 << 4);
    pub const DEV: Self = Self(1 << 5);

    pub const fn empty() -> Self {
        Self(0)
    }

    #[cfg(test)]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for StateFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitAnd for StateFlags {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl std::ops::BitOrAssign for StateFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssertState {
    True(StateFlags),
    False(StateFlags),
    TrueFalse(StateFlags, StateFlags),
    // Variante volontaire de l'API de filtrage des commandes REPL (réservée aux étapes ultérieures).
    #[allow(dead_code)]
    Equal(StateFlags),
}

impl AssertState {
    pub fn pass() -> Self {
        AssertState::False(StateFlags::empty())
    }

    // Constructeur volontaire de la variante `Equal` (API de filtrage des commandes REPL).
    #[allow(dead_code)]
    pub fn bare() -> Self {
        AssertState::Equal(StateFlags::empty())
    }

    pub fn assert(self, flags: StateFlags) -> bool {
        match self {
            AssertState::True(true_flags) => true_flags & flags != StateFlags::empty(),
            AssertState::False(false_flags) => false_flags & flags == StateFlags::empty(),
            AssertState::TrueFalse(true_flags, false_flags) => {
                (true_flags & flags != StateFlags::empty())
                    && (false_flags & flags == StateFlags::empty())
            }
            AssertState::Equal(check_flags) => check_flags == flags,
        }
    }
}
