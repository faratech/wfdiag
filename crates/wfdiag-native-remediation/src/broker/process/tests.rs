//! Policy tests use synthetic lifetimes and no OS APIs.
use super::*;
use std::cell::Cell;
use std::sync::Mutex;

const CHANGE: Operation = Operation::Priority(Priority::AboveNormal);

#[derive(Clone)]
struct Mock {
    access: Access,
    before: Priority,
    applied: Arc<Mutex<Vec<Key>>>,
}
impl Mock {
    fn new(access: Access) -> Self {
        Self {
            access,
            before: Priority::Normal,
            applied: Arc::default(),
        }
    }
}
struct Opened(Mock, Key);
impl Backend for Mock {
    fn open(&self, key: Key, _op: Operation) -> Result<Box<dyn Target>, Refusal> {
        Ok(Box::new(Opened(self.clone(), key)))
    }
}
impl Target for Opened {
    fn observe(&self) -> Result<Observation, Refusal> {
        Ok(Observation {
            access: self.0.access,
            state: Condition::Class(self.0.before),
        })
    }
    fn apply(&mut self, permit: Permit) -> Result<(), Refusal> {
        assert_eq!(self.1, permit.key());
        assert_eq!(self.0.access, permit.access());
        assert_eq!(permit.operation(), CHANGE);
        assert_eq!(permit.reviewed(), &Condition::Class(Priority::Normal));
        self.0.applied.lock().unwrap().push(self.1);
        Ok(())
    }
    fn verify(&self, _: Operation) -> Verification {
        Verification::Observed(Condition::Class(Priority::AboveNormal))
    }
}
fn candidate(i: u32) -> Candidate {
    Candidate {
        key: Key {
            pid: u32::MAX - i,
            created: 130 + i64::from(i),
        },
        name: "test".into(),
        hidden: i != 0,
        held: false,
        parked: 0,
    }
}
fn preview(b: &mut ActionBroker, m: &Mock, admin: bool) -> Review {
    b.prepare_process(
        m,
        CHANGE,
        Scope::Tagged,
        (0..3).map(candidate).collect(),
        admin,
        || true,
    )
    .unwrap()
}
fn grant(b: &mut ActionBroker, r: &Review) -> Grant {
    let DecisionResult::Granted(g) = b.approve_process(&r.id, r.stage, r.admin).unwrap() else {
        panic!("unexpected second review")
    };
    assert!(b.approve_process(&r.id, r.stage, r.admin).is_err());
    g
}
#[test]
fn even_admin_cannot_override_identity_or_protection() {
    let mut broker = ActionBroker::default();
    for (access, reason) in [
        (Access::Service, Refusal::Service),
        (Access::Protected, Refusal::Protected),
        (Access::Unknown, Refusal::Unverified),
        (Access::OwnTool, Refusal::SelfTarget),
    ] {
        let mock = Mock::new(access);
        for admin in [false, true] {
            let review = preview(&mut broker, &mock, admin);
            assert_eq!(review.eligible, 0);
            assert_eq!(review.rows[0].before, Err(reason));
            assert!(
                broker
                    .approve_process(&review.id, Stage::Review, admin)
                    .is_err()
            );
        }
    }
    let mock = Mock::new(Access::Owned);
    let mut unknown = candidate(0);
    unknown.key.created = 0;
    let mut our_process = candidate(1);
    our_process.key.pid = std::process::id();
    let review = broker
        .prepare_process(
            &mock,
            CHANGE,
            Scope::Tagged,
            vec![unknown, our_process],
            true,
            || true,
        )
        .unwrap();
    assert_eq!(review.rows[0].before, Err(Refusal::Unverified));
    assert_eq!(review.rows[1].before, Err(Refusal::SelfTarget));
}
#[test]
fn admission_and_execution_bind_the_frozen_owner_and_original_state() {
    let mut broker = ActionBroker::default();
    let mut mock = Mock::new(Access::OtherUser);
    let own_only = preview(&mut broker, &mock, false);
    assert_eq!(own_only.rows[0].before, Err(Refusal::OtherUser));
    assert!(
        broker
            .approve_process(&own_only.id, Stage::Review, true)
            .is_err()
    );
    for change_owner in [false, true] {
        let review = preview(&mut broker, &mock, true);
        assert_eq!(review.eligible, 3);
        assert!(
            broker
                .approve_process(&review.id, Stage::Review, false)
                .is_err()
        );
        let approved = grant(&mut broker, &review);
        if change_owner {
            mock.access = Access::Owned;
        } else {
            mock.before = Priority::High;
        }
        let run = approved.execute(&mock, || true, |_| {});
        assert!(
            run.outcomes
                .iter()
                .all(|o| *o == Outcome::Skipped(Refusal::Changed))
        );
        mock.before = Priority::Normal;
    }
    assert!(mock.applied.lock().unwrap().is_empty());
}
#[test]
fn expiry_and_cancellation_stop_even_a_granted_batch() {
    let mut broker = ActionBroker::default();
    let mock = Mock::new(Access::Owned);
    let review = preview(&mut broker, &mock, false);
    broker.process.as_mut().unwrap().at -= REVIEW_LIFETIME;
    assert!(
        broker
            .approve_process(&review.id, review.stage, false)
            .is_err()
    );
    let review = preview(&mut broker, &mock, false);
    let mut expired = grant(&mut broker, &review);
    expired.started -= REVIEW_LIFETIME;
    let run = expired.execute(&mock, || true, |_| {});
    assert_eq!(run.outcomes, vec![Outcome::Cancelled; 3]);
    assert!(mock.applied.lock().unwrap().is_empty());
    let review = preview(&mut broker, &mock, false);
    let complete = Cell::new(0);
    let run =
        grant(&mut broker, &review).execute(&mock, || complete.get() == 0, |n| complete.set(n));
    assert_eq!(complete.get(), 3);
    assert_eq!(run.verified(), 1);
    assert_eq!(
        &run.outcomes[1..],
        &[Outcome::Cancelled, Outcome::Cancelled]
    );
    assert_eq!(*mock.applied.lock().unwrap(), [candidate(0).key]);
}
#[test]
fn invalid_review_retires_existing_authority() {
    let mut broker = ActionBroker::default();
    let mock = Mock::new(Access::Owned);
    let older = preview(&mut broker, &mock, false);
    for (scope, targets) in [
        (Scope::Single, vec![]),
        (Scope::Single, vec![candidate(0), candidate(1)]),
        (Scope::Tagged, vec![candidate(0), candidate(0)]),
    ] {
        assert!(
            broker
                .prepare_process(&mock, CHANGE, scope, targets, false, || true)
                .is_err()
        );
        assert!(
            broker
                .approve_process(&older.id, older.stage, false)
                .is_err()
        );
    }
}
#[test]
fn only_an_available_nonempty_mask_in_the_reviewed_group_is_eligible() {
    let value = Observation {
        access: Access::Owned,
        state: Condition::Affinity {
            group: 3,
            available: 15,
            current: 3,
        },
    };
    for (group, mask, result) in [
        (2, 1, Err(Refusal::InvalidMask)),
        (3, 0, Err(Refusal::InvalidMask)),
        (3, 16, Err(Refusal::InvalidMask)),
        (3, 3, Err(Refusal::Already)),
        (3, 9, Ok(())),
    ] {
        assert_eq!(
            value.admissible(Operation::Affinity { group, mask }, true),
            result
        );
    }
}

#[test]
fn a_partly_suspended_app_is_judged_by_who_suspended_it() {
    struct Partly;
    impl Backend for Partly {
        fn open(&self, _: Key, _: Operation) -> Result<Box<dyn Target>, Refusal> {
            Ok(Box::new(Self))
        }
    }
    impl Target for Partly {
        fn observe(&self) -> Result<Observation, Refusal> {
            Ok(Observation {
                access: Access::Owned,
                state: Condition::PartlySuspended(2),
            })
        }
        fn apply(&mut self, _: Permit) -> Result<(), Refusal> {
            Ok(())
        }
        fn verify(&self, _: Operation) -> Verification {
            Verification::Unverified
        }
    }
    let before = |operation, held, parked| {
        let target = Candidate {
            held,
            parked,
            ..candidate(0)
        };
        let review = ActionBroker::default()
            .prepare_process(
                &Partly,
                operation,
                Scope::Single,
                vec![target],
                false,
                || true,
            )
            .unwrap();
        let row = &review.rows[0];
        let own = operation == Operation::Suspend && !held;
        assert_eq!(row.target.parked, if own { 2 } else { parked });
        row.before.clone().map(|seen| seen.state)
    };
    assert_eq!(before(Operation::Suspend, true, 0), Err(Refusal::Already));
    assert_eq!(
        before(Operation::Suspend, false, 0),
        Ok(Condition::Suspended(false)),
        "an app may keep a suspended thread of its own"
    );
    assert_eq!(
        before(Operation::Resume, true, 0),
        Ok(Condition::PartlySuspended(2))
    );
    assert_eq!(
        before(Operation::Resume, false, 0),
        Err(Refusal::Unverified)
    );
    // One more frozen thread than it kept itself: still suspended by this app.
    assert!(before(Operation::Resume, true, 1).is_ok());
    assert_eq!(
        before(Operation::Resume, true, 2),
        Err(Refusal::Already),
        "another tool resumed it, and only its own threads are left"
    );
}

#[test]
fn threads_an_app_parks_itself_are_counted_when_it_is_suspended() {
    /// Parks two threads by its review, and has ended one by the time the
    /// change is applied.
    struct Parking(std::sync::atomic::AtomicUsize);
    struct Seen(usize);
    impl Backend for Parking {
        fn open(&self, _: Key, _: Operation) -> Result<Box<dyn Target>, Refusal> {
            let parked = &self.0;
            Ok(Box::new(Seen(
                parked.fetch_sub(1, std::sync::atomic::Ordering::Relaxed),
            )))
        }
    }
    impl Target for Seen {
        fn observe(&self) -> Result<Observation, Refusal> {
            Ok(Observation {
                access: Access::Owned,
                state: Condition::PartlySuspended(self.0),
            })
        }
        fn apply(&mut self, _: Permit) -> Result<(), Refusal> {
            Ok(())
        }
        fn verify(&self, _: Operation) -> Verification {
            Verification::Observed(Condition::Suspended(true))
        }
    }
    let app = Parking(std::sync::atomic::AtomicUsize::new(2));
    let mut broker = ActionBroker::default();
    let review = broker
        .prepare_process(
            &app,
            Operation::Suspend,
            Scope::Single,
            vec![candidate(0)],
            false,
            || true,
        )
        .unwrap();
    assert_eq!(review.rows[0].target.parked, 2);
    let mut result = broker
        .approve_process(&review.id, Stage::Review, false)
        .unwrap();
    if let DecisionResult::Confirm(next) = result {
        result = broker
            .approve_process(&next.id, Stage::Confirm, false)
            .unwrap();
    }
    let DecisionResult::Granted(grant) = result else {
        panic!("not granted")
    };
    let run = grant.execute(&app, || true, |_| {});
    assert!(matches!(run.outcomes[0], Outcome::Verified(_)));
    assert_eq!(run.review.rows[0].target.parked, 1);
}
