use super::*;
use serde_json::json;

fn capture(id: &str, data: &Value) -> Arc<Dataset> {
    extract(id, Some(data), &[])
}
fn install(key: &str, ver: &str) -> Value {
    json!({"InstallationRef":opaque_id(&["user",key]),"DisplayName":"Same name","DisplayVersion":ver,
        "InventoryComplete":true,"Publisher":"Vendor"})
}
#[test]
fn versions_are_joined_by_scope_and_identity_and_uncertain_removals_are_withheld() {
    let id = "installed_programs";
    let old = capture(id, &json!([install("a", "1"), install("b", "1")]));
    let next = capture(id, &json!([install("c", "1"), install("a", "2")]));
    let diff = ChangeSet::between(id, &next, &old);
    assert_eq!((diff.added, diff.removed, diff.changed), (1, 1, 1));
    let mut state = Browse::new(id);
    state.apply(Choice::SetMode(Mode::Changed));
    let screen = state.page(&next, Some(&old)).unwrap();
    assert_eq!(screen.count, 1);
    assert_eq!(screen.lines[0].prior.unwrap().value, "1");
    assert_eq!(screen.lines[0].item.value, "2");
    let incomplete = capture(
        id,
        &json!([{"DisplayName":"Unknown identity","DisplayVersion":"1","InventoryComplete":false}]),
    );
    let repeated = capture(id, &json!([install("c", "2"), install("c", "1")]));
    let unknown = capture(
        id,
        &json!([{"DisplayName":"Same name","DisplayVersion":"2","InventoryComplete":true}]),
    );
    for sample in [&incomplete, &repeated, &unknown] {
        let changes = ChangeSet::between(id, sample, &old);
        assert_eq!(changes.count(), 0);
        assert!(!changes.removals_verified);
    }
}

#[test]
fn private_value_is_inaccessible_to_search_and_reveal_does_not_follow_a_new_frame() {
    let id = "environment";
    let payload =
        json!([{"Name":"MESSAGE","SystemVariable":true,"VariableValue":"private test string"}]);
    let sample = capture(id, &payload);
    let mut q = Browse::new(id);
    q.apply(Choice::Find("private test".into()));
    assert_eq!(q.page(&sample, None).unwrap().count, 0);
    q.apply(Choice::Reset);
    let first = q.page(&sample, None).unwrap();
    let record = &first.lines[0];
    assert!(!format!("{:?}", record.item).contains("private test"));
    assert!(record.item.fields[0].visible(false).is_none());
    q.apply(Choice::Reveal(record.key.clone(), true));
    assert!(q.page(&sample, None).unwrap().reveal);
    assert!(!q.page(&capture(id, &payload), None).unwrap().reveal);
    q.conceal();
    assert!(!q.page(&sample, None).unwrap().reveal);
}

#[test]
fn paged_search_preserves_the_selected_identity_when_the_order_changes() {
    let id = "drivers_list";
    let rows=(0..27).map(|i|json!({"DeviceID":format!("id{i}"),"DeviceName":"Audio","DriverVersion":format!("7.{i}")})).collect::<Vec<_>>();
    let original = capture(id, &json!(rows));
    let mut q = Browse::new(id);
    q.apply(Choice::Offset(8));
    let second = q.page(&original, None).unwrap();
    assert_eq!((second.previous, second.next), (Some(0), Some(16)));
    q.apply(Choice::Select(second.lines[1].key.clone()));
    let mut after = rows;
    after.reverse();
    let updated = capture(id, &json!(after));
    let result = q.page(&updated, Some(&original)).unwrap();
    assert_eq!(result.offset, 16);
    assert!(result.lines[1].selected);
    assert!(result.lines[1].item.value.starts_with("7.9"));
    assert_eq!(result.changes.unwrap().changed, 0);
    q.apply(Choice::Find("7.11".into()));
    assert_eq!(q.page(&updated, None).unwrap().count, 1);
}
#[test]
fn repeated_hosts_are_paired_one_to_one_and_keep_file_line_numbers() {
    let data = |addrs: &[&str]| {
        capture(
            "hosts_file",
            &json!({
                "content":format!("# comment\n{}",addrs.iter().map(|a|format!("{a} test.local")).collect::<Vec<_>>().join("\n")),
                "entries":addrs.iter().map(|a|json!({"hostname":"test.local","ip":a})).collect::<Vec<_>>()
            }),
        )
    };
    let before = data(&["192.0.2.1", "192.0.2.2", "192.0.2.2"]);
    let after = data(&["192.0.2.2", "192.0.2.3"]);
    let diff = ChangeSet::between("hosts_file", &after, &before);
    assert_eq!((diff.added, diff.changed, diff.removed), (0, 1, 1));
    assert_eq!(after.items[1].value, "Line 3");
}
#[test]
fn intervals_preserve_large_addresses_and_invalid_endpoints() {
    let id = "device_memory";
    let data = capture(
        id,
        &json!([{"StartingAddress":"18446744073709551614","EndingAddress":"18446744073709551615"},
        {"StartingAddress":300,"EndingAddress":42}]),
    );
    assert_eq!(
        data.items[0].mark,
        Mark::Interval {
            start: u64::MAX - 1,
            end: u64::MAX
        }
    );
    assert_eq!(data.items[1].mark, Mark::None);
    assert!(data.partial);
}
#[test]
fn provider_or_gateway_failure_does_not_change_neighbors() {
    let result = capture(
        "network_path",
        &json!({"probes":{"gateway_ping":"failed","tcp":[["one","ok"],["two","failed"]],"dns":"skipped"}}),
    );
    assert_eq!(
        result.items.iter().map(|i| i.state).collect::<Vec<_>>(),
        [
            State::Attention,
            State::Confirmed,
            State::Attention,
            State::Unavailable
        ]
    );
    let data = capture(
        "defender_status",
        &json!([{"displayName":"Unconfirmed"},{"displayName":"Working","productState":4096}]),
    );
    assert_eq!(data.items[0].state, State::Unavailable);
    assert_eq!(data.items[1].state, State::Confirmed);
}

#[test]
fn boot_and_event_clocks_keep_undated_counts_off_the_axis() {
    let data = capture(
        "boot_performance",
        &json!({"boots":[{"time":10,"boot_ms":900},{"time":10,"boot_ms":900},{"time":20,"boot_ms":800}],"delays":[{"name":"X","delay_ms":50}]}),
    );
    assert_eq!(data.items.len(), 3);
    assert_eq!(data.items[0].at, Some(Timestamp::from_secs(20)));
    assert_eq!(data.items[2].at, None);
    let events = capture(
        "event_codes_critical",
        &json!({"events":[{"count":15,"code":41}]}),
    );
    assert_eq!(events.items[0].at, None);
    assert_eq!(events.items[0].mark, Mark::Rank(15));
}
#[test]
fn normalized_intervals_are_exact_before_scaling_and_leave_unknown_gaps() {
    let data = capture(
        "device_memory",
        &json!([
            {"StartingAddress":u64::MAX-15,"EndingAddress":u64::MAX-14},
            {"StartingAddress":u64::MAX-3,"EndingAddress":u64::MAX}
        ]),
    );
    let band = data.band(&data.items[1]).unwrap();
    assert!((band.start - 0.75).abs() < f64::EPSILON);
    assert!((band.span - 0.25).abs() < f64::EPSILON);
    let overlap = capture(
        "disk_partition",
        &json!([
            {"DiskIndex":0,"StartingOffset":1024,"Size":2048},
            {"DiskIndex":0,"StartingOffset":2048,"Size":4096}
        ]),
    );
    assert!(overlap.band(&overlap.items[0]).is_none());
}

#[test]
fn a_disappearing_selection_and_a_stale_reveal_never_bind_to_the_next_row() {
    let task = "installed_programs";
    let before = capture(task, &json!([install("a", "1"), install("b", "1")]));
    let current = capture(task, &json!([install("b", "1"), install("c", "1")]));
    let id = before.row_id(0).unwrap();
    let mut state = Browse::new(task);
    state.apply(Choice::Select(id.clone()));
    state.apply(Choice::Group(None));
    state.apply(Choice::Find(String::new()));
    state.apply(Choice::Reveal(id, true));
    let old = state.page(&before, None).unwrap();
    assert!(old.reveal && !old.selection_missing);
    let refreshed = state.page(&current, None).unwrap();
    assert!(refreshed.selection_missing && !refreshed.reveal);
    assert!(refreshed.lines.iter().all(|r| !r.selected));
    state.apply(Choice::Select(refreshed.lines[1].key.clone()));
    assert!(state.page(&current, None).unwrap().lines[1].selected);
}

#[test]
fn a_sleep_interval_cannot_bridge_a_reported_power_boundary() {
    let rows = capture(
        "sleep_history",
        &json!({"pair":{"sleep_at":1000,"wake_at":1100},"last_boundary":1050}),
    );
    assert!(rows.items.iter().all(|r| r.at.is_none()));
}
#[test]
fn resource_assignments_require_the_same_observation_even_in_one_second() {
    use crate::{TaskResult, guidance::Insights, issue_catalog::test_support::ctx};
    let rows = std::collections::HashMap::from([
        ("irq_resource".to_owned(), json!([{"IRQNumber":"3"}])),
        (
            "system_devices".to_owned(),
            json!([{"PartComponent":"Win32_PnPEntity.DeviceID=1","AssignedResources":["IRQ 3"]}]),
        ),
    ])
    .into_iter()
    .map(|(id, value)| {
        (
            id,
            TaskResult {
                success: true,
                output: value.to_string(),
                error: None,
                duration_ms: 1,
            },
        )
    })
    .collect::<std::collections::HashMap<_, _>>();
    let a = Insights::collect(&ctx(&rows));
    let b = Insights::collect(&ctx(&rows));
    let irq = &a.measurements.facts["irq_resource"];
    let item = &irq.dataset.items[0];
    assert_eq!(
        irq.assignments(&a.measurements.facts["system_devices"], item)
            .as_deref(),
        Some("IRQ 3")
    );
    assert_eq!(
        irq.assignments(&b.measurements.facts["system_devices"], item),
        None
    );
}

#[test]
fn an_oversized_or_truncated_inventory_cannot_claim_removals() {
    let rows = Value::Array((0..4100).map(|i| install(&i.to_string(), "1")).collect());
    let large = capture("installed_programs", &rows);
    assert_eq!(large.items.len(), 4096);
    assert!(large.clipped);
    let before = capture("installed_programs", &json!([install("last", "1")]));
    let diff = ChangeSet::between("installed_programs", &large, &before);
    assert_eq!(diff.removed, 0);
    assert_eq!(diff.added, 0);
    let mut page = Browse::new("installed_programs");
    page.apply(Choice::Offset(usize::MAX));
    let tail = page.page(&large, None).unwrap();
    assert_eq!(tail.offset, 4088);
    assert_eq!(tail.next, None);
    assert_eq!(tail.lines.len(), 8);
}

#[test]
fn unknown_and_unscoped_data_cannot_identify_a_system() {
    assert!(Scope::new("Unknown", false).is_none());
    assert_ne!(Scope::new("PC", false), Scope::new("PC", true));
    assert_ne!(opaque_id(&["ab", "c"]), opaque_id(&["a", "bc"]));
    assert!(
        private_source("environment")
            && private_source("network_path")
            && private_source("minidump")
    );
}

#[test]
fn drive_analysis_pairs_only_measured_percentages_on_the_same_verified_volume() {
    let task = "disk_fragmentation";
    let reading = |letter: &str, serial: Option<String>, percent: Option<u64>| {
        capture(
            task,
            &json!([{"drive":letter,"VolumeRef":serial,"fragmentation_percent":percent}]),
        )
    };
    let id = opaque_id(&["volume"]);
    let old = reading("D:", id.clone(), Some(27));
    let current = reading("D:", id.clone(), Some(0));
    let page = Browse::new(task).page(&current, Some(&old)).unwrap();
    assert_eq!(page.lines[0].prior.unwrap().value, "27%");
    assert_eq!(page.lines[0].item.value, "0%");
    assert_eq!(page.lines[0].change, Some(Change::Changed));
    for mismatched in [
        reading("D:", None, Some(4)),
        reading("D:", Some("invalid".into()), Some(4)),
        reading("D:", opaque_id(&["replacement"]), Some(0)),
        reading("D:", id.clone(), None),
        reading("D:", id.clone(), Some(101)),
        reading("C:", id, Some(4)),
    ] {
        let diff = ChangeSet::between(task, &mismatched, &old);
        assert_eq!((diff.count(), diff.unmatched), (0, 1));
    }
}

#[test]
fn a_missing_partition_parent_cannot_create_a_common_disk_scale() {
    let data = capture(
        "disk_partition",
        &json!([
            {"StartingOffset":0, "Size":16},
            {"StartingOffset":16,"Size":32,"DiskIndex":"unknown"}
        ]),
    );
    assert!(data.partial);
    assert_eq!(data.items.len(), 2);
    assert!(data.items.iter().all(|r| data.band(r).is_none()));
}

#[test]
fn related_records_require_an_exact_device_or_interface_in_one_batch() {
    use crate::{TaskResult, guidance::Insights, issue_catalog::test_support::ctx};
    let identity = r"PCI\A\B";
    let member = r#"\\BOX\root\CIMV2:Win32_PnPEntity.DeviceID="PCI\\A\\B""#;
    let association = json!({
        "GroupComponent":r#"\\BOX\root\CIMV2:Win32_ComputerSystem.Name="BOX""#,
        "PartComponent":member
    });
    let docs = [
        ("system_devices", json!([association,association])),
        ("drivers_list", json!([{"DeviceName":"Audio","DeviceID":identity,"DriverVersion":"3"}])),
        ("device_errors", json!([{"Name":"Audio","DeviceID":"unrelated","ConfigManagerErrorCode":3},
            {"Name":"Audio","DeviceID":identity,"ConfigManagerErrorCode":22}])),
        ("network_adapter", json!([{"SettingID":"first","Name":"Port"},{"SettingID":"second","Name":"Port"}])),
        ("ipconfig", json!([{"SettingID":"second","Name":"Port"},{"SettingID":"first","Name":"Port"}])),
        ("network_path", json!({"InterfaceRef":opaque_id(&["second"]),"probes":{"gateway":"192.0.2.1","gateway_ping":"ok","dns":"ok"}}))
    ].into_iter().map(|(id, value)|(id.to_owned(), TaskResult {
        success:true,output:value.to_string(),error:None,duration_ms:1,
    })).collect::<std::collections::HashMap<_,_>>();
    let mut view = Insights::collect(&ctx(&docs)).measurements;
    let records = &view.facts;
    let devices = &records["system_devices"].dataset;
    assert_eq!(devices.items.len(), 1);
    assert_eq!(devices.items[0].group, "PCI");
    assert!(!format!("{devices:?}").contains("PCI\\A"));
    let links = view.related("system_devices", &devices.items[0]);
    assert_eq!(
        links.iter().map(|r| r.task).collect::<Vec<_>>(),
        ["device_errors", "drivers_list"]
    );
    let mut browse = Browse::new(links[0].task);
    browse.apply(Choice::Select(links[0].selection.clone()));
    let detail = browse
        .page(&records["device_errors"].dataset, None)
        .unwrap();
    assert_eq!(
        detail.lines.iter().find(|l| l.selected).unwrap().item.value,
        "Disabled · 22"
    );
    let path = &records["network_path"].dataset;
    assert_eq!(view.related("network_path", &path.items[0]).len(), 2);
    assert!(view.related("network_path", &path.items[1]).is_empty());
    let adapters = &records["network_adapter"].dataset;
    assert_eq!(view.related("network_adapter", &adapters.items[0]).len(), 1);
    assert_eq!(view.related("network_adapter", &adapters.items[1]).len(), 2);
    let foreign = Insights::collect(&ctx(&docs)).measurements;
    assert!(
        foreign
            .related("network_adapter", &adapters.items[0])
            .is_empty()
    );
    view.facts
        .insert("drivers_list".into(), foreign.facts["drivers_list"].clone());
    assert_eq!(
        view.related(
            "system_devices",
            &view.facts["system_devices"].dataset.items[0]
        )
        .len(),
        1
    );
}

#[test]
fn an_ambiguous_device_reference_does_not_follow_the_first_match() {
    let data = capture(
        "system_devices",
        &json!([
            {"GroupComponent":r#"\\HOST\root\cimv2:Win32_ComputerSystem.Name="HOST""#,
             "PartComponent":r#"\\HOST2\root\cimv2:Win32_PnPEntity.DeviceID="USB\\A""#},
            {"GroupComponent":r#"Win32_ComputerSystem.Name="HOST""#,
             "PartComponent":r#"Win32_PnPEntity.DeviceID="USB\A""#},
            {"GroupComponent":r#"Win32_ComputerSystem.Name="HOST""#,
             "PartComponent":r#"Win32_PnPEntity.DeviceID="USB\\A",extra="x""#}
        ]),
    );
    assert!(data.items.iter().all(|r| r.key.is_none()));
}

#[test]
fn pack_selection_is_local_to_the_report_and_separate_from_history() {
    use crate::{
        TaskResult,
        guidance::{Case, Insights},
        issue_catalog::test_support::ctx,
    };
    let id = "battery_report";
    let values = json!({"battery_summary":{
        "installed_packs":[
            {"design_capacity":"41,000 mWh","full_charge_capacity":"42,500 mWh"},
            {"design_capacity":"25,000 mWh","full_charge_capacity":"-"}
        ],
        "battery_capacity_history":[{"period":"2026-11-01","design_capacity":"66,000 mWh","full_charge_capacity":"59,000 mWh"}]
    }});
    let rows = std::collections::HashMap::from([(
        id.into(),
        TaskResult {
            success: true,
            output: values.to_string(),
            error: None,
            duration_ms: 1,
        },
    )]);
    let c = ctx(&rows);
    let case = Case::new("battery".into(), c.now, None, &[], Insights::collect(&c));
    let panels = case.visible_panels(Area::Hardware, |s| s == id);
    assert_eq!(panels.len(), 2);
    assert_eq!(panels[0].points.len(), 2);
    assert_eq!(panels[0].points[0].value, "42500 / 41000 mWh");
    assert_eq!(panels[0].points[1].state, State::Unavailable);
    assert_eq!(panels[1].points.len(), 1);
    assert_eq!(panels[1].points[0].value, "59000 / 66000 mWh");
    let mut browser = Browse::new(id);
    browser.apply(panels[0].points[1].choice.clone());
    let data = &case.insights.measurements.facts[id].dataset;
    assert!(browser.page(data, None).unwrap().lines[1].selected);
    assert!(
        browser
            .page(&capture(id, &values), None)
            .unwrap()
            .selection_missing
    );
}
