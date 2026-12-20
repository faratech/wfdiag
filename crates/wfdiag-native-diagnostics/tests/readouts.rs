//! Cross-check the worker-facing JSON contract against every catalog task.
//! No native collector, process, credential, network test or repair is used.
use serde_json::Value;
use std::collections::HashMap;
use wfdiag_native_issues::{DetectCtx, TaskResult, Timestamp, guidance::Insights};

fn examples() -> serde_json::Map<String, Value> {
    serde_json::from_str(include_str!("fixtures/readouts.json")).unwrap()
}

#[cfg(windows)]
#[test]
fn the_shipped_catalog_has_one_example_per_check() {
    use std::collections::BTreeSet;
    let actual = wfdiag_native_diagnostics::catalog::get_all_tasks()
        .into_iter()
        .map(|t| t.id)
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, examples().keys().cloned().collect());
}

#[test]
fn every_readout_preserves_source_units_time_scope_and_bounded_rows() {
    let data = examples();
    assert_eq!(data.len(), 53);
    let results = data
        .iter()
        .map(|(id, row)| {
            (
                id.to_owned(),
                TaskResult {
                    success: true,
                    output: row[1].to_string(),
                    error: None,
                    duration_ms: 12,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let at = Timestamp::from_secs(1_800_000_000);
    let ctx = DetectCtx {
        results: &results,
        now: at,
        temp_file_count: None,
        parsed_cache: std::cell::RefCell::default(),
    };
    let view = Insights::collect(&ctx);
    let facts = &view.measurements.facts;
    assert_eq!(facts.len(), data.len());
    for (id, row) in &data {
        let f = &facts[id];
        assert_eq!(f.at, at);
        assert_eq!(f.output_bytes, results[id].output.len());
        assert_eq!(f.duration_ms, 12);
        assert!((1..=8).contains(&f.rows.len()), "{id}");
        let expected = row[0].as_str().unwrap();
        assert!(
            f.rows
                .iter()
                .any(|r| r.value.contains(expected) || r.label.contains(expected)),
            "{id}: {expected} missing in {:?}",
            f.rows
        );
        for datum in &f.rows {
            assert!(datum.percent().is_none_or(|n| (0.0..=100.0).contains(&n)));
            assert!(
                !datum.label.contains("PRIVATE-SOURCE") && !datum.value.contains("PRIVATE-SOURCE")
            );
        }
    }
    assert_eq!(facts["disk_partition"].maps[0].extents.len(), 2);
    assert_eq!(facts["windows_update_events"].updates.len(), 1);
    assert_eq!(facts["network_path"].stages.len(), 3);
    assert_eq!(facts["firewall_status"].stages.len(), 3);
    let persisted = serde_json::to_value(&view).unwrap();
    assert!(persisted["measurements"].get("facts").is_none());
    assert!(persisted["measurements"].get("devices").is_none());
}

#[test]
fn the_entire_catalog_has_a_reachable_interactive_inspector() {
    use wfdiag_native_issues::guidance::{
        Area,
        inspect::{Browse, Choice, SPECS, spec},
    };
    let mut keys = std::collections::BTreeSet::new();
    for plan in SPECS {
        assert!(keys.insert(plan.id));
        assert!(plan.area.display_sources().iter().any(|s| s == plan.id));
    }
    let cases = examples();
    assert_eq!(keys.len(), cases.len());
    for (id, example) in &cases {
        let results = HashMap::from([(
            id.clone(),
            TaskResult {
                success: true,
                output: example[1].to_string(),
                error: None,
                duration_ms: 13,
            },
        )]);
        let ctx = DetectCtx {
            results: &results,
            now: Timestamp::from_secs(100),
            temp_file_count: None,
            parsed_cache: std::cell::RefCell::default(),
        };
        let inspected = Insights::collect(&ctx);
        let source = &inspected.measurements.facts[id];
        let data = &source.dataset;
        let mut browser = Browse::new(id);
        let page = browser.page(data, None).unwrap();
        assert_eq!(page.spec, spec(id).unwrap());
        assert!(page.count > 0, "{id} has no visible records");
        assert!(page.lines.len() <= 8);
        let last = page.lines.last().unwrap();
        let label = last.item.label.clone();
        browser.apply(Choice::Select(last.key.clone()));
        assert!(
            browser
                .page(data, None)
                .unwrap()
                .lines
                .iter()
                .any(|l| l.selected && l.item.label == label)
        );
        browser.apply(Choice::Find("absent-9ad5b46d".into()));
        assert_eq!(browser.page(data, None).unwrap().count, 0);
        browser.apply(Choice::Reset);
        assert_eq!(browser.page(data, None).unwrap().count, data.items.len());
        for row in &data.items {
            if let Some(percent) = row.percent(data.peak) {
                assert!((0.0..=100.).contains(&percent), "{id}");
            }
            for f in &row.fields {
                if f.local {
                    assert!(f.visible(false).is_none());
                }
            }
        }
        assert!(
            !serde_json::to_string(&inspected.measurements)
                .unwrap()
                .contains("PRIVATE-SOURCE")
        );
    }
    assert!(
        Area::ALL
            .iter()
            .all(|&area| SPECS.iter().any(|s| s.area == area))
    );
}

#[test]
fn unavailable_checks_produce_neither_invented_measurements_nor_comparison_keys() {
    let results = examples()
        .keys()
        .map(|id| {
            (
                id.clone(),
                TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some("Permission denied".into()),
                    duration_ms: 0,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let ctx = DetectCtx {
        results: &results,
        now: Timestamp::from_secs(200),
        temp_file_count: None,
        parsed_cache: std::cell::RefCell::default(),
    };
    let report = Insights::collect(&ctx);
    assert_eq!(report.measurements.facts.len(), 0);
    assert_eq!(report.measurements.volumes.len(), 0);
}
