use super::{Decision, Operation, Phase, menu::Menu, requests_plan};
use crate::domain::tools::{Directory, Target};

fn catalog(prompt: &str, budget: usize) -> Menu {
    let actions = wfdiag_native_remediation::remediation::remediations()
        .iter()
        .map(wfdiag_native_remediation::remediation::RemediationSpec::summary)
        .collect::<Vec<_>>();
    Menu::new(
        &wfdiag_native_diagnostics::catalog::get_all_tasks(),
        &actions,
        prompt,
        budget,
    )
    .unwrap()
}

#[test]
fn a_roomy_text_only_model_can_offer_every_tool_and_catalog_action_without_command_input() {
    let menu = catalog("Help diagnose this PC", 24_000);
    let actions = wfdiag_native_remediation::remediation::remediations()
        .iter()
        .map(wfdiag_native_remediation::remediation::RemediationSpec::summary)
        .collect::<Vec<_>>();
    let tasks = wfdiag_native_diagnostics::catalog::get_all_tasks();
    let directory = Directory::new(&tasks, &actions);
    for (_, label, _, _, _) in directory.plan_entries() {
        assert!(
            menu.choices.iter().any(|s| s.label == label),
            "Missing {label}"
        );
    }
    for task in &tasks {
        assert!(
            menu.choices
                .iter()
                .any(|s| s.operation == Operation::Check(task.id.clone()))
        );
    }
    for action in &actions {
        assert!(
            menu.choices
                .iter()
                .any(|s| s.operation == Operation::Review(action.id.clone()))
        );
    }
    let count =
        directory.plan_entries().count() + actions.iter().filter(|a| !a.maintenance).count();
    assert_eq!(menu.choices.len(), count);
    assert_eq!(menu.system.lines().count(), 1 + count);
    for (i, step) in menu.choices.iter().enumerate() {
        let parsed = menu.parse(3, &format!("[{}]", i + 1)).unwrap();
        assert_eq!(parsed.next(), Some(step));
        assert!(parsed.next().unwrap().outcome.is_none());
        assert_eq!(parsed.phase, Phase::Review);
    }
    assert!(menu.system.chars().count() < 9000);
}

#[test]
fn small_windows_rank_the_requested_controls_and_never_clip_the_instructions() {
    for (prompt, target) in [
        ("Open Manage a process", Target::ProcessActions),
        ("Open Share report", Target::Share),
        ("Open network connections", Target::Connections),
        ("Open Reliability timeline", Target::Timeline),
    ] {
        let menu = catalog(prompt, 2500);
        assert!(menu.system.starts_with("Choose WFDiag steps"));
        assert!(menu.system.chars().count() + prompt.chars().count() < 1875);
        assert!(
            menu.choices
                .iter()
                .any(|s| s.operation == Operation::Open(target.clone()))
        );
    }
    assert!(Menu::new(&[], &[], &"x".repeat(2500), 2500).is_err());
}

#[test]
fn the_only_accepted_payload_is_a_bounded_unique_list_of_offered_numbers() {
    let menu = catalog("Run a scan", 12_000);
    let valid = menu.parse(1, r#"{"steps":[3,2]}"#).unwrap();
    assert_eq!(
        valid.steps,
        [menu.choices[2].clone(), menu.choices[1].clone()]
    );
    assert_eq!(menu.parse(1, "[3,2]").unwrap(), valid);
    let mark = wfdiag_native_core::ai_text::WATERMARK;
    assert_eq!(
        menu.parse(1, &format!("{mark}[3,{mark}2]{}", mark.repeat(300)))
            .unwrap(),
        valid
    );
    assert_eq!(
        menu.parse(1, "\u{60}\u{60}\u{60}json\n[3,2]\n\u{60}\u{60}\u{60}")
            .unwrap(),
        valid
    );
    for payload in [
        "",
        "[]",
        "[0]",
        "[1.0]",
        "[1,-1]",
        "[1,1]",
        "[1,2,3,4,5,6,7,8,9]",
        "[999999]",
        r#"{"steps":[1],"command":"anything"}"#,
        r#"{"steps":[1],"steps":[2]}"#,
        r#"{"steps":[{"process":1}]}"#,
        r#"["2"]"#,
        "Here is the plan [1]",
        "[1] then [2]",
        "[true]",
        "null",
        "[1,2",
        "[-1]",
        "{}",
    ] {
        assert!(menu.parse(1, payload).is_err(), "{payload}");
    }
    assert!(menu.parse(1, &format!("[1]{}", " ".repeat(2048))).is_err());
    let mut advanced = valid.clone();
    advanced.finish_step("Skipped by you");
    assert_ne!(valid.ticket, advanced.ticket);
    assert_ne!(valid.ticket, menu.parse(2, "[3,2]").unwrap().ticket);
    assert_eq!(advanced.phase, Phase::Ready);
    assert_ne!(Decision::Skip, Decision::Advance);
}

#[test]
fn ordinary_requests_and_questions_take_distinct_paths() {
    for request in [
        "Run a full scan",
        "Please open History",
        "Check the CPU and then export a copy",
        "Can you compare my latest scans?",
        "Check RAM and open Processes",
        "plan a hardware check",
        "/plan inspect my PC",
        "Suspend Calculator",
    ] {
        assert!(requests_plan(request), "{request}");
    }
    for question in [
        "What does the plan do?",
        "How do I run a scan?",
        "Why did my PC shut down unexpectedly?",
        "Yes",
        "Do not run a scan",
        "Should I open this file?",
        "Check my computer",
    ] {
        assert!(!requests_plan(question), "{question}");
    }
}

#[test]
fn every_catalog_item_can_be_named_on_the_smallest_transport() {
    let menu = catalog("List tools", 48_000);
    for choice in &menu.choices {
        let prompt = format!("Please prepare a plan for {}", choice.label);
        let small = catalog(&prompt, 2_500);
        assert!(small.system.chars().count() <= 1450);
        assert!(
            small
                .choices
                .iter()
                .any(|item| item.operation == choice.operation),
            "missing {}",
            choice.label
        );
    }
}

#[test]
fn local_shortcuts_are_exact_and_cannot_swallow_modifiers() {
    use super::local_command;
    for text in [
        "Full Scan",
        "Run a full scan",
        "Please run the Full Scan.",
        "Can you run a quick scan please?",
        "Cancel the current scan",
    ] {
        assert!(local_command(text).is_some(), "{text}");
    }
    for text in [
        "Explain a Full Scan",
        "Do not run a Full Scan",
        "Run a Full Scan and delete history",
        "Run a Full Scan but keep it private",
        "Could you scan a file?",
    ] {
        assert!(local_command(text).is_none(), "{text}");
    }
}

#[test]
fn small_models_can_find_related_screens_without_exact_product_words() {
    for (prompt, choices) in [
        (
            "Set priority and open the process tree",
            vec![Target::ProcessActions, Target::ProcessView],
        ),
        (
            "Save a report and compare scans",
            vec![Target::Share, Target::SessionOptions],
        ),
        ("Create an AI report", vec![Target::AiReport]),
        (
            "Look for event log entries and crash dumps, then show the reliability timeline",
            vec![Target::Timeline],
        ),
    ] {
        let menu = catalog(prompt, 2_500);
        for target in choices {
            assert!(
                menu.choices
                    .iter()
                    .any(|s| s.operation == Operation::Open(target.clone())),
                "missing {target:?} for {prompt}"
            );
        }
    }
}

#[test]
fn performance_graphs_and_event_evidence_precede_unrelated_controls() {
    use crate::domain::navigation::{Page, SettingsSection};
    let menu = catalog(
        "Check free disk space and memory, then open the performance graphs and save a report.",
        12_000,
    );
    let position = |op: &Operation| {
        menu.choices
            .iter()
            .position(|s| &s.operation == op)
            .unwrap_or(usize::MAX)
    };
    assert!(
        position(&Operation::Check("logical_disk".into()))
            < position(&Operation::Check("physical_memory".into()))
    );
    let live = position(&Operation::Open(Target::Page(Page::Monitor)));
    assert!(live < position(&Operation::Open(Target::Settings(SettingsSection::Display))));
    assert!(live < position(&Operation::Open(Target::Share)));
    let menu = catalog(
        "Look for event log entries and crash dumps, then show me the reliability timeline.",
        2500,
    );
    let steps: Vec<_> = menu
        .choices
        .iter()
        .take(3)
        .map(|step| step.operation.clone())
        .collect();
    assert_eq!(
        steps,
        [
            Operation::Check("event_logs".into()),
            Operation::Check("minidump".into()),
            Operation::Open(Target::Timeline)
        ]
    );
}
