//! Chronological observations. A count has no time coordinate until a
//! corresponding timestamp exists. Delay events do not name a boot by order.
use super::{Dataset, Datum, Item, MAX_ITEMS, Mark, Value, field, first, json_u64, rows};
use crate::guidance::evidence::time;
use std::collections::BTreeSet;

fn boot(out: &mut Dataset, v: &Value) {
    let mut seen = BTreeSet::new();
    for row in rows(&v["boots"]).iter().take(MAX_ITEMS) {
        let Some(at) = time(&row["time"]).filter(|&at| seen.insert(at)) else {
            continue;
        };
        let Some(ms) = json_u64(&row["boot_ms"]).filter(|&n| n > 0) else {
            out.partial = true;
            continue;
        };
        out.push(
            Item::new(
                format!("Boot · {} UTC", at.format("%Y-%m-%d %H:%M:%S")),
                format!("{ms} ms"),
                "Boot duration",
            )
            .mark(Mark::Rank(ms))
            .when(Some(at))
            .fields(
                row,
                &[
                    ("desktop_ms", "Desktop path · ms"),
                    ("post_boot_ms", "After desktop · ms"),
                ],
                false,
            ),
        );
    }
    out.items.sort_by_key(|i| std::cmp::Reverse(i.at));
    for row in rows(&v["delays"]).iter().take(MAX_ITEMS) {
        let Some(ms) = json_u64(&row["delay_ms"]) else {
            continue;
        };
        out.push(
            Item::new(
                field(row, "name").unwrap_or_else(|| "Delay".into()),
                format!("{ms} ms"),
                field(row, "kind").unwrap_or_else(|| "Reported delays".into()),
            )
            .mark(Mark::Rank(ms))
            .when(time(&row["time"])),
        );
    }
    out.clipped |= rows(&v["boots"]).len() + rows(&v["delays"]).len() > MAX_ITEMS;
}

fn updates(out: &mut Dataset, id: &str, v: &Value) {
    if id == "windows_update" {
        for (key, group) in [
            ("hotfix_details", "Installed hotfixes"),
            ("installed_updates", "Installed entries"),
            ("update_history", "Update history"),
        ] {
            out.clipped |= rows(&v[key]).len() > MAX_ITEMS;
            for r in rows(&v[key]).iter().take(MAX_ITEMS) {
                let name = first(r, &["HotFixID", "Title", "title", "Name", "KBArticleID"])
                    .unwrap_or_else(|| "Update record".into());
                let value = first(
                    r,
                    &[
                        "InstalledOn",
                        "InstalledDate",
                        "Date",
                        "date",
                        "Description",
                    ],
                )
                .unwrap_or_else(|| "Date unavailable".into());
                let when = time(&r["InstalledOn"]).or_else(|| time(&r["Date"]));
                out.push(Item::new(name, value, group).when(when).fields(
                    r,
                    &[
                        ("Description", "Description"),
                        ("ResultCode", "Result code"),
                        ("Caption", "Caption"),
                    ],
                    false,
                ));
            }
        }
        if let Some(count) = crate::issue_detector::pending_update_count(v) {
            out.push(Item::new(
                "Pending updates",
                count.to_string(),
                "Pending check",
            ));
        }
    } else {
        // Include attempts beyond the small set of groups used by the
        // overview. A missing package identity can never establish a match.
        let mut seen = BTreeSet::new();
        for (key, installed) in [("failures", false), ("successes", true)] {
            out.clipped |= rows(&v[key]).len() > MAX_ITEMS;
            for row in rows(&v[key]).iter().take(MAX_ITEMS) {
                let at = time(&row["time_secs"]).or_else(|| time(&row["time"]));
                let title = field(row, "update_title").unwrap_or_else(|| "Windows Update".into());
                let code = field(row, "error_code");
                let guid = field(row, "update_guid").map(|id| id.to_ascii_uppercase());
                if let (Some(id), Some(t)) = (&guid, at)
                    && !seen.insert((
                        id.clone(),
                        t,
                        installed,
                        code.clone(),
                        field(row, "event_id"),
                    ))
                {
                    continue;
                }
                let group = guid.unwrap_or_else(|| {
                    format!("Identity unavailable · record {}", out.items.len() + 1)
                });
                let (state, label) = super::super::facts::update_outcome(
                    installed,
                    crate::evidence::windows_update::postponed(row),
                );
                let mut result = label.to_owned();
                if let Some(code) = code {
                    result.push_str(" · ");
                    result.push_str(&code);
                }
                out.push(
                    Item::new(title, result, group)
                        .when(at)
                        .state(state)
                        .fields(
                            row,
                            &[
                                ("update_guid", "Update ID"),
                                ("event_id", "Event ID"),
                                ("error_code", "Result code"),
                            ],
                            false,
                        ),
                );
            }
        }
    }
    out.items.sort_by_key(|r| std::cmp::Reverse(r.at));
}
fn log(out: &mut Dataset, id: &str, v: &Value) {
    let source = match id {
        "event_codes_critical" => rows(&v["events"]),
        "minidump" => rows(&v["dumps"]),
        _ => rows(v),
    };
    out.clipped |= source.len() > MAX_ITEMS;
    for r in source.iter().take(MAX_ITEMS) {
        let item = match id {
            "minidump" => {
                let bug = &r["bugcheck"];
                let reason = first(bug, &["name", "symbol", "description"])
                    .unwrap_or_else(|| "Crash dump".into());
                let code = field(bug, "code").unwrap_or_else(|| "Stop code unavailable".into());
                Item::new(reason, code, "Crash reports")
                    .when(time(&r["created"]))
                    .fields(
                        bug,
                        &[
                            ("code", "Stop code"),
                            ("parameters", "Parameters"),
                            ("description", "Meaning"),
                            ("suspected_driver", "Possible contributor"),
                        ],
                        false,
                    )
                    .fields(
                        r,
                        &[("created", "Source time"), ("size", "Size in bytes")],
                        false,
                    )
                    .fields(r, &[("path", "Local dump path")], true)
            }
            "event_codes_critical" => {
                let Some(count) = json_u64(&r["count"]) else {
                    out.partial = true;
                    continue;
                };
                let group = field(r, "source").unwrap_or_else(|| "Unknown source".into());
                let code = field(r, "code").unwrap_or_else(|| "Unknown".into());
                Item::new(
                    format!("{group} · {code}"),
                    format!("{count} events"),
                    group,
                )
                .mark(Mark::Rank(count))
                .fields(
                    r,
                    &[
                        ("source", "Source"),
                        ("first", "First record"),
                        ("last", "Last record"),
                    ],
                    false,
                )
            }
            _ => {
                let source =
                    first(r, &["SourceName", "Source"]).unwrap_or_else(|| "Unknown source".into());
                let group = field(r, "LogFile").unwrap_or_else(|| "Windows logs".into());
                let code =
                    first(r, &["EventCode", "EventID"]).unwrap_or_else(|| "Unavailable".into());
                Item::new(source, format!("Event {code}"), group)
                    .when(time(&r["TimeGenerated"]))
                    .fields(
                        r,
                        &[
                            ("Type", "Level"),
                            ("EventCode", "Code"),
                            ("TimeGenerated", "Windows timestamp"),
                        ],
                        false,
                    )
                    .fields(r, &[("Message", "Description")], true)
            }
        };
        out.push(item);
    }
    if id != "event_codes_critical" {
        out.items.sort_by_key(|row| std::cmp::Reverse(row.at));
    }
}
pub(super) fn collect(out: &mut Dataset, id: &str, v: &Value, summary: &[Datum]) {
    match id {
        "boot_performance" => boot(out, v),
        "event_logs" | "event_codes_critical" | "minidump" => log(out, id, v),
        "windows_update" | "windows_update_events" => updates(out, id, v),
        "sleep_history" => {
            let pair = &v["pair"];
            if let (Some(start), Some(end)) = (time(&pair["sleep_at"]), time(&pair["wake_at"]))
                && end > start
                && time(&v["last_boundary"])
                    .is_none_or(|boundary| boundary < start || boundary > end)
            {
                let label = format!(
                    "{} – {} UTC",
                    start.format("%Y-%m-%d %H:%M:%S"),
                    end.format("%Y-%m-%d %H:%M:%S")
                );
                out.push(
                    Item::new(
                        label,
                        format!("{} seconds", end.secs - start.secs),
                        "Sleep interval",
                    )
                    .during(start, end)
                    .fields(
                        pair,
                        &[("kind", "Transition"), ("wake_source", "Wake source")],
                        false,
                    ),
                );
                out.push(
                    Item::new(
                        "Wake",
                        field(pair, "wake_source").unwrap_or_else(|| "No source reported".into()),
                        "Wake event",
                    )
                    .when(Some(end)),
                );
            }
        }
        "pending_reboot" | "dism_health" | "dism_scan_health" => {
            for d in summary {
                let mut row = Item::new(
                    &d.label,
                    &d.value,
                    if id == "pending_reboot" {
                        "Restart evidence"
                    } else {
                        "Windows image"
                    },
                )
                .state(d.state);
                if id != "pending_reboot" {
                    row = row.fields(
                        v,
                        &[
                            ("check", "Check"),
                            ("status", "Status"),
                            ("repairable", "Repairable"),
                            ("exit_code", "Exit code"),
                        ],
                        false,
                    );
                }
                out.push(row);
            }
        }
        _ => {}
    }
}
