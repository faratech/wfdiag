//! Local, interactive process operations. No path from the assistant, a
//! diagnostic command, an imported file, or a catalog action to this grant.
use super::{ActionBroker, opaque_id};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use wfdiag_process_core::{Access, Key, Operation, Priority, Scope};
pub const REVIEW_LIFETIME: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    Exited,
    AccessDenied,
    Changed,
    Unverified,
    Unsupported,
    Protected,
    Service,
    OtherUser,
    SelfTarget,
    NoWindow,
    InvalidMask,
    Already,
    Cancelled,
}
impl Refusal {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Exited => "Ended or PID reused",
            Self::AccessDenied => "Access denied",
            Self::Changed => "Changed since review",
            Self::Unverified => "Could not verify",
            Self::Unsupported => "Unavailable on this PC",
            Self::Protected => "Protected or critical process",
            Self::Service => "Service or non-interactive process",
            Self::OtherUser => "Administrator mode required",
            Self::SelfTarget => "WFDiag cannot manage itself",
            Self::NoWindow => "No accessible app window",
            Self::InvalidMask => "Incompatible processor selection",
            Self::Already => "Already in the requested state",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    Running,
    Windows(Vec<isize>),
    Suspended(bool),
    /// Some threads are suspended and others are not. A thread that starts in
    /// a suspended app looks like this, and so does an app that keeps a
    /// suspended thread of its own.
    /// How many threads are suspended while others run.
    PartlySuspended(usize),
    Class(Priority),
    Efficiency(bool),
    Affinity {
        group: u16,
        current: u64,
        available: u64,
    },
}
impl Condition {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Running => "Running".into(),
            Self::Windows(ids) => format!("{} open windows", ids.len()),
            Self::Suspended(true) => "Suspended".into(),
            Self::Suspended(false) => "Active".into(),
            Self::PartlySuspended(_) => "Partly suspended".into(),
            Self::Class(c) => c.label().into(),
            Self::Efficiency(true) => "Efficiency on".into(),
            Self::Efficiency(false) => "Efficiency off".into(),
            Self::Affinity { group, current, .. } => {
                format!(
                    "{} processors · group {group} · {current:#X}",
                    current.count_ones()
                )
            }
        }
    }
    const fn matches(&self, op: Operation) -> bool {
        match (self, op) {
            (Self::Suspended(v), Operation::Suspend) => *v,
            (Self::Suspended(v), Operation::Resume) => !*v,
            (Self::Class(a), Operation::Priority(b)) => *a as u8 == b as u8,
            (Self::Efficiency(a), Operation::Efficiency(b)) => *a == b,
            (Self::Affinity { group, current, .. }, Operation::Affinity { group: g, mask }) => {
                *group == g && *current == mask
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub access: Access,
    pub state: Condition,
}
impl Observation {
    /// Remember how many threads an app keeps suspended itself, before this
    /// app suspends the rest.
    fn note_parked(&self, operation: Operation, target: &mut Candidate) {
        if operation == Operation::Suspend && !target.held {
            target.parked = match self.state {
                Condition::PartlySuspended(own) => own,
                _ => 0,
            };
        }
    }
    /// Read a partly suspended target by what this app did to it. Suspending
    /// an app that is still held would take two resumes to undo, and resuming
    /// one that was never suspended here would wake threads it parked itself.
    fn judged(mut self, operation: Operation, target: &Candidate) -> Result<Self, Refusal> {
        if let Condition::PartlySuspended(frozen) = self.state {
            match (operation, target.held) {
                (Operation::Suspend, true) => return Err(Refusal::Already),
                (Operation::Suspend, false) => self.state = Condition::Suspended(false),
                // Only its own threads are left: something else resumed it.
                (Operation::Resume, true) if frozen <= target.parked => {
                    return Err(Refusal::Already);
                }
                (Operation::Resume, true) => {}
                _ => return Err(Refusal::Unverified),
            }
        }
        Ok(self)
    }
    fn admissible(&self, operation: Operation, admin: bool) -> Result<(), Refusal> {
        match self.access {
            Access::Owned => {}
            Access::OtherUser if admin => {}
            Access::OtherUser => return Err(Refusal::OtherUser),
            Access::Protected => return Err(Refusal::Protected),
            Access::Service => return Err(Refusal::Service),
            Access::OwnTool => return Err(Refusal::SelfTarget),
            Access::Unknown => return Err(Refusal::Unverified),
        }
        match (&self.state, operation) {
            (Condition::Windows(v), Operation::Close) if v.is_empty() => {
                return Err(Refusal::NoWindow);
            }
            (
                Condition::Affinity {
                    group,
                    current,
                    available,
                },
                Operation::Affinity { group: g, mask },
            ) if g != *group
                || *current == 0
                || *current & !available != 0
                || mask == 0
                || mask & !available != 0 =>
            {
                return Err(Refusal::InvalidMask);
            }
            (Condition::Windows(_), Operation::Close)
            | (Condition::Running, Operation::ForceEnd)
            | (Condition::Suspended(_), Operation::Suspend | Operation::Resume)
            | (Condition::PartlySuspended(_), Operation::Resume)
            | (Condition::Class(_), Operation::Priority(_))
            | (Condition::Efficiency(_), Operation::Efficiency(_))
            | (Condition::Affinity { .. }, Operation::Affinity { .. }) => {}
            _ => return Err(Refusal::Unsupported),
        }
        if self.state.matches(operation) {
            Err(Refusal::Already)
        } else {
            Ok(())
        }
    }
}

/// The executor owns a verified handle for the full observe/apply/check
/// sequence. A capability is consumed by value, once, on this worker.
pub trait Target {
    fn observe(&self) -> Result<Observation, Refusal>;
    fn apply(&mut self, permit: Permit) -> Result<(), Refusal>;
    fn verify(&self, op: Operation) -> Verification;
}
/// A read-only, per-review cache can share expensive system-wide reads.
/// It never returns handles, and is dropped before a grant can be issued.
pub type ReviewLookup<'a> = Box<dyn Fn(Key) -> Result<Observation, Refusal> + 'a>;
pub trait Backend: Send + Sync {
    fn reviewer(&self, op: Operation, _count: usize) -> ReviewLookup<'_> {
        Box::new(move |key| self.open(key, op)?.observe())
    }
    fn open(&self, key: Key, op: Operation) -> Result<Box<dyn Target>, Refusal>;
}
pub struct Disabled;
impl Backend for Disabled {
    fn open(&self, _: Key, _: Operation) -> Result<Box<dyn Target>, Refusal> {
        Err(Refusal::Unsupported)
    }
}
pub struct Permit {
    key: Key,
    op: Operation,
    reviewed: Condition,
    access: Access,
}
impl Permit {
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }
    #[must_use]
    pub const fn key(&self) -> Key {
        self.key
    }
    #[must_use]
    pub const fn operation(&self) -> Operation {
        self.op
    }
    #[must_use]
    pub const fn reviewed(&self) -> &Condition {
        &self.reviewed
    }
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub key: Key,
    pub name: Arc<str>,
    pub hidden: bool,
    /// This app suspended it, and nothing has settled that yet.
    pub held: bool,
    /// How many threads it kept suspended itself before this app suspended it.
    /// One Resume undoes that, and a second would wake the app's own threads.
    pub parked: usize,
}
#[derive(Debug, Clone)]
pub struct Decision {
    pub target: Candidate,
    pub before: Result<Observation, Refusal>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Review,
    Confirm,
}
#[derive(Debug, Clone)]
pub struct Review {
    pub id: String,
    pub operation: Operation,
    pub scope: Scope,
    pub stage: Stage,
    pub rows: Arc<[Decision]>,
    pub eligible: usize,
    pub admin: bool,
}
impl Review {
    #[must_use]
    pub fn label(&self) -> String {
        format!(
            "{} · {} of {} eligible",
            self.operation.description(),
            self.eligible,
            self.rows.len()
        )
    }
}
pub(super) struct Staged {
    review: Review,
    at: Instant,
}
pub enum DecisionResult {
    Confirm(Review),
    Granted(Grant),
}
pub struct Grant {
    review: Review,
    started: Instant,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verification {
    Ended,
    Observed(Condition),
    StillRunning,
    Unverified,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Verified(Verification),
    Unconfirmed(Verification),
    Skipped(Refusal),
    Failed(Refusal),
    Cancelled,
}
impl Outcome {
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Verified(_) => "Verified",
            Self::Unconfirmed(Verification::StillRunning) => "Still running",
            Self::Unconfirmed(_) => "Requested · unverified",
            Self::Skipped(_) => "Skipped",
            Self::Failed(_) => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::Skipped(reason) | Self::Failed(reason) => {
                format!("{} · {}", self.label(), reason.label())
            }
            Self::Verified(Verification::Observed(state))
            | Self::Unconfirmed(Verification::Observed(state)) => {
                format!("{} · {}", self.label(), state.label())
            }
            Self::Verified(Verification::Ended) => "Verified · Process ended".into(),
            _ => self.label().into(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Run {
    pub review: Review,
    pub outcomes: Vec<Outcome>,
}
impl Run {
    #[must_use]
    pub fn verified(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|o| matches!(o, Outcome::Verified(_)))
            .count()
    }
}

impl ActionBroker {
    pub fn prepare_process(
        &mut self,
        backend: &dyn Backend,
        operation: Operation,
        scope: Scope,
        targets: Vec<Candidate>,
        admin: bool,
        active: impl Fn() -> bool,
    ) -> Result<Review, &'static str> {
        self.process = None;
        if targets.is_empty() || (scope == Scope::Single && targets.len() != 1) {
            return Err("Select the processes to review.");
        }
        if operation == Operation::Priority(Priority::Realtime)
            && (!admin || scope != Scope::Single || targets.len() != 1)
        {
            return Err(
                "Realtime requires administrator mode and one individually selected process.",
            );
        }
        let mut seen = HashSet::with_capacity(targets.len());
        if targets.iter().any(|target| !seen.insert(target.key.pid)) {
            return Err("Ambiguous process selection. Refresh the list.");
        }
        if !active() {
            return Err("Review cancelled.");
        }
        let began = Instant::now();
        let inspect = backend.reviewer(operation, targets.len());
        let mut rows = Vec::with_capacity(targets.len());
        let mut eligible = 0;
        for mut target in targets {
            if !active() {
                return Err("Review cancelled.");
            }
            if began.elapsed() >= REVIEW_LIFETIME {
                return Err("Review timed out. Refresh the process list.");
            }
            let key = target.key;
            let before = if !key.known() {
                Err(Refusal::Unverified)
            } else if key.pid == std::process::id() {
                Err(Refusal::SelfTarget)
            } else if key.pid <= 4 {
                Err(Refusal::Protected)
            } else {
                inspect(key)
                    .inspect(|v| v.note_parked(operation, &mut target))
                    .and_then(|v| v.judged(operation, &target))
                    .and_then(|v| v.admissible(operation, admin).map(|()| v))
            };
            eligible += usize::from(before.is_ok());
            rows.push(Decision { target, before });
        }
        let review = Review {
            id: opaque_id("process"),
            operation,
            scope,
            stage: Stage::Review,
            rows: rows.into(),
            eligible,
            admin,
        };
        self.process = Some(Staged {
            review: review.clone(),
            at: Instant::now(),
        });
        Ok(review)
    }
    pub fn discard_process(&mut self) {
        self.process = None;
    }
    pub fn approve_process(
        &mut self,
        id: &str,
        stage: Stage,
        admin: bool,
    ) -> Result<DecisionResult, &'static str> {
        let Some(saved) = &mut self.process else {
            return Err("Review required.");
        };
        if saved.review.id != id || saved.review.stage != stage || admin != saved.review.admin {
            return Err("The review or administrator mode changed.");
        }
        if saved.at.elapsed() >= REVIEW_LIFETIME {
            self.process = None;
            return Err("Review expired. Refresh the selection.");
        }
        if saved.review.eligible == 0 {
            return Err("No eligible targets.");
        }
        if saved.review.operation.extra_confirmation() && stage == Stage::Review {
            saved.review.stage = Stage::Confirm;
            // A queued double click on Review cannot confirm the next surface.
            saved.review.id = opaque_id("confirm-process");
            return Ok(DecisionResult::Confirm(saved.review.clone()));
        }
        let saved = self.process.take().ok_or("Review expired.")?;
        Ok(DecisionResult::Granted(Grant {
            review: saved.review,
            started: Instant::now(),
        }))
    }
}

impl Grant {
    /// Newly started processes never enter this immutable set. Each
    /// successful API call is independently observed before reporting success.
    #[must_use]
    pub fn execute(
        mut self,
        backend: &dyn Backend,
        active: impl Fn() -> bool,
        mut progress: impl FnMut(usize),
    ) -> Run {
        let mut outcomes = Vec::with_capacity(self.review.rows.len());
        let mut rows = self.review.rows.to_vec();
        for row in &mut rows {
            let result = if let Err(reason) = row.before {
                Outcome::Skipped(reason)
            } else if !active() || self.started.elapsed() >= REVIEW_LIFETIME {
                Outcome::Cancelled
            } else {
                self.one(backend, row, &active)
            };
            outcomes.push(result);
            progress(outcomes.len());
        }
        self.review.rows = rows.into();
        Run {
            review: self.review,
            outcomes,
        }
    }
    fn one(
        &self,
        backend: &dyn Backend,
        row: &mut Decision,
        active: &impl Fn() -> bool,
    ) -> Outcome {
        let key = row.target.key;
        let op = self.review.operation;
        let mut process = match backend.open(key, op) {
            Ok(p) => p,
            Err(e) => return Outcome::Skipped(e),
        };
        let seen = process.observe();
        // An app can park or end threads after its review. Remember what it
        // keeps suspended now, just before this app adds to it.
        if let Ok(seen) = &seen {
            seen.note_parked(op, &mut row.target);
        }
        let now = match seen.and_then(|v| v.judged(op, &row.target)) {
            Ok(v) => v,
            Err(r) => return Outcome::Skipped(r),
        };
        if now.admissible(op, self.review.admin).is_err() || row.before.as_ref().ok() != Some(&now)
        {
            return Outcome::Skipped(Refusal::Changed);
        }
        if !active() || self.started.elapsed() >= REVIEW_LIFETIME {
            return Outcome::Cancelled;
        }
        if let Err(e) = process.apply(Permit {
            key,
            op,
            reviewed: now.state,
            access: now.access,
        }) {
            return Outcome::Failed(e);
        }
        let observation = process.verify(op);
        let success = match &observation {
            Verification::Ended => matches!(op, Operation::Close | Operation::ForceEnd),
            Verification::Observed(last) => last.matches(op),
            _ => false,
        };
        if success {
            Outcome::Verified(observation)
        } else {
            Outcome::Unconfirmed(observation)
        }
    }
}

#[cfg(test)]
mod tests;
