//! In-memory, reviewable plans. The model can order catalog choices, never
//! supply a command, a process identity, a path, approval or a setting value.
use super::tools::Target;
use wfdiag_native_diagnostics::ScanKind;

pub(crate) mod menu;

/// Upper bound on the size of one reviewed plan.
pub const MAX_STEPS: usize = 8;

/// Only the exact decision on screen is accepted. Advancing a plan retires
/// its previous choice even when two steps happen to have identical labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    turn: u64,
    revision: u64,
}

/// User gestures on the plan card. Authorization of a repair or a process
/// change always lives in its own, existing review surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Start the plan or open the named step for review.
    Advance,
    /// Leave an optional step out of the current plan.
    Skip,
    /// End the plan. Active operations have their own cancellation controls.
    Stop,
    /// Close a finished plan.
    Close,
}

/// The next thing the plan is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Nothing has run. Show the entire proposal.
    Review,
    /// Another explicit decision is needed.
    Ready,
    /// Only the displayed scan or single connection test can use this choice.
    Connectivity,
    /// Waiting for a batch of checks and its assessment.
    Checking,
    /// A real proposal is with the action broker or its confirmation surface.
    Reviewing,
    /// The user is handling a task in its normal UI.
    AtControl,
    /// A prerequisite is missing or a check did not finish.
    Blocked,
    /// All steps have an outcome.
    Complete,
    /// Remaining work was cancelled.
    Stopped,
}

impl Phase {
    /// Has the plan reached a terminal state?
    #[must_use]
    pub const fn finished(self) -> bool {
        matches!(self, Self::Complete | Self::Stopped)
    }
    /// True while the broker or a collector owns the current operation.
    #[must_use]
    pub const fn busy(self) -> bool {
        matches!(self, Self::Checking | Self::Reviewing)
    }
}

/// What can be requested after local review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    /// Collect a built-in task. Consecutive eligible tasks share one scan.
    Check(String),
    /// One existing scan scope, including a symptom guide.
    Scan(ScanKind),
    /// Request the normal catalog preview. No grant is attached.
    Review(String),
    /// Hand off to a control, without activating it.
    Open(Target),
}

/// A displayed step built entirely from local product metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Human-readable, trusted name.
    pub label: String,
    /// What will happen and which review is required.
    pub detail: String,
    /// Catalog-bound operation.
    pub operation: Operation,
    /// Result confirmed by the app or a clearly labelled manual handoff.
    pub outcome: Option<String>,
}

/// The local record of one run. It is never saved as part of a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    /// The exact plan or step awaiting a click.
    pub ticket: Ticket,
    /// Ordered, locally validated steps.
    pub steps: Vec<Step>,
    /// Active or next step. Equals the length after completion.
    pub current: usize,
    /// The state presented to the user.
    pub phase: Phase,
    /// A local explanation for the present state.
    pub status: String,
    /// Where readings go and how consecutive checks run.
    pub notice: String,
}

impl Workflow {
    pub(crate) fn new(turn: u64, steps: Vec<Step>) -> Self {
        Self {
            ticket: Ticket { turn, revision: 0 },
            steps,
            current: 0,
            phase: Phase::Review,
            status: "Review these steps. Nothing has started.".into(),
            notice: String::new(),
        }
    }

    pub(crate) const fn belongs_to_turn(&self, turn: u64) -> bool {
        self.ticket.turn == turn
    }

    pub(crate) fn transition(&mut self, phase: Phase, status: impl Into<String>) {
        self.ticket.revision = self.ticket.revision.saturating_add(1);
        self.phase = phase;
        self.status = status.into();
    }

    pub(crate) fn finish_step(&mut self, outcome: impl Into<String>) {
        if let Some(step) = self.steps.get_mut(self.current) {
            step.outcome = Some(outcome.into());
            self.current += 1;
        }
        if self.current >= self.steps.len() {
            self.transition(Phase::Complete, "Plan finished. Review each result below.");
        } else {
            self.transition(Phase::Ready, "Review the next step.");
        }
    }

    /// An accurate, local transcript of the run. A navigation step never
    /// asserts that the user actually changed or shared anything.
    #[must_use]
    pub fn report(&self) -> String {
        use std::fmt::Write as _;
        let mut text = if self.phase == Phase::Complete {
            "Plan finished"
        } else {
            "Plan stopped"
        }
        .to_owned();
        text.push('\n');
        for (i, step) in self.steps.iter().enumerate() {
            let _ = write!(
                text,
                "\n{}. {} · {}",
                i + 1,
                step.label,
                step.outcome.as_deref().unwrap_or("Not completed")
            );
        }
        text
    }

    /// Current action, if one remains.
    #[must_use]
    pub fn next(&self) -> Option<&Step> {
        self.steps
            .get(self.current)
            .filter(|_| !self.phase.finished())
    }
    /// Controls needed at each stage. Busy steps accept Stop but not a
    /// second start. An open screen is never proof that an action ran.
    #[must_use]
    pub fn action_label(&self) -> Option<&'static str> {
        if self.phase == Phase::Review {
            return Some(if self.current == 0 {
                "Start plan"
            } else {
                "Continue plan"
            });
        }
        if self.phase == Phase::Connectivity {
            return Some("Allow connection test once");
        }
        if self.phase == Phase::AtControl {
            return Some("Continue after review");
        }
        if self.phase.busy() {
            return None;
        }
        self.next().map(|step| match step.operation {
            Operation::Check(_) | Operation::Scan(_) => "Run checks",
            Operation::Review(_) => "Review action",
            Operation::Open(_) => "Open control",
        })
    }
}

/// Common, unambiguous requests can reach the same review without
/// waiting for a provider. A stop request opens the actual Stop control.
pub(crate) fn local_command(prompt: &str) -> Option<Step> {
    let normalized = super::tools::normalize(prompt);
    let text = ["can you ", "could you ", "would you "]
        .iter()
        .find_map(|prefix| normalized.strip_prefix(prefix))
        .unwrap_or(&normalized);
    let text = text.strip_prefix("please ").unwrap_or(text);
    let text = text.strip_suffix(" please").unwrap_or(text);
    let what = ["run ", "start ", "perform ", "show "]
        .iter()
        .find_map(|v| text.strip_prefix(v))
        .unwrap_or(text);
    let what = what
        .strip_prefix("a ")
        .or_else(|| what.strip_prefix("the "))
        .unwrap_or(what);
    let (label, operation, detail) = match what {
        "netstat"
        | "net stat"
        | "netstat ano"
        | "live netstat"
        | "network connections"
        | "live connections"
        | "open netstat"
        | "open network connections"
        | "me network connections"
        | "me live connections"
        | "me netstat" => (
            "Network connections",
            Operation::Open(Target::Connections),
            "Open the live TCP and UDP table on this PC. Addresses and process names stay local.",
        ),
        "full scan" => ("Full scan", Operation::Scan(ScanKind::Full), ""),
        "quick scan" => ("Quick scan", Operation::Scan(ScanKind::Quick), ""),
        "scan progress"
        | "stop scan"
        | "stop the scan"
        | "cancel scan"
        | "cancel the scan"
        | "stop the current scan"
        | "cancel the current scan" => (
            "Scan progress",
            Operation::Open(Target::Progress),
            "Open scan progress to view or stop the current scan.",
        ),
        _ => return None,
    };
    Some(Step {
        label: label.into(),
        operation,
        detail: detail.into(),
        outcome: None,
    })
}

/// Ordinary chat recognizes direct task requests and ordered instructions.
/// Questions about a PC still use the regular evidence and diagnostic tools.
#[must_use]
pub fn requests_plan(prompt: &str) -> bool {
    let s = prompt.trim().to_ascii_lowercase();
    let text = ["please ", "can you ", "could you ", "would you "]
        .iter()
        .find_map(|prefix| s.strip_prefix(prefix))
        .unwrap_or(&s);
    let text = text.strip_prefix("please ").unwrap_or(text);
    let verbs = [
        "run ",
        "scan ",
        "start ",
        "perform ",
        "open ",
        "show me ",
        "check ",
        "inspect ",
        "review ",
        "diagnose ",
        "compare ",
        "save ",
        "export ",
        "record ",
        "find ",
        "test ",
        "repair ",
        "fix ",
        "stop ",
        "close ",
        "change ",
        "set ",
        "pause ",
        "enable ",
        "disable ",
    ];
    let direct = verbs.iter().any(|v| text.starts_with(v));
    local_command(prompt).is_some()
        || text.starts_with("/plan ")
        || text.starts_with("plan ")
        || text.starts_with("make a plan ")
        || text.starts_with("create a plan ")
        || text.starts_with("build a plan ")
        || direct
            && (text.contains(" then ")
                || text.starts_with("check ") && text.contains(" and ")
                || text.contains('\n')
                || (text.contains(" and ")
                    && verbs.iter().any(|v| text.contains(&format!(" and {v}")))))
        || [
            "run ",
            "open ",
            "perform ",
            "suspend ",
            "resume ",
            "terminate ",
            "end task",
            "end process",
            "force end ",
            "stop ",
            "close ",
            "pause ",
            "set priority",
            "change priority",
            "change affinity",
            "adjust ",
            "enable ",
            "disable ",
            "turn on ",
            "turn off ",
            "compare ",
            "clear ",
            "flush ",
            "save ",
            "repair ",
            "show me the ",
            "scan my ",
            "test my ",
            "check for updates",
            "start recording",
            "start monitoring",
            "record ",
            "export ",
            "start a scan",
            "start a full scan",
            "start a quick scan",
        ]
        .iter()
        .any(|v| text.starts_with(v))
}

#[cfg(test)]
mod tests;
