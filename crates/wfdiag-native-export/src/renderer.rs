#![allow(clippy::format_push_string, clippy::implicit_hasher)]

use crate::ExportError;
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use wfdiag_native_issues::TaskResult;
use wfdiag_native_issues::overview::ScanOverview;

/// Diagnostic metadata required by text and HTML rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportTask {
    pub id: String,
    pub name: String,
    pub category: String,
}

impl ExportTask {
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        category: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            category: category.into(),
        }
    }
}

/// Core report format accepted by the shipping `export_results` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportFormat {
    Json,
    Text,
    Html,
}

impl TryFrom<&str> for ReportFormat {
    type Error = ExportError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "json" => Ok(Self::Json),
            "text" => Ok(Self::Text),
            "html" => Ok(Self::Html),
            other => Err(ExportError::UnsupportedFormat(other.to_string())),
        }
    }
}

/// Caller-rendered local metadata used by saved text and sharing payloads.
///
/// Locale-sensitive date formatting remains with the UI shell. Supplying the
/// rendered strings also makes payload generation deterministic in tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportMetadata {
    pub generated: String,
    pub local_date: String,
    pub computer_name: String,
    pub os_version: String,
    pub is_admin: bool,
}

/// Email preparation output. Clipboard and external-link delivery are owned
/// by the shell, not this crate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailPayload {
    pub subject: String,
    pub clipboard_body: String,
    pub mailto_body: String,
}

/// The three undecorated report bodies written by Store 2.5.8's Generate
/// Support Package action. Delivery remains shell-owned so every destination
/// can be validated immediately before the files are written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportPackagePayload {
    pub json: String,
    pub text: String,
    pub html: String,
}

const URI_COMPONENT_HEX: &[u8; 16] = b"0123456789ABCDEF";

fn push_uri_component(output: &mut String, value: &str) {
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(char::from(byte));
        } else {
            output.push('%');
            output.push(char::from(URI_COMPONENT_HEX[usize::from(byte >> 4)]));
            output.push(char::from(URI_COMPONENT_HEX[usize::from(byte & 0x0f)]));
        }
    }
}

/// Build the bounded `mailto:` draft URI for a rendered email payload.
///
/// The URI deliberately has no recipient and includes only the short compose
/// body. The full diagnostic report remains in [`EmailPayload::clipboard_body`]
/// for an explicit clipboard write by the UI shell. Every subject/body byte is
/// encoded as an RFC 3986 query component, so machine names, locale text, `&`,
/// `?`, percent signs, line breaks, and Unicode cannot introduce another
/// `mailto` field or alter the URI structure.
///
/// Constructing this URI does not launch a mail client or send anything.
#[must_use]
pub fn render_email_compose_uri(payload: &EmailPayload) -> String {
    let mut uri = String::with_capacity(
        "mailto:?subject=&body=".len() + payload.subject.len() + payload.mailto_body.len(),
    );
    uri.push_str("mailto:?subject=");
    push_uri_component(&mut uri, &payload.subject);
    uri.push_str("&body=");
    push_uri_component(&mut uri, &payload.mailto_body);
    uri
}

/// Typed request variants supported by the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportRequestKind {
    /// A consent preview. No delivery happens in the renderer.
    Review(Box<crate::sharing::ShareRequest>),
    /// Report payload used by support-package generation and other callers
    /// that need the renderer's undecorated JSON, text, or HTML output.
    Report {
        format: ReportFormat,
        include_raw: bool,
    },
    /// User-selected single-file export. Store 2.5.8 decorates only the text
    /// format with local machine metadata. HTML states the export time and
    /// is otherwise identical to [`Self::Report`]; JSON is byte-for-byte
    /// identical to it.
    SavedReport {
        format: ReportFormat,
        include_raw: bool,
        metadata: ExportMetadata,
    },
    WindowsForumPost {
        metadata: ExportMetadata,
    },
    ForumClipboard {
        metadata: ExportMetadata,
    },
    Email {
        metadata: ExportMetadata,
    },
    /// Generate the raw JSON, text, and HTML trio used by the shipping
    /// support-package action in one immutable worker request.
    SupportPackage {
        include_raw: bool,
    },
}

/// Typed payload returned by pure rendering or the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportPayload {
    Report(String),
    WindowsForumPost(String),
    ForumClipboard(String),
    Email(EmailPayload),
    SupportPackage(SupportPackagePayload),
}

/// Format JSON values into the established human-readable text projection.
#[must_use]
pub fn format_json_value(value: &serde_json::Value, indent_level: usize) -> String {
    let indent = "  ".repeat(indent_level);
    match value {
        serde_json::Value::Object(map) => {
            let mut result = String::new();
            for (key, val) in map {
                let formatted_key = key
                    .replace('_', " ")
                    .split_whitespace()
                    .map(|word| {
                        let mut chars = word.chars();
                        match chars.next() {
                            None => String::new(),
                            Some(first) => first.to_uppercase().chain(chars).collect(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");

                match val {
                    serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                        result.push_str(&format!("{indent}{formatted_key}:\n"));
                        result.push_str(&format_json_value(val, indent_level + 1));
                    }
                    serde_json::Value::Null => {}
                    _ => {
                        if let Some(text) = val.as_str() {
                            result.push_str(&format!("{indent}{formatted_key} : {text}\n"));
                        } else {
                            result.push_str(&format!("{indent}{formatted_key} : {val}\n"));
                        }
                    }
                }
            }
            result
        }
        serde_json::Value::Array(array) => {
            let mut result = String::new();
            for (index, value) in array.iter().enumerate() {
                if index > 0 {
                    result.push_str(&format!("{indent}---\n"));
                }
                result.push_str(&format_json_value(value, indent_level));
            }
            result
        }
        _ => {
            if let Some(text) = value.as_str() {
                format!("{indent}{text}\n")
            } else {
                format!("{indent}{value}\n")
            }
        }
    }
}

pub(crate) fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// The results the catalog lists, in the catalog's order. The order must
/// depend on nothing but the scan and the catalog: a map's own order differs
/// from one export of the same scan to the next.
fn listed_results<'a, R>(
    results: &'a HashMap<String, R>,
    tasks: &'a [ExportTask],
) -> Vec<(&'a ExportTask, &'a String, &'a R)> {
    let mut seen = HashSet::new();
    tasks
        .iter()
        .filter_map(|task| {
            let (id, result) = results.get_key_value(&task.id)?;
            seen.insert(id).then_some((task, id, result))
        })
        .collect()
}

/// Every result for the JSON export: the listed checks first, then any the
/// catalog does not know, by id.
fn json_entries<'a, R>(
    results: &'a HashMap<String, R>,
    tasks: &'a [ExportTask],
) -> Vec<(&'a String, &'a R)> {
    let mut entries: Vec<_> = listed_results(results, tasks)
        .into_iter()
        .map(|(_, id, result)| (id, result))
        .collect();
    let listed = entries.len();
    let known: HashSet<&String> = entries.iter().map(|(id, _)| *id).collect();
    entries.extend(results.iter().filter(|(id, _)| !known.contains(id)));
    entries[listed..].sort_unstable_by_key(|(id, _)| *id);
    entries
}

/// A JSON object written in the order its entries are given.
struct InOrder<'a, V>(&'a [(&'a String, V)]);

impl<V: Serialize> Serialize for InOrder<'_, V> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(id, value)| (id, value)))
    }
}

fn render_json<R>(
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
    include_raw: bool,
) -> Result<String, ExportError>
where
    R: Borrow<TaskResult> + Serialize,
{
    let entries = json_entries(results, tasks);
    let json = if include_raw {
        serde_json::to_string_pretty(&InOrder(&entries))
    } else {
        let redacted: Vec<_> = entries
            .iter()
            .map(|&(id, result)| {
                let result: &TaskResult = result.borrow();
                let value = serde_json::json!({
                    "success": result.success,
                    "error": result.error.as_ref().map(|_|"Details withheld"),
                    "duration_ms": result.duration_ms,
                });
                (id, value)
            })
            .collect();
        serde_json::to_string_pretty(&InOrder(&redacted))
    };
    json.map_err(|error| ExportError::Serialization(error.to_string()))
}

/// The listed checks by category, the categories in alphabetical order. A
/// check the catalog does not know has no name or category to show, so it
/// appears in the JSON export only.
fn grouped_results<'a, R>(
    results: &'a HashMap<String, R>,
    tasks: &'a [ExportTask],
) -> BTreeMap<&'a str, Vec<(&'a ExportTask, &'a TaskResult)>>
where
    R: Borrow<TaskResult>,
{
    let mut by_category: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for (task, _, result) in listed_results(results, tasks) {
        by_category
            .entry(task.category.as_str())
            .or_default()
            .push((task, result.borrow()));
    }
    by_category
}

fn render_text<R>(results: &HashMap<String, R>, tasks: &[ExportTask], include_raw: bool) -> String
where
    R: Borrow<TaskResult>,
{
    let mut text = String::new();

    for (category, checks) in grouped_results(results, tasks) {
        text.push_str(&format!("\n=== {category} ===\n\n"));

        for (task, result) in checks {
            text.push_str(&format!("{}:\n", task.name));
            text.push_str(&format!(
                "  Status: {}\n",
                result.status_for(&task.id).label()
            ));
            text.push_str(&format!("  Duration: {} ms\n", result.duration_ms));

            if result.success {
                if include_raw {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&result.output) {
                        text.push_str(&format_json_value(&parsed, 1));
                    } else {
                        text.push_str(&result.output);
                        if !result.output.ends_with('\n') {
                            text.push('\n');
                        }
                    }
                }
            } else if include_raw && let Some(error) = &result.error {
                text.push_str(&format!("  Error: {error}\n"));
            }

            text.push('\n');
        }
    }

    text
}

/// `generated` is the export time as the host rendered it. It is written
/// into the file as text: a script would instead show whenever the file
/// happens to be opened.
fn render_html<R>(
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
    include_raw: bool,
    generated: Option<&str>,
) -> String
where
    R: Borrow<TaskResult>,
{
    let mut html = String::new();
    html.push_str("<!DOCTYPE html>\n<html>\n<head>\n");
    html.push_str("<meta charset=\"UTF-8\">\n");
    html.push_str("<title>WindowsForum Diagnostic Report</title>\n");
    html.push_str("<style>\n");
    html.push_str("body { font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; max-width: 1200px; margin: 0 auto; padding: 20px; background: #1a1a2e; color: #eee; }\n");
    html.push_str(
        "h1 { color: #60a5fa; border-bottom: 2px solid #3b82f6; padding-bottom: 10px; }\n",
    );
    html.push_str("h2 { color: #93c5fd; margin-top: 30px; }\n");
    html.push_str(".task { background: #16213e; border-radius: 8px; padding: 15px; margin: 10px 0; border-left: 4px solid #3b82f6; }\n");
    html.push_str(".task.error { border-left-color: #ef4444; }\n");
    html.push_str(".task-name { font-weight: bold; color: #60a5fa; margin-bottom: 8px; }\n");
    html.push_str(".output { white-space: pre-wrap; font-family: 'Consolas', 'Monaco', monospace; font-size: 13px; background: #0f0f1a; padding: 10px; border-radius: 4px; overflow-x: auto; }\n");
    html.push_str(".error-msg { color: #f87171; }\n");
    html.push_str(".meta { color: #9ca3af; font-size: 12px; margin-top: 20px; }\n");
    html.push_str("</style>\n</head>\n<body>\n");
    html.push_str("<h1>WindowsForum Diagnostic Report</h1>\n");
    if let Some(generated) = generated {
        html.push_str(&format!(
            "<p class=\"meta\">Generated: {}</p>\n",
            html_escape(generated)
        ));
    }

    for (category, checks) in grouped_results(results, tasks) {
        html.push_str(&format!("<h2>{}</h2>\n", html_escape(category)));

        for (task, result) in checks {
            let class = if result.success { "task" } else { "task error" };
            html.push_str(&format!("<div class=\"{class}\">\n"));
            html.push_str(&format!(
                "<div class=\"task-name\">{}</div>\n",
                html_escape(&task.name)
            ));
            html.push_str(&format!(
                "<div class=\"meta\">Status: {} - Duration: {} ms</div>\n",
                result.status_for(&task.id).label(),
                result.duration_ms
            ));

            if result.success {
                if include_raw {
                    html.push_str("<div class=\"output\">");
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&result.output) {
                        html.push_str(&html_escape(&format_json_value(&parsed, 0)));
                    } else {
                        html.push_str(&html_escape(&result.output));
                    }
                    html.push_str("</div>\n");
                }
            } else if include_raw && let Some(error) = &result.error {
                html.push_str(&format!(
                    "<div class=\"error-msg\">Error: {}</div>\n",
                    html_escape(error)
                ));
            }

            html.push_str("</div>\n");
        }
    }

    html.push_str("<p class=\"meta\">Generated using WindowsForum Diagnostics Tool</p>\n");
    html.push_str("</body>\n</html>");
    html
}

/// Render JSON, text, or HTML with shipping-compatible semantics.
///
/// # Errors
///
/// Returns [`ExportError::Serialization`] if JSON serialization fails.
pub fn render_report<R>(
    format: ReportFormat,
    include_raw: bool,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> Result<String, ExportError>
where
    R: Borrow<TaskResult> + Serialize,
{
    match format {
        ReportFormat::Json => render_json(results, tasks, include_raw),
        ReportFormat::Text => Ok(render_text(results, tasks, include_raw)),
        ReportFormat::Html => Ok(render_html(results, tasks, include_raw, None)),
    }
}

/// Render the payload written by Store 2.5.8's single-file Export Report
/// action.
///
/// Text exports receive the exact `Generated`/`Computer`/`OS`/`Admin Mode`
/// envelope assembled by the shipping UI. An HTML export states the export
/// time from `metadata.generated` and takes nothing else from the metadata.
/// JSON exports deliberately remain the undecorated core report, as do
/// callers that continue to use [`render_report`] directly (including
/// support-package generation), whose HTML therefore states no time.
///
/// # Errors
///
/// Returns [`ExportError::Serialization`] if JSON serialization fails.
pub fn render_saved_report<R>(
    format: ReportFormat,
    include_raw: bool,
    metadata: &ExportMetadata,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> Result<String, ExportError>
where
    R: Borrow<TaskResult> + Serialize,
{
    if format == ReportFormat::Html {
        let generated = Some(metadata.generated.as_str()).filter(|time| !time.trim().is_empty());
        return Ok(render_html(results, tasks, include_raw, generated));
    }
    let report = render_report(format, include_raw, results, tasks)?;
    if format != ReportFormat::Text || !include_raw {
        return Ok(report);
    }

    Ok(format!(
        "=== WindowsForum Diagnostic Report ===\nGenerated: {}\nComputer: {}\nOS: {}\nAdmin Mode: {}\n{}",
        metadata.generated,
        metadata.computer_name,
        metadata.os_version,
        if metadata.is_admin { "Yes" } else { "No" },
        report,
    ))
}

/// An assessment only carries catalog titles and aggregate counts. Never
/// append issue descriptions, evidence or AI text to the shared report.
fn shared_content<R: Borrow<TaskResult>>(
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
    overview: &ScanOverview,
) -> String {
    let mut content = String::new();
    if overview.counts.total > 0 {
        content.push_str(&format!(
            "=== Findings ===\n{}\n{}\n",
            overview.summary_text(),
            overview.task_summary(),
        ));
        let coverage = overview.coverage_text();
        if !coverage.is_empty() {
            content.push_str(&coverage);
            content.push('\n');
        }
        for finding in &overview.findings {
            let severity = match finding.severity {
                wfdiag_native_issues::IssueSeverity::Critical => "Critical",
                wfdiag_native_issues::IssueSeverity::Warning => "Warning",
                wfdiag_native_issues::IssueSeverity::Info => "Information",
                wfdiag_native_issues::IssueSeverity::Ok => "Clear",
            };
            content.push_str(&format!("- {severity} · {}\n", finding.title));
        }
    }
    content.push_str(&render_text(results, tasks, false));
    content
}

/// Render a task-only `WindowsForum` post for callers without an assessment.
#[must_use]
pub fn render_windows_forum_post<R>(
    metadata: &ExportMetadata,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> String
where
    R: Borrow<TaskResult>,
{
    forum_post(metadata, &render_text(results, tasks, false))
}

fn forum_post(_: &ExportMetadata, content: &str) -> String {
    format!(
        "[B]WindowsForum Diagnostic Report[/B]\n[CODE]\n{content}\n[/CODE]\n\n[I]Generated using WindowsForum Diagnostics Tool[/I]"
    )
}

/// Copy Report has the same privacy floor as a public forum post.
#[must_use]
pub fn render_forum_clipboard<R>(
    metadata: &ExportMetadata,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> String
where
    R: Borrow<TaskResult>,
{
    render_windows_forum_post(metadata, results, tasks)
}

/// Render the shipping email subject, clipboard body, and short mail body.
#[must_use]
pub fn render_email<R>(
    metadata: &ExportMetadata,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> EmailPayload
where
    R: Borrow<TaskResult>,
{
    email_payload(metadata, &render_text(results, tasks, false))
}

fn email_payload(_: &ExportMetadata, content: &str) -> EmailPayload {
    EmailPayload {
        subject: "WindowsForum Diagnostic Report".into(),
        clipboard_body: format!("WindowsForum Diagnostic Report\n\n{content}"),
        mailto_body: "[Report copied to clipboard - paste here with Ctrl+V]".to_string(),
    }
}

/// Render the shipping support-package trio from one diagnostic snapshot.
///
/// # Errors
///
/// Returns [`ExportError::Serialization`] if JSON serialization fails.
///
/// `generated` is the export time shown in the HTML file, as text written
/// once. `None`, or a blank time, leaves the line out.
pub fn render_support_package<R>(
    include_raw: bool,
    generated: Option<&str>,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
) -> Result<SupportPackagePayload, ExportError>
where
    R: Borrow<TaskResult> + Serialize,
{
    Ok(SupportPackagePayload {
        json: render_report(ReportFormat::Json, include_raw, results, tasks)?,
        text: render_report(ReportFormat::Text, include_raw, results, tasks)?,
        html: render_html(
            results,
            tasks,
            include_raw,
            generated.filter(|time| !time.trim().is_empty()),
        ),
    })
}

pub(crate) fn render_request<R>(
    kind: &ExportRequestKind,
    results: &HashMap<String, R>,
    tasks: &[ExportTask],
    overview: &ScanOverview,
) -> Result<ExportPayload, ExportError>
where
    R: Borrow<TaskResult> + Serialize,
{
    match kind {
        ExportRequestKind::Review(request) => request.render(results, tasks, overview),
        ExportRequestKind::Report {
            format,
            include_raw,
        } => render_report(*format, *include_raw, results, tasks).map(ExportPayload::Report),
        ExportRequestKind::SavedReport {
            format,
            include_raw,
            metadata,
        } => render_saved_report(*format, *include_raw, metadata, results, tasks)
            .map(ExportPayload::Report),
        ExportRequestKind::WindowsForumPost { metadata } => Ok(ExportPayload::WindowsForumPost(
            forum_post(metadata, &shared_content(results, tasks, overview)),
        )),
        ExportRequestKind::ForumClipboard { metadata } => Ok(ExportPayload::ForumClipboard(
            render_forum_clipboard(metadata, results, tasks),
        )),
        ExportRequestKind::Email { metadata } => Ok(ExportPayload::Email(email_payload(
            metadata,
            &shared_content(results, tasks, overview),
        ))),
        ExportRequestKind::SupportPackage { include_raw } => {
            render_support_package(*include_raw, None, results, tasks)
                .map(ExportPayload::SupportPackage)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tasks() -> Vec<ExportTask> {
        vec![ExportTask::new("os_info", "Operating System", "System")]
    }

    fn results(output: &str) -> HashMap<String, TaskResult> {
        HashMap::from([(
            "os_info".to_string(),
            TaskResult {
                success: true,
                output: output.to_string(),
                error: None,
                duration_ms: 12,
            },
        )])
    }

    fn metadata() -> ExportMetadata {
        ExportMetadata {
            generated: "8/30/2026, 1:02:03 PM".to_string(),
            local_date: "8/30/2026".to_string(),
            computer_name: "TEST-PC".to_string(),
            os_version: "Windows 11 Pro (25H2)".to_string(),
            is_admin: true,
        }
    }

    #[test]
    fn raw_and_redacted_json_match_shipping_goldens() {
        let results = results(r#"{"secret_value":"raw diagnostic payload"}"#);
        let raw = render_report(ReportFormat::Json, true, &results, &tasks()).unwrap();
        assert_eq!(
            raw,
            concat!(
                "{\n",
                "  \"os_info\": {\n",
                "    \"success\": true,\n",
                "    \"output\": \"{\\\"secret_value\\\":\\\"raw diagnostic payload\\\"}\",\n",
                "    \"error\": null,\n",
                "    \"duration_ms\": 12\n",
                "  }\n",
                "}"
            )
        );

        let redacted = render_report(ReportFormat::Json, false, &results, &tasks()).unwrap();
        assert_eq!(
            redacted,
            concat!(
                "{\n",
                "  \"os_info\": {\n",
                "    \"success\": true,\n",
                "    \"error\": null,\n",
                "    \"duration_ms\": 12\n",
                "  }\n",
                "}"
            )
        );
    }

    #[test]
    fn text_golden_preserves_json_order_humanization_and_null_rules() {
        let results = results(
            r#"{"first_key":"alpha","nullable":null,"items":[{"name":"one"},{"name":"two"}]}"#,
        );
        let text = render_report(ReportFormat::Text, true, &results, &tasks()).unwrap();
        assert_eq!(
            text,
            concat!(
                "\n=== System ===\n\n",
                "Operating System:\n",
                "  Status: Collected\n",
                "  Duration: 12 ms\n",
                "  First Key : alpha\n",
                "  Items:\n",
                "    Name : one\n",
                "    ---\n",
                "    Name : two\n",
                "\n"
            )
        );
    }

    #[test]
    fn saved_text_report_adds_the_exact_store_258_metadata_envelope() {
        let results = results(r#"{"edition":"Pro"}"#);
        let report =
            render_saved_report(ReportFormat::Text, true, &metadata(), &results, &tasks()).unwrap();

        assert_eq!(
            report,
            concat!(
                "=== WindowsForum Diagnostic Report ===\n",
                "Generated: 8/30/2026, 1:02:03 PM\n",
                "Computer: TEST-PC\n",
                "OS: Windows 11 Pro (25H2)\n",
                "Admin Mode: Yes\n",
                "\n=== System ===\n\n",
                "Operating System:\n",
                "  Status: Collected\n",
                "  Duration: 12 ms\n",
                "  Edition : Pro\n",
                "\n",
            )
        );
    }

    #[test]
    fn saved_json_and_html_carry_no_machine_metadata() {
        let results = results(r#"{"edition":"Pro"}"#);
        for format in [ReportFormat::Json, ReportFormat::Html] {
            let raw = render_report(format, true, &results, &tasks()).unwrap();
            let saved = render_saved_report(format, true, &metadata(), &results, &tasks()).unwrap();
            // The export time is the only thing a saved HTML report adds.
            let time = "<p class=\"meta\">Generated: 8/30/2026, 1:02:03 PM</p>\n";
            assert_eq!(saved.contains(time), format == ReportFormat::Html);
            assert_eq!(saved.replace(time, ""), raw);
            for private in ["TEST-PC", "25H2", "Admin Mode"] {
                assert!(!saved.contains(private));
            }
        }
    }

    #[test]
    fn raw_report_request_stays_undecorated_for_support_packages() {
        let results = results(r#"{"edition":"Pro"}"#);
        let payload = render_request(
            &ExportRequestKind::Report {
                format: ReportFormat::Text,
                include_raw: true,
            },
            &results,
            &tasks(),
            &ScanOverview::default(),
        )
        .unwrap();
        let ExportPayload::Report(report) = payload else {
            panic!("report request returned the wrong payload variant");
        };
        assert!(report.starts_with("\n=== System ==="));
        assert!(!report.contains("Generated:"));
        assert!(!report.contains("Computer:"));
        assert!(!report.contains("Admin Mode:"));
    }

    #[test]
    fn support_package_request_renders_all_three_raw_formats_from_one_snapshot() {
        let results = results(r#"{"edition":"Pro"}"#);
        let payload = render_request(
            &ExportRequestKind::SupportPackage { include_raw: true },
            &results,
            &tasks(),
            &ScanOverview::default(),
        )
        .unwrap();
        let ExportPayload::SupportPackage(package) = payload else {
            panic!("support-package request returned the wrong payload variant");
        };

        assert_eq!(
            package.json,
            render_report(ReportFormat::Json, true, &results, &tasks()).unwrap()
        );
        assert_eq!(
            package.text,
            render_report(ReportFormat::Text, true, &results, &tasks()).unwrap()
        );
        assert_eq!(
            package.html,
            render_report(ReportFormat::Html, true, &results, &tasks()).unwrap()
        );
        for body in [&package.json, &package.text, &package.html] {
            assert!(!body.contains("Computer: TEST-PC"));
            assert!(!body.contains("Admin Mode: Yes"));
        }
    }

    #[test]
    fn invalid_json_and_failure_semantics_are_unchanged() {
        let raw = render_report(ReportFormat::Text, true, &results("not json"), &tasks()).unwrap();
        assert!(raw.ends_with("not json\n\n"));

        let failure = HashMap::from([(
            "os_info".to_string(),
            TaskResult {
                success: false,
                output: "must never leak".to_string(),
                error: Some("failed <badly>".to_string()),
                duration_ms: 9,
            },
        )]);
        let text = render_report(ReportFormat::Text, true, &failure, &tasks()).unwrap();
        assert!(!text.contains("must never leak"));
        assert!(text.contains("  Error: failed <badly>\n"));
    }

    #[test]
    fn html_escapes_every_dynamic_text_context() {
        let tasks = vec![ExportTask::new(
            "unsafe",
            "<script>\"name\" & task",
            "<System & Core>",
        )];
        let results = HashMap::from([(
            "unsafe".to_string(),
            TaskResult {
                success: true,
                output: "<b>\"raw\" & value</b>".to_string(),
                error: None,
                duration_ms: 1,
            },
        )]);
        let html = render_report(ReportFormat::Html, true, &results, &tasks).unwrap();
        assert!(html.contains("<h2>&lt;System &amp; Core&gt;</h2>"));
        assert!(html.contains("&lt;script&gt;&quot;name&quot; &amp; task"));
        assert!(html.contains("&lt;b&gt;&quot;raw&quot; &amp; value&lt;/b&gt;"));
        assert!(!html.contains("<script"));
        assert!(html.ends_with("</body>\n</html>"));
    }

    #[test]
    fn unknown_tasks_remain_in_json_but_not_text_or_html() {
        let unknown = HashMap::from([(
            "future_task".to_string(),
            TaskResult {
                success: true,
                output: "future".to_string(),
                error: None,
                duration_ms: 1,
            },
        )]);
        assert!(
            render_report(ReportFormat::Json, true, &unknown, &tasks())
                .unwrap()
                .contains("future_task")
        );
        assert_eq!(
            render_report(ReportFormat::Text, true, &unknown, &tasks()).unwrap(),
            ""
        );
        let html = render_report(ReportFormat::Html, true, &unknown, &tasks()).unwrap();
        assert!(!html.contains("future_task"));
    }

    #[test]
    fn public_envelopes_exclude_host_identity_and_error_text() {
        let mut results = results("private task payload");
        let task = results.get_mut("os_info").unwrap();
        task.success = false;
        task.error = Some("C:\\\\Users\\\\secret-user".into());
        let email = render_email(&metadata(), &results, &tasks());
        assert_eq!(email.subject, "WindowsForum Diagnostic Report");
        let post = render_windows_forum_post(&metadata(), &results, &tasks());
        assert!(post.starts_with("[B]WindowsForum Diagnostic Report[/B]\n[CODE]\n"));
        assert!(
            !post.contains("\\n"),
            "real line breaks, not backslash-n text"
        );
        assert!(
            email
                .clipboard_body
                .starts_with("WindowsForum Diagnostic Report\n\n")
        );
        assert!(!email.clipboard_body.contains("\\n"));
        assert!(post.contains("Status: Failed"));
        assert_eq!(
            post,
            render_forum_clipboard(&metadata(), &results, &tasks())
        );
        let mut all = vec![post, email.subject, email.clipboard_body, email.mailto_body];
        for format in [ReportFormat::Html, ReportFormat::Text, ReportFormat::Json] {
            all.push(render_saved_report(format, false, &metadata(), &results, &tasks()).unwrap());
        }
        for output in all {
            for private in ["TEST-PC", "secret-user", "private task payload", "25H2"] {
                assert!(!output.contains(private));
            }
        }
    }

    #[test]
    fn email_compose_uri_has_no_recipient_and_never_embeds_the_full_report() {
        let email = EmailPayload {
            subject: "Diagnostic Report - TEST-PC - 8/30/2026".to_string(),
            clipboard_body: "private full diagnostic output".to_string(),
            mailto_body: "[Report copied to clipboard - paste here with Ctrl+V]".to_string(),
        };

        let uri = render_email_compose_uri(&email);

        assert_eq!(
            uri,
            concat!(
                "mailto:?subject=Diagnostic%20Report%20-%20TEST-PC%20-%208%2F30%2F2026",
                "&body=%5BReport%20copied%20to%20clipboard%20-%20paste%20here%20with%20Ctrl%2BV%5D"
            )
        );
        assert!(!uri.contains("private"));
        assert!(!uri.contains("mailto:someone"));
    }

    #[test]
    fn email_compose_uri_encodes_delimiters_controls_and_unicode() {
        let email = EmailPayload {
            subject: "PC & support? 100% 🖥\r\nCc: attacker@example.test".to_string(),
            clipboard_body: "not part of the URI".to_string(),
            mailto_body: "Paste\nwith Ctrl+V & review".to_string(),
        };

        let uri = render_email_compose_uri(&email);

        assert_eq!(uri.matches('&').count(), 1);
        assert!(uri.starts_with("mailto:?subject="));
        assert!(uri.contains("%26%20support%3F%20100%25"));
        assert!(uri.contains("%F0%9F%96%A5%0D%0ACc%3A%20attacker%40example.test"));
        assert!(uri.ends_with("body=Paste%0Awith%20Ctrl%2BV%20%26%20review"));
        assert!(!uri.contains('\r'));
        assert!(!uri.contains('\n'));
        assert!(!uri.contains("not part of the URI"));
    }

    #[test]
    fn copy_report_never_includes_private_output() {
        let clipboard = render_forum_clipboard(&metadata(), &results("raw payload"), &tasks());
        assert!(!clipboard.contains("raw payload"));
        assert!(!clipboard.contains("TEST-PC"));
        assert!(clipboard.contains("Status: Collected"));
    }

    /// Twenty checks in three categories. The catalog order is neither the
    /// order of the ids nor that of the names.
    fn wide_catalog() -> Vec<ExportTask> {
        (0..20_usize)
            .map(|place| {
                ExportTask::new(
                    format!("check_{:02}", (place * 7) % 20),
                    format!("Check {:02}", (place * 3) % 20),
                    ["System", "Network", "Storage"][place % 3],
                )
            })
            .collect()
    }

    /// One result per catalog entry and two the catalog does not know,
    /// inserted in the given order.
    fn wide_results(reversed: bool) -> HashMap<String, TaskResult> {
        let mut ids: Vec<String> = wide_catalog().into_iter().map(|task| task.id).collect();
        ids.extend(["zz_unlisted".to_string(), "aa_unlisted".to_string()]);
        if reversed {
            ids.reverse();
        }
        let mut results = HashMap::new();
        for id in ids {
            let output = format!(r#"{{"reading":"{id}"}}"#);
            results.insert(
                id,
                TaskResult {
                    success: true,
                    output,
                    error: None,
                    duration_ms: 3,
                },
            );
        }
        results
    }

    /// The names a text or HTML report shows, in the order it shows them.
    fn shown_names(report: &str) -> Vec<&str> {
        let mut names = Vec::new();
        let mut rest = report;
        while let Some(at) = rest.find("Check ") {
            names.push(&rest[at..at + "Check 00".len()]);
            rest = &rest[at + "Check 00".len()..];
        }
        names
    }

    #[test]
    fn the_same_scan_renders_the_same_bytes_however_its_results_were_collected() {
        let catalog = wide_catalog();
        let (first, second) = (wide_results(false), wide_results(true));
        for format in [ReportFormat::Json, ReportFormat::Text, ReportFormat::Html] {
            for include_raw in [true, false] {
                assert_eq!(
                    render_report(format, include_raw, &first, &catalog).unwrap(),
                    render_report(format, include_raw, &second, &catalog).unwrap(),
                    "{format:?}, raw output {include_raw}"
                );
                assert_eq!(
                    render_saved_report(format, include_raw, &metadata(), &first, &catalog)
                        .unwrap(),
                    render_saved_report(format, include_raw, &metadata(), &second, &catalog)
                        .unwrap(),
                    "saved {format:?}, raw output {include_raw}"
                );
            }
        }
        assert_eq!(
            render_windows_forum_post(&metadata(), &first, &catalog),
            render_windows_forum_post(&metadata(), &second, &catalog)
        );
        assert_eq!(
            render_email(&metadata(), &first, &catalog),
            render_email(&metadata(), &second, &catalog)
        );
    }

    #[test]
    fn checks_are_listed_in_catalog_order_and_unknown_ones_by_id() {
        let catalog = wide_catalog();
        let results = wide_results(false);
        // Categories stay alphabetical; within one, the catalog decides.
        let mut expected = Vec::new();
        for category in ["Network", "Storage", "System"] {
            expected.extend(
                catalog
                    .iter()
                    .filter(|task| task.category == category)
                    .map(|task| task.name.as_str()),
            );
        }
        let text = render_report(ReportFormat::Text, true, &results, &catalog).unwrap();
        assert_eq!(shown_names(&text), expected);
        let html = render_report(ReportFormat::Html, true, &results, &catalog).unwrap();
        assert_eq!(shown_names(&html), expected);

        let mut ids: Vec<&str> = catalog.iter().map(|task| task.id.as_str()).collect();
        ids.extend(["aa_unlisted", "zz_unlisted"]);
        for include_raw in [true, false] {
            let json = render_report(ReportFormat::Json, include_raw, &results, &catalog).unwrap();
            let parsed: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&json).unwrap();
            assert_eq!(parsed.keys().collect::<Vec<_>>(), ids);
        }
    }

    #[test]
    fn a_saved_html_report_states_its_export_time_as_text() {
        let results = results(r#"{"edition":"Pro"}"#);
        let saved =
            render_saved_report(ReportFormat::Html, true, &metadata(), &results, &tasks()).unwrap();
        assert!(saved.contains("<p class=\"meta\">Generated: 8/30/2026, 1:02:03 PM</p>\n"));
        // Nothing in the file computes a date when it is opened.
        assert!(!saved.contains("<script"));
        assert!(!saved.contains("Date("));

        let mut odd = metadata();
        odd.generated = "<8/30> & \"noon\"".to_string();
        let escaped =
            render_saved_report(ReportFormat::Html, false, &odd, &results, &tasks()).unwrap();
        assert!(escaped.contains("Generated: &lt;8/30&gt; &amp; &quot;noon&quot;</p>"));

        // A report rendered without export metadata has no time to state.
        let bare = render_report(ReportFormat::Html, true, &results, &tasks()).unwrap();
        assert!(!bare.contains("Generated:"));
        assert!(!bare.contains("<script"));
        odd.generated = "  ".to_string();
        assert_eq!(
            render_saved_report(ReportFormat::Html, true, &odd, &results, &tasks()).unwrap(),
            bare
        );
    }

    #[test]
    fn report_format_parser_is_case_sensitive() {
        assert_eq!(ReportFormat::try_from("json").unwrap(), ReportFormat::Json);
        assert_eq!(
            ReportFormat::try_from("JSON"),
            Err(ExportError::UnsupportedFormat("JSON".to_string()))
        );
    }
}
