//! The planning transport uses numbered options even for text-only models.
//! Only the numbers in this exact prompt can become reviewable steps.
use super::{MAX_STEPS, Operation, Step, Workflow};
use crate::domain::tools::{Availability, Browser, Directory, Target, normalize};
use std::fmt::Write;
use wfdiag_native_diagnostics::{DiagnosticTask, ScanKind};
use wfdiag_native_issues::RemediationSummary;

const RULES: &str = "Choose WFDiag steps for the request. Reply only as JSON {\"steps\":[1,2]} using up to eight different option numbers in the requested order. Use an empty list if unsupported. Choose the fewest relevant steps. Prefer Check for individual readings. Scan replaces results. Open shows controls. Review needs approval. Never add changes or sharing unless asked. No commands or explanations.\n";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanReply {
    steps: Vec<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct Menu {
    pub(crate) system: String,
    pub(super) choices: Vec<Step>,
}

fn operation(target: &Target) -> Operation {
    match target {
        Target::Quick => Operation::Scan(ScanKind::Quick),
        Target::Full => Operation::Scan(ScanKind::Full),
        Target::Guide(guide) => Operation::Scan(ScanKind::Guided(*guide)),
        Target::Check(id) => Operation::Check(id.clone()),
        Target::Utility(id) => Operation::Review(id.clone()),
        other => Operation::Open(other.clone()),
    }
}

fn describe(op: &Operation, original: &str, tasks: &[DiagnosticTask]) -> String {
    match op {
        Operation::Check(id) => tasks.iter().find(|d| d.id == *id).map_or_else(
            || original.into(),
            |task| {
                let admin = if task.admin_required {
                    " · Administrator required"
                } else {
                    ""
                };
                format!("Read-only check · {}{admin}", task.description)
            },
        ),
        Operation::Scan(_) => {
            "Collect a new scan with the permitted checks. This replaces the current results."
                .into()
        }
        Operation::Review(_) => {
            "Pause for a separate action review. Starting this plan cannot approve a change.".into()
        }
        Operation::Open(_) => format!("Open controls · {original}"),
    }
}

fn verb(op: &Operation) -> &'static str {
    match op {
        Operation::Check(_) => "Check",
        Operation::Scan(_) => "Scan",
        Operation::Review(_) => "Review",
        Operation::Open(_) => "Open",
    }
}

/// The short menu includes the words needed to distinguish high-level
/// screens and individual readings without sending any local observations.
fn hint(op: &Operation) -> &'static str {
    match op {
        Operation::Check(id) => match id.as_str() {
            "logical_disk" => "free disk space",
            "disk_usage" => "folders, space used",
            "processor" => "CPU hardware",
            "physical_memory" => "installed RAM",
            "performance" => "CPU and memory usage",
            "minidump" => "crash dumps",
            "event_logs" => "errors and shutdowns",
            _ => "",
        },
        Operation::Open(target) => match target {
            Target::ProcessView => "process tree, I/O, columns, refresh",
            Target::ProcessActions => {
                "inspect, close, force end, suspend, resume, priority, affinity, private details"
            }
            Target::HistoryTools => "trends, verify, delete",
            Target::SessionOptions => "compare, tag, known good",
            Target::Share => "export, copy, save report, support package",
            Target::Page(crate::domain::navigation::Page::Monitor) => "live performance graphs",
            Target::Graphs => "compare graphs and inspect peaks",
            Target::Settings(crate::domain::navigation::SettingsSection::Display) => {
                "appearance settings only"
            }
            Target::Progress => "stop active scan",
            Target::Connections => "live netstat, TCP, UDP, listening ports and process IDs",
            Target::Explanation => "review AI question, investigate",
            Target::Checklist => "custom scans, codes",
            Target::Page(crate::domain::navigation::Page::Issues) => {
                "prioritize, safe fixes, fix plan, recheck"
            }
            _ => "",
        },
        _ => "",
    }
}

struct Candidate {
    key: String,
    terms: String,
    step: Step,
}

fn candidates(
    directory: &Directory,
    tasks: &[DiagnosticTask],
    actions: &[RemediationSummary],
) -> Vec<Candidate> {
    let mut choices = directory
        .plan_entries()
        .map(|(key, label, detail, target, terms)| {
            let op = operation(target);
            Candidate {
                key: key.into(),
                terms: format!("{terms} {}", normalize(hint(&op))),
                step: Step {
                    label: label.into(),
                    detail: describe(&op, detail, tasks),
                    operation: op,
                    outcome: None,
                },
            }
        })
        .collect::<Vec<_>>();
    // Conditional repairs require a real, current finding at review.
    for item in actions.iter().filter(|a| !a.maintenance) {
        choices.push(Candidate {
            key: format!("remedy-{}", item.id),
            terms: normalize(&format!("{} {}", item.label, item.description)),
            step: Step {
                label: item.label.clone(),
                detail: "Needs a current matching finding and a separate review.".into(),
                operation: Operation::Review(item.id.clone()),
                outcome: None,
            },
        });
    }
    choices
}

/// Keep explicit references in request order, including everyday names
/// for controls whose product labels are less specific. These matches
/// affect menu position only. They can never grant or run a step.
fn mention(query: &str, label: &str, op: &Operation) -> Option<usize> {
    use crate::domain::navigation::Page;
    let aliases: &[&str] = match op {
        Operation::Check(id) => match id.as_str() {
            "logical_disk" => &["free disk space", "disk free space", "free space"],
            "physical_memory" => &["physical memory", "ram", "memory"],
            "minidump" => &["crash dump", "crash dumps", "blue screen", "minidump"],
            "event_logs" => &["event log", "event logs", "system logs"],
            _ => &[],
        },
        Operation::Open(Target::Page(Page::Monitor)) => &[
            "performance graphs",
            "live graphs",
            "performance monitor",
            "live activity",
        ],
        Operation::Open(Target::Connections) => &[
            "netstat",
            "net stat",
            "listening ports",
            "open ports",
            "live connections",
        ],
        Operation::Open(Target::ProcessView) => &["process tree", "process columns", "i o view"],
        Operation::Open(Target::ProcessActions) => &[
            "priority",
            "affinity",
            "suspend",
            "resume",
            "force end",
            "command line",
        ],
        Operation::Open(Target::Share) => &[
            "save a report",
            "save the report",
            "save report",
            "export",
            "share",
            "copy report",
        ],
        Operation::Open(Target::AiReport) => &["ai report", "ai scan report"],
        _ => &[],
    };
    let first = |term: &str| {
        query.match_indices(term).find_map(|(index, _)| {
            let end = index + term.len();
            let boundary = |i| query.as_bytes().get(i).is_none_or(|b| *b == b' ');
            (boundary(index.wrapping_sub(1)) && boundary(end)).then_some(index)
        })
    };
    std::iter::once(label)
        .chain(aliases.iter().copied())
        .filter_map(first)
        .min()
}

fn rank_choices(choices: &mut [Candidate], directory: &Directory, prompt: &str) {
    let text = prompt
        .to_ascii_lowercase()
        .replace(" and then ", " then ")
        .replace(" and ", " then ");
    let mut priority = Vec::new();
    for phrase in text
        .split(" then ")
        .flat_map(|s| s.split([',', ';', '\n', '.']))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(16)
    {
        let mut search = Browser::default();
        search.search(phrase);
        let matches = search.rows(directory, Availability::default());
        for row in matches.iter().take(3) {
            if !priority.contains(&row.key) {
                priority.push(row.key.clone());
            }
        }
    }
    let query = normalize(prompt);
    let words = query
        .split_whitespace()
        .filter(|word| {
            word.len() >= 3
                && !matches!(
                    *word,
                    "and"
                        | "the"
                        | "then"
                        | "check"
                        | "run"
                        | "with"
                        | "this"
                        | "for"
                        | "can"
                        | "you"
                        | "please"
                        | "open"
                        | "show"
                        | "help"
                        | "what"
                )
        })
        .take(64)
        .collect::<std::collections::HashSet<_>>();
    choices.sort_by_cached_key(|item| {
        let label = normalize(&item.step.label);
        let exact = mention(&query, &label, &item.step.operation);
        let top = priority.iter().position(|k| k == &item.key);
        let title_hits = label
            .split_whitespace()
            .filter(|word| words.contains(word))
            .count();
        let hits = item
            .terms
            .split_whitespace()
            .filter(|word| words.contains(word))
            .collect::<std::collections::HashSet<_>>()
            .len();
        let useful =
            top.map_or(0, |index| 6_usize.saturating_sub(index / 3)) + 4 * title_hits + hits * 2;
        (
            exact.is_none(),
            exact.unwrap_or(usize::MAX),
            std::cmp::Reverse(useful),
            top.unwrap_or(usize::MAX),
        )
    });
}

impl Menu {
    pub(crate) fn new(
        tasks: &[DiagnosticTask],
        actions: &[RemediationSummary],
        prompt: &str,
        budget: usize,
    ) -> Result<Self, String> {
        let directory = Directory::new(tasks, actions);
        let mut choices = candidates(&directory, tasks, actions);
        rank_choices(&mut choices, &directory, prompt);
        let room = budget
            .saturating_sub(budget / 4)
            .saturating_sub(176 + prompt.chars().count());
        // CPU-only servers can exhaust a turn just reading all 175+ rows.
        // Search the complete catalog locally first. Keep the strongest
        // matches in a compact prompt on constrained transports.
        let room = if budget <= 12_000 {
            room.min(1450)
        } else {
            room
        };
        let mut system = RULES.to_string();
        let mut size = system.chars().count();
        let mut offered = Vec::new();
        for item in choices {
            let op = &item.step.operation;
            let mut line = format!("{} {} {}", offered.len() + 1, verb(op), item.step.label);
            let scope = hint(op);
            if !scope.is_empty() && size + line.chars().count() + scope.len() + 4 <= room {
                let _ = write!(line, " | {scope}");
            }
            let cost = line.chars().count() + 1;
            if size + cost <= room {
                let _ = writeln!(system, "{line}");
                size += cost;
                offered.push(item.step);
            }
        }
        if offered.is_empty() {
            return Err(
                "Shorten your request so the provider can read the list of WFDiag tools.".into(),
            );
        }
        Ok(Self {
            system,
            choices: offered,
        })
    }

    pub(crate) fn parse(&self, turn: u64, answer: &str) -> Result<Workflow, &'static str> {
        const INVALID: &str = "The provider did not return a valid WFDiag plan. No action ran. Try naming the tools you want.";
        if answer.len() > 2048 {
            return Err(INVALID);
        }
        let answer = wfdiag_native_core::ai_text::without_watermark(answer);
        let text = answer.trim();
        let json = if let Some(fenced) = text.strip_prefix("```") {
            let body = fenced.strip_suffix("```").ok_or(INVALID)?.trim();
            body.strip_prefix("json").unwrap_or(body).trim()
        } else {
            text
        };
        let steps = if json.starts_with('[') {
            serde_json::from_str::<Vec<usize>>(json).map_err(|_| INVALID)?
        } else {
            serde_json::from_str::<PlanReply>(json)
                .map_err(|_| INVALID)?
                .steps
        };
        if steps.is_empty() {
            return Err(
                "I couldn't match this request to WFDiag tools. Try a check or a screen name from All tools.",
            );
        }
        if steps.len() > MAX_STEPS {
            return Err(INVALID);
        }
        let mut selected = Vec::new();
        for step in steps {
            let index = step.checked_sub(1).ok_or(INVALID)?;
            let item = self.choices.get(index).ok_or(INVALID)?;
            if selected.contains(item) {
                return Err(INVALID);
            }
            selected.push(item.clone());
        }
        Ok(Workflow::new(turn, selected))
    }
}
