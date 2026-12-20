//! Closed UI vocabulary. Only the remediation broker may authorize a change.
use crate::Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}
impl Priority {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::BelowNormal,
        Self::Normal,
        Self::AboveNormal,
        Self::High,
        Self::Realtime,
    ];
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::BelowNormal => "Below normal",
            Self::Normal => "Normal",
            Self::AboveNormal => "Above normal",
            Self::High => "High",
            Self::Realtime => "Realtime",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Close,
    ForceEnd,
    Suspend,
    Resume,
    Priority(Priority),
    Efficiency(bool),
    Affinity { group: u16, mask: u64 },
}
impl Operation {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Close => "Close app",
            Self::ForceEnd => "Force end",
            Self::Suspend => "Suspend",
            Self::Resume => "Resume",
            Self::Priority(_) => "Change priority",
            Self::Efficiency(true) => "Enable efficiency mode",
            Self::Efficiency(false) => "Disable efficiency mode",
            Self::Affinity { .. } => "Set CPU affinity",
        }
    }
    #[must_use]
    pub fn description(self) -> String {
        match self {
            Self::Priority(c) => format!("Set priority to {}", c.label()),
            Self::Affinity { group, mask } => format!(
                "Set affinity to {} processors · group {group} · {mask:#X}",
                mask.count_ones()
            ),
            _ => self.label().to_string(),
        }
    }
    #[must_use]
    pub const fn warning(self) -> &'static str {
        match self {
            Self::Close => {
                "The app can ask you to save work or decline to close. It will never be force-ended automatically."
            }
            Self::ForceEnd => {
                "Unsaved work will be lost. Ending a process can interrupt other applications and cannot be undone."
            }
            Self::Suspend => {
                "These processes will stop responding until resumed. Other apps may depend on them. A forced shutdown of WFDiag can leave them suspended."
            }
            Self::Resume => {
                "This requests one resume for each suspended process. A process may still be suspended by another program."
            }
            Self::Priority(Priority::Realtime) => {
                "Realtime can starve Windows of CPU time, freeze input and prevent disk writes. Use only for a process you trust."
            }
            Self::Priority(_) => {
                "Changing CPU scheduling can make other applications less responsive."
            }
            Self::Efficiency(_) => {
                "This changes the Windows execution speed policy. Background work may take longer."
            }
            Self::Affinity { .. } => {
                "Only the selected processors will be available to these apps. This can reduce performance."
            }
        }
    }
    #[must_use]
    pub const fn extra_confirmation(self) -> bool {
        matches!(self, Self::ForceEnd | Self::Priority(Priority::Realtime))
    }
}

/// No wildcard selectors can enter a review. Tree membership is resolved at
/// preparation, never when the user confirms the immutable list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    Single,
    Tagged,
    Tree,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intent {
    pub operation: Operation,
    pub scope: Scope,
    pub keys: Vec<Key>,
}

/// Determined from the verified target's primary token. Unknown policy is
/// ineligible even in administrator mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    Owned,
    OtherUser,
    Service,
    Protected,
    OwnTool,
    #[default]
    Unknown,
}
impl Access {
    #[must_use]
    pub const fn exclusion(self, admin: bool) -> Option<&'static str> {
        match self {
            Self::Owned => None,
            Self::OtherUser if admin => None,
            Self::OtherUser => Some("Requires administrator mode"),
            Self::Service => Some("Service or non-interactive process"),
            Self::Protected => Some("Critical or protected process"),
            Self::OwnTool => Some("WFDiag cannot manage itself"),
            Self::Unknown => Some("Identity or protection could not be verified"),
        }
    }
}
