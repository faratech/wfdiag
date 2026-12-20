use super::*;
use crate::domain::{dashboard, telemetry};
use std::collections::HashSet;
use wfdiag_native_issues::guidance::GUIDES;

fn directory() -> Directory {
    let actions = wfdiag_native_remediation::remediation::remediations()
        .iter()
        .map(wfdiag_native_remediation::remediation::RemediationSpec::summary)
        .collect::<Vec<_>>();
    Directory::new(
        &wfdiag_native_diagnostics::catalog::get_all_tasks(),
        &actions,
    )
}

fn ready() -> Availability {
    Availability {
        results: true,
        assessed: true,
        has_case: true,
        share: true,
        assistant: true,
        ..Availability::default()
    }
}

#[test]
fn all_catalog_destinations_are_searchable_and_browsable_without_typing() {
    let directory = directory();
    let mut browser = Browser::default();
    let mut reachable = HashSet::new();
    let root = browser.rows(&directory, ready());
    assert_eq!(root.len(), 6);
    for group in Group::ALL {
        let rows = browser.rows(&directory, ready());
        assert_eq!(browser.select(&Choice::Group(group), &rows), None);
        loop {
            let visible = browser.rows(&directory, ready());
            assert_eq!(visible.iter().filter(|r| r.expanded).count(), 1);
            for item in visible
                .iter()
                .filter(|row| matches!(row.choice, Choice::Open(_)))
            {
                assert_eq!(item.group, Some(group));
                reachable.insert(item.key.clone());
            }
            if !visible.iter().any(|r| r.choice == Choice::More) {
                break;
            }
            let prior = visible.len();
            browser.select(&Choice::More, &visible);
            let next = browser.rows(&directory, ready());
            assert!(next.len() > prior || !next.iter().any(|r| r.choice == Choice::More));
        }
    }
    let mut keys = HashSet::new();
    for entry in &directory.entries {
        assert!(keys.insert(entry.key.as_str()), "duplicate {}", entry.key);
        assert!(!entry.label.is_empty() && !entry.hint.is_empty());
        assert!(
            entry.target == Target::Progress || reachable.contains(&entry.key),
            "missing {:?}",
            entry.target
        );
        browser.search(&entry.label);
        let rows = browser.rows(&directory, ready());
        assert!(
            rows.iter()
                .any(|r| r.choice == Choice::Open(entry.target.clone())),
            "{}",
            entry.label
        );
        if entry.target != Target::Progress {
            assert_eq!(
                browser.select(&Choice::Open(entry.target.clone()), &rows),
                Some(entry.target.clone())
            );
        }
    }
    let count = |filter: fn(&Target) -> bool| {
        directory
            .entries
            .iter()
            .filter(|e| filter(&e.target))
            .count()
    };
    assert_eq!(count(|t| matches!(t, Target::Check(_))), 53);
    assert_eq!(count(|t| matches!(t, Target::Utility(_))), 11);
    assert_eq!(count(|t| matches!(t, Target::Guide(_))), GUIDES.len());
    assert_eq!(count(|t| matches!(t, Target::Settings(_))), 7);
    assert_eq!(count(|t| matches!(t, Target::Page(_))), Page::ALL.len());
    assert_eq!(
        count(|t| matches!(t, Target::Graph(_))),
        telemetry::METRICS.len()
    );
    for area in dashboard::AREAS {
        for topic in std::iter::once(Topic::Overview)
            .chain(Topic::options(area).iter().map(|(topic, _)| *topic))
        {
            assert!(
                directory
                    .entries
                    .iter()
                    .any(|e| e.target == Target::Area(area, topic))
            );
        }
    }
}

#[test]
fn everyday_words_lead_to_the_right_place_before_technical_matches() {
    let index = directory();
    let mut browser = Browser::default();
    for (query, expected) in [
        ("disk space", Target::Area(Area::Storage, Topic::Overview)),
        ("battery health", Target::Area(Area::Hardware, Topic::Power)),
        ("task manager", Target::Page(Page::Processes)),
        ("my PC is slow", Target::Guide(Symptom::Slow)),
        ("  Wi-Fi keeps dropping  ", Target::Guide(Symptom::Internet)),
        ("blue screen", Target::Guide(Symptom::Crash)),
        ("CPU", Target::Graph(Metric::Cpu)),
        (
            "startup apps",
            Target::Area(Area::Performance, Topic::Startup),
        ),
        ("Process tree", Target::ProcessView),
        ("support package", Target::Share),
        (
            "cloud consent",
            Target::Settings(SettingsSection::AiAssistant),
        ),
        (
            "  display   and graphs",
            Target::Settings(SettingsSection::Display),
        ),
        ("Run Full Scan", Target::Full),
        ("logical_disk", Target::Check("logical_disk".into())),
        ("record a slowdown", Target::Recorder(Recorder::Performance)),
        ("end task", Target::ProcessActions),
        ("status sort", Target::ProcessView),
    ] {
        browser.search(query);
        let rows = browser.rows(&index, ready());
        assert_eq!(
            rows.first().map(|row| &row.choice),
            Some(&Choice::Open(expected)),
            "{query}"
        );
    }
    browser.search("🪟");
    assert_eq!(browser.rows(&index, ready()), []);
    browser.search(&"🌐".repeat(300));
    assert_eq!(browser.query().chars().count(), 160);
}

#[test]
fn keyboard_navigation_never_discards_a_match_or_activates_an_old_row() {
    let index = directory();
    let mut browser = Browser::default();
    browser.search("check");
    let mut rows = browser.rows(&index, ready());
    assert_eq!(rows.len(), 9);
    let old = rows[0].choice.clone();
    for _ in 0..20 {
        browser.step(true, &rows);
    }
    assert_eq!(rows[browser.active(&rows)].choice, Choice::More);
    assert!(browser.select(&Choice::More, &rows).is_none());
    rows = browser.rows(&index, ready());
    assert!(rows.len() > 14);
    assert_eq!(browser.active(&rows), 8);
    while rows.iter().any(|r| r.choice == Choice::More) {
        browser.select(&Choice::More, &rows);
        rows = browser.rows(&index, ready());
    }
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row.choice, Choice::Open(Target::Check(_))))
            .count(),
        53
    );
    browser.search("battery health");
    let rows = browser.rows(&index, ready());
    assert!(browser.select(&old, &rows).is_none());
    assert_eq!(browser.active(&rows), 0);
    browser.step(false, &rows);
    assert_eq!(browser.active(&rows), 0);
    browser.search("");
    assert_eq!(browser.rows(&index, ready()).len(), 6);
}

#[test]
fn selection_rechecks_current_state_and_explains_missing_prerequisites() {
    let index = directory();
    let mut browser = Browser::default();
    let blank = Availability::default();
    let busy = Availability {
        scanning: true,
        ..ready()
    };
    for (search, target, state) in [
        ("Ask AI", Target::Page(Page::Ai), blank),
        ("All checks", Target::Results, blank),
        ("Share or save", Target::Share, blank),
        ("Quick scan", Target::Quick, busy),
        (
            "Storage",
            Target::Area(Area::Storage, Topic::Overview),
            busy,
        ),
        (
            "Explain findings",
            Target::Explanation,
            Availability {
                assessed: false,
                ..ready()
            },
        ),
        (
            "Record a slowdown",
            Target::Recorder(Recorder::Performance),
            Availability {
                recording: Some(Recorder::Connection),
                ..ready()
            },
        ),
    ] {
        browser.search(search);
        let pick = Choice::Open(target);
        let rows = browser.rows(&index, state);
        assert_eq!(rows[0].choice, pick);
        assert!(!rows[0].enabled && !rows[0].hint.is_empty());
        assert!(browser.select(&pick, &rows).is_none());
        assert!(
            browser
                .select(&pick, &browser.rows(&index, ready()))
                .is_some()
        );
    }
    browser.search("stop scan");
    assert_eq!(
        browser.select(&Choice::Open(Target::Progress), &browser.rows(&index, busy)),
        Some(Target::Progress)
    );
}

#[test]
fn abbreviations_and_old_command_names_still_find_their_destinations() {
    let index = directory();
    let mut browser = Browser::default();
    browser.search("ops");
    let rows = browser.rows(&index, ready());
    for key in ["processes", "settings"] {
        assert!(rows.iter().any(|r| r.key == key), "{key}: {rows:?}");
    }
    for (query, expected) in [
        ("Export Report", Target::Share),
        ("Open Settings", Target::Settings(SettingsSection::General)),
        (
            "Inspect storage",
            Target::Area(Area::Storage, Topic::Overview),
        ),
        ("Toggle pane", Target::Sidebar),
        ("Run: Logical Disks", Target::Check("logical_disk".into())),
        (
            "View Result: Logical Disks",
            Target::Check("logical_disk".into()),
        ),
        ("Sort Processes by Status", Target::ProcessView),
        ("keyboard shortcuts", Target::Shortcuts),
    ] {
        browser.search(query);
        let matches = browser.rows(&index, ready());
        assert_eq!(
            matches.first().map(|r| &r.choice),
            Some(&Choice::Open(expected)),
            "{query}"
        );
    }
    browser.search("Sidebar");
    let narrow = Availability {
        compact_sidebar: true,
        ..ready()
    };
    let rows = browser.rows(&index, narrow);
    assert!(!rows[0].enabled && rows[0].hint.contains("Widen"));
}

#[test]
fn the_initial_keyboard_sequence_opens_a_group_then_its_first_tool() {
    let catalog = directory();
    let mut browser = Browser::default();
    let rows = browser.rows(&catalog, ready());
    for _ in 0..3 {
        browser.step(true, &rows);
    }
    let action = &rows[browser.active(&rows)].choice;
    assert_eq!(action, &Choice::Group(Group::Activity));
    assert_eq!(browser.select(action, &rows), None);
    let expanded = browser.rows(&catalog, ready());
    browser.step(true, &expanded);
    assert_eq!(
        browser.select(&expanded[browser.active(&expanded)].choice, &expanded),
        Some(Target::Page(Page::Monitor))
    );
    browser.search("toolbar of completely nonexistent things");
    assert!(
        browser
            .select(action, &browser.rows(&catalog, ready()))
            .is_none()
    );
}

#[test]
fn tool_list_scrolling_and_text_scaling_keeps_the_active_row_visible() {
    for (width, height) in [(640., 440.), (800., 580.), (1440., 900.)] {
        for scale in [1., 1.25, 1.5, 2., 2.25] {
            let layout = ListLayout::fit(width, height, scale);
            assert!(layout.width <= width - 48. && layout.width <= 500.);
            assert!(layout.viewport + 74. * scale < height);
            for index in 0..145_u16 {
                for expanded in [false, true] {
                    let top = layout.offset(usize::from(index), expanded);
                    let row = f64::from(index) * layout.pitch;
                    assert!(
                        top <= row && row + layout.pitch <= top + layout.viewport + 0.01,
                        "{index}: {top} at {layout:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn all_controls_are_lookups_only_including_long_searches_and_live_scan_state() {
    let catalog = directory();
    let mut browser = Browser::default();
    for (needle, action) in [
        ("quick scan", Target::Quick),
        ("stop scan", Target::Progress),
        ("netstat", Target::Connections),
        ("netstat -ano", Target::Connections),
        ("live netstat", Target::Connections),
        ("listening ports", Target::Connections),
        ("udp", Target::Connections),
        ("Clear History", Target::HistoryTools),
        ("Delete scan", Target::SessionOptions),
        ("Investigate", Target::Explanation),
        ("Share to WindowsForum", Target::Share),
        (
            "Record an internet dropout",
            Target::Recorder(Recorder::Connection),
        ),
        ("Force end", Target::ProcessActions),
        (
            "Automatic fixes",
            Target::Settings(SettingsSection::Automation),
        ),
    ] {
        browser.search(needle);
        let state = Availability {
            scanning: action == Target::Progress,
            ..ready()
        };
        let rows = browser.rows(&catalog, state);
        assert_eq!(
            browser.select(&rows[0].choice, &rows),
            Some(action),
            "{needle}"
        );
    }
}

#[test]
fn one_reveal_exposes_the_whole_group_and_scan_progress_cannot_shift_selection() {
    let catalog = directory();
    let mut browser = Browser::default();
    let scanning = Availability {
        scanning: true,
        ..ready()
    };
    let rows = browser.rows(&catalog, scanning);
    browser.select(&Choice::Group(Group::Check), &rows);
    let rows = browser.rows(&catalog, scanning);
    browser.select(&Choice::More, &rows);
    let open = browser.rows(&catalog, scanning);
    let last = open
        .iter()
        .rposition(|row| matches!(row.choice, Choice::Open(Target::Check(_))))
        .unwrap();
    assert!(!open.iter().any(|row| row.choice == Choice::More));
    assert_eq!(
        open.iter()
            .filter(|r| matches!(r.choice, Choice::Open(Target::Check(_))))
            .count(),
        53
    );
    browser.point(last, &open);
    let complete = browser.rows(&catalog, ready());
    assert_eq!(complete[browser.active(&complete)].key, open[last].key);
    assert!(!open[last].enabled);
    assert!(complete[browser.active(&complete)].enabled);
    browser.select(&Choice::Group(Group::Fix), &complete);
    let next = browser.rows(&catalog, ready());
    assert!(
        !next
            .iter()
            .any(|r| matches!(r.choice, Choice::Open(Target::Check(_))))
    );
    assert!(next.iter().any(|r| r.key == "maintenance"));
}

#[test]
fn a_long_list_is_held_only_for_the_current_search() {
    let index = directory();
    let mut browser = Browser::default();
    browser.search("check");
    let hits = browser.rows(&index, ready());
    assert_eq!(hits.len(), 9);
    browser.select(&Choice::More, &hits);
    assert!(browser.rows(&index, ready()).len() > 53);
    browser.search("check");
    assert_eq!(browser.rows(&index, ready()), hits);
    let available = index.entries.iter().map(|e| &e.target).collect::<Vec<_>>();
    for target in &available {
        assert_eq!(
            available.iter().filter(|v| *v == target).count(),
            1,
            "duplicate {target:?}"
        );
    }
}

#[test]
fn every_title_is_unambiguous_and_every_setup_page_is_indexed() {
    use crate::domain::providers::PROVIDER_SETUP_PROVIDERS;
    let index = directory();
    let mut browser = Browser::default();
    for entry in &index.entries {
        browser.search(&entry.label);
        let rows = browser.rows(&index, ready());
        assert_eq!(rows[0].key, entry.key, "ambiguous title {}", entry.label);
    }
    for provider in PROVIDER_SETUP_PROVIDERS {
        browser.search(&provider.to_string());
        let rows = browser.rows(&index, ready());
        assert_eq!(
            rows[0].choice,
            Choice::Open(Target::Provider(provider)),
            "{provider}"
        );
    }
}

#[test]
fn natural_questions_route_to_the_right_kind_of_tool() {
    use wfdiag_native_ai_provider::AIProvider;
    let index = directory();
    let mut browser = Browser::default();
    for (query, target) in [
        (
            "hard drive health",
            Target::Area(Area::Storage, Topic::Overview),
        ),
        (
            "how much free space do I have?",
            Target::Area(Area::Storage, Topic::Overview),
        ),
        ("low disk space", Target::Guide(Symptom::Space)),
        ("disk cleanup", Target::Maintenance),
        (
            "Windows Update",
            Target::Area(Area::Updates, Topic::Overview),
        ),
        ("Windows Update failed", Target::Guide(Symptom::Update)),
        ("go to Live Monitor", Target::Page(Page::Monitor)),
        ("show history", Target::Page(Page::History)),
        ("running programs", Target::Page(Page::Processes)),
        ("stop an app", Target::ProcessActions),
        ("change priority", Target::ProcessActions),
        (
            "Switch to Light Theme",
            Target::Settings(SettingsSection::General),
        ),
        ("share my results", Target::Share),
        ("send by email", Target::Share),
        ("Generate Support Package", Target::Share),
        (
            "Open Device Manager",
            Target::Area(Area::Hardware, Topic::Devices),
        ),
        ("ChatGPT usage", Target::Provider(AIProvider::ChatGPT)),
        ("Ollama setup", Target::Provider(AIProvider::Ollama)),
    ] {
        browser.search(query);
        let rows = browser.rows(&index, ready());
        assert_eq!(
            rows.first().map(|r| &r.choice),
            Some(&Choice::Open(target)),
            "{query}"
        );
    }
}

#[test]
fn strong_results_do_not_compete_with_partial_symptoms_or_scattered_letters() {
    let directory = directory();
    let mut browser = Browser::default();
    for (words, unrelated) in [
        ("change priority", "network_path"),
        ("chatgpt usage", "My PC is slow"),
        ("low disk space", "Games or graphics"),
        ("my PC is slow", "Slow startup"),
        ("smart", "Restart Requirements"),
    ] {
        browser.search(words);
        let rows = browser.rows(&directory, ready());
        let matches = |r: &Row| r.label == unrelated || r.key == format!("check-{unrelated}");
        assert!(!rows.iter().any(matches), "{words}");
        assert_eq!(rows.last().unwrap().choice, Choice::More);
        browser.select(&Choice::More, &rows);
        let all = browser.rows(&directory, ready());
        assert!(all.iter().any(matches), "{words}");
        assert_eq!(rows[0].choice, all[0].choice);
    }
}
