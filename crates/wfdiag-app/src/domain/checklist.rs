//! A checklist is a small list of built-in diagnostic identifiers. Its text
//! has no fields for commands, arguments, destinations or user approvals.
use std::sync::Arc;
use wfdiag_native_diagnostics::{DiagnosticTask, network_path};

/// Reject long input as a whole. The editor keeps one extra character so
/// clipping can never turn an oversized paste into a valid request.
pub const MAX_BYTES: usize = 384;
/// A helper should ask for only the checks needed for this problem.
pub const MAX_CHECKS: usize = 8;
/// Version 1 is one ASCII line with a comma-separated list.
pub const PREFIX: &str = "WFDIAG/1 ";

/// Explicit opt-in per collector. New catalog entries are never inherited.
pub const CHECKS: &[(&str, &str)] = &[
    ("os_info", "Windows version"),
    ("processor", "Processor"),
    ("physical_memory", "Physical memory"),
    ("performance", "Performance data"),
    ("logical_disk", "Disk space"),
    ("disk_usage", "Storage breakdown"),
    ("network_adapter", "Network adapters"),
    ("power_status", "Battery and power"),
    ("media_devices", "Audio and Bluetooth"),
    ("event_logs", "Windows error logs"),
    ("event_codes_critical", "Critical Windows events"),
    ("windows_update_events", "Windows Update failures"),
    ("sleep_history", "Sleep and wake history"),
    ("pending_reboot", "Restart requirements"),
    ("device_errors", "Device errors"),
    ("defender_health", "Microsoft Defender health"),
    ("firewall_status", "Firewall status"),
    ("boot_performance", "Startup impact"),
    ("network_path", "Connection test"),
];

fn allowed(id: &str) -> Option<&'static str> {
    CHECKS
        .iter()
        .find_map(|&(known, _)| (known == id).then_some(known))
}

fn parse(text: &str) -> Result<Vec<&'static str>, &'static str> {
    if text.len() > MAX_BYTES {
        return Err("This checklist is too long. Paste one short WFDIAG/1 line.");
    }
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if !text.is_ascii() || text.bytes().any(|b| b.is_ascii_control()) {
        return Err("Use one line with built-in check IDs only.");
    }
    let body = text
        .strip_prefix(PREFIX)
        .ok_or("Use a version 1 list such as WFDIAG/1 os_info,performance.")?;
    let mut ids = Vec::new();
    for token in body.split(',') {
        let id = allowed(token)
            .ok_or("Unknown or empty check. Commands, arguments and links are not allowed.")?;
        if ids.contains(&id) {
            return Err("Remove duplicate checks.");
        }
        if ids.len() >= MAX_CHECKS {
            return Err("Choose up to eight checks.");
        }
        ids.push(id);
    }
    Ok(ids)
}

/// A user can always run just the eligible local portion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// No connection test even when enabled in Settings.
    LocalOnly,
    /// One connection test to the disclosed built-in targets only.
    IncludeOneConnectionTest,
}

/// Only the runnable subset can reach the executor or be saved for reuse.
pub(crate) struct ChecklistTasks {
    pub allowed: Vec<String>,
    pub skipped: Vec<String>,
}

/// A token can only answer the specific preview that issued it.
#[derive(Debug, Clone)]
pub struct Approval(Arc<()>);

/// Explicit editor and review actions. Editing and parsing are inert.
#[derive(Debug, Clone)]
pub enum Action {
    /// Set the input field. Invalid input never resolves to a partial list.
    Edit(String),
    /// Add or remove one built-in check.
    Toggle(String),
    /// Clear the draft and its review.
    Clear,
    /// Rebuild the review against the current task catalog.
    Review,
    /// Return to the editor, retiring the last confirmation.
    Back,
    /// Start a fresh read-only session with the chosen level of access.
    Run(Approval, Permission),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Availability {
    Local,
    Elevated,
    NeedsAdmin,
    Unavailable,
    Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Check {
    id: &'static str,
    label: String,
    status: Availability,
}

impl Check {
    fn new(id: &'static str, catalog: &[DiagnosticTask], admin: bool) -> Self {
        let task = catalog.iter().find(|t| t.id == id);
        let label = task.map_or_else(
            || {
                CHECKS
                    .iter()
                    .find_map(|&(known, name)| (known == id).then_some(name))
                    .unwrap_or(id)
                    .to_owned()
            },
            |task| task.name.clone(),
        );
        let status = match task {
            None => Availability::Unavailable,
            Some(t) if id == "network_path" && t.admin_required => Availability::Unavailable,
            Some(_) if id == "network_path" => Availability::Connection,
            Some(t) if t.admin_required || id == "boot_performance" => {
                if admin {
                    Availability::Elevated
                } else {
                    Availability::NeedsAdmin
                }
            }
            Some(_) => Availability::Local,
        };
        Self { id, label, status }
    }
    fn description(&self) -> String {
        let scope = match self.status {
            Availability::Local => "Local · standard access",
            Availability::Elevated => "Local · using current administrator access",
            Availability::NeedsAdmin => "Skipped · requires administrator access",
            Availability::Unavailable => "Skipped · unavailable on this PC",
            Availability::Connection => "Optional · sends network traffic only with your approval",
        };
        format!("{} ({}) · {scope}", self.label, self.id)
    }
}

/// Identifies one review on screen. A second review of the same list is a
/// different review. It answers nothing and authorizes nothing.
#[derive(Debug, Clone)]
pub struct ReviewMark(Approval);

impl PartialEq for ReviewMark {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0.0, &other.0.0)
    }
}

/// What was actually disclosed. The service revalidates it at execution.
#[derive(Debug, Clone)]
pub struct Review {
    code: String,
    checks: Vec<Check>,
    save: bool,
    approval: Approval,
}
impl Review {
    fn build(
        raw: &str,
        catalog: &[DiagnosticTask],
        admin: bool,
        save: bool,
    ) -> Result<Self, &'static str> {
        let ids = parse(raw)?;
        let code = format!("{PREFIX}{}", ids.join(","));
        let checks = ids
            .into_iter()
            .map(|id| Check::new(id, catalog, admin))
            .collect();
        Ok(Self {
            code,
            checks,
            save,
            approval: Approval(Arc::new(())),
        })
    }
    /// The only text copied to a helper. Contains no results.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }
    /// Which review this is, for a host that needs to notice a new one.
    #[must_use]
    pub fn mark(&self) -> ReviewMark {
        ReviewMark(self.approval.clone())
    }
    /// Exactly the same IDs and permission states used by the runner.
    #[must_use]
    pub fn descriptions(&self) -> Vec<String> {
        self.checks.iter().map(Check::description).collect()
    }
    /// Whether the local-only action has any runnable tasks.
    #[must_use]
    pub fn has_local(&self) -> bool {
        self.checks
            .iter()
            .any(|c| matches!(c.status, Availability::Local | Availability::Elevated))
    }
    /// Whether a separate network action is available.
    #[must_use]
    pub fn network_disclosure(&self) -> Option<String> {
        self.checks.iter().any(|c|c.status==Availability::Connection).then(||format!("Optional connection test · {} Destinations can see your network address. This approval lasts for one test and does not change Settings.",network_path::destinations()))
    }
    /// History is a separate local preference.
    #[must_use]
    pub const fn storage_notice(&self) -> &'static str {
        if self.save {
            "This new scan will be saved in local History."
        } else {
            "This new scan will stay out of History."
        }
    }
    /// Construct an answer bound to this review.
    #[must_use]
    pub fn run(&self, permission: Permission) -> Action {
        Action::Run(self.approval.clone(), permission)
    }
    fn tasks(&self, permission: Permission) -> Vec<String> {
        self.checks
            .iter()
            .filter(|c| match c.status {
                Availability::Local | Availability::Elevated => true,
                Availability::Connection => permission == Permission::IncludeOneConnectionTest,
                Availability::NeedsAdmin | Availability::Unavailable => false,
            })
            .map(|c| c.id.to_owned())
            .collect()
    }
}

/// Local draft, retained only in this window. A copy or edit cannot authorize a scan.
#[derive(Debug, Clone, Default)]
pub struct Checklist {
    draft: String,
    /// Validation feedback excludes the untrusted input.
    pub error: Option<String>,
    /// Only an active preview can supply a single-use answer.
    pub review: Option<Review>,
}
impl Checklist {
    /// Untrusted editor contents. Never passed to a diagnostic or a command.
    #[must_use]
    pub fn draft(&self) -> &str {
        &self.draft
    }
    /// The review on screen, if any.
    #[must_use]
    pub fn review_mark(&self) -> Option<ReviewMark> {
        self.review.as_ref().map(Review::mark)
    }
    /// Whether a review is on screen that was not the one at `before`. A
    /// command that replaces an open review opens one just as much as a
    /// command that finds none open.
    #[must_use]
    pub fn review_opened_since(&self, before: Option<&ReviewMark>) -> bool {
        self.review_mark().is_some_and(|now| before != Some(&now))
    }
    /// The builder can only display checked boxes for a wholly valid draft.
    #[must_use]
    pub fn checked(&self) -> Vec<&'static str> {
        parse(&self.draft).unwrap_or_default()
    }
    pub(crate) fn edit(&mut self, text: &str) {
        let bounded: String = text.chars().take(MAX_BYTES + 1).collect();
        if self.draft != bounded {
            self.review = None;
            self.error = None;
            self.draft = bounded;
        }
    }
    pub(crate) fn toggle(&mut self, id: &str) -> Result<(), &'static str> {
        self.review = None;
        let mut ids = if self.draft.is_empty() {
            Vec::new()
        } else {
            parse(&self.draft)?
        };
        let id = allowed(id).ok_or("Choose a built-in check.")?;
        if let Some(i) = ids.iter().position(|x| *x == id) {
            ids.remove(i);
        } else if ids.len() < MAX_CHECKS {
            ids.push(id);
        } else {
            return Err("Choose up to eight checks.");
        }
        if ids.is_empty() {
            self.draft.clear();
        } else {
            self.draft = format!("{PREFIX}{}", ids.join(","));
        }
        Ok(())
    }
    pub(crate) fn preview(
        &mut self,
        catalog: &[DiagnosticTask],
        admin: bool,
        save: bool,
    ) -> Result<(), &'static str> {
        self.review = None;
        self.review = Some(Review::build(&self.draft, catalog, admin, save)?);
        Ok(())
    }
    pub(crate) fn reviewed_tasks(
        &mut self,
        approval: &Approval,
        permission: Permission,
        catalog: &[DiagnosticTask],
        admin: bool,
        save: bool,
    ) -> Result<ChecklistTasks, &'static str> {
        let stale = "Review this checklist again. The list, permissions or History choice changed.";
        let Some(review) = self
            .review
            .as_ref()
            .filter(|r| Arc::ptr_eq(&r.approval.0, &approval.0))
        else {
            return Err(stale);
        };
        let now = Review::build(&self.draft, catalog, admin, save)?;
        if review.checks != now.checks || review.save != save || review.code != now.code {
            self.review = None;
            return Err(stale);
        }
        if permission == Permission::IncludeOneConnectionTest
            && review.network_disclosure().is_none()
        {
            return Err("A connection test is not part of this review.");
        }
        let tasks = review.tasks(permission);
        if tasks.is_empty() {
            return Err("No checks are available with that permission.");
        }
        let skipped = review
            .checks
            .iter()
            .filter(|check| !tasks.iter().any(|id| id == check.id))
            .map(|check| check.id.to_owned())
            .collect();
        // Only start_scoped_scan consumes a valid review, once admitted.
        Ok(ChecklistTasks {
            allowed: tasks,
            skipped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_that_replaces_an_open_one_counts_as_opened() {
        let mut list = Checklist::default();
        assert!(!list.review_opened_since(None));
        list.edit("WFDIAG/1 os_info");
        list.preview(&[], false, true).unwrap();
        let first = list.review_mark();
        assert!(list.review_opened_since(None), "none was open before");
        assert!(
            !list.review_opened_since(first.as_ref()),
            "the same review is still the one on screen"
        );
        // The same list reviewed again is a new review to answer.
        list.preview(&[], false, true).unwrap();
        assert!(list.review_opened_since(first.as_ref()));
        list.review = None;
        assert!(!list.review_opened_since(first.as_ref()), "closed");
    }
    #[test]
    fn only_the_versioned_closed_grammar_is_accepted() {
        for invalid in [
            "",
            "WFDIAG/1 ",
            "WFDIAG/2 os_info",
            "WFDIAG/1 performance,performance",
            "WFDIAG/1 os_info,",
            "WFDIAG/1 os_info\nperformance",
            "WFDIAG/1 os_info,unknown",
            "WFDIAG/1 https://windowsforum.com",
            "WFDIAG/1 clear_temp_files",
            "WFDIAG/1 dism_health",
            "WFDIAG/1 os_info;cmd",
            "WFDIAG/1 network_path=host",
            "WFDIAG/1 os_info\u{202e}",
            "WFDIAG/1 os_info\0",
            "WFDIAG/1 os_info, performance",
            "WFDIAG/1 os_info,processor,logical_disk,performance,physical_memory,network_path,media_devices,boot_performance,power_status",
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
        assert_eq!(
            parse("WFDIAG/1 os_info,logical_disk\r\n").unwrap(),
            ["os_info", "logical_disk"]
        );
        assert!(parse(&format!("WFDIAG/1 os_info{}", " ".repeat(500))).is_err());
        assert!(parse(&format!("WFDIAG/1 {}", "x".repeat(500))).is_err());
    }
    #[test]
    fn every_builder_item_roundtrips_and_cannot_duplicate_a_check() {
        let mut state = Checklist::default();
        for &(id, _) in CHECKS {
            state.toggle(id).unwrap();
            state.preview(&[], false, false).unwrap();
            assert_eq!(state.checked(), [id]);
            assert!(!state.review.as_ref().unwrap().has_local());
            assert_eq!(
                state.review.as_ref().unwrap().code(),
                format!("{PREFIX}{id}")
            );
            state.toggle(id).unwrap();
            assert!(state.review.is_none());
            assert_eq!(state.draft(), "");
        }
    }
}
