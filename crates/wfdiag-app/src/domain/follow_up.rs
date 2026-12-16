//! Select a single useful next measurement. No action here grants a standing
//! permission. Only the currently displayed offer can be accepted.
use crate::domain::scan::{ScanSnapshot, task_runnable};
use crate::ids::Epoch;
use wfdiag_native_diagnostics::{
    DiagnosticTask,
    network_path::{DNS_PROBE_HOST, TCP_PROBE_TARGETS},
};
use wfdiag_native_issues::guidance::{Case, CheckNotice, Coverage, Symptom};

/// The action is recomputed from the current session before dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckChoice {
    /// One approved connection test with the built-in targets.
    ConnectivityOnce,
    /// A fresh approval for the displayed failed or inconclusive check.
    RetryConnectivity(Epoch),
    /// Reopen through the existing Windows UAC flow.
    Elevate,
    /// A newly available or inconclusive local reading.
    Measure,
    /// Dismiss this question in the current session.
    Decline,
}

/// Keep missing evidence visible, but never offer a direct retry when the
/// current user needs new permission. A connection retry has its own prompt.
#[must_use]
pub fn recheck_notices(
    coverage: &Coverage,
    catalog: &[DiagnosticTask],
    is_admin: bool,
    network: bool,
) -> Vec<CheckNotice> {
    coverage.notices_with_access(|id| {
        let task = catalog.iter().find(|t| t.id == id)?;
        Some((task.name.clone(), task_runnable(task, is_admin, network)))
    })
}

/// Evidence and actions for one optional follow-up question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// The source of this question, including a retained case after elevation.
    pub session_id: String,
    /// Prompt to display before requesting a decision.
    pub question: &'static str,
    /// The scope and privacy consequences.
    pub detail: String,
    /// Explicit affirmative action.
    pub label: String,
    /// No side effects.
    pub decline: &'static str,
    /// Only this typed action is permitted for this question.
    pub choice: CheckChoice,
    pub(crate) task: String,
}

fn admin_source(symptom: Symptom) -> Option<&'static str> {
    Some(match symptom {
        Symptom::Startup | Symptom::Slow => "boot_performance",
        Symptom::Battery => "battery_report",
        Symptom::Crash => "minidump",
        Symptom::Update => "dism_health",
        Symptom::Space => "chkdsk",
        _ => return None,
    })
}

pub(crate) fn deferred_source(
    case: &Case,
    catalog: &[DiagnosticTask],
    is_admin: bool,
) -> Option<String> {
    let source = admin_source(case.symptom?)?;
    (!is_admin && catalog.iter().any(|t| t.id == source && t.admin_required))
        .then(|| source.to_owned())
}

pub(crate) fn after_elevation(case: &Case, catalog: &[DiagnosticTask]) -> Option<Suggestion> {
    let symptom = case.symptom?;
    let source = admin_source(symptom)?;
    if case.symptom_resolved || case.deferred_source.as_deref() != Some(source) {
        return None;
    }
    let spec = catalog
        .iter()
        .find(|t| t.id == source && t.admin_required)?;
    Some(Suggestion {
        session_id: case.session_id.clone(),
        task: source.into(),
        choice: CheckChoice::Measure,
        question: "Collect the missing administrator check?",
        detail: format!(
            "{} · {} is now available. This checks only the missing item and runs no repair.",
            case.title(),
            spec.name
        ),
        label: format!("Run {} only", spec.name),
        decline: "Skip for now",
    })
}

pub(crate) fn suggest(
    case: &Case,
    scan: &ScanSnapshot,
    catalog: &[DiagnosticTask],
    is_admin: bool,
    network: bool,
    retained: bool,
) -> Option<Suggestion> {
    if case.symptom_resolved {
        return None;
    }
    let symptom = case.symptom?;
    let succeeded = |id: &str| scan.results.iter().any(|r| r.task_id == id && r.success);
    if symptom == Symptom::Internet
        && !network
        && !succeeded("network_path")
        && catalog
            .iter()
            .any(|t| t.id == "network_path" && !t.admin_required)
    {
        return Some(connection_offer(case, false));
    }
    if let Some(source) = deferred_source(case, catalog, is_admin) {
        let name = &catalog.iter().find(|t| t.id == source)?.name;
        let resume = if retained {
            "After Windows reopens, choose the missing check from this session."
        } else {
            "This session has not been saved. Reopening will discard it. Choose the same symptom again after Windows reopens."
        };
        return Some(Suggestion {
            session_id: case.session_id.clone(),
            task: source,
            question: "Would a more complete check help?",
            detail: format!("{name} requires administrator access. {resume}"),
            label: "Reopen as administrator".into(),
            decline: "Continue without it",
            choice: CheckChoice::Elevate,
        });
    }
    let failed = scan.results.iter().find(|r| {
        r.status_for(&r.task_id) != wfdiag_native_issues::CollectionStatus::Succeeded
            && symptom.guide().checks.contains(&r.task_id.as_str())
            && (network || r.task_id != "network_path")
    })?;
    let task = catalog
        .iter()
        .find(|t| t.id == failed.task_id && (!t.admin_required || is_admin))?;
    Some(Suggestion {
        session_id: case.session_id.clone(),
        task: task.id.clone(),
        choice: CheckChoice::Measure,
        question: "Try the missing check again?",
        detail: format!(
            "{} · {}. Other readings stay in this session.",
            task.name,
            failed.status_for(&failed.task_id).label()
        ),
        label: format!("Recheck {}", task.name),
        decline: "Skip for now",
    })
}

pub(crate) fn connection_offer(case: &Case, restart: bool) -> Suggestion {
    let destinations = TCP_PROBE_TARGETS
        .map(|(host, port)| format!("{host}:{port}"))
        .join(" and ");
    Suggestion {
        session_id: case.session_id.clone(),
        task: "network_path".into(),
        question: if restart {
            "Windows restarted. Recheck the connection?"
        } else {
            "Can this PC reach the internet?"
        },
        detail: format!(
            "This optional test pings the router, connects to {destinations} and resolves {DNS_PROBE_HOST}. No scan report is sent. Your saved setting will stay off."
        ),
        label: "Test connection once".into(),
        decline: if restart {
            "Remind me next launch"
        } else {
            "Stay offline"
        },
        choice: CheckChoice::ConnectivityOnce,
    }
}

pub(crate) fn connection_retry(
    case: &Case,
    catalog: &[DiagnosticTask],
    epoch: Epoch,
) -> Option<Suggestion> {
    let coverage = case.rechecks.last()?.coverage.as_ref()?;
    if case.symptom_resolved
        || !coverage.retryable().any(|id| id == "network_path")
        || !catalog
            .iter()
            .any(|t| t.id == "network_path" && !t.admin_required)
    {
        return None;
    }
    Some(Suggestion {
        choice: CheckChoice::RetryConnectivity(epoch),
        question: "The connection check was inconclusive. Try again?",
        label: "Retry connection once".into(),
        ..connection_offer(case, false)
    })
}
