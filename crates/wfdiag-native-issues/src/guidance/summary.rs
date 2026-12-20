//! Reviewable AI context. Only built-in text, validated codes and explicitly
//! selected numeric observations belong here. Never serialize an Issue,
//! local explanation, device description, timeline or raw task result.
use super::{
    Case, RuleState, confidence,
    readings::{Volume, bytes_text},
};
use crate::{IssueSeverity, IssueStatus, catalog, overview::ScanOverview};

// Leave room for the mandatory instructions, question framing and reply
// on the smallest chat provider. Keep complete lines, never partial results.
const REVIEW_CHARS: usize = 950;
const FINDINGS: usize = 8;

/// A useful next check needs to match the finding. These are read-only
/// observations, deliberately separate from the repair catalog.
fn check_for(id: &str) -> &'static str {
    match id {
        "low_disk_space" => {
            "Low space can hinder updates. In WFDiag, open PC health > Explore PC details > Storage. Select the flagged volume. Its largest measured categories, if available, show where the space is used."
        }
        "space_consumers" => {
            "Size alone cannot establish a shortage. Compare the category with a previous Storage reading to see if it is growing."
        }
        "temp_files" => {
            "The file count cannot establish space used. Review the measured size of Temporary files in Storage."
        }
        "disk_fragmentation" => {
            "Check the reported media type and fragmentation analysis for the affected volume before attributing slow access to fragmentation."
        }
        "smart_failure_predicted" | "disk_unhealthy" | "disk_io_errors" => {
            "Protect important files first. Review the device warnings in Storage. Capacity alone cannot establish device health."
        }
        "high_cpu_usage" => {
            "In WFDiag Live Monitor, choose Record a slowdown, then Mark slowdown when it happens. A brief spike can be normal. Sustained high CPU during lag could contribute, but cannot prove the cause."
        }
        "high_memory_usage" | "page_file_pressure" => {
            "In WFDiag Live Monitor, choose Record a slowdown, then Mark slowdown when it happens. Compare memory pressure with normal activity. A rise during lag is a clue and cannot prove the cause."
        }
        "startup_bloat" => {
            "Startup entries may delay sign-in. Compare the boot time with a previous scan in History before attributing a delay to these apps."
        }
        "battery_degraded" => {
            "Compare reported full-charge capacity with design capacity. Charge level alone does not show wear."
        }
        "no_internet"
        | "dns_resolution_failing"
        | "gateway_unreachable"
        | "dns_misconfigured"
        | "hosts_file_hijack" => {
            "Compare gateway, internet and name-resolution results in Network. Identify the first failed stage without assuming untested stages failed."
        }
        "pending_reboot"
        | "pending_windows_updates"
        | "windows_update_failing"
        | "windows_update_service_disabled" => {
            "Review Windows Update status and its latest failure or pending restart. Check whether a later attempt succeeded."
        }
        "unsigned_drivers" | "device_manager_errors" | "outdated_drivers" => {
            "Inspect the affected device's status and driver version. A driver date alone cannot prove a fault."
        }
        "service_crash_loops" | "stopped_services" => {
            "Check whether the affected service stopped unexpectedly when the symptom occurred. Some services normally start only on demand."
        }
        "firewall_disabled" => {
            "Review the active network profile in Windows Security and compare its firewall status with the finding."
        }
        "defender_disabled"
        | "realtime_protection_off"
        | "defender_definitions_stale"
        | "defender_quick_scan_overdue" => {
            "Review the active protection provider and latest protection status in Windows Security."
        }
        "dism_corruption" => {
            "Review which Windows image check found damage and whether verification completed."
        }
        "unexpected_shutdowns"
        | "kernel_power_crashes"
        | "event_log_errors"
        | "bsod_recent"
        | "whea_errors" => {
            "Compare the recorded incidents with the time of the symptom in the reliability timeline. Coincidence alone does not identify a cause."
        }
        _ => {
            "Open the finding's details and check the underlying reading before suggesting any change."
        }
    }
}

fn push_line(output: &mut String, line: &str) -> bool {
    if output.chars().count() + 1 + line.chars().count() > REVIEW_CHARS {
        return false;
    }
    output.push('\n');
    output.push_str(line);
    true
}

impl Case {
    /// Build the privacy preview without requiring a separate scan projection.
    #[must_use]
    pub fn investigation(&self, beginner: bool) -> String {
        self.reviewed_question(beginner, None)
    }

    // Keep the review focused on the chosen symptom or device. A shared
    // source can detect a problem on a different device. PC health still
    // shows independent critical warnings locally.
    fn included_rule(&self, row: &RuleState) -> bool {
        let relevant = if row.status == IssueStatus::Detected {
            self.relevant(&row.id)
        } else {
            self.in_scope(&row.id)
        };
        relevant
            && (self.checklist.is_empty()
                || self
                    .checklist
                    .iter()
                    .any(|task| self.evidence_sources(&row.id).contains(&task.as_str())))
    }

    fn findings(&self, overview: Option<&ScanOverview>) -> Vec<&RuleState> {
        let mut findings = self
            .rules
            .iter()
            .filter(|r| r.status == IssueStatus::Detected && self.included_rule(r))
            .collect::<Vec<_>>();
        // Use the same cause-before-symptom order as PC health, without
        // copying a display string or a free-form description from the scan.
        findings.sort_by_key(|r| {
            (
                crate::next_steps::severity_rank(r.severity),
                overview
                    .and_then(|v| v.findings.iter().position(|f| f.issue_id == r.id))
                    .unwrap_or(usize::MAX),
            )
        });
        findings
    }

    fn request(&self, beginner: bool, detected: bool) -> String {
        let style = if beginner {
            "Explain in everyday language"
        } else {
            "Investigate this Windows problem. Distinguish observations from possible causes. Explain"
        };
        let question = if self.symptom_resolved {
            "the findings. I marked the symptom resolved. Summarize the result without proposing another intervention."
        } else if detected {
            "what the main finding could mean. How can I perform the suggested check and interpret the result?"
        } else {
            "what the scan establishes. If the problem is unclear, ask what happens and when."
        };
        format!("{style} {question}")
    }

    fn add_coverage(
        &self,
        output: &mut String,
        overview: Option<&ScanOverview>,
        findings: usize,
        beginner: bool,
    ) {
        // Global totals include unrelated rules. They can look like
        // supporting evidence for the main finding in a short answer.
        if beginner && findings > 0 {
            return;
        }
        if !beginner && let Some(report) = overview {
            push_line(output, &report.task_summary());
        }
        let scoped = self.rules.iter().filter(|r| self.included_rule(r));
        let total = scoped.clone().count();
        if total == 0 {
            return;
        }
        let assessed = scoped
            .clone()
            .filter(|r| matches!(r.status, IssueStatus::Ok | IssueStatus::Detected))
            .count();
        if !beginner {
            push_line(
                output,
                &format!(
                    "Issue rules in scope · {assessed} of {total} assessed · {} unassessed · {findings} flagged",
                    total - assessed,
                ),
            );
        } else if assessed == 0 {
            push_line(
                output,
                "The scan lacks conclusive evidence for these rules.",
            );
        } else if assessed < total {
            push_line(output, "The scan covered only part of this area.");
        }
        if findings == 0 {
            // Collection success alone never earns an all-clear. A clean
            // rule actually evaluated by the detector can be named safely.
            let clear = scoped
                .filter(|r| r.status == IssueStatus::Ok)
                .filter_map(|r| catalog().iter().find(|spec| spec.id == r.id))
                .map(|spec| spec.ok_title)
                .take(4)
                .collect::<Vec<_>>();
            if !clear.is_empty() {
                push_line(
                    output,
                    &format!("Checked without a warning · {}", clear.join(", ")),
                );
            }
        }
    }

    /// Build the exact text for the privacy preview and the approved turn.
    #[must_use]
    pub fn reviewed_question(&self, beginner: bool, overview: Option<&ScanOverview>) -> String {
        let findings = self.findings(overview);
        let request = self.request(beginner, !findings.is_empty());
        let mut output = format!("{request}\nWFDiag scan summary · {}", self.title());
        if let Some(lead) = findings.first() {
            push_line(&mut output, &self.summary_line(lead));
            if !self.symptom_resolved {
                push_line(
                    &mut output,
                    &format!("Next check · {}", check_for(&lead.id)),
                );
            }
        } else {
            push_line(
                &mut output,
                "No matching finding was detected in the available evidence. The cause remains open.",
            );
        }
        self.add_coverage(&mut output, overview, findings.len(), beginner);
        if let Some(coverage) = self.rechecks.last().and_then(|r| r.coverage.as_ref()) {
            push_line(
                &mut output,
                &format!("Latest recheck · {}", coverage.summary()),
            );
        }
        let mut attempts = self
            .attempts
            .iter()
            .rev()
            .filter(|step| {
                !beginner
                    || findings.first().is_none_or(|lead| {
                        step.issue_id
                            .as_deref()
                            .is_none_or(|issue| issue == lead.id)
                    })
            })
            .take(8);
        let attempt = |step: &super::Attempt| {
            format!(
                "Tried {} · {}",
                step.label(),
                self.current_outcome(step).label()
            )
        };
        if let Some(last) = attempts.next() {
            push_line(&mut output, &attempt(last));
            push_line(&mut output, "Avoid repeating unsuccessful actions.");
        }
        self.add_related(&mut output, &findings, beginner);
        // These codes can belong to a different incident. Only the
        // detailed investigation asks for the broader case history.
        if beginner {
            return output;
        }
        for code in self
            .insights
            .codes
            .iter()
            .filter(|v| {
                v.strip_prefix("0x").is_some_and(|digits| {
                    digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
            .take(4)
        {
            push_line(&mut output, &format!("Diagnostic code {code}."));
        }
        for step in attempts {
            if !push_line(&mut output, &attempt(step)) {
                break;
            }
        }
        output
    }

    // In a simple explanation an unrelated finding (often a
    // large folder) must not compete with a measured warning. Keep
    // critical warnings and related evidence, e.g. the breakdown for a low-space finding.
    fn add_related(&self, output: &mut String, findings: &[&RuleState], beginner: bool) {
        let Some((lead, others)) = findings.split_first() else {
            return;
        };
        let relevant = others.iter().copied().filter(|row| {
            !beginner
                || row.severity == IssueSeverity::Critical
                || crate::correlation::CORRELATIONS
                    .iter()
                    .any(|link| link.cause == lead.id && link.symptom == row.id)
        });
        for row in relevant.take(FINDINGS - 1) {
            if !push_line(output, &self.summary_line(row)) {
                break;
            }
        }
    }

    /// A local alternative for a contradictory or unsafe first reply.
    /// This can enter the follow-up chat, so use only the same observations
    /// and check that are already visible in the approved question.
    #[must_use]
    pub fn reviewed_assessment(&self, overview: Option<&ScanOverview>) -> String {
        let findings = self.findings(overview);
        let mut answer = String::from("**Built-in WFDiag assessment**\n\n");
        if let Some(lead) = findings.first() {
            let reading = self.reviewed_measurement(&lead.id);
            let observation = match (lead.id.as_str(), reading.as_deref()) {
                ("low_disk_space", Some(value)) => {
                    format!("At scan time, one drive had just {value}.")
                }
                ("high_cpu_usage", Some(value)) => {
                    format!(
                        "CPU usage reached {value}. Heavy processor use can make apps respond slowly."
                    )
                }
                ("high_memory_usage", Some(value)) => {
                    format!(
                        "Memory usage reached {value}. That can leave little room for other apps."
                    )
                }
                ("space_consumers", Some(value)) => format!("Storage showed {value}."),
                _ => self.summary_line(lead),
            };
            answer.push_str(&observation);
            if !self.symptom_resolved {
                answer.push_str("\n\n");
                answer.push_str(check_for(&lead.id));
            }
        } else {
            answer.push_str("The available checks showed no matching finding.");
            self.add_coverage(&mut answer, overview, 0, true);
            if !self.symptom_resolved {
                answer.push_str(
                    "\n\nWhat happens when you notice the problem, and when does it occur?",
                );
            }
        }
        if self.symptom_resolved {
            answer.push_str("\n\nYou marked the symptom resolved.");
        }
        answer
    }

    fn summary_line(&self, row: &RuleState) -> String {
        let severity = match row.severity {
            IssueSeverity::Critical => "Critical",
            IssueSeverity::Warning => "Warning",
            IssueSeverity::Info | IssueSeverity::Ok => "Information",
        };
        let mut label = format!(
            "{severity} · {} · {}",
            row.title(),
            confidence(&row.id, row.status).label()
        );
        if let Some(observation) = self.reviewed_measurement(&row.id) {
            label.push_str(" · ");
            label.push_str(&observation);
        }
        label
    }

    fn low_volume(&self) -> Option<&Volume> {
        let m = &self.insights.measurements;
        if m.historical || m.incomplete {
            return None;
        }
        m.volumes
            .iter()
            .filter(|v| v.low() && v.free_percent().is_some())
            .min_by(|a, b| a.cmp_free(b))
    }

    fn reviewed_breakdown(&self) -> Option<String> {
        // Only the breakdown's own fresh measurement and known category
        // identifiers qualify. Never forward a label supplied by the PC.
        let storage = self.insights.storage.as_ref().filter(|v| !v.historical())?;
        let low = self.rules.iter().any(|row| {
            row.id == "low_disk_space"
                && row.status == IssueStatus::Detected
                && self.included_rule(row)
        });
        let mut readings = Vec::new();
        if low {
            // Drive letters, capacities and times alone cannot establish
            // that this breakdown explains the separate low-space warning.
            if !self.low_volume().is_some_and(|v| storage.belongs_to(v)) {
                return Some("No verified link to the low-space volume".into());
            }
            readings.push("On the flagged volume".into());
        } else if let Some(free) = storage.current_free() {
            readings.push(format!(
                "{} free of {}",
                bytes_text(free),
                bytes_text(storage.capacity)
            ));
        }
        let threshold = crate::issue_detector::large_item_threshold(storage.capacity);
        if let Some((id, bytes)) = storage.ordered().into_iter().find(|(id, bytes)| {
            id.remediation().is_some() && (threshold..=storage.capacity).contains(bytes)
        }) {
            readings.push(format!("{} measured at {}", id.label(), bytes_text(bytes)));
        }
        (!readings.is_empty()).then(|| readings.join(" · "))
    }

    /// Identifier-free readings for a completed step in a local plan.
    /// Only explicit numeric measures from this source qualify. Never use
    /// a device label, raw output or a different task's earlier reading.
    #[must_use]
    pub fn task_reading(&self, task: &str) -> Option<String> {
        let m = &self.insights.measurements;
        if task == "logical_disk" && !m.historical && !m.incomplete {
            let volume = m
                .volumes
                .iter()
                .filter(|v| v.free_percent().is_some())
                .min_by(|a, b| a.cmp_free(b))?;
            let prefix = if m.volumes.len() > 1 {
                "Lowest free space · "
            } else {
                ""
            };
            return Some(format!(
                "{prefix}{} · {} free of {}",
                volume.free_label(),
                bytes_text(volume.free),
                bytes_text(volume.capacity)
            ));
        }
        if task == "disk_usage" {
            return self.reviewed_breakdown();
        }
        if task == "battery_report" {
            return self.reviewed_measurement("battery_degraded");
        }
        if task == "performance" {
            let mut readings = Vec::new();
            for (id, name) in [("high_cpu_usage", "CPU"), ("high_memory_usage", "Memory")] {
                if let Some(value) = self.reviewed_measurement(id) {
                    readings.push(format!("{name} {value}"));
                }
            }
            return (!readings.is_empty()).then(|| readings.join(" · "));
        }
        let facts = m.facts.get(task).filter(|facts| !facts.historical)?;
        let readings = facts
            .metrics
            .iter()
            .filter(|(kind, _)| kind.source() == task)
            .map(|(metric, n)| format!("{} · {}", metric.label(), metric.display(*n)))
            .take(2)
            .collect::<Vec<_>>();
        (!readings.is_empty()).then(|| readings.join(" · "))
    }

    fn reviewed_measurement(&self, id: &str) -> Option<String> {
        let m = &self.insights.measurements;
        if id == "temp_files" {
            return m
                .temp_entries
                .map(|count| format!("{count} temporary entries"));
        }
        if id == "space_consumers" {
            return self.reviewed_breakdown();
        }
        if id == "low_disk_space" {
            let v = self.low_volume()?;
            return Some(format!(
                "{} ({} free of {})",
                v.free_label(),
                bytes_text(v.free),
                bytes_text(v.capacity)
            ));
        }
        let reading = match id {
            "high_cpu_usage" => Some(("performance", "CPU at scan", "at scan time (one sample)")),
            "high_memory_usage" => {
                Some(("performance", "Memory at scan", "at scan time (one sample)"))
            }
            "page_file_pressure" => Some(("performance", "Commit", "of the commit limit in use")),
            "battery_degraded" => Some((
                "battery_report",
                "Full charge vs design",
                "of design capacity",
            )),
            _ => None,
        };
        if let Some((task, key, unit)) = reading {
            let facts = m.facts.get(task).filter(|f| !f.historical)?;
            let n = facts.rows.iter().find(|row| row.label == key)?.percent()?;
            return Some(format!("{n:.1}% {unit}"));
        }
        let (measure, value) = m
            .facts
            .iter()
            .filter(|(_, group)| !group.historical)
            .find_map(|(source, facts)| {
                facts
                    .metrics
                    .iter()
                    .find(|(metric, _)| metric.source() == source && metric.describes(id))
            })?;
        Some(format!("{} · {}", measure.label(), measure.display(*value)))
    }
}
