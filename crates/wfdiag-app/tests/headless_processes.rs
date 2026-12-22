//! Real facade and worker scheduling. These ports cannot open a Windows handle.
mod support;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Harness, TempDir, test_config};
use wfdiag_app::{
    AppCommand, AppEvent, AppService,
    domain::processes::{Command, Notice, core::*},
    ports::{AuditKind, mock::MockPorts},
};
use wfdiag_native_remediation::broker::process::{
    Backend, Condition, Observation, Outcome, Permit, Refusal, Stage, Target, Verification,
};

const ROOT: Key = Key {
    pid: 1_900_001,
    created: 900,
};
const CHILD: Key = Key {
    pid: 1_900_002,
    created: 901,
};
const BLOCKED: Key = Key {
    pid: 1_900_003,
    created: 902,
};
const LATE: Key = Key {
    pid: 1_900_004,
    created: 903,
};
#[derive(Default)]
struct Records {
    entries: Vec<Key>,
    executed: Vec<(Key, Operation)>,
    suspended: Vec<Key>,
    /// Suspended lifetimes in which a new thread has started since.
    joined: bool,
    captures: u32,
    fail: bool,
    denied: bool,
}
#[derive(Clone, Default)]
struct Mock(Arc<Mutex<Records>>);
impl Source for Mock {
    fn create(&self) -> Box<dyn Reader> {
        Box::new(self.clone())
    }
    fn reveal(&self, key: Key, _: PrivateField) -> Result<Disclosure, String> {
        Ok(Disclosure::environment(
            key,
            &"TOKEN=private-string\0\0"
                .encode_utf16()
                .collect::<Vec<_>>(),
        )
        .unwrap())
    }
}
impl Reader for Mock {
    fn capture(&mut self, _: &Inventory, buffer: &mut Capture) -> Result<(), String> {
        let mut r = self.0.lock().unwrap();
        r.captures += 1;
        if r.fail {
            return Err("capture unavailable".into());
        }
        buffer.monotonic = Duration::from_millis(u64::from(r.captures) * 500);
        buffer.at_ms = 100_000 + i64::from(r.captures) * 500;
        buffer.memory = 1000;
        buffer.processors = 2;
        buffer.samples = r
            .entries
            .iter()
            .map(|&key| Sample {
                key,
                parent: if key == ROOT { 0 } else { ROOT.pid },
                name: Name::new("example.exe"),
                frozen_threads: usize::from(r.suspended.contains(&key)),
                state: if r.suspended.contains(&key) && !r.joined {
                    State::Suspended
                } else {
                    State::Running
                },
                working_set: 100,
                threads: 2,
                ..Sample::default()
            })
            .collect();
        Ok(())
    }
    fn inspect(&mut self, key: Key) -> Option<Inspection> {
        Some(Inspection {
            key,
            access: if key == BLOCKED {
                Access::Protected
            } else if self.0.lock().unwrap().denied {
                Access::OtherUser
            } else {
                Access::Owned
            },
            ..Default::default()
        })
    }
}
struct Instance(Mock, Key, Operation);
impl Backend for Mock {
    fn open(&self, key: Key, op: Operation) -> Result<Box<dyn Target>, Refusal> {
        if !self.0.lock().unwrap().entries.contains(&key) {
            return Err(Refusal::Exited);
        }
        Ok(Box::new(Instance(self.clone(), key, op)))
    }
}
impl Target for Instance {
    fn observe(&self) -> Result<Observation, Refusal> {
        let r = self.0.0.lock().unwrap();
        let access = if self.1 == BLOCKED {
            Access::Protected
        } else if r.denied {
            Access::OtherUser
        } else {
            Access::Owned
        };
        let state = match self.2 {
            Operation::Suspend | Operation::Resume => {
                let frozen = r.suspended.contains(&self.1);
                if frozen && r.joined {
                    Condition::PartlySuspended(1)
                } else {
                    Condition::Suspended(frozen)
                }
            }
            Operation::ForceEnd => Condition::Running,
            Operation::Close => Condition::Windows(vec![2]),
            Operation::Priority(_) => Condition::Class(Priority::Normal),
            Operation::Efficiency(_) => Condition::Efficiency(false),
            Operation::Affinity { .. } => Condition::Affinity {
                group: 0,
                current: 15,
                available: 15,
            },
        };
        Ok(Observation { state, access })
    }
    fn apply(&mut self, permit: Permit) -> Result<(), Refusal> {
        assert_eq!((permit.key(), permit.operation()), (self.1, self.2));
        let mut r = self.0.0.lock().unwrap();
        r.executed.push((self.1, self.2));
        match self.2 {
            Operation::Suspend => r.suspended.push(self.1),
            Operation::Resume => r.suspended.retain(|k| k != &self.1),
            Operation::ForceEnd => r.entries.retain(|k| k != &self.1),
            _ => {}
        }
        Ok(())
    }
    fn verify(&self, op: Operation) -> Verification {
        match op {
            Operation::ForceEnd => Verification::Ended,
            Operation::Close => Verification::StillRunning,
            Operation::Suspend | Operation::Resume => {
                Verification::Observed(self.observe().unwrap().state)
            }
            _ => Verification::Unverified,
        }
    }
}
fn send(h: &mut Harness, cmd: Command) -> bool {
    h.service.dispatch(AppCommand::Processes(cmd)).is_accepted()
}
fn start() -> (Harness, Mock) {
    let directory = TempDir::new("process-tests");
    let mocks = MockPorts::new();
    let mut ports = mocks.to_ports();
    let data = Mock::default();
    data.0.lock().unwrap().entries = vec![ROOT, CHILD, BLOCKED];
    ports.processes = Arc::new(data.clone());
    ports.process_control = Arc::new(data.clone());
    let (service, events) = AppService::start(test_config(&directory), ports).unwrap();
    let mut h = Harness {
        service,
        events,
        mocks,
        directory,
        startup_events: vec![],
    };
    h.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    assert!(send(
        &mut h,
        Command::View(Box::new(Demand {
            selected: Some(ROOT),
            ..Default::default()
        }))
    ));
    h.pump_until(
        |h, _| {
            h.service.snapshot().processes.frame.inspection.is_some()
                && h.service.snapshot().is_admin()
        },
        "active inventory",
    );
    (h, data)
}
fn review(h: &mut Harness, op: Operation, scope: Scope) -> String {
    assert!(send(
        h,
        Command::Prepare(Intent {
            operation: op,
            scope,
            keys: vec![ROOT]
        })
    ));
    h.pump_until(
        |h, _| h.service.snapshot().processes.review.is_some(),
        "review",
    );
    h.service
        .snapshot()
        .processes
        .review
        .as_ref()
        .unwrap()
        .id
        .clone()
}
fn finish(h: &mut Harness) {
    h.pump_until(
        |h, _| {
            h.service.snapshot().processes.result.is_some()
                && h.service.snapshot().processes.busy.is_none()
        },
        "receipt",
    );
}
#[test]
fn reviewed_tree_cannot_expand_reuse_pid_or_skip_confirmation() {
    let (mut h, m) = start();
    let first = review(&mut h, Operation::ForceEnd, Scope::Tree);
    assert_eq!(
        h.service
            .snapshot()
            .processes
            .review
            .as_ref()
            .unwrap()
            .eligible,
        2
    );
    assert!(!send(
        &mut h,
        Command::Approve(first.clone(), Stage::Confirm)
    ));
    assert!(send(&mut h, Command::Approve(first.clone(), Stage::Review)));
    assert!(!send(&mut h, Command::Approve(first, Stage::Review)));
    let next = h
        .service
        .snapshot()
        .processes
        .review
        .as_ref()
        .unwrap()
        .id
        .clone();
    assert_eq!(m.0.lock().unwrap().executed, []);
    m.0.lock().unwrap().entries = vec![
        ROOT,
        Key {
            created: 999,
            ..CHILD
        },
        LATE,
        BLOCKED,
    ];
    assert!(send(&mut h, Command::Approve(next.clone(), Stage::Confirm)));
    finish(&mut h);
    assert_eq!(m.0.lock().unwrap().executed, [(ROOT, Operation::ForceEnd)]);
    let result = h.service.snapshot().processes.result.as_ref().unwrap();
    assert_eq!(result.verified(), 1);
    assert!(result.outcomes.contains(&Outcome::Skipped(Refusal::Exited)));
    assert!(
        result
            .outcomes
            .contains(&Outcome::Skipped(Refusal::Protected))
    );
    assert!(!send(&mut h, Command::Approve(next, Stage::Confirm)));
    h.pump_until(
        |h, _| {
            h.mocks
                .audit
                .entries()
                .iter()
                .any(|e| e.kind == AuditKind::ProcessOperation)
        },
        "audit",
    );
    assert!(!format!("{:?}", h.mocks.audit.entries()).contains("example.exe"));
}
#[test]
fn close_is_never_an_implicit_force_end() {
    let (mut h, m) = start();
    let id = review(&mut h, Operation::Close, Scope::Single);
    assert!(send(&mut h, Command::Approve(id, Stage::Review)));
    finish(&mut h);
    assert_eq!(m.0.lock().unwrap().executed, [(ROOT, Operation::Close)]);
    assert_eq!(
        h.service
            .snapshot()
            .processes
            .result
            .as_ref()
            .unwrap()
            .outcomes,
        [Outcome::Unconfirmed(Verification::StillRunning)]
    );
}
#[test]
fn realtime_needs_explicit_admin_individual_selection_and_second_review() {
    let (mut h, m) = start();
    let op = Operation::Priority(Priority::Realtime);
    for (admin, scope) in [
        (false, Scope::Single),
        (true, Scope::Tree),
        (true, Scope::Tagged),
    ] {
        assert!(send(&mut h, Command::Admin(admin)));
        assert!(send(
            &mut h,
            Command::Prepare(Intent {
                operation: op,
                scope,
                keys: vec![ROOT]
            })
        ));
        h.pump_until(
            |h, _| h.service.snapshot().processes.error.is_some(),
            "refusal",
        );
        assert!(h.service.snapshot().processes.review.is_none());
    }
    let id = review(&mut h, op, Scope::Single);
    assert!(send(&mut h, Command::Approve(id, Stage::Review)));
    let id = h
        .service
        .snapshot()
        .processes
        .review
        .as_ref()
        .unwrap()
        .id
        .clone();
    assert!(send(&mut h, Command::Discard(id.clone())));
    assert!(!send(&mut h, Command::Approve(id, Stage::Confirm)));
    assert_eq!(m.0.lock().unwrap().executed, []);
}
#[test]
fn only_the_exit_dialogs_exact_suspended_set_can_be_resumed() {
    let (mut h, m) = start();
    let id = review(&mut h, Operation::Suspend, Scope::Single);
    assert!(send(&mut h, Command::Approve(id, Stage::Review)));
    finish(&mut h);
    assert_eq!(h.service.snapshot().processes.suspended.len(), 1);
    assert!(send(&mut h, Command::Leave));
    assert!(!send(&mut h, Command::ResumeAndExit(vec![CHILD])));
    assert_eq!(m.0.lock().unwrap().executed.len(), 1);
    assert!(send(&mut h, Command::ResumeAndExit(vec![ROOT])));
    h.pump_for("resumed", |e| {
        matches!(e, AppEvent::Processes(Notice::ExitReady(true)))
    });
    assert!(h.service.snapshot().processes.suspended.is_empty());
    assert_eq!(
        m.0.lock().unwrap().executed,
        [(ROOT, Operation::Suspend), (ROOT, Operation::Resume)]
    );
}
#[test]
fn first_failure_retains_the_previous_frame_and_blocks_new_actions() {
    let (mut h, m) = start();
    m.0.lock().unwrap().fail = true;
    assert!(send(&mut h, Command::Refresh));
    h.pump_until(
        |h, _| h.service.snapshot().processes.frame.stale.is_some(),
        "stale warning",
    );
    assert_eq!(h.service.snapshot().processes.frame.list.entries.len(), 3);
    assert!(!send(
        &mut h,
        Command::Prepare(Intent {
            operation: Operation::Suspend,
            scope: Scope::Single,
            keys: vec![ROOT]
        })
    ));
    assert!(send(&mut h, Command::Leave));
    assert_eq!(h.service.snapshot().processes.frame.data.rows.len(), 0);
}
#[test]
fn local_fields_are_single_subject_and_hidden_requests_are_retired() {
    let (mut h, _) = start();
    assert!(!send(
        &mut h,
        Command::Reveal(CHILD, PrivateField::Environment)
    ));
    assert!(send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::Environment)
    ));
    let messages = h.pump_for("private response", |e| {
        matches!(e, AppEvent::Processes(Notice::Local(_)))
    });
    assert!(
        !format!("{messages:?}{:?}", h.service.snapshot().processes).contains("private-string")
    );
    assert!(send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::CommandLine)
    ));
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: false });
    assert!(!send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::Environment)
    ));
    let events = h.service.drain();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Processes(Notice::Local(_))))
    );
}

#[test]
fn a_hidden_window_and_a_changed_elevation_list_cannot_authorize_a_restart() {
    let (mut h, m) = start();
    let stage = review(&mut h, Operation::Suspend, Scope::Single);
    assert!(send(&mut h, Command::Approve(stage, Stage::Review)));
    finish(&mut h);
    assert!(!h.service.dispatch(AppCommand::RestartAsAdmin).is_accepted());
    h.pump_for("guided elevation review", |e| {
        matches!(e, AppEvent::Processes(Notice::ReviewRelaunch))
    });
    assert!(!send(&mut h, Command::RelaunchLeaving(vec![CHILD])));
    assert_eq!(h.mocks.elevation.requests(), 0);
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: false });
    assert!(!send(&mut h, Command::Admin(true)));
    assert!(!send(&mut h, Command::RelaunchLeaving(vec![ROOT])));
    assert_eq!(h.mocks.elevation.requests(), 0);
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: true });
    assert!(send(&mut h, Command::RelaunchLeaving(vec![ROOT])));
    h.pump_for("elevation reply", |e| {
        matches!(
            e,
            AppEvent::System(wfdiag_app::SystemEvent::ElevationAttempted { .. })
        )
    });
    assert_eq!(h.mocks.elevation.requests(), 1);
    assert_eq!(m.0.lock().unwrap().executed, [(ROOT, Operation::Suspend)]);
}
#[test]
fn failed_resume_retains_the_outstanding_lifetime_and_keeps_the_window_open() {
    let (mut h, m) = start();
    let id = review(&mut h, Operation::Suspend, Scope::Single);
    assert!(send(&mut h, Command::Approve(id, Stage::Review)));
    finish(&mut h);
    m.0.lock().unwrap().denied = true;
    assert!(send(&mut h, Command::Leave));
    assert!(send(&mut h, Command::ResumeAndExit(vec![ROOT])));
    h.pump_for("failed resume", |e| {
        matches!(e, AppEvent::Processes(Notice::ExitReady(false)))
    });
    let p = &h.service.snapshot().processes;
    assert!(p.same_suspended(&[ROOT]));
    assert!(p.needs_exit_review());
    assert_eq!(m.0.lock().unwrap().executed, [(ROOT, Operation::Suspend)]);
}
#[test]
fn mode_changes_retire_the_preview_and_never_reveal_another_users_environment() {
    let (mut h, m) = start();
    let review_id = review(&mut h, Operation::Close, Scope::Single);
    assert!(send(&mut h, Command::Admin(true)));
    assert!(!send(&mut h, Command::Approve(review_id, Stage::Review)));
    m.0.lock().unwrap().denied = true;
    assert!(send(&mut h, Command::Refresh));
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .processes
                .frame
                .inspection
                .as_ref()
                .is_some_and(|i| !i.is_owned())
        },
        "other owner",
    );
    assert!(!send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::Environment)
    ));
    let approved = review(&mut h, Operation::Close, Scope::Single);
    assert_eq!(
        h.service
            .snapshot()
            .processes
            .review
            .as_ref()
            .unwrap()
            .eligible,
        1
    );
    assert!(send(&mut h, Command::Approve(approved, Stage::Review)));
    finish(&mut h);
    assert_eq!(m.0.lock().unwrap().executed, [(ROOT, Operation::Close)]);
}
#[test]
fn paused_navigation_never_resumes_sampling_and_after_is_a_new_observation() {
    let (mut h, m) = start();
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: true });
    assert!(send(&mut h, Command::Leave));
    h.service.drain();
    assert!(send(&mut h, Command::View(Box::default())));
    h.pump_for("idle view", |e| {
        matches!(e, AppEvent::Processes(Notice::Updated))
    });
    assert_eq!(h.service.snapshot().processes.frame.data.serial, 0);
    assert!(send(&mut h, Command::Refresh));
    h.pump_until(
        |h, _| h.service.snapshot().processes.frame.current(),
        "manual refresh",
    );
    let mut filtered = Demand::default();
    filtered.query.text = format!("{}", ROOT.pid);
    assert!(send(&mut h, Command::View(Box::new(filtered))));
    h.pump_until(
        |h, _| h.service.snapshot().processes.frame.list.matches == 1,
        "PID filter",
    );
    assert_eq!(h.service.snapshot().processes.frame.data.serial, 1);
    let id = review(&mut h, Operation::ForceEnd, Scope::Tree);
    let current = h.service.snapshot().processes.review.as_ref().unwrap();
    assert_eq!(current.rows.iter().filter(|r| r.target.hidden).count(), 2);
    assert!(send(&mut h, Command::Approve(id, Stage::Review)));
    let final_id = h
        .service
        .snapshot()
        .processes
        .review
        .as_ref()
        .unwrap()
        .id
        .clone();
    assert!(send(&mut h, Command::Approve(final_id, Stage::Confirm)));
    finish(&mut h);
    h.pump_until(
        |h, _| h.service.snapshot().processes.after.is_some(),
        "fresh reading",
    );
    let p = &h.service.snapshot().processes;
    let before = p.before.as_ref().unwrap();
    let after = p.after.as_ref().unwrap();
    assert!(after.at_ms > before.at_ms);
    assert_eq!((before.present, after.present), (2, 0));
    assert_eq!((before.bytes, after.bytes), (200, 0));
    assert_eq!(m.0.lock().unwrap().entries, [BLOCKED]);
    assert!(h.service.snapshot().monitor.user_paused);
}
#[test]
fn cancellation_and_navigation_cannot_deliver_a_late_review_or_a_private_value() {
    let (mut h, m) = start();
    assert!(send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::Environment)
    ));
    assert!(!send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::CommandLine)
    ));
    assert!(send(
        &mut h,
        Command::Prepare(Intent {
            scope: Scope::Single,
            operation: Operation::Suspend,
            keys: vec![ROOT]
        })
    ));
    assert!(send(&mut h, Command::Leave));
    let events = h.pump_until(
        |h, _| h.service.snapshot().processes.busy.is_none(),
        "retired job",
    );
    let p = &h.service.snapshot().processes;
    assert!(p.review.is_none() && p.local_subject.is_none());
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Processes(Notice::Local(_))))
    );
    assert_eq!(m.0.lock().unwrap().executed, []);
}

#[test]
fn cpu_comparison_never_counts_a_rate_that_spans_the_action() {
    let (mut h, _) = start();
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: true });
    let stage = review(&mut h, Operation::Close, Scope::Single);
    assert!(send(&mut h, Command::Approve(stage, Stage::Review)));
    finish(&mut h);
    h.pump_until(
        |h, _| h.service.snapshot().processes.after.is_some(),
        "first reading",
    );
    let first = h.service.snapshot().processes.after.clone().unwrap();
    assert_eq!((first.present, first.bytes, first.cpu), (1, 100, None));
    assert!(first.awaiting_cpu);
    assert!(send(&mut h, Command::Refresh));
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .processes
                .after
                .as_ref()
                .is_some_and(|m| !m.awaiting_cpu)
        },
        "second reading",
    );
    let full = h.service.snapshot().processes.after.as_ref().unwrap();
    assert_eq!(full.cpu, Some(0.));
    assert!(full.at_ms > first.at_ms);
    let captured = full.clone();
    let serial = h.service.snapshot().processes.frame.data.serial;
    assert!(send(&mut h, Command::Refresh));
    h.pump_until(
        |h, _| h.service.snapshot().processes.frame.data.serial > serial,
        "next reading",
    );
    assert_eq!(
        h.service.snapshot().processes.after.as_ref(),
        Some(&captured)
    );
}

#[test]
fn troubleshooting_gets_only_the_inspected_lifetime_from_the_new_stream() {
    use wfdiag_app::domain::applications::Selection as AppSelection;
    let (mut h, m) = start();
    let inspect = |key: Key| {
        AppCommand::InspectApplication(AppSelection::Running {
            pid: key.pid,
            start_time: key.created,
        })
    };
    let next = Key {
        created: ROOT.created + 1,
        ..ROOT
    };
    assert!(!h.service.dispatch(inspect(next)).is_accepted());
    assert!(h.service.dispatch(inspect(ROOT)).is_accepted());
    m.0.lock().unwrap().entries[0] = next;
    assert!(send(&mut h, Command::Refresh));
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .processes
                .frame
                .data
                .get(next)
                .is_some()
        },
        "new process",
    );
    assert!(!h.service.dispatch(inspect(ROOT)).is_accepted());
    assert!(h.service.dispatch(inspect(next)).is_accepted());
}

#[test]
fn loss_of_foreground_demand_conceals_and_releases_even_if_the_window_is_still_visible() {
    let (mut h, _) = start();
    assert!(send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::Environment)
    ));
    h.pump_for("local disclosure", |e| {
        matches!(e, AppEvent::Processes(Notice::Local(_)))
    });
    h.service
        .dispatch(AppCommand::SetMonitorDemand { active: false });
    let view = h.service.snapshot();
    assert!(view.window_visible);
    assert!(!view.processes.frame.current());
    assert!(view.processes.local_subject.is_none());
    assert!(view.processes.frame.inspection.is_none());
    assert!(!send(&mut h, Command::Refresh));
    assert!(!send(
        &mut h,
        Command::Reveal(ROOT, PrivateField::Environment)
    ));
    h.service
        .dispatch(AppCommand::SetMonitorDemand { active: true });
    h.pump_until(
        |h, _| h.service.snapshot().processes.frame.inspection.is_some(),
        "reopened process view",
    );
    assert!(h.service.snapshot().processes.local_subject.is_none());
}

/// Nothing is left to resume in an app that ended, or that something else
/// already resumed, so neither may hold the window open.
#[test]
fn an_app_with_nothing_left_to_resume_does_not_block_the_exit() {
    for ended in [true, false] {
        let (mut h, m) = start();
        let id = review(&mut h, Operation::Suspend, Scope::Single);
        assert!(send(&mut h, Command::Approve(id, Stage::Review)));
        finish(&mut h);
        assert!(send(&mut h, Command::Leave));
        {
            let mut records = m.0.lock().unwrap();
            if ended {
                records.entries.retain(|key| *key != ROOT);
            } else {
                records.suspended.clear();
            }
        }
        assert!(send(&mut h, Command::ResumeAndExit(vec![ROOT])));
        h.pump_for("a settled exit", |e| {
            matches!(e, AppEvent::Processes(Notice::ExitReady(true)))
        });
        let p = &h.service.snapshot().processes;
        assert!(!p.needs_exit_review(), "ended: {ended}");
        assert_eq!(m.0.lock().unwrap().executed, [(ROOT, Operation::Suspend)]);
    }
}
#[test]
fn a_new_thread_in_a_suspended_app_does_not_hide_it() {
    let (mut h, m) = start();
    let id = review(&mut h, Operation::Suspend, Scope::Single);
    assert!(send(&mut h, Command::Approve(id, Stage::Review)));
    finish(&mut h);
    m.0.lock().unwrap().joined = true;
    let seen = m.0.lock().unwrap().captures;
    h.pump_until(
        |h, _| {
            m.0.lock().unwrap().captures > seen + 1
                && h.service
                    .snapshot()
                    .processes
                    .frame
                    .data
                    .get(ROOT)
                    .is_some_and(|row| row.sample.state == State::Running)
        },
        "an inventory that reads it as running",
    );
    assert!(h.service.snapshot().processes.needs_exit_review());

    // Suspending it again would take two resumes to undo.
    review(&mut h, Operation::Suspend, Scope::Single);
    let row = h.service.snapshot().processes.review.as_ref().unwrap().rows[0].clone();
    assert_eq!(row.before, Err(Refusal::Already));

    assert!(send(&mut h, Command::Leave));
    assert!(send(&mut h, Command::ResumeAndExit(vec![ROOT])));
    h.pump_for("a resumed exit", |e| {
        matches!(e, AppEvent::Processes(Notice::ExitReady(true)))
    });
    let records = m.0.lock().unwrap();
    assert_eq!(records.suspended, []);
    assert_eq!(
        records.executed,
        [(ROOT, Operation::Suspend), (ROOT, Operation::Resume)]
    );
}
