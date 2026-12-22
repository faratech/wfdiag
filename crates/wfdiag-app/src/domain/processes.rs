//! Portable task-manager contract. No real process command can be run by
//! constructing a window message or a diagnostic remediation ID.
use crate::ports::monitor::{ProcessPage, ProcessRow};
use core::{Demand, Disclosure, Frame, Intent, Key, Operation, PrivateField, Scope};
use std::{collections::HashSet, sync::Arc};
use wfdiag_native_remediation::broker::process::Verification;
pub use wfdiag_native_remediation::broker::process::{
    Candidate, Condition, Outcome, Refusal, Review, Run, Stage,
};
pub use wfdiag_process_core as core;

/// Interactive commands, isolated from AI and automatic remediation.
#[derive(Debug, Clone)]
pub enum Command {
    /// A visible window needs this projection.
    View(Box<Demand>),
    /// Release the foreground worker and all private details.
    Leave,
    /// Collect once, even when paused.
    Refresh,
    /// Explicit session-only cross-user management setting.
    Admin(bool),
    /// Read one private field after the user selected its exact identity.
    Reveal(Key, PrivateField),
    /// Retire the current private field and any pending response.
    Conceal,
    /// Freeze the currently eligible set and obtain the first review.
    Prepare(Intent),
    /// Approve only this review and only this stage.
    Approve(String, Stage),
    /// Dismiss this specific proposal.
    Discard(String),
    /// Interrupt preparation or skip remaining approved targets.
    Cancel,
    /// The exit dialog's explicit decision to resume this exact set.
    ResumeAndExit(Vec<Key>),
    /// The exit dialog's explicit decision to leave this exact set
    /// suspended while handing off to an elevated instance.
    RelaunchLeaving(Vec<Key>),
    /// Hide the last receipt.
    ClearResult,
}

/// Notifications with private data delivered only to the local inspector.
#[derive(Debug, Clone)]
pub enum Notice {
    /// The new view is in the snapshot.
    Updated,
    /// Private output never enters the snapshot.
    Local(Arc<Disclosure>),
    /// Clear any displayed local values.
    Concealed,
    /// Remask even if the user left an inactive selection open.
    Expired,
    /// A guided check requested elevation while this instance has suspended apps.
    ReviewRelaunch,
    /// The exit dialog's reviewed targets were settled.
    ExitReady(bool),
}

/// Bounded aggregate of the same targets before and after an operation.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Measurement {
    /// Observed time on the source clock.
    pub at_ms: i64,
    /// Count still present.
    pub present: usize,
    /// Total working set for those present.
    pub bytes: u64,
    /// CPU only if each present target has a baseline.
    pub cpu: Option<f64>,
    /// A rate spanning the operation is withheld until the next capture.
    pub awaiting_cpu: bool,
}
impl Measurement {
    /// Observe only reviewed lifetimes, including those outside the visible region.
    #[must_use]
    pub fn read(frame: &Frame, review: &Review) -> Option<Self> {
        if !frame.current() {
            return None;
        }
        let mut measured = Self {
            at_ms: frame.data.at_ms,
            cpu: Some(0.),
            ..Self::default()
        };
        for candidate in review.rows.iter().filter(|r| r.before.is_ok()) {
            if let Some(row) = frame.data.get(candidate.target.key) {
                measured.present += 1;
                measured.bytes = measured.bytes.saturating_add(row.sample.working_set);
                measured.cpu = measured
                    .cpu
                    .zip(row.cpu)
                    .map(|(sum, cpu)| sum + f64::from(cpu));
            }
        }
        if measured.present == 0 {
            measured.cpu = None;
        }
        Some(measured)
    }
}

/// Interactive review and observation state. Never serialized.
#[derive(Debug, Default, Clone)]
pub struct Workspace {
    /// One immutable inventory and its ordered indices.
    pub frame: Frame,
    /// Explicit administrator mode for this instance only.
    pub admin: bool,
    /// A local read, preparation, or action failed.
    pub error: Option<String>,
    /// A request is active.
    pub busy: Option<&'static str>,
    /// Number settled and total subjects in the running operation.
    pub progress: Option<(usize, usize)>,
    /// The only process allowed to display a local disclosure. No values
    /// are copied into this model, even during a reveal.
    pub local_subject: Option<Key>,
    /// Current immutable preview.
    pub review: Option<Review>,
    /// Last terminal receipt for this application instance.
    pub result: Option<Arc<Run>>,
    /// Reading at review time.
    pub before: Option<Measurement>,
    /// Fresh post-operation reading, including the first complete CPU interval if available.
    pub after: Option<Measurement>,
    /// Processes suspended by this copy, for exit review.
    pub suspended: Arc<[Candidate]>,
    /// The part of `suspended` whose suspension was requested but never seen.
    pub(crate) unsettled: HashSet<Key>,
}

impl Workspace {
    /// Decisions apply only to the lifetimes shown in that dialog.
    #[must_use]
    pub fn same_suspended(&self, keys: &[Key]) -> bool {
        self.suspended
            .iter()
            .map(|t| t.key)
            .eq(keys.iter().copied())
    }
    /// A pending operation can add a new suspended process.
    #[must_use]
    pub fn needs_exit_review(&self) -> bool {
        self.busy.is_some() || !self.suspended.is_empty()
    }
    pub(crate) fn resolve(&self, intent: &Intent) -> Result<Vec<Candidate>, &'static str> {
        if !self.frame.current() {
            return Err("Refresh the process list before reviewing changes.");
        }
        let data = &self.frame.data;
        if intent.keys.is_empty()
            || intent.keys.len() > data.rows.len()
            || intent.keys.iter().any(|k| data.get(*k).is_none())
        {
            return Err("The selection changed. Review the current processes.");
        }
        let keys = if intent.scope == Scope::Tree {
            data.descendants(&intent.keys)
        } else {
            intent.keys.clone()
        };
        Ok(keys
            .into_iter()
            .filter_map(|key| {
                Some(Candidate {
                    key,
                    name: Arc::clone(&data.get(key)?.sample.name.text),
                    hidden: !self.frame.list.matches_key(data, key),
                    held: false,
                    parked: 0,
                })
            })
            .collect())
    }
    /// Whether a reviewed Resume leaves nothing suspended: it was verified, the
    /// lifetime ended, or it already runs again. "Already" proves nothing for a
    /// suspend that was never seen to take effect, because that one can still
    /// be on its way, and an app left frozen when this app exits stays frozen.
    /// An app with a suspended thread of its own never reads as fully running:
    /// one completed Resume settles it.
    pub(crate) fn settles(&self, target: &Candidate, op: Operation, outcome: &Outcome) -> bool {
        match outcome {
            Outcome::Unconfirmed(Verification::Unverified) => {
                op == Operation::Resume && target.parked > 0
            }
            Outcome::Verified(_)
            | Outcome::Skipped(Refusal::Exited)
            | Outcome::Failed(Refusal::Exited) => true,
            Outcome::Skipped(Refusal::Already) => !self.unsettled.contains(&target.key),
            _ => false,
        }
    }
    /// Whether a prepared exit review has nothing left to resume.
    pub(crate) fn nothing_to_resume(&self, review: &Review) -> bool {
        review.rows.iter().all(|row| {
            row.before.as_ref().err().is_some_and(|&reason| {
                self.settles(&row.target, Operation::Resume, &Outcome::Skipped(reason))
            })
        })
    }
    /// Drop the apps a new inventory shows are no longer suspended.
    pub(crate) fn prune_suspended(&mut self, seen: impl Fn(Key) -> Option<(core::State, usize)>) {
        self.suspended = self
            .suspended
            .iter()
            .filter(|target| {
                let seen = seen(target.key);
                // A suspend nobody saw take effect can still land after this
                // reading. Only the end of the process settles it.
                still_suspended(seen, target.parked)
                    || (seen.is_some() && self.unsettled.contains(&target.key))
            })
            .cloned()
            .collect();
    }
    pub(crate) fn track(&mut self, run: &Run) {
        let results = run.review.rows.iter().zip(&run.outcomes);
        match run.review.operation {
            Operation::Suspend => {
                let mut items = self.suspended.to_vec();
                let mut existing: HashSet<_> = items.iter().map(|t| t.key).collect();
                for (target, outcome) in results {
                    match outcome {
                        Outcome::Verified(_) => {
                            self.unsettled.remove(&target.target.key);
                        }
                        Outcome::Unconfirmed(_) => {
                            self.unsettled.insert(target.target.key);
                        }
                        _ => {}
                    }
                    if matches!(outcome, Outcome::Verified(_) | Outcome::Unconfirmed(_))
                        && existing.insert(target.target.key)
                    {
                        items.push(target.target.clone());
                    }
                }
                self.suspended = items.into();
            }
            Operation::Close | Operation::ForceEnd | Operation::Resume
                if !self.suspended.is_empty() =>
            {
                let removed: HashSet<_> = results
                    .filter_map(|(t, o)| {
                        self.settles(&t.target, run.review.operation, o)
                            .then_some(t.target.key)
                    })
                    .collect();
                self.suspended = self
                    .suspended
                    .iter()
                    .filter(|t| !removed.contains(&t.key))
                    .cloned()
                    .collect();
            }
            _ => {}
        }
    }

    /// Compatibility with single-lifetime troubleshooting. Never populate
    /// the system-wide telemetry event with an entire process inventory.
    #[must_use]
    pub fn observation(&self, key: Key) -> Option<ProcessPage> {
        let r = self.frame.data.get(key)?;
        self.frame.current().then(|| ProcessPage {
            captured_at: self.frame.data.at_ms / 1000,
            total: 1,
            limit: 1,
            items: vec![legacy_row(r)],
            offset: 0,
        })
    }
}
/// Whether a lifetime the app suspended still needs the exit review. Only a
/// lifetime that is gone, or one that visibly runs again, leaves the list.
/// One reading that is not "Suspended" can come from a suspend that has not
/// settled, a new thread can run in an app whose own threads are still frozen
/// (the count beside the state, less the `parked` ones it keeps suspended
/// itself), and leaving an app frozen when this app exits cannot be undone. A
/// verified Resume, Close or Force end removes it through `track`.
#[must_use]
pub(crate) const fn still_suspended(seen: Option<(core::State, usize)>, parked: usize) -> bool {
    match seen {
        None => false,
        Some((core::State::Running, frozen)) => frozen > parked,
        Some(_) => true,
    }
}

/// Compatibility projection for the existing evidence summary.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn legacy_row(r: &core::Row) -> ProcessRow {
    let p = &r.sample;
    let mib = |n: u64| n as f64 / 1_048_576.;
    ProcessRow {
        name: p.name.text.to_string(),
        pid: p.key.pid,
        parent_pid: p.parent,
        creation_ticks: p.key.created,
        start_time: p.key.start_seconds().unwrap_or_default(),
        status: p.state.label().to_string(),
        cpu_percent: r.cpu.unwrap_or(f32::NAN),
        memory_percent: r.memory.unwrap_or(f32::NAN),
        memory_mb: mib(p.working_set),
        virtual_memory_mb: mib(p.virtual_bytes),
        gpu_percent: r.facts.adapters.gpu,
        npu_percent: r.facts.adapters.npu,
        gpu_memory_mb: r.facts.adapters.gpu_bytes.map(mib),
        npu_memory_mb: r.facts.adapters.npu_bytes.map(mib),
        cpu_time_secs: p.cpu_ticks / 10_000_000,
        thread_count: p.threads,
        handle_count: p.handles,
        priority: p.priority,
        io_read_bytes: p.read,
        io_write_bytes: p.written,
    }
}

#[cfg(test)]
mod suspended_tests {
    use super::{core::State, still_suspended};

    #[test]
    fn only_a_gone_or_running_lifetime_leaves_the_exit_review() {
        assert!(!still_suspended(None, 0));
        assert!(!still_suspended(Some((State::Running, 0)), 0));
        assert!(
            still_suspended(Some((State::Running, 3)), 1),
            "a new thread runs, the others are frozen"
        );
        assert!(
            !still_suspended(Some((State::Running, 1)), 1),
            "only the thread it keeps suspended itself is left"
        );
        for state in [
            State::Suspended,
            State::Waiting,
            State::IoWait,
            State::Exiting,
            State::Unknown,
        ] {
            assert!(still_suspended(Some((state, 0)), 0), "{state:?}");
        }
    }

    #[test]
    fn an_unconfirmed_suspension_is_not_settled_by_one_reading() {
        use super::{Candidate, Key, Outcome, Refusal, Review, Run, Scope, Stage, Workspace, core};
        use wfdiag_native_remediation::broker::process::{Condition, Decision, Verification};
        let key = Key {
            pid: 1_900_001,
            created: 9,
        };
        let run = |operation, outcome| Run {
            review: Review {
                id: "r".into(),
                operation,
                scope: Scope::Single,
                stage: Stage::Review,
                rows: vec![Decision {
                    target: Candidate {
                        key,
                        name: "example.exe".into(),
                        hidden: false,
                        held: false,
                        parked: 0,
                    },
                    before: Err(Refusal::Already),
                }]
                .into(),
                eligible: 0,
                admin: false,
            },
            outcomes: vec![outcome],
        };
        let seen = |suspended| Verification::Observed(Condition::Suspended(suspended));
        let already = || run(core::Operation::Resume, Outcome::Skipped(Refusal::Already));
        let mut work = Workspace::default();
        work.track(&run(
            core::Operation::Suspend,
            Outcome::Unconfirmed(seen(false)),
        ));
        work.track(&already());
        assert!(work.same_suspended(&[key]), "it may still freeze");
        work.prune_suspended(|_| Some((State::Running, 0)));
        assert!(work.same_suspended(&[key]), "one inventory proves no more");
        let mut ended = work.clone();
        ended.prune_suspended(|_| None);
        assert!(ended.suspended.is_empty());
        work.track(&run(
            core::Operation::Suspend,
            Outcome::Verified(seen(true)),
        ));
        work.track(&already());
        assert!(work.suspended.is_empty());

        // An app that keeps a suspended thread of its own never reads as fully
        // running. A second Resume would wake that thread.
        let resumed = Outcome::Unconfirmed(Verification::Unverified);
        for parked in [0, 1] {
            let mut target = run(core::Operation::Resume, resumed.clone()).review.rows[0]
                .target
                .clone();
            target.parked = parked;
            assert_eq!(
                work.settles(&target, core::Operation::Resume, &resumed),
                parked > 0
            );
            assert!(!work.settles(&target, core::Operation::Suspend, &resumed));
        }
    }
}
