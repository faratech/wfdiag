//! Small, portable presentation rules. Keep stable destinations independent
//! of where their links appear. No navigation choice grants consent.
use wfdiag_native_issues::{
    guidance::Outcome,
    overview::{CheckGap, ScanOverview},
};

/// Destinations for old shortcuts, new navigation and internal links.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Page {
    /// Health, scan controls and evidence.
    Diagnostics,
    /// Live resource data and recordings.
    Monitor,
    /// Running applications.
    Processes,
    /// Optional assistant.
    Ai,
    /// Findings and remediation review.
    Issues,
    /// Retained records.
    History,
}
impl Page {
    /// Shortcut order also used by the native keyboard hook. Independent of rail order.
    pub const ALL: [Self; 6] = [
        Self::Diagnostics,
        Self::Monitor,
        Self::Processes,
        Self::Ai,
        Self::Issues,
        Self::History,
    ];

    /// Destinations shown in the main rail.
    /// The sidebar: PC health, Performance and History. Processes is the
    /// Performance page's "All apps and processes" tab, Findings is part of
    /// PC health and the assistant is a panel, so all six keep a shortcut.
    pub const PRIMARY: [Self; 3] = [Self::Diagnostics, Self::Monitor, Self::History];

    /// Numeric shortcut from the original six-page shell.
    #[must_use]
    pub fn shortcut(self) -> usize {
        Self::ALL
            .iter()
            .position(|p| *p == self)
            .unwrap_or_default()
            + 1
    }

    /// Findings share the PC health rail entry. The assistant lives in the footer.
    #[must_use]
    pub const fn section(self) -> Self {
        match self {
            Self::Issues => Self::Diagnostics,
            Self::Processes => Self::Monitor,
            other => other,
        }
    }

    /// Stable command tag.
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Self::Diagnostics => "diagnostics",
            Self::Monitor => "monitor",
            Self::Processes => "processes",
            Self::Ai => "ai",
            Self::Issues => "issues",
            Self::History => "history",
        }
    }

    /// Destination heading.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Diagnostics => "PC health",
            Self::Monitor | Self::Processes => "Performance",
            Self::Ai => "Ask the assistant",
            Self::Issues => "Findings",
            Self::History => "History",
        }
    }

    /// Short name for navigation and window titles.
    #[must_use]
    pub fn nav_label(self) -> &'static str {
        self.title()
    }

    /// One-line orientation for secondary pages.
    #[must_use]
    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Diagnostics => "Check this PC for common problems",
            Self::Monitor => "What your PC is doing right now",
            Self::Processes => "The apps and processes behind it",
            Self::Ai => "Questions about this PC, and reports",
            Self::Issues => "Results of the latest assessment",
            Self::History => "Saved scans and troubleshooting sessions",
        }
    }

    /// Resolve a destination without triggering any action.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        let tag = match tag {
            "pc-health" | "home" => "diagnostics",
            "findings" => "issues",
            "performance" => "monitor",
            "apps" => "processes",
            "assistant" => "ai",
            name => name,
        };
        Self::ALL.into_iter().find(|page| page.tag() == tag)
    }

    /// Whether this page consumes one-second telemetry.
    #[must_use]
    pub const fn consumes_live_telemetry(self) -> bool {
        matches!(self, Self::Monitor | Self::Processes)
    }
}

/// The three tabs of the Performance page. Each is reached by navigation:
/// A group of entries in the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailGroup {
    /// Scans, problems and the tools that fix them.
    CheckAndFix,
    /// What the PC is doing right now.
    WatchLive,
    /// Saved scans.
    LookBack,
}

impl RailGroup {
    /// The small heading above the group in the expanded rail.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CheckAndFix => "Check and fix",
            Self::WatchLive => "Watch live",
            Self::LookBack => "Look back",
        }
    }
}

/// One entry of the left rail. Every destination the app offers is its own
/// entry, one click away and always visible: the owner found a three-item
/// rail too sparse and drill-downs lose people (2026-12-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailEntry {
    /// The PC health home.
    Health,
    /// Symptom guides: start from what you notice.
    Troubleshoot,
    /// Apps that crashed or stopped responding recently.
    AppCrashes,
    /// Optional Windows maintenance tools.
    Maintenance,
    /// Storage, security, network and the other areas of this PC.
    PcDetails,
    /// Every check with its raw result.
    ScanResults,
    /// Live processor, memory, disk and network.
    Performance,
    /// Apps and processes.
    Apps,
    /// Network connections.
    Network,
    /// Saved scans.
    History,
}

impl RailEntry {
    /// Every entry, top to bottom.
    pub const ALL: [Self; 10] = [
        Self::Health,
        Self::Troubleshoot,
        Self::AppCrashes,
        Self::Maintenance,
        Self::PcDetails,
        Self::ScanResults,
        Self::Performance,
        Self::Apps,
        Self::Network,
        Self::History,
    ];

    /// The entry's label, also its accessible name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Health => "PC health",
            Self::Troubleshoot => "Troubleshoot",
            Self::AppCrashes => "App crashes",
            Self::Maintenance => "Maintenance tools",
            Self::PcDetails => "PC details",
            Self::ScanResults => "Scan results",
            Self::Performance => "Performance",
            Self::Apps => "Apps and processes",
            Self::Network => "Network",
            Self::History => "History",
        }
    }

    /// The group the entry sits in.
    #[must_use]
    pub const fn group(self) -> RailGroup {
        match self {
            Self::Health
            | Self::Troubleshoot
            | Self::AppCrashes
            | Self::Maintenance
            | Self::PcDetails
            | Self::ScanResults => RailGroup::CheckAndFix,
            Self::Performance | Self::Apps | Self::Network => RailGroup::WatchLive,
            Self::History => RailGroup::LookBack,
        }
    }

    /// The keyboard shortcut of an entry that is one of the six page
    /// targets.
    #[must_use]
    pub const fn page(self) -> Option<Page> {
        match self {
            Self::Health => Some(Page::Diagnostics),
            Self::Performance => Some(Page::Monitor),
            Self::Apps => Some(Page::Processes),
            Self::History => Some(Page::History),
            _ => None,
        }
    }

    /// The PC health tool an entry opens; the live entries open their
    /// Performance tab instead.
    #[must_use]
    pub const fn tool(self) -> Option<super::tools::Target> {
        use super::tools::Target;
        match self {
            Self::Health => Some(Target::Page(Page::Diagnostics)),
            Self::Troubleshoot => Some(Target::Problems),
            Self::AppCrashes => Some(Target::Applications),
            Self::Maintenance => Some(Target::Maintenance),
            Self::PcDetails => Some(Target::Areas),
            Self::ScanResults => Some(Target::Results),
            Self::History => Some(Target::Page(Page::History)),
            Self::Performance | Self::Apps | Self::Network => None,
        }
    }

    /// The Performance tab of a live entry.
    #[must_use]
    pub const fn performance(self) -> Option<PerformanceTab> {
        match self {
            Self::Performance => Some(PerformanceTab::Overview),
            Self::Apps => Some(PerformanceTab::Apps),
            Self::Network => Some(PerformanceTab::Network),
            _ => None,
        }
    }
}

/// Overview is the monitor graphs, Apps is the process list, Network is the
/// monitor's connections panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceTab {
    /// Live use of each resource.
    Overview,
    /// The apps and processes behind it.
    Apps,
    /// Network connections.
    Network,
}

impl PerformanceTab {
    /// Display order.
    pub const ALL: [Self; 3] = [Self::Overview, Self::Apps, Self::Network];

    /// The tab label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Apps => "All apps and processes",
            Self::Network => "Network connections",
        }
    }

    /// The tab showing for a page and its open panel, if any.
    #[must_use]
    pub fn current(page: Page, panel: Option<Panel>) -> Option<Self> {
        match (page, panel) {
            (Page::Monitor, Some(Panel::Connections)) => Some(Self::Network),
            (Page::Monitor, _) => Some(Self::Overview),
            (Page::Processes, _) => Some(Self::Apps),
            _ => None,
        }
    }
}

/// One main decision on the health screen. Active scans have their own
/// progress screen. This model describes only committed evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthNext {
    /// No assessment yet.
    QuickScan,
    /// A new boot was observed by the existing session service.
    RestartCheck,
    /// Verify a prior action.
    Recheck,
    /// Inspect the current set of findings.
    Findings,
    /// Explain limitations without making a healthy claim.
    Coverage,
    /// Browse the collected checks.
    Results,
    /// Refreshing or missing assessment. Never reuse an old verdict.
    Pending,
}
impl HealthNext {
    /// Keep serious findings ahead of routine rechecks. Unknown checks
    /// outside the chosen scope must not masquerade as collection failures.
    #[must_use]
    pub fn choose(
        has_results: bool,
        overview: Option<&ScanOverview>,
        last: Option<Outcome>,
        restart_offer: bool,
    ) -> Self {
        if restart_offer {
            return Self::RestartCheck;
        }
        if !has_results {
            return Self::QuickScan;
        }
        let Some(report) = overview else {
            return Self::Pending;
        };
        if report.counts.critical > 0 {
            return Self::Findings;
        }
        if matches!(last, Some(Outcome::AwaitingRecheck | Outcome::ToolOpened)) {
            return Self::Recheck;
        }
        if report.counts.detected > 0 {
            return Self::Findings;
        }
        if has_limits(report) {
            return Self::Coverage;
        }
        Self::Results
    }

    /// Primary action label, bound to the existing typed command in the shell.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::QuickScan => "Run quick scan",
            Self::RestartCheck => "Check after restart",
            Self::Recheck => "Recheck",
            Self::Findings => "Review findings",
            Self::Coverage => "Review skipped checks",
            Self::Results | Self::Pending => "View results",
        }
    }
}

/// True when at least one requested measurement or in-scope rule is missing.
#[must_use]
pub fn has_limits(report: &ScanOverview) -> bool {
    report.collected == 0
        || report.counts.detected == 0 && report.counts.passed == 0
        || report.failed != 0
        || report.timed_out != 0
        || report.skipped != 0
        || report.inconclusive != 0
        || report.gaps.iter().any(|(id, reason)| {
            *reason != CheckGap::NotRun && report.focus.is_none_or(|s| s.includes_rule(id))
        })
}

/// The landing page offers a single primary decision plus at most
/// three ways to start from a different question.
pub const FIRST_VISIT: [&str; 4] = [
    HealthNext::QuickScan.label(),
    "Scan options",
    "Troubleshoot a problem",
    "Explore PC details",
];

/// Summary text keeps the collection result distinct from the verdict.
/// Failed collection cannot imply a healthy machine.
#[must_use]
pub fn assessment_headline(report: &ScanOverview) -> String {
    let count = report.counts.detected;
    if count > 0 {
        let summary = if count == 1 {
            "1 finding".to_owned()
        } else {
            format!("{count} findings")
        };
        return match report.counts.attention().unwrap_or_default() {
            0 => format!("{summary} · for information"),
            1 => format!("{summary} · 1 needs attention"),
            n => format!("{summary} · {n} need attention"),
        };
    }
    if report.collected == 0 || report.counts.passed == 0 {
        "No checks could be verified".into()
    } else if has_limits(report) {
        "Some checks need a closer look".into()
    } else {
        "No problems found in the checks that ran".into()
    }
}

/// Which part of PC health is currently visible. Revealing details never
/// changes the recommendation and never carries over to a new scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthView {
    /// Choose a scan or explore the computer.
    Start,
    /// Stop and progress stay in the existing scanning surface.
    Progress,
    /// The verdict and a single next step.
    Summary,
    /// Extra scan controls, evidence and follow-ups below the verdict.
    Details,
}
impl HealthView {
    /// Resolve the visible state without relying on collection counts as a verdict.
    #[must_use]
    pub const fn choose(busy: bool, has_results: bool, panel: Option<Panel>) -> Self {
        if busy {
            Self::Progress
        } else if !has_results {
            Self::Start
        } else if matches!(panel, Some(Panel::Scan)) {
            Self::Details
        } else {
            Self::Summary
        }
    }
}

/// Additional controls never duplicate the primary action. Separate the
/// historical or still-pending case from a current, actionable assessment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResultLink {
    /// Return to the latest summary.
    Home,
    /// Open detailed advice and supporting evidence.
    Assessment,
    /// See the task list.
    Checks,
    /// Consult all findings.
    Findings,
    /// Choose a reviewed sharing destination.
    Share,
    /// Local explanation with optional assistant review.
    Explain,
    /// See which checks could not be completed.
    Coverage,
}
/// The ordered links below a summary or its underlying check list.
#[must_use]
pub fn result_links(
    primary: Option<HealthNext>,
    has_case: bool,
    overview: Option<&ScanOverview>,
    ai: bool,
) -> Vec<ResultLink> {
    use ResultLink::{Assessment, Checks, Coverage, Explain, Findings, Home, Share};
    if primary.is_none() {
        return vec![Home, Assessment];
    }
    let mut links = Vec::new();
    if primary == Some(HealthNext::Pending)
        || (primary != Some(HealthNext::Findings)
            && overview.is_some_and(|r| r.counts.detected > 0))
    {
        links.push(Findings);
    }
    if !matches!(primary, Some(HealthNext::Results | HealthNext::Pending)) {
        links.push(Checks);
    }
    if primary != Some(HealthNext::Coverage) && overview.is_some_and(has_limits) {
        links.push(Coverage);
    }
    if has_case {
        links.extend([Assessment, Explain]);
    } else if ai && overview.is_some() {
        links.push(Explain);
    }
    if overview.is_some() {
        links.push(Share);
    }
    links
}

/// Explain policy before offering Run. An existing result can still be
/// viewed when that collector is no longer permitted to run.
#[must_use]
pub fn individual_check_limit(
    task: &wfdiag_native_diagnostics::DiagnosticTask,
    admin: bool,
    network: bool,
    kind: Option<wfdiag_native_diagnostics::ScanKind>,
) -> Option<&'static str> {
    if matches!(kind, Some(wfdiag_native_diagnostics::ScanKind::Checklist)) {
        return Some(
            "This session is limited to the approved checklist. Start a new scan for other checks.",
        );
    }
    if task.admin_required && !admin {
        return Some("This check requires administrator access.");
    }
    if !super::scan::task_runnable(task, admin, network) {
        return Some(
            "This check needs permission for network tests. Review Scans & privacy in Settings.",
        );
    }
    None
}

/// Visibility of the one-shot storage control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageChoice {
    /// The current document permits saving.
    Save,
    /// Only the next session is private.
    Private,
    /// History or automatic saving is disabled. Never turn it on implicitly.
    Off,
}
impl StorageChoice {
    /// The independent session choice never changes persisted preferences.
    #[must_use]
    pub const fn for_next(retain: bool, save: bool, private: bool) -> Self {
        if private {
            Self::Private
        } else if retain && save {
            Self::Save
        } else {
            Self::Off
        }
    }
}

/// On-demand sections. Only one secondary section is expanded at once.
/// This is one visit's presentation state, never a persisted preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// Controls and evidence for the current scan.
    Scan,
    /// Secondary assessment actions.
    Assessment,
    /// Additional graph controls.
    Graphs,
    /// Live connection information.
    Connections,
    /// Monitor host overview.
    System,
    /// Selecting an app for management.
    ProcessActions,
    /// Verification, trends and retention.
    History,
    /// Actions for one selected scan.
    Session,
}

impl Panel {
    /// A delayed collapse of the old panel cannot close a different one.
    #[must_use]
    pub fn change(self, active: Option<Self>, expanded: bool) -> Option<Self> {
        if expanded {
            Some(self)
        } else {
            active.filter(|p| *p != self)
        }
    }
}

/// Keep direct access to the common tasks while search and “All problems”
/// cover every guide, including uncommon hardware and connection issues.
#[must_use]
pub fn problems(
    query: &wfdiag_native_issues::guidance::SymptomQuery,
    all: bool,
) -> Vec<&'static wfdiag_native_issues::guidance::Guide> {
    use wfdiag_native_issues::guidance::Symptom;
    if all || !query.is_empty() {
        return query.matches();
    }
    [
        Symptom::Slow,
        Symptom::Crash,
        Symptom::Internet,
        Symptom::Space,
    ]
    .into_iter()
    .map(Symptom::guide)
    .collect()
}

/// Bounded display-only return history. Entries must not retain commands,
/// credentials, authorizations or unmasked readings.
pub struct BackStack<T>(std::collections::VecDeque<T>);
impl<T> Default for BackStack<T> {
    fn default() -> Self {
        Self(std::collections::VecDeque::new())
    }
}
impl<T> BackStack<T> {
    /// Forget the oldest location once the limit is reached.
    pub fn push(&mut self, previous: T) {
        if self.0.len() >= 16 {
            self.0.pop_front();
        }
        self.0.push_back(previous);
    }
    /// Restore one visit, never repeating it.
    pub fn pop_back(&mut self) -> Option<T> {
        self.0.pop_back()
    }
    /// Forget locations from the previous evidence set.
    pub fn clear(&mut self) {
        self.0.clear();
    }
    /// Most recent saved location.
    #[must_use]
    pub fn back(&self) -> Option<&T> {
        self.0.back()
    }
    /// Whether the Back action has no destination.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Number of available destinations.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Oldest retained location.
    #[must_use]
    pub fn front(&self) -> Option<&T> {
        self.0.front()
    }
}

/// A stable category in the quick-scan editor. The count describes
/// selected preferences, not whether an individual check may run.
#[derive(Debug)]
pub struct CheckGroup<'a> {
    /// Use the shipping catalog name.
    pub label: &'a str,
    /// Preserve each category's original task order.
    pub tasks: Vec<&'a wfdiag_native_diagnostics::DiagnosticTask>,
    /// Number of explicitly selected tasks, including applied defaults.
    pub selected: usize,
}

/// Every input belongs to one section. Changing a checkbox never reorders
/// it or moves it into a separate list.
#[must_use]
pub fn check_groups<'a>(
    catalog: &'a [wfdiag_native_diagnostics::DiagnosticTask],
    selected: &[String],
) -> Vec<CheckGroup<'a>> {
    let mut groups: Vec<CheckGroup> = Vec::new();
    for task in catalog {
        let index = groups
            .iter()
            .position(|g| g.label == task.category)
            .unwrap_or_else(|| {
                groups.push(CheckGroup {
                    label: &task.category,
                    tasks: Vec::new(),
                    selected: 0,
                });
                groups.len() - 1
            });
        let group = &mut groups[index];
        group.tasks.push(task);
        group.selected += usize::from(selected.contains(&task.id));
    }
    groups
}

/// Settings retains direct links to setup and display controls without
/// showing their technical sections alongside the four primary groups.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SettingsSection {
    /// Appearance and app behavior.
    #[default]
    General,
    /// Graph and display preferences.
    Display,
    /// Scan defaults, storage and networking.
    Scans,
    /// Assistant and cloud-use policy.
    AiAssistant,
    /// The currently selected provider's setup.
    Providers,
    /// Explicit opt-in repair policies.
    Automation,
    /// Quick scan default checks.
    QuickScanTasks,
}
impl SettingsSection {
    /// The four stable destinations in the section picker.
    pub const ALL: [Self; 4] = [
        Self::General,
        Self::Scans,
        Self::AiAssistant,
        Self::Automation,
    ];
    /// Restore the correct highlighted parent after a deep link.
    #[must_use]
    pub const fn parent(self) -> Self {
        match self {
            Self::Display => Self::General,
            Self::Providers => Self::AiAssistant,
            Self::QuickScanTasks => Self::Scans,
            other => other,
        }
    }
    /// Labels also used for keyboard and accessibility.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Scans => "Scans & privacy",
            Self::AiAssistant => "Assistant",
            Self::Automation => "Automatic fixes",
            Self::Display => "Display",
            Self::Providers => "Providers",
            Self::QuickScanTasks => "Quick Scan tasks",
        }
    }
    /// A dropdown keeps the scrolling body wide enough at high text scale.
    #[must_use]
    pub fn use_picker(width: f64, text_scale: f64) -> bool {
        width / text_scale.max(1.) < 655.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rail_entry_goes_somewhere_and_reads_once() {
        let mut labels = std::collections::HashSet::new();
        for entry in RailEntry::ALL {
            assert!(labels.insert(entry.label()), "{} twice", entry.label());
            assert!(
                entry.tool().is_some() != entry.performance().is_some(),
                "{} needs exactly one destination",
                entry.label()
            );
        }
        // The six keyboard targets stay reachable from the rail.
        for page in [
            Page::Diagnostics,
            Page::Monitor,
            Page::Processes,
            Page::History,
        ] {
            assert!(RailEntry::ALL.iter().any(|e| e.page() == Some(page)));
        }
        // Groups are contiguous, so each heading appears once.
        let groups: Vec<_> = RailEntry::ALL.iter().map(|e| e.group()).collect();
        let mut seen = Vec::new();
        for g in groups {
            if seen.last() != Some(&g) {
                assert!(!seen.contains(&g));
                seen.push(g);
            }
        }
    }
    use wfdiag_native_issues::guidance::{GUIDES, Symptom, SymptomQuery};

    #[test]
    fn three_main_entries_keep_every_shortcut_and_older_route() {
        assert_eq!(
            Page::PRIMARY.map(Page::tag),
            ["diagnostics", "monitor", "history"]
        );
        assert_eq!(Page::PRIMARY.map(Page::shortcut), [1, 2, 6]);
        assert_eq!(Page::Processes.section(), Page::Monitor);
        assert_eq!(Page::from_tag("performance"), Some(Page::Monitor));
        assert_eq!(
            PerformanceTab::current(Page::Processes, None),
            Some(PerformanceTab::Apps)
        );
        assert_eq!(
            PerformanceTab::current(Page::Monitor, Some(Panel::Connections)),
            Some(PerformanceTab::Network)
        );
        for (i, tag) in [
            "diagnostics",
            "monitor",
            "processes",
            "ai",
            "issues",
            "history",
        ]
        .iter()
        .enumerate()
        {
            let page = Page::from_tag(tag).unwrap();
            assert_eq!(page, Page::ALL[i]);
            assert_eq!(page.shortcut(), i + 1);
            assert_eq!(page.tag(), *tag);
        }
        assert_eq!(Page::from_tag("home"), Some(Page::Diagnostics));
        assert_eq!(
            Page::from_tag("findings").unwrap().section(),
            Page::Diagnostics
        );
        assert_eq!(Page::from_tag("assistant"), Some(Page::Ai));
        assert_eq!(Page::from_tag("run:network_path"), None);
    }
    #[test]
    fn scan_actions_have_a_single_state_dependent_priority() {
        use HealthNext::{Coverage, Findings, Pending, QuickScan, Recheck, RestartCheck, Results};
        let mut data = ScanOverview {
            collected: 10,
            ..Default::default()
        };
        data.counts.passed = 2;
        data.counts.total = 2;
        assert_eq!(HealthNext::choose(false, None, None, false), QuickScan);
        assert_eq!(HealthNext::choose(true, None, None, false), Pending);
        let choose = |data: &ScanOverview| HealthNext::choose(true, Some(data), None, false);
        assert_eq!(choose(&data), Results);
        data.gaps.push(("outside".into(), CheckGap::NotRun));
        assert_eq!(choose(&data), Results);
        data.skipped = 1;
        assert_eq!(choose(&data), Coverage);
        data.counts.detected = 1;
        assert_eq!(choose(&data), Findings);
        assert_eq!(
            HealthNext::choose(true, Some(&data), Some(Outcome::AwaitingRecheck), false),
            Recheck
        );
        data.counts.critical = 1;
        assert_eq!(
            HealthNext::choose(true, Some(&data), Some(Outcome::AwaitingRecheck), false),
            Findings
        );
        assert_eq!(HealthNext::choose(false, None, None, true), RestartCheck);
        assert_eq!(choose(&ScanOverview::default()), Coverage);
    }
    #[test]
    fn history_defaults_never_grant_a_private_scan_permission_to_save() {
        for enabled in [true, false] {
            for save in [true, false] {
                assert_eq!(
                    StorageChoice::for_next(enabled, save, true),
                    StorageChoice::Private
                );
                assert_eq!(
                    StorageChoice::for_next(enabled, save, false) == StorageChoice::Save,
                    enabled && save
                );
            }
        }
    }
    #[test]
    fn the_short_list_does_not_restrict_search_or_hide_any_guide() {
        let empty = SymptomQuery::default();
        assert_eq!(
            problems(&empty, false)
                .into_iter()
                .map(|g| g.symptom)
                .collect::<Vec<_>>(),
            [
                Symptom::Slow,
                Symptom::Crash,
                Symptom::Internet,
                Symptom::Space
            ]
        );
        assert_eq!(problems(&empty, true).len(), GUIDES.len());
        for guide in GUIDES {
            assert!(
                problems(&SymptomQuery::new(guide.label), false)
                    .iter()
                    .any(|item| item.symptom == guide.symptom)
            );
        }
    }
    #[test]
    fn back_restores_saved_display_data_once_and_forgets_a_replaced_scan() {
        let mut path = BackStack::default();
        for i in 0..32 {
            path.push((Page::Diagnostics, i, format!("filter {i}"), i * 38));
        }
        assert_eq!(path.len(), 16);
        assert_eq!(path.front().unwrap().1, 16);
        assert_eq!(
            path.pop_back(),
            Some((Page::Diagnostics, 31, "filter 31".into(), 1178))
        );
        assert_eq!(path.back().unwrap().1, 30);
        path.clear();
        assert!(path.is_empty() && path.pop_back().is_none());
    }
}

#[cfg(test)]
mod settings_navigation_tests {
    use super::SettingsSection;
    use super::SettingsSection::*;
    #[test]
    fn four_settings_groups_own_all_three_existing_deep_links() {
        assert_eq!(
            SettingsSection::ALL,
            [General, Scans, AiAssistant, Automation]
        );
        for (screen, parent) in [
            (Display, General),
            (Providers, AiAssistant),
            (QuickScanTasks, Scans),
        ] {
            assert_eq!(screen.parent(), parent);
            assert!(SettingsSection::ALL.contains(&parent));
            assert!(!SettingsSection::ALL.contains(&screen));
        }
        assert!(!SettingsSection::use_picker(790., 1.));
        assert!(SettingsSection::use_picker(790., 1.5));
        assert!(SettingsSection::use_picker(540., 1.));
    }
}

#[cfg(test)]
mod health_surface_tests {
    use super::*;
    use ResultLink::{Assessment, Checks, Explain, Home, Share};
    #[test]
    fn default_tasks_and_result_links_do_not_compete_with_the_primary() {
        assert_eq!(
            FIRST_VISIT,
            [
                "Run quick scan",
                "Scan options",
                "Troubleshoot a problem",
                "Explore PC details"
            ]
        );
        let mut data = ScanOverview {
            collected: 8,
            ..Default::default()
        };
        data.counts.passed = 2;
        assert_eq!(
            result_links(Some(HealthNext::Results), true, Some(&data), false),
            [Assessment, Explain, Share]
        );
        assert_eq!(
            result_links(None, true, Some(&data), true),
            [Home, Assessment]
        );
        assert_eq!(
            result_links(Some(HealthNext::Findings), true, Some(&data), true),
            [Checks, Assessment, Explain, Share]
        );
        assert_eq!(
            result_links(Some(HealthNext::Pending), false, None, true),
            [ResultLink::Findings]
        );
    }
    #[test]
    fn never_certify_health_from_missing_or_uninterpretable_results() {
        let mut r = ScanOverview {
            collected: 4,
            ..Default::default()
        };
        for counts in [0, 1, 2, 3] {
            r.counts.unknown = counts;
            assert_eq!(assessment_headline(&r), "No checks could be verified");
            assert_eq!(
                HealthNext::choose(true, Some(&r), None, false),
                HealthNext::Coverage
            );
        }
        r.counts.passed = 1;
        r.gaps.push(("disk".into(), CheckGap::Administrator));
        assert!(has_limits(&r));
        r.gaps.clear();
        r.counts.unknown = 0;
        assert_eq!(
            assessment_headline(&r),
            "No problems found in the checks that ran"
        );
        r.failed = 1;
        assert_eq!(assessment_headline(&r), "Some checks need a closer look");
        r.counts.detected = 1;
        r.counts.warnings = 1;
        assert_eq!(assessment_headline(&r), "1 finding · 1 needs attention");
        assert!(has_limits(&r));
    }
}

#[cfg(test)]
mod disclosure_tests {
    use super::*;
    use wfdiag_native_diagnostics::{ScanKind, catalog::get_all_tasks};

    #[test]
    fn one_open_section_survives_a_late_collapse_without_stale_scan_details() {
        let mut active = Panel::Scan.change(None, true);
        assert_eq!(HealthView::choose(false, false, active), HealthView::Start);
        assert_eq!(HealthView::choose(true, true, active), HealthView::Progress);
        assert_eq!(HealthView::choose(false, true, active), HealthView::Details);
        active = Panel::Assessment.change(active, true);
        active = Panel::Scan.change(active, false);
        assert_eq!(active, Some(Panel::Assessment));
        assert_eq!(HealthView::choose(false, true, active), HealthView::Summary);
        assert_eq!(Panel::Assessment.change(active, false), None);
    }

    #[test]
    fn scan_details_keep_skips_visible_without_duplicate_primary_actions() {
        let mut report = ScanOverview {
            collected: 8,
            skipped: 1,
            ..Default::default()
        };
        report.counts.detected = 1;
        report.counts.critical = 1;
        for result in [
            HealthNext::Findings,
            HealthNext::Recheck,
            HealthNext::RestartCheck,
            HealthNext::Results,
            HealthNext::Coverage,
        ] {
            let items = result_links(Some(result), true, Some(&report), false);
            assert_eq!(
                items.contains(&ResultLink::Findings),
                result != HealthNext::Findings
            );
            assert_eq!(
                items.contains(&ResultLink::Coverage),
                result != HealthNext::Coverage
            );
            assert_eq!(
                items.contains(&ResultLink::Checks),
                result != HealthNext::Results
            );
            assert!(items.contains(&ResultLink::Explain) && items.contains(&ResultLink::Share));
        }
        assert_eq!(
            HealthNext::choose(true, Some(&report), Some(Outcome::AwaitingRecheck), false),
            HealthNext::Findings
        );
        assert_eq!(
            HealthNext::choose(true, Some(&report), None, true),
            HealthNext::RestartCheck
        );
    }

    #[test]
    fn the_individual_check_entry_preserves_admin_network_and_checklist_boundaries() {
        let tasks = get_all_tasks();
        for task in &tasks {
            for admin in [true, false] {
                for network in [true, false] {
                    let available = super::super::scan::task_runnable(task, admin, network);
                    assert_eq!(
                        individual_check_limit(task, admin, network, None).is_none(),
                        available
                    );
                    assert!(
                        individual_check_limit(task, admin, network, Some(ScanKind::Checklist))
                            .is_some()
                    );
                }
            }
        }
    }

    #[test]
    fn settings_categories_preserve_every_preference_and_its_catalog_order() {
        let tasks = get_all_tasks();
        let selected = tasks
            .iter()
            .step_by(3)
            .map(|t| t.id.clone())
            .collect::<Vec<_>>();
        let groups = check_groups(&tasks, &selected);
        assert_eq!(
            groups.iter().map(|g| g.selected).sum::<usize>(),
            selected.len()
        );
        assert_eq!(
            groups.iter().map(|g| g.tasks.len()).sum::<usize>(),
            tasks.len()
        );
        for group in groups {
            let expected = tasks
                .iter()
                .filter(|t| t.category == group.label)
                .collect::<Vec<_>>();
            assert_eq!(group.tasks, expected);
        }
    }
}
