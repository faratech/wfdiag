//! Reconcile the two read-only DISM checks. `CheckHealth` looks for an
//! existing flag. `ScanHealth` actually examines the component store.
use crate::{DetectCtx, Detection, DetectionOutcome, Issue, IssueSeverity, IssueStatus};
use serde::{Deserialize, Serialize};

pub const RULE: &str = "dism_corruption";
pub const QUICK: &str = "dism_health";
pub const DEEP: &str = "dism_scan_health";

/// A repair rechecks the flag and performs a fresh component store scan.
pub const VERIFICATION: &[&str] = &[QUICK, DEEP];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Reading {
    #[default]
    Absent,
    Incomplete,
    Healthy,
    Repairable,
    Corrupted,
    NonRepairable,
}

/// Validate a successful image collector using exactly the rule parser.
/// A malformed "success" is still an incomplete check for retry and sharing.
pub(crate) fn usable_reading(id: &str, output: &str) -> bool {
    serde_json::from_str(output)
        .is_ok_and(|value| Reading::parsed(id, &value) != Reading::Incomplete)
}

/// Local single-source label. A clean quick flag cannot stand in for a
/// deep check. The combined verdict remains the job of `ImageHealth`.
pub(crate) fn reading_label(id: &str, value: &serde_json::Value) -> (&'static str, Option<bool>) {
    match Reading::parsed(id, value) {
        Reading::Healthy if id == QUICK => ("No corruption flag", None),
        Reading::Healthy => ("No damage reported", Some(true)),
        Reading::Repairable => ("Repairable damage", Some(false)),
        Reading::Corrupted => ("Corruption reported", Some(false)),
        Reading::NonRepairable => ("Not repairable by DISM", Some(false)),
        Reading::Absent | Reading::Incomplete => ("Unverified", None),
    }
}

impl Reading {
    fn read(ctx: &DetectCtx<'_>, id: &str) -> Self {
        let Some(result) = ctx.results.get_task_result(id) else {
            return Self::Absent;
        };
        if !result.success
            || result
                .error
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Self::Incomplete;
        }
        let Some(value) = ctx.cached_task_json(id) else {
            return Self::Incomplete;
        };
        Self::parsed(id, &value)
    }

    fn parsed(id: &str, value: &serde_json::Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::Incomplete;
        };
        let expected = if id == DEEP {
            "ScanHealth"
        } else {
            "CheckHealth"
        };
        if object
            .get("check")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(expected)))
            || object
                .get("error")
                .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
            || object
                .get("incomplete")
                .is_some_and(|v| v.as_bool() != Some(false))
            || object.get("repairable").is_some_and(|v| !v.is_boolean())
        {
            return Self::Incomplete;
        }
        let repairable = value["repairable"].as_bool();
        let status = value["status"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match status.as_str() {
            "healthy" if repairable != Some(true) => Self::Healthy,
            "repairable" if repairable != Some(false) => Self::Repairable,
            "corrupted" if repairable == Some(false) => Self::NonRepairable,
            "corrupted" => Self::Corrupted,
            "nonrepairable" | "non-repairable" | "not repairable" => Self::NonRepairable,
            _ => Self::Incomplete,
        }
    }

    const fn flagged(self) -> bool {
        matches!(
            self,
            Self::Corrupted | Self::NonRepairable | Self::Repairable
        )
    }
}

/// Only bounded categories are stored in the case, never command output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageHealth {
    quick: Reading,
    deep: Reading,
}

impl ImageHealth {
    #[must_use]
    pub fn read(ctx: &DetectCtx<'_>) -> Self {
        Self {
            quick: Reading::read(ctx, QUICK),
            deep: Reading::read(ctx, DEEP),
        }
    }

    #[must_use]
    pub const fn attempted(self) -> bool {
        !matches!((self.quick, self.deep), (Reading::Absent, Reading::Absent))
    }

    /// When the quick check is the only positive evidence, a deep failure
    /// cannot erase it. A healthy deep scan conflicting with a flag needs
    /// reconciliation before a repair can be recommended.
    const fn verdict(self) -> Reading {
        match self.deep {
            Reading::Absent => self.quick,
            Reading::Incomplete if self.quick.flagged() => self.quick,
            Reading::Healthy if self.quick.flagged() => Reading::Incomplete,
            _ => self.deep,
        }
    }

    #[must_use]
    pub const fn deep_verified(self) -> bool {
        matches!(self.verdict(), Reading::Healthy) && matches!(self.deep, Reading::Healthy)
    }

    /// The source which dates the verdict, independently of other rechecks.
    #[must_use]
    pub const fn primary(self) -> &'static str {
        if matches!(self.deep, Reading::Absent)
            || (matches!(self.deep, Reading::Incomplete) && self.quick.flagged())
        {
            QUICK
        } else {
            DEEP
        }
    }

    #[must_use]
    pub const fn sources(self) -> &'static [&'static str] {
        if matches!(self.deep, Reading::Absent) {
            &[QUICK]
        } else if self.quick.flagged() {
            &[QUICK, DEEP]
        } else {
            &[DEEP]
        }
    }

    #[must_use]
    pub fn description(self) -> String {
        let name = if self.primary() == DEEP {
            "Deep Windows image scan"
        } else {
            "Quick Windows image check"
        };
        let status=match self.verdict() {
            Reading::Absent => return "The Windows image was not checked.".into(),
            Reading::Incomplete if self.quick.flagged() && self.deep==Reading::Healthy =>
                return "The quick check reported damage but the deep scan did not. Recheck both before deciding whether to repair Windows.".into(),
            Reading::Incomplete if self.quick==Reading::Healthy =>
                return "The quick check found no corruption flag. The deep scan was incomplete, so Windows image health is unverified.".into(),
            Reading::Incomplete => "did not return a complete result",
            Reading::Healthy if self.deep==Reading::Absent => return "The quick check found no corruption flag. No deep scan was run.".into(),
            Reading::Healthy => "found no component store corruption",
            Reading::Repairable => "found repairable component store corruption",
            Reading::Corrupted => "found component store corruption",
            Reading::NonRepairable => "reported damage that DISM cannot repair",
        };
        let detail = if self.quick == Reading::Healthy && self.deep.flagged() {
            " The quick check did not flag this damage."
        } else if self.deep == Reading::Incomplete && self.quick.flagged() {
            " The deep scan was incomplete."
        } else if self.quick == Reading::NonRepairable
            && self.deep.flagged()
            && self.deep != Reading::NonRepairable
        {
            " The checks disagree on whether DISM can repair it."
        } else {
            ""
        };
        format!("{name} {status}.{detail}")
    }

    pub(crate) fn detection(self) -> Option<Detection> {
        match self.verdict() {
            Reading::Corrupted | Reading::NonRepairable => Some(Detection::with_severity(
                self.description(),
                IssueSeverity::Critical,
            )),
            Reading::Repairable => Some(Detection::new(self.description())),
            _ => None,
        }
    }

    pub(crate) fn outcome(self) -> DetectionOutcome {
        if let Some(detection) = self.detection() {
            DetectionOutcome::Detected(detection)
        } else if self.verdict() == Reading::Healthy {
            DetectionOutcome::Clear
        } else {
            DetectionOutcome::Unknown(self.description())
        }
    }

    pub(crate) fn annotate(self, issue: &mut Issue) {
        issue.source_tasks = Some(self.sources().iter().map(|s| (*s).to_owned()).collect());
        issue.description = self.description();
        if issue.status == IssueStatus::Unknown && self.attempted() {
            issue.recommendation =
                "Retry the incomplete or conflicting Windows image checks.".into();
        }
        if self.quick == Reading::NonRepairable || self.deep == Reading::NonRepairable {
            issue.remediation = None;
            if issue.detected {
                issue.severity = IssueSeverity::Critical;
                issue.title = "Windows image damage needs recovery review".into();
            }
            issue.recommendation = "Back up important files and review Windows recovery options with support before making changes.".into();
        }
    }
}

/// Interpret the fixed English DISM messages, checking negative statements
/// before positive ones. Unknown output never asserts a healthy image.
#[must_use]
pub fn parse_health_output(output: &str) -> (&'static str, bool, &'static str) {
    let text = output.to_ascii_lowercase();
    if text.contains("component store cannot be repaired")
        || text.contains("component store is not repairable")
        || text.contains("component store is non-repairable")
        || text.contains("component store is nonrepairable")
    {
        (
            "NonRepairable",
            false,
            "The component store cannot be repaired",
        )
    } else if text.contains("the component store is repairable") {
        ("Repairable", true, "The component store is repairable")
    } else if text.contains("the component store is corrupted") {
        ("Corrupted", true, "The component store is corrupted")
    } else if text.contains("no component store corruption detected") {
        ("Healthy", false, "No component store corruption detected")
    } else {
        (
            "Unknown",
            false,
            "Windows image health could not be confirmed",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TaskResult, Timestamp};
    use std::collections::HashMap;

    fn issue(quick: &str, deep: &str, reverse: bool) -> Issue {
        let mut results = HashMap::new();
        let mut records = [(QUICK, quick), (DEEP, deep)];
        if reverse {
            records.reverse();
        }
        for (id, value) in records {
            if value == "absent" {
                continue;
            }
            let row = TaskResult {
                success: value != "timeout",
                error: (value == "timeout").then(|| "Timed out".into()),
                output: if value.starts_with('{') {
                    value.into()
                } else {
                    format!(r#"{{"status":"{value}"}}"#)
                },
                duration_ms: 9,
            };
            results.insert(id.to_owned(), row);
        }
        let ctx = DetectCtx {
            results: &results,
            now: Timestamp::from_secs(1000),
            temp_file_count: None,
            parsed_cache: std::cell::RefCell::default(),
        };
        crate::detect_all_with(&ctx, &crate::remediation::summary)
            .into_iter()
            .find(|issue| issue.id == RULE)
            .unwrap()
    }

    #[test]
    fn all_quick_and_deep_combinations_agree_in_both_completion_orders() {
        use IssueStatus::{Detected, Ok, Unknown};
        let states = [
            "absent",
            "timeout",
            "Healthy",
            "Repairable",
            "Corrupted",
            "Unknown",
        ];
        let expected = [
            [Unknown, Unknown, Ok, Detected, Detected, Unknown],
            [Unknown, Unknown, Ok, Detected, Detected, Unknown],
            [Ok, Unknown, Ok, Detected, Detected, Unknown],
            [Detected, Detected, Unknown, Detected, Detected, Detected],
            [Detected, Detected, Unknown, Detected, Detected, Detected],
            [Unknown, Unknown, Ok, Detected, Detected, Unknown],
        ];
        for (i, quick) in states.iter().enumerate() {
            for (j, deep) in states.iter().enumerate() {
                let result = issue(quick, deep, false);
                assert_eq!(result, issue(quick, deep, true), "{quick} / {deep}");
                assert_eq!(result.status, expected[i][j], "{quick} / {deep}");
                assert_eq!(result.detected, result.status == Detected);
                if result.status != Detected {
                    assert!(result.remediation.is_none());
                }
                if *deep == "Corrupted" {
                    assert_eq!(result.severity, IssueSeverity::Critical);
                }
            }
        }
        let alert = issue("Healthy", "Repairable", true);
        assert!(alert.description.contains("Deep") && alert.description.contains("quick check"));
        assert_eq!(alert.source_tasks.unwrap(), [DEEP]);
        assert_eq!(
            alert.remediation.unwrap().tier,
            crate::RemediationTier::Repair
        );
        assert!(
            issue("Healthy", "absent", false)
                .description
                .contains("No deep scan")
        );
        assert!(
            issue("Healthy", "timeout", false)
                .description
                .contains("incomplete")
        );
        assert!(
            issue("Repairable", "Healthy", false)
                .description
                .contains("Recheck both")
        );
    }

    #[test]
    fn malformed_or_untrustworthy_details_never_certify_the_image() {
        for raw in [
            "{",
            "{}",
            r#"{"status":"Healthy","error":"private"}"#,
            r#"{"status":"Healthy","repairable":true}"#,
            r#"{"status":"Healthy","incomplete":true}"#,
            r#"{"status":"Healthy","check":"CheckHealth"}"#,
            r#"{"status":"Repairable","repairable":false}"#,
        ] {
            let result = issue("Healthy", raw, false);
            assert_eq!(result.status, IssueStatus::Unknown, "{raw}");
            assert!(result.remediation.is_none());
            assert!(!result.description.contains("private"));
        }
        for raw in [
            "NonRepairable",
            "Non-Repairable",
            r#"{"status":"Corrupted","repairable":false}"#,
        ] {
            let result = issue("Healthy", raw, false);
            assert_eq!(result.severity, IssueSeverity::Critical);
            assert!(result.remediation.is_none());
            assert!(result.description.contains("cannot repair"));
        }
    }

    #[test]
    fn english_image_messages_are_conservative() {
        assert_eq!(
            parse_health_output("Windows\nNo component store corruption detected.").0,
            "Healthy"
        );
        assert_eq!(
            parse_health_output("The component store is repairable.").0,
            "Repairable"
        );
        for sample in [
            "The component store is not repairable.",
            "The component store cannot be repaired.",
        ] {
            let (status, repairable, _) = parse_health_output(sample);
            assert_eq!(status, "NonRepairable");
            assert!(!repairable);
        }
        assert_eq!(
            parse_health_output("Operation completed successfully.").0,
            "Unknown"
        );
    }
}
