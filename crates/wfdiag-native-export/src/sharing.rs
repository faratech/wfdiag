//! Public and support profiles construct an allowlisted document. They do
//! not search and replace secrets in arbitrary WMI output. Private files are
//! a separate, local-only choice and never the default.
pub mod forum;
use crate::{
    EmailPayload, ExportError, ExportMetadata, ExportPayload, ExportTask, ReportFormat, TaskResult,
    render_saved_report, render_support_package, renderer::html_escape,
};
use serde::Serialize;
use serde_json::Value;
use std::{borrow::Borrow, collections::HashMap, sync::Arc};
use wfdiag_native_issues::{IssueSeverity, catalog, guidance::Case, overview::ScanOverview};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Privacy {
    #[default]
    Public,
    Support,
    Private,
}
impl Privacy {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Public => "Public",
            Self::Support => "Support",
            Self::Private => "Private file",
        }
    }
    #[must_use]
    pub const fn disclosure(self) -> &'static str {
        match self {
            Self::Public => {
                "Excludes computer and user names, IP addresses, paths, serial numbers, raw errors and output, personal notes, exact times and AI conversations."
            }
            Self::Support => {
                "Adds numeric build and hardware details, diagnostic codes and check status. Excludes computer and user names, IP addresses, paths, serial numbers, raw errors and output, personal notes and AI conversations."
            }
            Self::Private => {
                "Local file only. Includes original diagnostic output and errors. It may reveal names, addresses, paths, serial numbers and environment values. Keep it private."
            }
        }
    }
    #[must_use]
    pub const fn sections(self) -> &'static [Section] {
        use Section::{Attempts, Checks, Codes, Coverage, Findings, Symptom, System};
        match self {
            Self::Public => &[Symptom, Findings, Coverage, Attempts],
            Self::Support => &[Symptom, Findings, Coverage, Attempts, System, Codes, Checks],
            Self::Private => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    System,
    Symptom,
    Findings,
    Coverage,
    Attempts,
    Codes,
    Checks,
}
impl Section {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System basics",
            Self::Symptom => "Symptom",
            Self::Findings => "Findings",
            Self::Coverage => "Coverage",
            Self::Attempts => "Steps and results",
            Self::Codes => "Diagnostic codes",
            Self::Checks => "Check status",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Forum,
    Clipboard,
    Email,
    File(ReportFormat),
    Package,
}
impl Destination {
    #[must_use]
    pub const fn allows_private(self) -> bool {
        matches!(self, Self::File(_) | Self::Package)
    }
    #[must_use]
    pub const fn confirm_label(self) -> &'static str {
        match self {
            Self::Forum => "Copy and open forum",
            Self::Clipboard => "Copy report",
            Self::Email => "Copy and open draft",
            Self::File(_) => "Save this file",
            Self::Package => "Save all three files",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    pub privacy: Privacy,
    pub excluded: Vec<Section>,
}
impl Selection {
    #[must_use]
    pub fn includes(&self, section: Section) -> bool {
        self.privacy.sections().contains(&section) && !self.excluded.contains(&section)
    }
    /// Keep at least one meaningful section selected.
    pub fn toggle(&mut self, section: Section) {
        if self.includes(section) {
            if self
                .privacy
                .sections()
                .iter()
                .any(|&other| other != section && self.includes(other))
            {
                self.excluded.push(section);
            }
        } else {
            self.excluded.retain(|s| *s != section);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRequest {
    pub target: Destination,
    pub selection: Selection,
    metadata: ExportMetadata,
    case: Option<Arc<Case>>,
    forum: Option<forum::ForumDraft>,
    linked: Option<String>,
    changes: Vec<wfdiag_native_issues::guidance::Change>,
}
impl ShareRequest {
    #[must_use]
    pub const fn new(target: Destination, selection: Selection, metadata: ExportMetadata) -> Self {
        Self {
            target,
            selection,
            metadata,
            case: None,
            forum: None,
            linked: None,
            changes: Vec::new(),
        }
    }
    pub fn set_forum_draft(&mut self, draft: forum::ForumDraft) {
        if self.target == Destination::Forum {
            self.forum = Some(draft);
        }
    }
    pub fn attach_link(&mut self, linked: Option<&Case>) {
        self.linked = linked.map(|c| c.session_id.clone());
    }

    pub fn attach_changes(&mut self, changes: &[wfdiag_native_issues::guidance::Change]) {
        if self.target == Destination::Forum {
            self.changes = changes
                .iter()
                .filter(|c| c.rule.is_some())
                .cloned()
                .collect();
        }
    }

    pub fn attach_case(&mut self, case: Option<Arc<Case>>) {
        self.case = case;
    }

    pub(crate) fn render<R: Borrow<TaskResult> + Serialize>(
        &self,
        results: &HashMap<String, R>,
        tasks: &[ExportTask],
        overview: &ScanOverview,
    ) -> Result<ExportPayload, ExportError> {
        if self.selection.privacy == Privacy::Private {
            return match self.target {
                Destination::File(format) => {
                    render_saved_report(format, true, &self.metadata, results, tasks)
                        .map(ExportPayload::Report)
                }
                Destination::Package => render_support_package(
                    true,
                    Some(self.metadata.generated.as_str()),
                    results,
                    tasks,
                )
                .map(ExportPayload::SupportPackage),
                _ => Err(ExportError::InvalidSelection),
            };
        }
        if self.target == Destination::Forum
            && let Some(draft) = &self.forum
            && draft.is_reply()
        {
            return draft
                .reply(
                    &self.selection,
                    self.case.as_deref(),
                    self.linked.as_deref(),
                    &self.changes,
                )
                .map(ExportPayload::ForumClipboard);
        }
        let mut sections = Vec::new();
        for &section in self.selection.privacy.sections() {
            if self.selection.includes(section) {
                let lines = if section == Section::Attempts
                    && self.target == Destination::Forum
                    && let Some(draft) = &self.forum
                {
                    draft.steps(self.case.as_deref())
                } else {
                    section_lines(section, self.case.as_deref(), overview, results, tasks)
                };
                sections.push((section.label(), lines));
            }
        }
        if sections.is_empty() {
            return Err(ExportError::InvalidSelection);
        }
        let mut body = String::from("WindowsForum Diagnostics\n");
        for (label, lines) in &sections {
            body.push('\n');
            body.push_str(label);
            body.push('\n');
            for line in lines {
                body.push_str("• ");
                body.push_str(line);
                body.push('\n');
            }
        }
        let document = |format| match format {
            ReportFormat::Text => Ok(body.clone()),
            ReportFormat::Html => Ok(format!(
                "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>WindowsForum Diagnostics</title><pre>{}</pre></html>",
                html_escape(&body)
            )),
            ReportFormat::Json => serde_json::to_string_pretty(
                &sections
                    .iter()
                    .cloned()
                    .collect::<std::collections::BTreeMap<_, _>>(),
            )
            .map_err(|e| ExportError::Serialization(e.to_string())),
        };
        Ok(match self.target {
            Destination::Forum => {
                let draft = self
                    .forum
                    .clone()
                    .unwrap_or_else(|| forum::ForumDraft::new(self.case.as_deref()));
                ExportPayload::WindowsForumPost(draft.post(
                    &self.selection,
                    self.case.as_deref(),
                    &body,
                    &self.changes,
                ))
            }
            Destination::Clipboard => ExportPayload::ForumClipboard(body),
            Destination::Email => ExportPayload::Email(EmailPayload {
                subject: "WindowsForum Diagnostics".into(),
                clipboard_body: body,
                mailto_body: "Paste the reviewed diagnostic summary here with Ctrl+V.".into(),
            }),
            Destination::File(format) => ExportPayload::Report(document(format)?),
            Destination::Package => ExportPayload::SupportPackage(crate::SupportPackagePayload {
                json: document(ReportFormat::Json)?,
                text: document(ReportFormat::Text)?,
                html: document(ReportFormat::Html)?,
            }),
        })
    }
}

/// Project counters only. Computer, adapter, account and device strings
/// must never be copied from WMI into a support summary.
fn system_basics<R: Borrow<TaskResult>>(results: &HashMap<String, R>) -> Vec<String> {
    let data = |id: &str| -> Option<Value> {
        let task = results.get(id)?.borrow();
        task.success
            .then(|| serde_json::from_str::<Value>(&task.output).ok())
            .flatten()
    };
    let number = |v: &Value| {
        v.as_u64()
            .or_else(|| v.as_str()?.trim().parse::<u64>().ok())
    };
    let mut facts = vec![];
    if let Some(os) = data("os_info")
        && let Some(row) = os.get(0)
        && let Some(build) = number(&row["BuildNumber"])
            .or_else(|| number(&row["CurrentBuild"]))
            .filter(|n| (1_000..=999_999).contains(n))
    {
        let revision = number(&row["UBR"])
            .filter(|v| *v <= 999_999)
            .map_or_else(String::new, |v| format!(".{v}"));
        facts.push(format!("Windows build {build}{revision}"));
    }
    if let Some(computer) = data("comp_system")
        && let Some(row) = computer.get(0)
    {
        if let Some(n) =
            number(&row["NumberOfLogicalProcessors"]).filter(|n| (1..=4096).contains(n))
        {
            facts.push(format!("{n} logical processors"));
        }
        if let Some(bytes) = number(&row["TotalPhysicalMemory"])
            .filter(|n| (1_073_741_824..=1_u64 << 53).contains(n))
        {
            facts.push(format!("{} GiB RAM (rounded)", (bytes + (1 << 29)) >> 30));
        }
    }
    if facts.is_empty() {
        facts.push("No verified system measurements available.".into());
    }
    facts
}

fn finding_lines(case: Option<&Case>, overview: &ScanOverview) -> Vec<String> {
    let mut lines = Vec::new();

    // Use only static catalog labels even if a caller supplied free text.
    for row in &overview.findings {
        if let Some(spec) = catalog().iter().find(|s| s.id == row.issue_id) {
            let label = match row.severity {
                IssueSeverity::Critical => "Critical",
                IssueSeverity::Warning => "Warning",
                IssueSeverity::Info => "Information",
                IssueSeverity::Ok => "Clear",
            };
            lines.push(format!("{label} · {}", spec.title));
            if spec.id == wfdiag_native_issues::windows_image::RULE
                && let Some(case) = case.filter(|c| c.insights.image_health.attempted())
            {
                lines.push(case.insights.image_health.description());
            }
        }
    }
    if overview
        .gap_for(wfdiag_native_issues::windows_image::RULE)
        .is_some()
        && let Some(case) = case.filter(|c| c.insights.image_health.attempted())
    {
        lines.push(format!(
            "Image health unverified · {}",
            case.insights.image_health.description()
        ));
    }
    if lines.is_empty() {
        // Never present an unassessed PC as clean, even when Coverage is
        // left out of the shared text.
        let unknown = overview.counts.unknown;
        lines.push(match (overview.counts.passed, unknown) {
            (0, _) => "No checks were verified, so findings are unknown.".into(),
            (_, 0) => "No findings in the completed checks.".into(),
            (_, 1) => "No findings in the completed checks · 1 check unverified.".into(),
            (_, n) => format!("No findings in the completed checks · {n} checks unverified."),
        });
    }
    lines
}

fn section_lines<R: Borrow<TaskResult>>(
    section: Section,
    case: Option<&Case>,
    overview: &ScanOverview,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> Vec<String> {
    let mut lines = vec![];
    match section {
        Section::System => return system_basics(results),
        Section::Symptom => {
            lines.push(case.map_or("General PC check", Case::title).into());
            if case.is_some_and(|c| c.symptom_resolved) {
                lines.push("Marked resolved by the user.".into());
            }
        }
        Section::Findings => return finding_lines(case, overview),
        Section::Coverage => {
            lines.push(format!(
                "{} · {} checks unverified",
                overview.task_summary(),
                overview.counts.unknown
            ));
            if let Some(latest) = case
                .and_then(|c| c.rechecks.last())
                .and_then(|r| r.coverage.as_ref())
            {
                lines.push(format!("Latest recheck · {}", latest.summary()));
            }
            let coverage = overview.coverage_text();
            if !coverage.is_empty() {
                lines.push(coverage);
            }
        }
        Section::Attempts => {
            if let Some(case) = case {
                lines.extend(
                    case.attempts
                        .iter()
                        .take(24)
                        .map(|step| forum::step_label(case, step)),
                );
            }
            if lines.is_empty() {
                lines.push("No actions recorded by the app.".into());
            }
        }
        Section::Codes => {
            for code in case
                .into_iter()
                .flat_map(|c| c.insights.codes.iter())
                .take(12)
            {
                if let Some(hex) = code.strip_prefix("0x")
                    && hex.len() == 8
                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    lines.push(code.clone());
                }
            }
            if lines.is_empty() {
                lines.push("No diagnostic codes recorded.".into());
            }
        }
        Section::Checks => {
            // Task names come from the immutable product catalog. Never
            // iterate dynamic result keys or include errors or durations.
            for t in tasks {
                if let Some(r) = results.get(&t.id) {
                    lines.push(format!(
                        "{} · {}",
                        t.name,
                        r.borrow().status_for(&t.id).label()
                    ));
                }
            }
        }
    }
    lines
}

/// Slice one immutable payload for a native, selectable text preview. Every
/// byte is available, including all three documents of a package. A large
/// private file must not require a multi-megabyte text control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewPosition {
    pub document: usize,
    pub page: usize,
}

pub struct PreviewPage<'a> {
    /// UTF-8 size of the exact reviewed document, independent of page breaks.
    pub bytes: usize,
    pub label: &'static str,
    pub text: &'a str,
    pub pages: usize,
    pub documents: usize,
}

impl PreviewPosition {
    #[must_use]
    pub fn show(self, payload: &ExportPayload) -> PreviewPage<'_> {
        let docs = match payload {
            ExportPayload::ForumClipboard(s) | ExportPayload::WindowsForumPost(s) => {
                vec![("Clipboard", s.as_str())]
            }
            ExportPayload::Email(email) => vec![
                ("Clipboard", email.clipboard_body.as_str()),
                ("Draft subject", &email.subject),
                ("Draft body", &email.mailto_body),
            ],
            ExportPayload::SupportPackage(pkg) => vec![
                ("Text", pkg.text.as_str()),
                ("JSON", &pkg.json),
                ("HTML", &pkg.html),
            ],
            ExportPayload::Report(s) => vec![("File", s.as_str())],
        };
        let (label, body) = docs[self.document.min(docs.len() - 1)];
        let pages = body.len().div_ceil(4096).max(1);
        let start = self.page.min(pages - 1) * 4096;
        let text = &body[body.floor_char_boundary(start)
            ..body.floor_char_boundary((start + 4096).min(body.len()))];
        PreviewPage {
            bytes: body.len(),
            label,
            text,
            pages,
            documents: docs.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_native_issues::{
        Timestamp,
        guidance::{Attempt, Coverage, Insights, Outcome, Reading, Recheck, Symptom},
        overview::Finding,
    };

    fn request(target: Destination, privacy: Privacy) -> ShareRequest {
        let mut request = ShareRequest::new(
            target,
            Selection {
                privacy,
                excluded: vec![],
            },
            ExportMetadata {
                computer_name: "PRIVATE".into(),
                is_admin: true,
                os_version: "PRIVATE".into(),
                generated: "PRIVATE".into(),
                local_date: "PRIVATE".into(),
            },
        );
        let mut case = Case::new(
            "PRIVATE".into(),
            Timestamp::from_secs(555),
            Some(Symptom::Update),
            &[],
            Insights::default(),
        );
        case.note = "PRIVATE".into();
        case.rechecks.push(Recheck {
            observation_starts: vec![],
            attempt_offset: None,
            at: case.at,
            changes: vec![],
            coverage: Some(Coverage {
                failed: vec!["PRIVATE".into()],
                previous: vec![Reading {
                    at: case.at,
                    source: "PRIVATE".into(),
                    text: "PRIVATE".into(),
                    states: vec![],
                }],
                ..Coverage::default()
            }),
        });
        case.recording = Some(wfdiag_native_issues::guidance::RecordingNote {
            at: case.at,
            summary: "PRIVATE".into(),
            marks: vec![],
            nearby: vec![],
            app_leads: vec![],
            windows: vec!["PRIVATE".into()],
            pressure: None,
        });
        case.insights.codes = vec!["0x80070002".into(), "0xPRIVATE!".into()];
        case.log(Attempt {
            boot: None,
            boot_started: None,
            at: case.at,
            action_id: "PRIVATE".into(),
            issue_id: Some("PRIVATE".into()),
            outcome: Outcome::StillDetected,
        });
        request.attach_case(Some(Arc::new(case)));
        request
    }
    fn render(r: &ShareRequest) -> Result<ExportPayload, ExportError> {
        let tasks = [ExportTask::new("os_info", "Operating system", "System")];
        let results = HashMap::from([(
            "os_info".into(),
            TaskResult {
                success: false,
                output: "PRIVATE <tag> [/CODE] 192.0.2.4".into(),
                error: Some("PRIVATE user path".into()),
                duration_ms: 917,
            },
        )]);
        let overview = ScanOverview {
            findings: vec![Finding {
                title: "PRIVATE".into(),
                issue_id: "pending_reboot".into(),
                severity: IssueSeverity::Warning,
            }],
            ..ScanOverview::default()
        };
        r.render(&results, &tasks, &overview)
    }

    #[test]
    fn all_external_and_redacted_file_payloads_drop_dynamic_text() {
        for target in [
            Destination::Forum,
            Destination::Email,
            Destination::Clipboard,
            Destination::Package,
            Destination::File(ReportFormat::Text),
            Destination::File(ReportFormat::Html),
            Destination::File(ReportFormat::Json),
        ] {
            for privacy in [Privacy::Public, Privacy::Support] {
                let result = render(&request(target, privacy)).unwrap();
                let output = format!("{result:?}");
                for forbidden in ["PRIVATE", "192.0.2.4", "917"] {
                    assert!(!output.contains(forbidden), "{output}");
                }
                assert!(output.contains("Windows Update"));
                assert!(output.contains("Still detected"));
                assert!(output.contains("Warning"));
                assert!(output.contains("Latest recheck · 0 collected · 1 failed"));
                assert_eq!(output.contains("0x80070002"), privacy == Privacy::Support);
                assert_eq!(
                    output.contains("Operating system"),
                    privacy == Privacy::Support
                );
            }
        }
    }
    #[test]
    fn findings_never_call_an_unverified_scan_clean() {
        use wfdiag_native_issues::projection::IssueCounts;
        let tasks = [ExportTask::new("os_info", "Operating system", "System")];
        let results: HashMap<String, TaskResult> = HashMap::new();
        let mut r = request(Destination::Forum, Privacy::Public);
        r.selection.toggle(Section::Coverage);
        let text = |counts: IssueCounts| {
            let overview = ScanOverview {
                counts,
                ..ScanOverview::default()
            };
            format!("{:?}", r.render(&results, &tasks, &overview).unwrap())
        };
        let none = text(IssueCounts {
            unknown: 3,
            ..IssueCounts::default()
        });
        assert!(!none.contains("No findings"), "{none}");
        assert!(none.contains("No checks were verified"), "{none}");
        let partial = text(IssueCounts {
            passed: 4,
            unknown: 1,
            ..IssueCounts::default()
        });
        assert!(partial.contains("1 check unverified"), "{partial}");
        let clean = text(IssueCounts {
            passed: 4,
            ..IssueCounts::default()
        });
        assert!(
            clean.contains("No findings in the completed checks."),
            "{clean}"
        );
    }

    #[test]
    fn system_basics_use_only_bounded_numbers() {
        let raw = |output: &str| TaskResult {
            success: true,
            output: output.into(),
            error: None,
            duration_ms: 1,
        };
        let evidence = HashMap::from([
            (
                "os_info".into(),
                raw(r#"[{"BuildNumber":"26100","UBR":4610,"UserName":"PRIVATE"}]"#),
            ),
            (
                "comp_system".into(),
                raw(
                    r#"[{"NumberOfLogicalProcessors":"8","TotalPhysicalMemory":"17000000000","SerialNumber":"PRIVATE"}]"#,
                ),
            ),
        ]);
        assert_eq!(
            system_basics(&evidence),
            [
                "Windows build 26100.4610",
                "8 logical processors",
                "16 GiB RAM (rounded)"
            ]
        );
        let export = |privacy| {
            request(Destination::Clipboard, privacy)
                .render(&evidence, &[], &ScanOverview::default())
                .unwrap()
        };
        assert!(!format!("{:?}", export(Privacy::Public)).contains("26100"));
        assert!(!format!("{:?}", export(Privacy::Support)).contains("PRIVATE"));
    }

    #[test]
    fn raw_output_cannot_be_routed_to_public_destinations() {
        for target in [
            Destination::Forum,
            Destination::Email,
            Destination::Clipboard,
        ] {
            assert_eq!(
                render(&request(target, Privacy::Private)),
                Err(ExportError::InvalidSelection)
            );
        }
        let ExportPayload::SupportPackage(pkg) =
            render(&request(Destination::Package, Privacy::Private)).unwrap()
        else {
            panic!("expected package")
        };
        assert!(pkg.json.contains("192.0.2.4"));
        // The HTML file states when it was exported, as text written once:
        // a script would show the time the file is opened instead.
        assert!(
            pkg.html
                .contains("<p class=\"meta\">Generated: PRIVATE</p>"),
            "{}",
            pkg.html
        );
        assert!(!pkg.html.contains("<script"));
    }
    #[test]
    fn sections_can_be_omitted_and_all_parts_of_a_package_can_be_reviewed() {
        let mut req = request(Destination::Package, Privacy::Support);
        req.selection.toggle(Section::Attempts);
        req.selection.toggle(Section::Codes);
        let result = render(&req).unwrap();
        let mut pos = PreviewPosition::default();
        for i in 0..3 {
            pos.document = i;
            let doc = pos.show(&result);
            assert_eq!(doc.documents, 3);
            assert!(doc.text.contains("Windows Update"));
            assert!(!doc.text.contains("0x80070002") && !doc.text.contains("Still detected"));
        }
        let input = "€😄".repeat(5109);
        let report = ExportPayload::Report(input.clone());
        assert_eq!(pos.show(&report).bytes, input.len());
        let joined = (0..pos.show(&report).pages)
            .map(|page| PreviewPosition { document: 0, page }.show(&report).text)
            .collect::<String>();
        assert_eq!(joined, input);
    }

    #[test]
    fn first_reply_includes_the_action_and_latest_verified_result_but_preserves_strict_since() {
        use forum::{ForumDraft, ForumEdit};
        use wfdiag_native_issues::{
            IssueStatus,
            guidance::{Change, ChangeKind, RuleState, SymptomAnswer},
        };
        let mut r = request(Destination::Forum, Privacy::Public);
        let c = Arc::make_mut(r.case.as_mut().unwrap());
        c.attempts.clear();
        c.rechecks.clear();
        c.log(Attempt {
            at: c.at,
            boot: None,
            boot_started: None,
            action_id: "open_disk_cleanup".into(),
            issue_id: Some("low_disk_space".into()),
            outcome: Outcome::Cleared,
        });
        c.recheck(c.at, &[], Insights::default(), Coverage::default());
        c.rules.push(RuleState {
            id: "low_disk_space".into(),
            severity: IssueSeverity::Ok,
            status: IssueStatus::Ok,
        });
        let first = c.rechecks.first_mut().unwrap();
        first.changes.push(Change {
            rule: Some("low_disk_space".into()),
            kind: ChangeKind::Resolved,
            text: "PRIVATE".into(),
        });
        first.coverage = Some(Coverage {
            collected: vec!["logical_disk".into()],
            comparable: 1,
            ..Coverage::default()
        });
        assert!(c.rate_recheck(&c.latest_checkpoint().unwrap(), SymptomAnswer::Same, c.at));
        let mut draft = ForumDraft::new(Some(c));
        assert_eq!(
            &draft.reply_choices()[1..3],
            ["Latest results", "Since original scan"]
        );
        for i in [1, 2, 3] {
            draft.edit(ForumEdit::ReplySince(i));
            r.set_forum_draft(draft.clone());
            let ExportPayload::ForumClipboard(reply) = render(&r).unwrap() else {
                panic!()
            };
            assert_eq!(reply.contains("Tried "), i != 3);
            assert_eq!(reply.contains("Verified clear · Low Disk Space"), i != 3);
            assert!(reply.contains("Symptom · Same"));
            assert!(!reply.contains("PRIVATE"));
        }
        draft.edit(ForumEdit::ReplySince(1));
        r.set_forum_draft(draft);
        let c = Arc::make_mut(r.case.as_mut().unwrap());
        c.rechecks[0].coverage = Some(Coverage {
            failed: vec!["logical_disk".into()],
            ..Coverage::default()
        });
        // A stale OK in the view must not overrule the collector failure.
        let ExportPayload::ForumClipboard(reply) = render(&r).unwrap() else {
            panic!()
        };
        assert!(reply.contains("1 failed") && !reply.contains("Verified clear"));
    }

    #[test]
    fn all_shared_attempts_use_the_current_verification_status() {
        use wfdiag_native_issues::{IssueStatus, guidance::RuleState};
        for privacy in [Privacy::Public, Privacy::Support] {
            for target in [
                Destination::Clipboard,
                Destination::Email,
                Destination::Forum,
                Destination::Package,
                Destination::File(ReportFormat::Text),
                Destination::File(ReportFormat::Html),
                Destination::File(ReportFormat::Json),
            ] {
                let mut share = request(target, privacy);
                let case = Arc::make_mut(share.case.as_mut().unwrap());
                case.rules.push(RuleState {
                    id: "low_disk_space".into(),
                    severity: IssueSeverity::Ok,
                    status: IssueStatus::Ok,
                });
                case.attempts.clear();
                case.log(Attempt {
                    at: case.at,
                    boot: None,
                    boot_started: None,
                    action_id: "open_disk_cleanup".into(),
                    issue_id: Some("low_disk_space".into()),
                    outcome: Outcome::Cleared,
                });
                case.rechecks[0].coverage = Some(Coverage {
                    collected: vec!["logical_disk".into()],
                    ..Default::default()
                });
                assert!(format!("{:?}", render(&share).unwrap()).contains("Verified clear"));
                let case = Arc::make_mut(share.case.as_mut().unwrap());
                case.rechecks[0].coverage = Some(Coverage {
                    failed: vec!["logical_disk".into()],
                    ..Default::default()
                });
                let body = format!("{:?}", render(&share).unwrap());
                assert!(!body.contains("Verified clear"), "{target:?} {privacy:?}");
                assert!(body.contains("Could not verify"));
            }
        }
    }

    #[test]
    fn linked_reply_is_only_available_while_the_original_is_retained() {
        use forum::{ForumDraft, ForumEdit};
        use wfdiag_native_issues::{
            IssueStatus,
            guidance::{Change, ChangeKind, RuleState},
        };
        let mut r = request(Destination::Forum, Privacy::Support);
        let old = Case::new(
            "original".into(),
            Timestamp::from_secs(20),
            None,
            &[],
            Insights::default(),
        );
        let c = Arc::make_mut(r.case.as_mut().unwrap());
        c.rechecks.clear();
        c.attempts.clear();
        c.resumed_from = Some(old.session_id.clone());
        c.rules.push(RuleState {
            id: "low_disk_space".into(),
            severity: IssueSeverity::Ok,
            status: IssueStatus::Ok,
        });
        assert!(!ForumDraft::new(Some(c)).has_checkpoints());
        let mut d = ForumDraft::with_link(Some(c), Some(&old));
        d.edit(ForumEdit::ReplySince(1));
        r.set_forum_draft(d);
        r.attach_changes(&[Change {
            rule: Some("low_disk_space".into()),
            kind: ChangeKind::Resolved,
            text: "PRIVATE".into(),
        }]);
        r.attach_link(Some(&old));
        let ExportPayload::ForumClipboard(reply) = render(&r).unwrap() else {
            panic!()
        };
        assert!(reply.contains("Verified clear · Low Disk Space"));
        assert!(!reply.contains("PRIVATE"));
        r.attach_link(None);
        assert!(render(&r).is_err());
    }

    #[test]
    fn replies_bind_to_the_same_checkpoint_and_copy_only_allowlisted_later_results() {
        use forum::{ForumDraft, ForumEdit};
        use wfdiag_native_issues::{
            IssueStatus,
            guidance::{Change, ChangeKind, RuleState, SymptomAnswer},
        };
        let mut r = request(Destination::Forum, Privacy::Support);
        let c = Arc::make_mut(r.case.as_mut().unwrap());
        c.rechecks.clear();
        let first = c.at;
        c.recheck(first, &[], Insights::default(), Coverage::default());
        let baseline = c.latest_checkpoint().unwrap();
        c.log(Attempt {
            at: first,
            boot: None,
            boot_started: None,
            action_id: "flush_dns".into(),
            issue_id: None,
            outcome: Outcome::Cleared,
        });
        assert!(c.rate_recheck(&baseline, SymptomAnswer::Same, first));
        c.recheck(first, &[], Insights::default(), Coverage::default());
        c.rules.push(RuleState {
            id: "low_disk_space".into(),
            severity: IssueSeverity::Ok,
            status: IssueStatus::Ok,
        });
        let row = c.rechecks.last_mut().unwrap();
        row.changes.push(Change {
            rule: Some("low_disk_space".into()),
            kind: ChangeKind::Resolved,
            text: "PRIVATE".into(),
        });
        row.coverage = Some(Coverage {
            collected: vec!["logical_disk".into()],
            comparable: 1,
            ..Default::default()
        });
        let mut d = ForumDraft::new(Some(c));
        assert_eq!(d.reply_choices().len(), 5);
        d.edit(ForumEdit::Title("PRIVATE".into()));
        d.edit(ForumEdit::ReplySince(4));
        assert_eq!(d.first_step(), 1);
        r.set_forum_draft(d.clone());
        let payload = render(&r).unwrap();
        let ExportPayload::ForumClipboard(reply) = &payload else {
            panic!()
        };
        assert_eq!(PreviewPosition::default().show(&payload).text, reply);
        assert!(reply.contains("Flush DNS cache") && reply.contains("Symptom · Same"));
        assert!(reply.contains("Verified clear · Low Disk Space"));
        assert!(!reply.contains("PRIVATE") && !reply.contains("Manual step"));
        r.selection.toggle(Section::Symptom);
        r.selection.toggle(Section::Attempts);
        let ExportPayload::ForumClipboard(hidden) = render(&r).unwrap() else {
            panic!()
        };
        assert!(!hidden.contains("Symptom") && !hidden.contains("Flush DNS"));
        Arc::make_mut(r.case.as_mut().unwrap())
            .rechecks
            .last_mut()
            .unwrap()
            .coverage = Some(Coverage {
            failed: vec!["logical_disk".into()],
            ..Default::default()
        });
        let ExportPayload::ForumClipboard(limited) = render(&r).unwrap() else {
            panic!()
        };
        assert!(limited.contains("1 failed") && !limited.contains("Verified clear"));
        d.edit(ForumEdit::ReplySince(3));
        r.set_forum_draft(d);
        assert_eq!(
            render(&r).unwrap(),
            ExportPayload::ForumClipboard("No new shareable results since this recheck.".into())
        );
        Arc::make_mut(r.case.as_mut().unwrap()).session_id = "other-session".into();
        assert!(render(&r).is_err());
    }

    #[test]
    fn forum_edits_are_previewed_filter_attempts_and_never_copy_observation_text() {
        use forum::{ForumDraft, ForumEdit};
        use wfdiag_native_issues::{
            IssueStatus,
            guidance::{Change, ChangeKind, RuleState},
        };
        let mut r = request(Destination::Forum, Privacy::Public);
        let case = Arc::make_mut(r.case.as_mut().unwrap());
        case.rules.push(RuleState {
            id: "low_disk_space".into(),
            status: IssueStatus::Ok,
            severity: IssueSeverity::Ok,
        });
        case.log(Attempt {
            at: case.at,
            boot: None,
            boot_started: None,
            action_id: "flush_dns".into(),
            issue_id: None,
            outcome: Outcome::Cleared,
        });
        let mut draft = ForumDraft::new(Some(case));
        assert!(draft.title.contains("Windows Update"));
        draft.edit(ForumEdit::Title("Updates fail [/B]\n[B]again".into()));
        draft.edit(ForumEdit::ToggleAttempt(0));
        draft.edit(ForumEdit::Onset(1));
        draft.edit(ForumEdit::Frequency(4));
        r.attach_changes(&[
            Change {
                rule: Some("low_disk_space".into()),
                kind: ChangeKind::Resolved,
                text: "PRIVATE".into(),
            },
            Change {
                rule: None,
                kind: ChangeKind::Updated,
                text: "PRIVATE".into(),
            },
            Change {
                rule: Some("unknown".into()),
                kind: ChangeKind::New,
                text: "PRIVATE".into(),
            },
        ]);
        r.set_forum_draft(draft.clone());
        let payload = render(&r).unwrap();
        let ExportPayload::WindowsForumPost(post) = &payload else {
            panic!()
        };
        let page = PreviewPosition::default().show(&payload);
        assert_eq!(page.text, post);
        assert_eq!(post.matches("[B]").count(), 1);
        assert!(post.contains("Started · Today") && post.contains("Frequency · Every time"));
        assert!(!post.contains("PRIVATE") && !post.contains("Still detected"));
        assert!(
            post.contains("Flush DNS cache") && post.contains("Verified clear · Low Disk Space")
        );
        assert!(post.ends_with("What should I verify before retrying Windows Update?"));
        r.selection.toggle(Section::Symptom);
        r.selection.toggle(Section::Findings);
        let ExportPayload::WindowsForumPost(hidden) = render(&r).unwrap() else {
            panic!()
        };
        assert!(!hidden.contains("Updates fail") && !hidden.contains("Started ·"));
        assert!(!hidden.contains("Low Disk Space") && !hidden.contains("retrying Windows Update"));
        draft.edit(ForumEdit::Title("🙂".repeat(180)));
        assert_eq!(draft.title.chars().count(), 120);
        draft.edit(ForumEdit::ToggleChanges);
        r.selection = Selection::default();
        r.set_forum_draft(draft);
        let ExportPayload::WindowsForumPost(hidden) = render(&r).unwrap() else {
            panic!()
        };
        assert!(!hidden.contains("Low Disk Space"));
    }
}
