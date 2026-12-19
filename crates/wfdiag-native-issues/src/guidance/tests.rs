use super::*;
use crate::{TaskResult, Timestamp, issue_catalog::test_support::ctx};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn evidence(values: &[(&str, Value)]) -> HashMap<String, TaskResult> {
    values
        .iter()
        .map(|(k, v)| {
            (
                (*k).to_string(),
                TaskResult {
                    success: true,
                    output: v.to_string(),
                    error: None,
                    duration_ms: 1,
                },
            )
        })
        .collect()
}

fn example() -> Case {
    let results = evidence(&[(
        "logical_disk",
        json!([{"Name":"C:","FreeSpace":"5000","Size":"100000"}]),
    )]);
    let ctx = ctx(&results);
    Case::new(
        "example".into(),
        ctx.now,
        Some(Symptom::Space),
        &crate::detect_all_with(&ctx, &|_| None),
        Insights::collect(&ctx),
    )
}

#[test]
fn areas_are_exhaustive_and_partial_runs_are_never_all_clear() {
    let case = example();
    let stats = health(&case.rules);
    assert_eq!(stats.len(), 7);
    assert!(stats.iter().all(|s| s.total > 0));
    assert_eq!(
        stats.iter().map(|s| s.total).sum::<usize>(),
        crate::catalog().len()
    );
    assert!(
        stats
            .iter()
            .any(|s| s.area == Area::Storage && s.found == 1 && s.checked < s.total)
    );
    assert!(
        stats
            .iter()
            .filter(|s| s.checked == 0)
            .all(|s| s.message() == "Not assessed")
    );
    assert_eq!(
        GUIDES
            .iter()
            .map(|g| g.symptom)
            .collect::<HashSet<_>>()
            .len(),
        12
    );
    let shipping_tasks = crate::diagnostics::get_all_tasks();
    for guide in GUIDES {
        for id in guide.symptom.tasks() {
            assert!(
                shipping_tasks.iter().any(|task| task.id == id),
                "{id} is not a diagnostic"
            );
        }
        assert_eq!(guide.symptom.guide().label, guide.label);
        let tasks = guide.symptom.tasks();
        assert_eq!(tasks.iter().collect::<HashSet<_>>().len(), tasks.len());
        assert_ne!(guide.next, "");
    }
}

#[test]
fn rechecks_need_coverage_and_keep_the_previous_attempt() {
    let mut case = example();
    let step = Attempt {
        boot: None,
        boot_started: None,
        at: case.at,
        issue_id: Some("low_disk_space".into()),
        action_id: "clear_temp_files".into(),
        outcome: Outcome::ToolOpened,
    };
    case.log(step.clone());
    case.reconcile(&["os_info".into()]);
    assert_eq!(case.attempts[0].outcome, Outcome::ToolOpened);
    let tasks = case.pending_tasks();
    case.reconcile(&tasks);
    assert_eq!(case.attempts[0].outcome, Outcome::StillDetected);
    case.log(step);
    let status = |case: &mut Case, value| {
        case.rules
            .iter_mut()
            .find(|r| r.id == "low_disk_space")
            .unwrap()
            .status = value;
    };
    let old = case.clone();
    status(&mut case, IssueStatus::Unknown);
    case.reconcile(&tasks);
    assert_eq!(case.attempts[1].outcome, Outcome::Unverified);
    assert_eq!(comparison(&old, &case).len(), 0);
    status(&mut case, IssueStatus::Ok);
    case.reconcile(&tasks);
    assert_eq!(case.attempts[0].outcome, Outcome::StillDetected);
    assert_eq!(case.attempts[1].outcome, Outcome::Cleared);
    assert_eq!(case.pending_tasks().len(), 0);
    assert_eq!(comparison(&old, &case)[0].kind, ChangeKind::Resolved);
    assert_eq!(comparison(&case, &old)[0].kind, ChangeKind::New);
    case.note = "SECRET_local_name".into();
    assert!(!case.investigation(true).contains("SECRET"));
    assert!(case.investigation(false).contains("Still detected"));
}

#[test]
fn update_matching_requires_same_identity_and_later_time() {
    let failed = json!({"update_guid":"aaa","update_title":"Same display name","time_secs":100,"error_code":"0x80070422"});
    let mut report = json!({"window_days":30,"successes_after_last_failure":3,"failures":[failed],"successes":[
        {"update_guid":"bbb","update_title":"Same display name","time_secs":120},
        {"update_guid":"aaa","time_secs":100},
        {"update_guid":"aaa","time_secs":80}
    ]});
    let result = evidence(&[("windows_update_events", report.clone())]);
    assert!(crate::issue_detector::detect_windows_update_failing(&ctx(&result)).is_some());
    let insights = Insights::collect(&ctx(&result));
    assert_eq!(insights.codes, ["0x80070422"]);
    report["successes"][0]["update_guid"] = json!("AAA");
    let result = evidence(&[("windows_update_events", report)]);
    assert!(crate::issue_detector::detect_windows_update_failing(&ctx(&result)).is_none());
    assert_eq!(Insights::collect(&ctx(&result)).codes.len(), 0);
}

#[test]
fn a_clock_set_forward_is_not_a_restart_while_the_boot_record_is_unchanged() {
    let stamp = Timestamp::from_secs;
    let attempt = |boot_started| Attempt {
        at: stamp(1_000),
        boot: Some(stamp(900)),
        boot_started,
        action_id: "restart_system".into(),
        issue_id: Some("pending_reboot".into()),
        outcome: Outcome::RestartNeeded,
    };
    let seen = |reported: i64, started: Option<i64>| Boot {
        reported: Some(stamp(reported)),
        started: started.map(stamp),
    };
    // The clock jumped two hours. Windows now reports the same boot as
    // starting at 8100, which is after the attempt.
    let marked = attempt(Some(stamp(901)));
    assert!(!marked.restarted(seen(8_100, Some(901))));
    // A real restart writes a new record.
    assert!(marked.restarted(seen(8_100, Some(8_101))));
    // Without both records the earlier rule stands, in either direction.
    assert!(marked.restarted(seen(8_100, None)));
    assert!(attempt(None).restarted(seen(8_100, Some(901))));
    assert!(attempt(None).restarted(Some(stamp(8_100))));
    // The record alone never proves a restart.
    assert!(!marked.restarted(seen(950, Some(8_101))));
    assert!(!marked.restarted(Boot::default()));
}

#[test]
fn a_postponed_store_package_is_shown_as_postponed_and_never_as_a_failure() {
    let report = json!({"window_days":30,"successes":[],"failures":[
        {"event_id":20,"time_secs":100,"error_code":"0x80073d02","update_title":"9NBLGGH4NNS1-Microsoft.DesktopAppInstaller","update_guid":"{B}"}
    ]});
    let results = evidence(&[("windows_update_events", report)]);
    let insights = Insights::collect(&ctx(&results));
    let updates: Vec<_> = insights
        .events
        .iter()
        .filter(|e| e.source == TimelineSource::Update)
        .map(|e| e.title.as_str())
        .collect();
    assert_eq!(updates, ["App update postponed"]);
    assert!(insights.codes.is_empty(), "not a code worth searching for");
    assert!(insights.details.iter().any(|d| {
        d.title == "Installation events" && d.detail.starts_with("0 successful · 0 failed")
    }));
    assert!(
        !insights
            .details
            .iter()
            .any(|d| d.detail.contains("without a matching later success"))
    );
}

#[test]
fn only_a_matching_success_is_called_a_later_install_of_that_update() {
    let titles = |report: Value| -> Vec<String> {
        let results = evidence(&[("windows_update_events", report)]);
        Insights::collect(&ctx(&results))
            .events
            .iter()
            .filter(|e| e.source == TimelineSource::Update && e.title.starts_with("Update failed"))
            .map(|e| e.title.clone())
            .collect()
    };
    // An older scan: only the aggregate count survives.
    let legacy = titles(
        json!({"window_days":30,"successes_after_last_failure":2,"failures":[
            {"time_secs":100,"update_title":"KB1","error_code":"0x80070002"}
        ]}),
    );
    assert_eq!(legacy, ["Update failed, a later update succeeded"]);
    let matched = titles(json!({"window_days":30,"successes":[
        {"time_secs":200,"update_guid":"{A}","update_title":"KB1"}
    ],"failures":[
        {"time_secs":100,"update_guid":"{A}","update_title":"KB1","error_code":"0x80070002"}
    ]}));
    assert_eq!(matched, ["Update failed, later installed"]);
}

#[test]
fn an_install_dated_today_east_of_utc_stays_on_the_timeline() {
    // 12:00 UTC is already the next calendar day at UTC+12 and beyond.
    let results = evidence(&[(
        "installed_programs",
        json!([
            {"DisplayName":"Installed today","InstallDate":"20260613"},
            {"DisplayName":"Impossible date","InstallDate":"20260615"}
        ]),
    )]);
    let names: Vec<_> = Insights::collect(&ctx(&results))
        .events
        .iter()
        .filter(|e| e.source == TimelineSource::InstallDate)
        .map(|e| e.detail.clone())
        .collect();
    assert!(
        names.iter().any(|d| d.starts_with("Installed today")),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|d| d.starts_with("Impossible date")),
        "{names:?}"
    );
}

#[test]
fn evidence_distinguishes_charge_capacity_measured_delays_and_repeated_crashes() {
    let results = evidence(&[
        (
            "power_status",
            json!([{"BatteryStatus":1,"EstimatedChargeRemaining":42,"EstimatedRunTime":71_582_788}]),
        ),
        (
            "battery_report",
            json!({"battery_summary":{"battery_health_percentage":75.4}}),
        ),
        (
            "boot_performance",
            json!({"boots":[{"time":22,"boot_ms":14500},{"time":17,"boot_ms":18000}],"delays":[{"name":"App","delay_ms":380},{"name":"App","delay_ms":1400}]}),
        ),
        (
            "event_logs",
            json!([{"TimeGenerated":32,"EventCode":1002,"LogFile":"Application","SourceName":"Application Hang","EventData":{"AppName":"Program"}},{"TimeGenerated":42,"EventCode":1002,"LogFile":"Application","SourceName":"Application Hang","EventData":{"AppName":"Program"}}]),
        ),
        (
            "minidump",
            json!({"dumps":[{"created":33,"bugcheck":{"code":"0x000000EF","name":"CRITICAL_PROCESS_DIED","faulting_module":"example.sys"}}]}),
        ),
        ("printer", json!([{"WorkOffline":true}])),
        (
            "media_devices",
            json!([{"Name":"Speaker","ConfigManagerErrorCode":10}]),
        ),
    ]);
    let info = Insights::collect(&ctx(&results));
    let text = info
        .details
        .iter()
        .map(|d| format!("{} {}", d.title, d.detail))
        .collect::<Vec<_>>()
        .join(" ");
    for s in [
        "42% charged",
        "75% of original capacity",
        "Last boot · 14 s",
        "Previous boot took 18 s",
        "1400 ms",
        "2 recorded",
        "Program",
        "example.sys",
        "1 marked offline",
        "1 with a problem code",
    ] {
        assert!(text.contains(s), "{s} missing from {text}");
    }
    assert!(!text.contains("min remaining"));
    let mut case = example();
    case.insights = info;
    let line = timeline(&[&case, &case]);
    assert!(line.windows(2).all(|w| w[0].at >= w[1].at));
    assert_eq!(
        line.iter()
            .filter(|e| e.at == Timestamp::from_secs(33))
            .count(),
        1
    );
}

#[test]
fn copied_dump_uses_the_crash_time_and_future_timestamps_do_not_count() {
    let results = evidence(&[(
        "minidump",
        json!({"dumps":[
            {"created":1_781_251_200,"bugcheck":{"crash_time":"2024-10-02T10:15:00Z","name":"copied"}},
            {"created":9_999_999_999_u64,"bugcheck":{"name":"future"}}
        ]}),
    )]);
    let input = ctx(&results);
    assert!(crate::issue_detector::detect_bsod_recent(&input).is_none());
    let info = Insights::collect(&input);
    assert_eq!(info.events.len(), 1);
    assert_eq!(info.events[0].at.format("%Y-%m-%d"), "2024-10-02");
}

#[test]
fn focused_network_security_battery_and_storage_have_actionable_evidence() {
    let results = evidence(&[
        (
            "network_adapter",
            json!([{"DefaultIPGateway":["10.0.0.1"],"DNSServerSearchOrder":["192.0.2.5"]}]),
        ),
        (
            "network_path",
            json!({"verdict_label":"Internet reachable, DNS failing","probes":{"gateway_ping":"ok","tcp":[["1","ok"]],"dns":"failed"}}),
        ),
        (
            "defender_health",
            json!({"defender":{"AMRunningMode":"Passive","AntivirusSignatureAge":"2","RealTimeProtectionEnabled":false}}),
        ),
        (
            "battery_report",
            json!({"battery_summary":{"battery_health_percentage":65,"batteries":[{"property":"Cycle count","value":"321"}],"battery_capacity_history":[
                {"period":"Earlier","full_charge_capacity":"50,000 mWh","design_capacity":"60,000 mWh"},
                {"period":"Now","full_charge_capacity":"39,000 mWh","design_capacity":"60,000 mWh"}
            ]}}),
        ),
        (
            "disk_usage",
            json!({"consumers":[{"label":"Downloads","bytes":1_400_000_000},{"label":"Do not guess","bytes":10_000_000_000_u64,"truncated":true}]}),
        ),
    ]);
    let details = Insights::collect(&ctx(&results)).details;
    let descriptions = details
        .iter()
        .map(|d| format!("{} {}", d.title, d.detail))
        .collect::<Vec<_>>()
        .join(" ");
    for s in [
        "DNS failed",
        "1 with a gateway",
        "Passive",
        "2 days",
        "321 charge cycles",
        "Earlier",
        "39,000 mWh",
        "Downloads",
    ] {
        assert!(descriptions.contains(s), "{s} missing from {descriptions}");
    }
    assert!(!descriptions.contains("Do not guess") && !descriptions.contains("192.0.2.5"));
}

#[test]
fn recommendations_do_not_repeat_an_unresolved_attempt_or_confuse_network_and_device_checks() {
    let results = evidence(&[(
        "logical_disk",
        json!([{"Name":"C:","FreeSpace":"5000","Size":"100000"}]),
    )]);
    let issues = crate::detect_all_with(&ctx(&results), &|id| {
        wfdiag_remediation_catalog::summary(id)
    });
    let mut case = example();
    let step = case.recommendation(&issues).unwrap();
    assert_eq!(step.issue_id, "low_disk_space");
    case.log(Attempt {
        boot: None,
        boot_started: None,
        at: case.at,
        issue_id: Some(step.issue_id),
        action_id: step.remediation.unwrap().id,
        outcome: Outcome::StillDetected,
    });
    assert!(case.recommendation(&issues).is_none());
    assert!(
        Area::Hardware
            .source_tasks()
            .contains(&"battery_report".to_owned())
    );
    assert!(
        Area::Storage
            .source_tasks()
            .contains(&"disk_fragmentation".to_owned())
    );
    assert!(
        !Area::Hardware
            .source_tasks()
            .contains(&"network_path".to_owned())
    );
    assert!(risk("empty_recycle_bin").contains("permanently"));
    assert!(recovery("clear_temp_files").contains("no in-app undo"));
}

#[test]
fn incomplete_update_logs_never_count_as_a_clean_check() {
    for events in [
        json!({"incomplete":true,"successes_after_last_failure":0,"failures":[],"successes":[]}),
        json!({"successes_after_last_failure":3,"failures":[{"time_secs":11,"error_code":"0x80070422"}]}),
    ] {
        let results = evidence(&[("windows_update_events", events)]);
        let rows = crate::detect_all_with(&ctx(&results), &|_| None);
        assert_eq!(
            rows.iter()
                .find(|r| r.id == "windows_update_failing")
                .unwrap()
                .status,
            IssueStatus::Unknown
        );
    }
}

#[test]
fn a_clean_check_only_verifies_a_restart_after_a_later_observed_boot() {
    let stamp = Timestamp::from_secs;
    let mut case = example();
    let raw = json!({"action_id":"network_reset", "issue_id":"no_internet",
        "outcome":"RestartNeeded", "at": stamp(400)});
    let legacy: Attempt = serde_json::from_value(raw).unwrap();
    case.log(legacy);
    let rule = |case: &mut Case, status| {
        case.rules
            .iter_mut()
            .find(|r| r.id == "no_internet")
            .unwrap()
            .status = status;
    };
    rule(&mut case, IssueStatus::Ok);
    let tasks = case.pending_tasks();
    assert_eq!(tasks, ["network_path"]);
    case.reconcile_on_boot(&tasks, Some(stamp(500)));
    assert_eq!(case.attempts[0].outcome, Outcome::RestartUnverified);
    assert_eq!(case.restart_tasks(Some(stamp(500))), Vec::<String>::new());
    case.attempts[0].boot = Some(stamp(100));
    for boot in [None, Some(stamp(100)), Some(stamp(50)), Some(stamp(400))] {
        case.reconcile_on_boot(&tasks, boot);
        assert!(matches!(
            case.attempts[0].outcome,
            Outcome::RestartNeeded | Outcome::RestartUnverified
        ));
        assert_eq!(case.restart_tasks(boot), Vec::<String>::new());
    }
    let new_boot = Some(stamp(500));
    case.reconcile_on_boot(&["os_info".into()], new_boot);
    assert_eq!(case.restart_tasks(new_boot), tasks);
    rule(&mut case, IssueStatus::Unknown);
    case.reconcile_on_boot(&tasks, new_boot);
    assert_eq!(case.attempts[0].outcome, Outcome::Unverified);
    rule(&mut case, IssueStatus::Detected);
    case.reconcile_on_boot(&tasks, new_boot);
    assert_eq!(case.attempts[0].outcome, Outcome::StillDetected);
    rule(&mut case, IssueStatus::Ok);
    case.reconcile_on_boot(&tasks, new_boot);
    assert_eq!(case.attempts[0].outcome, Outcome::Cleared);
}

#[test]
fn trends_use_independent_measurements_and_never_combine_different_design_capacities() {
    let mut first = example();
    first.at = Timestamp::from_secs(1_700_000_000);
    first.insights.boots = (1..=6)
        .map(|i| (Timestamp::from_secs(i), if i < 4 { 20_000 } else { 45_000 }))
        .collect();
    first.insights.battery = Some(BatteryReading {
        percent: 92,
        design_mwh: Some(50000),
    });
    first.recording = Some(RecordingNote {
        at: first.at,
        marks: vec![],
        summary: String::new(),
        nearby: vec![],
        app_leads: vec![],
        windows: vec![],
        pressure: Some(PressureRecord {
            observed: [10, 10, 10, 0],
            longest: [6, 1, 0, 0],
        }),
    });
    let mut second = first.clone();
    second.at.secs += 86_400;
    second.insights.battery.as_mut().unwrap().percent = 88;
    let mut third = second.clone();
    third.at.secs += 86_400;
    third.insights.battery.as_mut().unwrap().percent = 84;
    let rows = trends(&[&third, &second, &first]);
    assert!(
        rows[0].attention && rows[0].detail.contains("20.0 s") && rows[0].detail.contains("45.0 s")
    );
    assert!(rows[1].attention && rows[1].detail.contains("3 daily"));
    assert!(!rows[2].attention && rows[2].detail.contains("two different"));
    third.recording.as_mut().unwrap().at = third.at;
    third.insights.battery.as_mut().unwrap().design_mwh = Some(30000);
    for c in [&mut first, &mut second, &mut third] {
        c.insights.boots.truncate(1);
    }
    let rows = trends(&[&first, &second, &third]);
    assert!(!rows[0].attention && rows[0].detail.contains("separate boots"));
    assert!(!rows[1].attention && rows[1].detail.contains("same design"));
    assert!(rows[2].attention && rows[2].detail.contains("CPU · 2 of 2"));
    assert!(!rows[2].detail.contains("GPU"));
}

#[test]
fn evidence_labels_separate_conditions_from_explanations_and_incomplete_sources() {
    use crate::overview::{CheckGap, ScanOverview};
    let results = evidence(&[
        (
            "logical_disk",
            json!([{"Name":"C:","Size":100_000,"FreeSpace":2500}]),
        ),
        (
            "performance",
            json!({"cpu_performance":{"LoadPercentage":98}}),
        ),
    ]);
    let context = ctx(&results);
    let issues = crate::detect_all_with(&context, &|_| None);
    let case = Case::new(
        "observed".into(),
        context.now,
        None,
        &issues,
        Insights::collect(&context),
    );
    let overview = ScanOverview::new(&issues, 2, 0, |source| match source {
        "network_path" => CheckGap::ConnectivityOff,
        "dism_health" => CheckGap::Administrator,
        "performance" => CheckGap::Inconclusive,
        _ => CheckGap::NotRun,
    });
    let rows = case.conclusions(&overview);
    let lookup = |id: &str| rows.iter().find(|r| r.issue_id == id).unwrap();
    assert!(lookup("low_disk_space").critical);
    assert_eq!(lookup("low_disk_space").confidence, Confidence::Observed);
    assert_eq!(lookup("high_cpu_usage").confidence, Confidence::Possible);
    assert!(
        lookup("high_cpu_usage")
            .reason
            .contains("Record a slowdown")
    );
    assert_eq!(lookup("no_internet").confidence, Confidence::Missing);
    assert!(lookup("no_internet").reason.contains("permission"));
    assert!(
        case.local_explanation(false)
            .contains("Possible contributor")
    );
    assert!(!case.investigation(false).contains("C:"));
}

#[test]
fn comparisons_count_the_same_measurements_as_the_displayed_changes() {
    let mut old = example();
    let set = |case: &mut Case, id: &str, status| {
        case.rules.iter_mut().find(|r| r.id == id).unwrap().status = status;
    };
    set(&mut old, "temp_files", IssueStatus::Ok);
    set(&mut old, "high_cpu_usage", IssueStatus::Ok);
    let mut new = old.clone();
    set(&mut new, "low_disk_space", IssueStatus::Ok);
    set(&mut new, "temp_files", IssueStatus::Detected);
    // An unrelated finding should stay out of this storage comparison.
    set(&mut new, "high_cpu_usage", IssueStatus::Detected);
    new.insights.observations[0].value = "71 KB".into();
    let changes = comparison(&old, &new);
    assert_eq!(new.shared_readings(&old), 3);
    assert_eq!(changes.len(), 3);
    assert!(
        changes
            .iter()
            .any(|c| c.rule.as_deref() == Some("temp_files"))
    );
    assert!(
        !changes
            .iter()
            .any(|c| c.rule.as_deref() == Some("high_cpu_usage"))
    );

    // A matching label from a different source and the ambient temp count
    // are insufficient to select a comparison by themselves.
    set(&mut new, "low_disk_space", IssueStatus::Unknown);
    new.insights.observations[0].source = "unrelated".into();
    assert_eq!(new.shared_readings(&old), 0);
    assert_eq!(comparison(&old, &new), []);
    assert!(new.reference([&old]).is_none());
}

#[test]
fn connection_only_evidence_is_visible_and_skipped_targets_are_unverified() {
    for (targets, expected) in [
        (
            json!([["a", "ok"], ["b", "failed"]]),
            "1 of 2 internet targets answered",
        ),
        (
            json!([["a", "ok"], ["b", "skipped"]]),
            "1 of 1 internet targets answered",
        ),
        (json!([["a", "skipped"]]), "Internet targets unverified"),
    ] {
        let data = json!({"verdict_label":"Probe result","probes":{"gateway_ping":"skipped","dns":"ok","tcp":targets}});
        let rows = evidence(&[("network_path", data)]);
        let info = Insights::collect(&ctx(&rows));
        let result = info
            .details
            .iter()
            .find(|d| d.title == "Probe result")
            .unwrap();
        assert!(result.detail.contains("Router unverified · DNS responded"));
        assert!(result.detail.contains(expected), "{}", result.detail);
        assert!(
            !info
                .details
                .iter()
                .any(|d| d.title == "Adapter configuration")
        );
    }
    assert!(
        !example()
            .insights
            .details
            .iter()
            .any(|d| d.symptom == Symptom::Internet)
    );
}

#[test]
fn timeline_uses_singular_counts_for_scans_and_saved_rechecks() {
    let mut case = example();
    assert!(
        timeline(&[&case])
            .iter()
            .any(|e| e.detail == "Scan · 1 finding")
    );
    let change = Change {
        rule: Some("low_disk_space".into()),
        kind: ChangeKind::Resolved,
        text: "Low Disk Space".into(),
    };
    for coverage in [None, Some(Coverage::default())] {
        case.rechecks = vec![Recheck {
            observation_starts: vec![],
            attempt_offset: None,
            at: case.at,
            changes: vec![change.clone()],
            coverage,
        }];
        let items = timeline(&[&case]);
        let row = items.iter().find(|item| item.title == "Rechecked").unwrap();
        assert!(row.detail.ends_with(" change"), "{}", row.detail);
    }
}

#[test]
fn dated_feedback_is_scoped_even_when_rechecks_share_a_second_or_roll_off() {
    let mut c = example();
    let at = c.at;
    let mut old = serde_json::to_value(&c).unwrap();
    old.as_object_mut().unwrap().remove("feedback");
    old.as_object_mut().unwrap().remove("recheck_sequence");
    c = serde_json::from_value(old).unwrap();
    assert_eq!(c.feedback, []);
    for _ in 0..12 {
        c.recheck(at, &[], Insights::default(), Coverage::default());
    }
    let last = c.latest_checkpoint().unwrap();
    c.recheck(at, &[], Insights::default(), Coverage::default());
    assert!(!c.rate_recheck(&last, SymptomAnswer::Fixed, at));
    let latest = c.latest_checkpoint().unwrap();
    assert_eq!(latest.sequence, 13);
    let before = c.rechecks.clone();
    for answer in SymptomAnswer::ALL {
        assert!(c.rate_recheck(&latest, answer, at));
    }
    assert_eq!(c.rechecks, before);
    assert_eq!(c.feedback.len(), 6);
    c.symptom_resolved = true;
    assert!(c.rate_recheck(&latest, SymptomAnswer::CameBack, at));
    assert!(!c.symptom_resolved);
    assert!(c.recurrence_advice().is_some());
    assert_eq!(
        serde_json::from_slice::<Case>(&serde_json::to_vec(&c).unwrap()).unwrap(),
        c
    );
}

#[test]
fn wake_summary_preserves_source_duration_gaps_and_calendar_evidence() {
    let collect = |value| Insights::collect(&ctx(&evidence(&[("sleep_history", value)])));
    let reading = json!({"incomplete":false,"pair":{"sleep_at":100,"wake_at":3765,"kind":"sleep","wake_source":"USB keyboard"}});
    let observed = collect(reading.clone());
    assert_eq!(observed.last_wake, Some(Timestamp::from_secs(3765)));
    assert!(
        observed
            .details
            .iter()
            .any(|d| d.detail.contains("1 h 1 min 5 s"))
    );
    assert!(
        observed
            .details
            .iter()
            .any(|d| d.detail.contains("USB keyboard"))
    );
    assert_eq!(observed.events.len(), 2);
    assert!(
        observed
            .events
            .iter()
            .all(|e| e.source == TimelineSource::Power)
    );
    let mut crossed = reading;
    crossed["last_boundary"] = 500.into();
    let unavailable = collect(crossed);
    assert!(unavailable.last_wake.is_none());
    assert!(unavailable.details[0].title.contains("No confirmed"));
    let partial = collect(json!({"incomplete":true,"last_boundary":111,"pair":null}));
    assert!(partial.details[0].detail.contains("incomplete"));
    assert!(partial.details[0].detail.contains("separate from a wake"));
    let unknown =
        collect(json!({"incomplete":false,"pair":{"sleep_at":100,"wake_at":102,"kind":"standby"}}));
    assert!(unknown.details.iter().any(|d| d.detail.contains("Unknown")));
    assert!(
        unknown
            .details
            .iter()
            .any(|d| d.detail.contains("Modern Standby"))
    );
}

#[test]
fn capped_error_logs_cover_only_the_confirmed_portion_of_the_week() {
    let at = Timestamp::from_secs(2_000_000);
    let rows = |name: &'static str, offset: i64, count: i64| {
        (0..count).map(move |i|json!({"LogFile":name,"TimeGenerated":at.secs-offset-i,"SourceName":"Other","EventCode":10}))
    };
    let all: Vec<_> = rows("Application", 10_000, 50)
        .chain(rows("System", 4_000, 50))
        .collect();
    let data = evidence(&[("event_logs", json!(all))]);
    let mut context = ctx(&data);
    context.now = at;
    let case = Case::new(
        "logs".into(),
        at,
        None,
        &crate::detect_all_with(&context, &|_| None),
        Insights::collect(&context),
    );
    let mut browser = IncidentBrowser::default();
    let lookup = |browser: &mut IncidentBrowser, ago: i64| {
        browser.apply(
            IncidentAction::Around(Timestamp::from_secs(at.secs - ago)),
            at,
        );
        browser.project(&[], Some(&case), &[], None, false)
    };
    let gap = lookup(&mut browser, 6_000);
    assert_eq!(
        gap.suggestion,
        IncidentNext::CollectLogs,
        "{}",
        gap.coverage
    );
    let recent = lookup(&mut browser, 2_000);
    assert_eq!(
        recent.suggestion,
        IncidentNext::Record,
        "{}",
        recent.coverage
    );
    // The boundary second may contain more rows than Windows returned.
    let edge = lookup(&mut browser, 4_049 - 900);
    assert_eq!(edge.suggestion, IncidentNext::CollectLogs);
}

/// Rows the collector appends after the error pages: display recoveries
/// (Warning) and application crash reports (Information).
fn supplement(kind: usize, at: i64) -> Value {
    if kind == 0 {
        json!({"LogFile":"System","TimeGenerated":at,"Type":"Warning","SourceName":"Display",
            "EventCode":4101,"Message":"Display event 4101","EventData":{}})
    } else {
        json!({"LogFile":"Application","TimeGenerated":at,"Type":"Information",
            "SourceName":"Windows Error Reporting","EventCode":1001,
            "Message":"EventName=APPCRASH; P1=Editor.exe; P2=3.4.0.0",
            "EventData":{"EventName":"APPCRASH","P1":"Editor.exe","P2":"3.4.0.0"}})
    }
}

#[test]
fn an_unread_supplementary_page_keeps_the_error_rows_and_claims_no_coverage() {
    let at = Timestamp::from_secs(2_000_000);
    let errors = |name: &'static str, offset: i64| {
        (0..50).map(move |i| json!({"LogFile":name,"TimeGenerated":at.secs-offset-i,"Type":"Error","SourceName":"Other","EventCode":10}))
    };
    let full: Vec<_> = errors("Application", 10_000)
        .chain(errors("System", 4_000))
        .collect();
    let read = |rows: &[Value]| {
        let data = evidence(&[("event_logs", json!(rows))]);
        let mut context = ctx(&data);
        context.now = at;
        let found = crate::issue_detector::detect_event_log_errors(&context).map(|d| d.description);
        (found, Insights::collect(&context))
    };
    assert!(read(&full).1.error_log_checked);
    // A supplementary page the collector could not read arrives as one row
    // with no time. The error rows still count, but nothing may be claimed
    // about how far back the log was read.
    let mut unread = full.clone();
    unread.extend((0..3).map(|i| supplement(1, at.secs - 200 - i)));
    unread.push(
        json!({"LogFile":"System","Type":"Information","SourceName":"Display",
        "EventCode":4101,"Incomplete":true,
        "Message":"These events could not be read in time.","EventData":{}}),
    );
    let (count, missing) = read(&unread);
    assert_eq!(
        count.as_deref(),
        Some("Found 100 error(s) in system event logs.")
    );
    assert!(!missing.error_log_checked);
    assert!(!missing.covers_error_logs(at.secs - 60, at.secs, at.secs));
    assert_eq!(
        missing
            .applications
            .iter()
            .filter(|f| f.code == 1001)
            .count(),
        3,
        "the page that was read is still used"
    );
    assert!(
        missing
            .events
            .iter()
            .all(|e| e.source != TimelineSource::Display),
        "the marker is not a display recovery"
    );
}

#[test]
fn rows_below_error_level_change_neither_the_error_count_nor_log_coverage() {
    let at = Timestamp::from_secs(2_000_000);
    let errors = |name: &'static str, offset: i64| {
        (0..50).map(move |i| json!({"LogFile":name,"TimeGenerated":at.secs-offset-i,"Type":"Error","SourceName":"Other","EventCode":10}))
    };
    let full: Vec<_> = errors("Application", 10_000)
        .chain(errors("System", 4_000))
        .collect();
    let read = |rows: &[Value]| {
        let data = evidence(&[("event_logs", json!(rows))]);
        let mut context = ctx(&data);
        context.now = at;
        let found = crate::issue_detector::detect_event_log_errors(&context).map(|d| d.description);
        (found, Insights::collect(&context))
    };
    let (count, plain) = read(&full);
    assert_eq!(
        count.as_deref(),
        Some("Found 100 error(s) in system event logs.")
    );
    assert!(plain.error_log_checked);
    assert_eq!(
        plain.error_log_floor,
        Some(Timestamp::from_secs(at.secs - 4_048))
    );

    // A few newer rows of each kind follow both full error pages.
    let mut with_extra = full.clone();
    with_extra.extend((0..19).map(|i| supplement(0, at.secs - 100 - i)));
    with_extra.extend((0..19).map(|i| supplement(1, at.secs - 200 - i)));
    let (count, extra) = read(&with_extra);
    assert_eq!(
        count.as_deref(),
        Some("Found 100 error(s) in system event logs.")
    );
    assert!(extra.error_log_checked);
    assert_eq!(extra.error_log_floor, plain.error_log_floor);
    assert_eq!(
        extra
            .events
            .iter()
            .filter(|e| e.source == TimelineSource::Display)
            .count(),
        19,
        "every recovery keeps its own timeline row"
    );
    let gaming: Vec<_> = extra
        .details
        .iter()
        .filter(|d| d.title == "Display timeout")
        .collect();
    assert_eq!(gaming.len(), 1, "one guide line, not one per recovery");
    assert!(
        gaming[0]
            .detail
            .starts_with("19 driver recoveries recorded, the latest at")
    );
    assert_eq!(
        extra.applications.iter().filter(|f| f.code == 1001).count(),
        19
    );

    // A full page of reports is itself capped: older ones may be missing.
    with_extra.push(supplement(1, at.secs - 300));
    let (_, capped) = read(&with_extra);
    assert!(capped.error_log_checked);
    assert_eq!(
        capped.error_log_floor,
        Some(Timestamp::from_secs(at.secs - 299))
    );
    // More rows than the collector ever returns are not a measured page.
    with_extra.push(supplement(1, at.secs - 301));
    assert!(!read(&with_extra).1.error_log_checked);

    // Context alone is not an error, and an unknown low-level row is not trusted.
    let (count, only) = read(&[supplement(0, at.secs - 5), supplement(1, at.secs - 6)]);
    assert_eq!(count, None);
    assert!(only.error_log_checked && only.error_log_floor.is_none());
    let mut odd = supplement(0, at.secs - 5);
    odd["EventCode"] = json!(7);
    assert!(!read(&[odd]).1.error_log_checked);
}

#[test]
fn rolling_off_older_rechecks_keeps_the_actual_log_collection_time() {
    let data = evidence(&[("event_logs", json!([]))]);
    let mut context = ctx(&data);
    let now = Timestamp::from_secs(2_000_000);
    context.now = now;
    let mut case = Case::new(
        "rolling".into(),
        Timestamp::from_secs(1),
        None,
        &[],
        Insights::default(),
    );
    let rules = crate::detect_all_with(&context, &|_| None);
    let info = Insights::collect(&context);
    for i in 0..=13 {
        case.recheck(
            Timestamp::from_secs(now.secs + i),
            &rules,
            info.clone(),
            Coverage {
                collected: vec![if i == 0 { "event_logs" } else { "performance" }.into()],
                ..Coverage::default()
            },
        );
    }
    let mut browser = IncidentBrowser::default();
    browser.apply(
        IncidentAction::Around(Timestamp::from_secs(now.secs - 3500)),
        now,
    );
    assert_eq!(
        browser
            .project(&[], Some(&case), &[], None, false)
            .suggestion,
        IncidentNext::Record
    );
}

#[test]
fn overlapping_marks_keep_each_event_once_with_bounded_details() {
    let t = Timestamp::from_secs;
    let mut events = (30..=60)
        .rev()
        .map(|i| TimelineItem {
            at: t(i),
            source: TimelineSource::Application,
            title: format!("hang {i}"),
            detail: String::new(),
        })
        .collect::<Vec<_>>();
    for i in 0..30 {
        events.push(TimelineItem {
            at: t(45),
            source: TimelineSource::Display,
            title: format!("burst {i}"),
            detail: String::new(),
        });
    }
    let marks = vec![t(45), t(46), t(48)];
    let nearby = RecordingNote::nearby_events(t(0), t(120), &marks, events);
    let distinct = nearby
        .iter()
        .map(|e| &e.title)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(nearby.len(), distinct.len());
    assert!(nearby.len() <= 24);
    let clip = RecordingNote {
        at: t(120),
        marks,
        nearby,
        windows: vec!["window".into(); 3],
        summary: String::new(),
        app_leads: vec![],
        pressure: None,
    };
    let detail = clip.mark_detail(0).unwrap();
    assert_eq!(detail.matches("Nearby ·").count(), 8);
    for expected in ["hang 44", "hang 45", "hang 46"] {
        assert!(detail.contains(expected), "{detail}");
    }
}

fn disk_observation(free: &str) -> Insights {
    Insights {
        observations: vec![Observation {
            source: "logical_disk".into(),
            key: "Free space".into(),
            value: free.into(),
        }],
        ..Insights::default()
    }
}

#[test]
fn comparison_interval_starts_at_prior_measurement_not_an_unrelated_recheck() {
    let t = Timestamp::from_secs;
    let mut earlier = Case::new("base".into(), t(100), None, &[], disk_observation("40 GB"));
    earlier.recheck(
        t(500),
        &[],
        disk_observation("40 GB"),
        Coverage {
            collected: vec!["performance".into()],
            ..Coverage::default()
        },
    );
    let current = Case::new(
        "current".into(),
        t(900),
        None,
        &[],
        disk_observation("23 GB"),
    );
    let rows = timeline_entries(&[&current, &earlier]);
    let change = rows
        .iter()
        .find(|e| e.title == "Change observed at scan")
        .unwrap();
    assert_eq!(change.at, t(900));
    assert_eq!(change.source, TimelineSource::Between(t(100)));
}

#[test]
fn the_next_change_starts_at_the_last_measurement_even_after_history_rolls_off() {
    let t = Timestamp::from_secs;
    let mut c = Case::new("case".into(), t(100), None, &[], disk_observation("40 GB"));
    let check = |task: &str| Coverage {
        collected: vec![task.into()],
        ..Coverage::default()
    };
    c.recheck(
        t(200),
        &[],
        disk_observation("30 GB"),
        check("logical_disk"),
    );
    for i in 0..13 {
        c.recheck(
            t(301 + i),
            &[],
            disk_observation("30 GB"),
            check("performance"),
        );
    }
    c.recheck(
        t(700),
        &[],
        disk_observation("20 GB"),
        check("logical_disk"),
    );
    let persisted: Case = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
    let rows = timeline_entries(&[&persisted]);
    let change = rows
        .iter()
        .find(|e| e.title == "Changed on recheck")
        .unwrap();
    assert_eq!(change.at, t(700));
    assert_eq!(change.source, TimelineSource::Between(t(200)));
}

#[test]
fn resumed_actions_keep_the_newest_verdict_and_preserve_real_same_second_repeats() {
    let mut parent = example();
    let step = Attempt {
        at: parent.at,
        boot: None,
        boot_started: None,
        action_id: "clear_temp_files".into(),
        issue_id: Some("low_disk_space".into()),
        outcome: Outcome::AwaitingRecheck,
    };
    for _ in 0..24 {
        parent.log(step.clone());
    }
    let resume = |old: &Case, id: &str| {
        let mut next = old.clone();
        next.session_id = id.into();
        next.resumed_from = Some(old.session_id.clone());
        next.inherited_attempts = next.attempts.len();
        next
    };
    let mut child = resume(&parent, "child");
    child.log(step.clone());
    assert_eq!(child.inherited_attempts, 23);
    child.attempts[0].outcome = Outcome::StillDetected;
    let mut latest = resume(&child, "latest");
    latest.attempts[0].outcome = Outcome::Cleared;
    let mut independent = example();
    independent.session_id = "other".into();
    independent.log(step);
    let rows = timeline_entries(&[&latest, &independent, &child, &parent]);
    let actions: Vec<_> = rows
        .iter()
        .filter(|r| r.source == TimelineSource::Action)
        .map(|r| r.detail.as_str())
        .collect();
    assert_eq!(actions.len(), 26);
    assert_eq!(
        actions
            .iter()
            .filter(|&&label| label == Outcome::Cleared.label())
            .count(),
        1
    );
    assert!(!actions.contains(&Outcome::StillDetected.label()));
    assert_eq!(latest.attempt_origin(0, &[&latest, &child]), ("child", 0));
    child.inherited_attempts = usize::MAX;
    assert_eq!(child.attempt_origin(0, &[&child, &parent]), ("child", 0));
}

#[test]
fn application_timeline_and_app_details_agree_about_the_source_and_program() {
    let log = |at, source: &str, code, fields| {
        json!({
            "TimeGenerated":at, "EventCode":code, "LogFile":"Application",
            "SourceName":source,"EventData":fields
        })
    };
    let results = evidence(&[(
        "event_logs",
        json!([
            log(
                11,
                "Windows Error Reporting",
                1001,
                json!({
                    "EventName":"APPCRASH","P1":"Editor.exe","P2":"3.4","Data1":"private bucket"
                })
            ),
            log(
                12,
                "Windows Error Reporting",
                1001,
                json!({"EventName":"BlueScreen","Data1":"other bucket"})
            ),
            log(13, "Application Hang", 1000, json!({"AppName":"Wrong.exe"})),
            log(
                14,
                "Application Error",
                1002,
                json!({"AppName":"Mismatch.exe"})
            ),
            log(
                15,
                "Application Hang",
                1002,
                json!({"ExeFileName":"Browser.exe"})
            ),
            log(16, "Application Error", 1000, json!({"Data1":"Viewer.exe"}))
        ]),
    )]);
    let info = Insights::collect(&ctx(&results));
    let mut names: Vec<_> = info
        .events
        .iter()
        .filter(|r| r.source == TimelineSource::Application)
        .map(|e| e.detail.to_ascii_lowercase())
        .collect();
    names.sort();
    assert_eq!(names, ["browser.exe", "editor.exe", "viewer.exe"]);
    assert_eq!(info.applications.len(), names.len());
    assert!(
        info.applications
            .iter()
            .all(|app| names.iter().any(|name| name == app.id.name()))
    );
    assert!(!serde_json::to_string(&info).unwrap().contains("bucket"));
}

#[test]
fn a_new_gap_in_the_source_invalidates_current_advice_but_not_the_action_log() {
    let mut case = example();
    case.rules
        .iter_mut()
        .find(|r| r.id == "low_disk_space")
        .unwrap()
        .status = IssueStatus::Ok;
    let step = Attempt {
        at: case.at,
        boot: None,
        boot_started: None,
        issue_id: Some("low_disk_space".into()),
        action_id: "open_disk_cleanup".into(),
        outcome: Outcome::Cleared,
    };
    case.log(step.clone());
    for (coverage, expected) in [
        (
            Coverage {
                failed: vec!["os_info".into()],
                ..Default::default()
            },
            Outcome::Cleared,
        ),
        (
            Coverage {
                skipped: vec!["logical_disk".into()],
                ..Default::default()
            },
            Outcome::Unverified,
        ),
        (
            Coverage {
                collected: vec!["os_info".into()],
                ..Default::default()
            },
            Outcome::Unverified,
        ),
        (
            Coverage {
                incomplete: vec!["logical_disk".into()],
                ..Default::default()
            },
            Outcome::Unverified,
        ),
        (
            Coverage {
                collected: vec!["logical_disk".into()],
                ..Default::default()
            },
            Outcome::Cleared,
        ),
        (
            Coverage {
                failed: vec!["logical_disk".into()],
                ..Default::default()
            },
            Outcome::Unverified,
        ),
    ] {
        case.rechecks.push(Recheck {
            at: case.at,
            coverage: Some(coverage),
            changes: vec![],
            observation_starts: vec![],
            attempt_offset: Some(1),
        });
        assert_eq!(case.current_outcome(&step), expected);
        assert!(case.local_explanation(true).contains(expected.label()));
        assert!(case.investigation(false).contains(expected.label()));
        assert_eq!(case.attempts[0], step);
    }
}
