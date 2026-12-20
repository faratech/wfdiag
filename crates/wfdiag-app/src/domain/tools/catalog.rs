//! Assemble the searchable index once per visit. Entries only describe the
//! product. No result text, device name, process, history or credential is indexed.
use super::{Group, Target, search::normalize};
use crate::domain::{
    dashboard::{self, Topic},
    navigation::{Page, SettingsSection},
    recording_link::Recorder,
    telemetry,
};
use wfdiag_native_diagnostics::DiagnosticTask;
use wfdiag_native_issues::{
    RemediationSummary,
    guidance::{Area, GUIDES, Symptom},
};

#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub group: Group,
    pub key: String,
    pub label: String,
    pub hint: String,
    pub target: Target,
    pub title: String,
    pub terms: String,
    pub aliases: Vec<String>,
}

/// A local search index generated from the same catalogs the app displays.
#[derive(Default, Debug)]
pub struct Directory {
    pub(super) entries: Vec<Entry>,
}

impl Directory {
    /// A single destination represents both a diagnostic's latest result
    /// and the option to run it. Rechecks never replace entries with new IDs.
    #[must_use]
    pub fn new(tasks: &[DiagnosticTask], maintenance: &[RemediationSummary]) -> Self {
        let mut d = Self::default();
        d.check(tasks);
        d.problems(maintenance);
        d.areas();
        d.activity();
        d.review();
        d.settings();
        d.providers();
        d
    }

    /// Only product-owned names and display routes belong in the planning
    /// prompt. No user history or device observations are indexed here.
    pub(crate) fn plan_entries(&self) -> impl Iterator<Item = (&str, &str, &str, &Target, &str)> {
        self.entries.iter().map(|e| {
            (
                e.key.as_str(),
                e.label.as_str(),
                e.hint.as_str(),
                &e.target,
                e.terms.as_str(),
            )
        })
    }

    fn add(
        &mut self,
        group: Group,
        key: &str,
        target: Target,
        label: &str,
        hint: &str,
        aliases: &str,
    ) {
        let title = normalize(label);
        let terms = normalize(&format!("{label} {aliases} {hint} {key}"));
        self.entries.push(Entry {
            group,
            target,
            key: key.into(),
            label: label.into(),
            hint: hint.into(),
            title,
            terms,
            aliases: aliases
                .split('|')
                .map(normalize)
                .filter(|s| !s.is_empty())
                .collect(),
        });
    }

    fn check(&mut self, tasks: &[DiagnosticTask]) {
        let g = Group::Check;
        self.add(
            g,
            "diagnostics",
            Target::Page(Page::Diagnostics),
            "PC health",
            "See your latest assessment or start a scan",
            "home|diagnostics|health check",
        );
        self.add(
            g,
            "quick-scan",
            Target::Quick,
            "Quick scan",
            "Scan options · Review the usual checks",
            "run quick scan|scan options|fast|privacy|private scan|scan scope",
        );
        self.add(
            g,
            "full-scan",
            Target::Full,
            "Full scan",
            "Scan options · See included and skipped checks",
            "run full scan|all diagnostics|deep scan|permissions",
        );
        self.add(
            g,
            "checklist",
            Target::Checklist,
            "Choose checks",
            "Pick a checklist or paste a WindowsForum code",
            "checklist|custom scan|specific checks|WFDIAG/1",
        );
        self.add(
            g,
            "stop-scan",
            Target::Progress,
            "Scan progress",
            "See what is running or stop the scan",
            "stop scan|cancel scan",
        );
        for task in tasks {
            self.add(
                g,
                &format!("check-{}", task.id),
                Target::Check(task.id.clone()),
                &task.name,
                &format!(
                    "{} check · {}",
                    task.category,
                    if task.admin_required {
                        "Administrator required to run"
                    } else {
                        "View a result or run this check"
                    }
                ),
                &format!(
                    "{}|run {}|view result {}|{}",
                    task.id, task.name, task.name, task.description
                ),
            );
        }
    }

    fn problems(&mut self, maintenance: &[RemediationSummary]) {
        let g = Group::Fix;
        self.add(
            g,
            "troubleshoot",
            Target::Problems,
            "Troubleshoot a problem",
            "Find checks by symptom",
            "troubleshooting|all problems|guided checks",
        );
        self.add(
            g,
            "issues",
            Target::Page(Page::Issues),
            "Findings",
            "Review problems and available fixes",
            "review findings|issues|repairs|fix plan|safe fixes|prioritize|recheck|undo",
        );
        self.add(
            g,
            "applications",
            Target::Applications,
            "Troubleshoot an app",
            "Look into a program that froze or crashed",
            "app crash|app hang|troubleshoot this app",
        );
        self.add(
            g,
            "maintenance",
            Target::Maintenance,
            "Maintenance",
            "Review optional Windows tools and repairs",
            "utilities|clean up|disk cleanup|cleanup|maintenance tools",
        );
        for guide in GUIDES {
            self.add(
                g,
                &guide.palette_tag(),
                Target::Guide(guide.symptom),
                if guide.symptom == Symptom::Update {
                    "Windows Update problems"
                } else {
                    guide.label
                },
                &format!("Troubleshooting guide · {}", guide.goal),
                "guided check",
            );
        }
        for item in maintenance.iter().filter(|r| r.maintenance) {
            self.add(
                g,
                &format!("maintenance-{}", item.id),
                Target::Utility(item.id.clone()),
                &item.label,
                "Maintenance · Review the purpose and permissions",
                &item.description,
            );
        }
    }

    fn areas(&mut self) {
        let g = Group::Explore;
        self.add(
            g,
            "pc-details",
            Target::Areas,
            "Explore PC details",
            "Browse all seven health areas",
            "pc details|areas|specifications|computer information",
        );
        for area in dashboard::AREAS {
            let aliases = match area {
                Area::Storage => {
                    "drive|drives|drive health|disk condition|drive condition|hard drive health|hard disk health|ssd health|disk space going|storage health|what uses space|disk space|free space|disk|disk health|inspect storage|volumes|smart|ssd|hard drive|disk activity"
                }
                Area::Performance => "speed|performance overview|resource usage",
                Area::Stability => "stability|crash history|incidents",
                Area::Network => "network status|internet|wifi|wi-fi|dns|ethernet|connection",
                Area::Security => "virus protection|antivirus|defender|firewall",
                Area::Updates => "updates|windows updates|update history",
                Area::Hardware => "hardware details|components|system specs|pc specs",
            };
            self.add(
                g,
                &normalize(area.label()).replace(' ', "-"),
                Target::Area(area, Topic::Overview),
                area.label(),
                dashboard::purpose(area),
                aliases,
            );
        }
        for area in dashboard::AREAS {
            for &(topic, label) in Topic::options(area).iter().skip(1) {
                let aliases = match topic {
                    Topic::Power => "battery health|power|charge capacity|battery life",
                    Topic::Apps => "installed apps|installed software|programs",
                    Topic::Graphics => "graphics card|graphics|video card|directx|display adapter",
                    Topic::Startup => "startup time|boot|startup apps",
                    Topic::Drivers => "device drivers|driver versions|bad drivers|driver problems",
                    Topic::Interfaces => "ip address|network interfaces|network settings|adapters",
                    Topic::System => "windows version|system information|windows build",
                    Topic::Services => "services|scheduled tasks",
                    Topic::Devices => "device manager|bluetooth|audio|printer",
                    Topic::Overview => "",
                };
                self.add(
                    g,
                    &format!("area-{area:?}-{topic:?}"),
                    Target::Area(area, topic),
                    label,
                    &format!("{} · Inspect readings and related checks", area.label()),
                    aliases,
                );
            }
        }
    }

    fn activity(&mut self) {
        let g = Group::Activity;
        self.add(
            g,
            "monitor",
            Target::Page(Page::Monitor),
            "Live Monitor",
            "See real-time resource use",
            "live graphs|activity|performance monitor|pause|refresh",
        );
        self.add(
            g,
            "processes",
            Target::Page(Page::Processes),
            "Processes",
            "Find running apps and see resource use",
            "open processes|go to processes|task manager|process manager|running programs|running applications|running apps|process list|pid",
        );
        self.add(
            g,
            "slowdown",
            Target::Recorder(Recorder::Performance),
            "Record a slowdown",
            "Live Monitor · Review the recorder controls",
            "mark slowdown|performance recording|capture lag",
        );
        self.add(
            g,
            "dropout",
            Target::Recorder(Recorder::Connection),
            "Record an internet dropout",
            "Live Monitor · Review connection recording",
            "dropouts|connection recorder|wifi disconnects|internet drops",
        );
        self.add(
            g,
            "graph-tools",
            Target::Graphs,
            "Graph tools",
            "Live Monitor · Compare activity and inspect peaks",
            "compare graphs|peak|compare activity|single graph|graph settings|overview",
        );
        self.add(
            g,
            "connections",
            Target::Connections,
            "Network connections",
            "Live Monitor · Netstat for TCP and UDP by app and PID",
            "netstat|net stat|live netstat|netstat -ano|live connections|open ports|listening ports|sockets|tcp|udp|tcp connections|udp endpoints|ipv4|ipv6|network activity|network ports|port monitor",
        );
        self.add(
            g,
            "system-details",
            Target::System,
            "System details",
            "Live Monitor · View current system information",
            "uptime|operating system details",
        );
        self.add(
            g,
            "process-filter",
            Target::ProcessFilters,
            "Filter processes",
            "Processes · Filter by owner, state or name",
            "search processes|regular expressions|regex|process owner|tag matches",
        );
        self.add(
            g,
            "process-view",
            Target::ProcessView,
            "Process views and columns",
            "Processes · Tree, I/O, sorting and refresh speed",
            "tree|process tree|io|i/o|columns|refresh rate|sort processes by status|sort by status|status sort",
        );
        self.add(g,"process-actions",Target::ProcessActions,"Manage a process","Processes · Select an app to review actions","inspect process|end task|close app|force end|resume|suspend|priority|affinity|admin mode|administrator mode|stop app|end process|close program|command line|environment|process controls|manage process tree");
        for metric in telemetry::METRICS {
            let name = telemetry::name(metric);
            self.add(
                g,
                &format!("graph-{metric:?}"),
                Target::Graph(metric),
                &format!("{name} graph"),
                "Live Monitor · Explore the latest readings",
                &format!("{name}|live {name}|{name} usage"),
            );
        }
    }

    fn review(&mut self) {
        let g = Group::Review;
        self.add(
            g,
            "scan-details",
            Target::ScanDetails,
            "Scan details",
            "PC health · Open the latest scan options and results",
            "summary|latest scan",
        );
        self.add(
            g,
            "results",
            Target::Results,
            "All checks",
            "PC health · Browse collected results and exact values",
            "view results|raw output|json|results|check results|source data",
        );
        self.add(
            g,
            "history",
            Target::Page(Page::History),
            "History",
            "Browse saved scans and comparisons",
            "saved scans|labels|search history",
        );
        self.add(g,"share",Target::Share,"Share or save","Save, copy, email or share a report","share results|save report pdf|save pdf|pdf|send email|export|export report|save report|copy report|clipboard|email|email report|support package|save support package|forum|share to windowsforum|html|txt");
        self.add(
            g,
            "explanation",
            Target::Explanation,
            "Explain findings",
            "PC health · Read the explanation or review an AI question",
            "explain simply|investigate|review ai question",
        );
        self.add(
            g,
            "ai-report",
            Target::AiReport,
            "AI scan report",
            "Ask AI · Review, generate or copy a report",
            "create report|generate report|ai report|scan report|report generation|copy ai report",
        );
        self.add(
            g,
            "ai",
            Target::Page(Page::Ai),
            "Ask AI",
            "Open the assistant and choose a conversation",
            "chat|ai assistant|new conversation|model",
        );
        self.add(g,"assessment",Target::Assessment,"Assessment details","PC health · See the evidence and next steps","evidence|advanced|what we checked|scan comparison|review recovery steps|recheck results");
        self.add(
            g,
            "coverage",
            Target::Coverage,
            "Skipped checks",
            "PC health · See why a reading is missing",
            "coverage|failed checks|admin access|skipped|incomplete checks",
        );
        self.add(
            g,
            "timeline",
            Target::Timeline,
            "Reliability timeline",
            "Review recent events and incidents",
            "timeline|find events|reliability history|event time",
        );
        self.add(
            g,
            "sessions",
            Target::Sessions,
            "Sessions and notes",
            "Review rechecks and resume troubleshooting",
            "session notes|resume case|write note|recovery",
        );
        self.add(
            g,
            "history-tools",
            Target::HistoryTools,
            "History tools",
            "History · Verify stored scans or review trends",
            "trends|verify saved scans|clear history|failure trends|history verification",
        );
        self.add(g,"session-options",Target::SessionOptions,"Session options","History · Select a saved scan to manage it","tags|rename scan|delete scan|compare scans|compare with previous|known good|baseline|reference");
    }

    fn settings(&mut self) {
        use SettingsSection::{
            AiAssistant, Automation, Display, General, Providers, QuickScanTasks, Scans,
        };
        let g = Group::Settings;
        for (section, key, label, hint, aliases) in [
            (
                General,
                "settings",
                "Settings",
                "General app preferences and notifications",
                "open settings|general|preferences|tray|appearance|theme|dark mode|light mode|light theme|dark theme",
            ),
            (
                Scans,
                "scans",
                "Scans & privacy",
                "Saving, startup and network tests",
                "privacy|save history|retention|startup scan|connectivity tests|network tests|auto save",
            ),
            (
                Display,
                "display",
                "Display and graphs",
                "Adjust the layout and graph preferences",
                "display|compact|reduce motion|exact values|text size|favorite graph",
            ),
            (
                AiAssistant,
                "assistant-settings",
                "Assistant settings",
                "Enable AI and review cloud access",
                "ai settings|cloud consent|clear cache|fallback|web search|usage",
            ),
            (
                Automation,
                "automation",
                "Automation",
                "Manage optional automatic safe fixes",
                "automatic fixes|safe fix settings|auto fix",
            ),
            (
                QuickScanTasks,
                "quick-tasks",
                "Quick Scan tasks",
                "Choose the default checks for a quick scan",
                "choose quick scan tasks|default checks",
            ),
            (
                Providers,
                "providers",
                "AI providers",
                "Configure a provider, model or account",
                "configure providers|api key|provider settings|sign in|local ai",
            ),
        ] {
            self.add(g, key, Target::Settings(section), label, hint, aliases);
        }
        self.add(
            g,
            "toggle-pane",
            Target::Sidebar,
            "Sidebar labels",
            "Focus the button that shows or hides navigation labels",
            "navigation rail|sidebar|expand sidebar|collapse sidebar|toggle pane",
        );
        self.add(
            g,
            "shortcut-help",
            Target::Shortcuts,
            "Keyboard shortcuts",
            "See keyboard controls for every page",
            "hotkeys|shortcut list|help",
        );
        self.add(
            g,
            "about",
            Target::About,
            "About WFDiag",
            "See the installed version and update information",
            "about|version|check for updates|about windowsforum diagnostics",
        );
    }

    fn providers(&mut self) {
        use crate::domain::providers::{PROVIDER_SETUP_LABELS, PROVIDER_SETUP_PROVIDERS};
        use wfdiag_native_ai_provider::AIProvider;
        for (provider, label) in PROVIDER_SETUP_PROVIDERS
            .into_iter()
            .zip(PROVIDER_SETUP_LABELS)
        {
            let extra = match provider {
                AIProvider::ChatGPT => {
                    "chatgpt account|chatgpt usage|manage usage|continue with chatgpt"
                }
                AIProvider::CustomOpenAI => "custom endpoint|custom openai|compatibility",
                AIProvider::CodexCli => "codex|codex cli",
                AIProvider::ClaudeCode => "claude code|claude cli",
                AIProvider::PhiSilica => "windows ai|on device ai",
                AIProvider::Anthropic => "claude|anthropic",
                _ => "",
            };
            self.add(
                Group::Settings,
                &format!("provider-{provider}"),
                Target::Provider(provider),
                label,
                "Assistant settings · View provider setup",
                &format!("{provider}|{provider} setup|set up {provider}|{extra}"),
            );
        }
    }
}
