//! Read the tables already present in the local Windows battery report.
//! Installed batteries occupy different columns of one table. Capacity
//! history occupies different rows and can be a system-wide measurement.
use serde_json::{Value, json};
use wfdiag_native_issues::guidance::facts::battery_capacity;

// Simple regex-free parsing: extract text between td tags
// `tr_start` / `td_start` mirror the HTML tags they scan.
#[allow(clippy::similar_names)]
fn extract_tables(html: &str) -> Vec<Vec<Vec<String>>> {
    let mut tables = Vec::new();
    let mut current_pos = 0;

    while let Some(table_start) = html[current_pos..].find("<table") {
        let abs_start = current_pos + table_start;
        if let Some(table_end) = html[abs_start..].find("</table>") {
            let table_html = &html[abs_start..abs_start + table_end];
            let mut rows = Vec::new();
            let mut row_pos = 0;

            while let Some(tr_start) = table_html[row_pos..].find("<tr") {
                let abs_tr_start = row_pos + tr_start;
                if let Some(tr_end) = table_html[abs_tr_start..].find("</tr>") {
                    let row_html = &table_html[abs_tr_start..abs_tr_start + tr_end];
                    let mut cells = Vec::new();
                    let mut cell_pos = 0;

                    while let Some(td_start) = row_html[cell_pos..].find("<td") {
                        let abs_td_start = cell_pos + td_start;
                        if let Some(tag_end) = row_html[abs_td_start..].find('>') {
                            let content_start = abs_td_start + tag_end + 1;
                            if let Some(td_end) = row_html[content_start..].find("</td>") {
                                let cell_content = &row_html[content_start..content_start + td_end];
                                // Strip HTML tags and decode entities
                                let text = cell_content
                                    .replace("<br>", " ")
                                    .replace("<br/>", " ")
                                    .replace("&nbsp;", " ")
                                    .replace("&amp;", "&")
                                    .split('<')
                                    .filter_map(|s| s.split('>').next_back())
                                    .collect::<Vec<_>>()
                                    .join("")
                                    .trim()
                                    .to_string();
                                cells.push(text);
                                cell_pos = content_start + td_end;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                    row_pos = abs_tr_start + tr_end;
                } else {
                    break;
                }
            }
            if !rows.is_empty() {
                tables.push(rows);
            }
            current_pos = abs_start + table_end;
        } else {
            break;
        }
    }
    tables
}

fn installed(rows: &[Vec<String>]) -> Option<Vec<Value>> {
    let one = |key: &str| {
        let mut found = rows.iter().filter(|row| row[0].eq_ignore_ascii_case(key));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    };
    let design = one("design capacity")?;
    let full = one("full charge capacity")?;
    if !(2..=17).contains(&design.len()) || full.len() != design.len() {
        return None;
    }
    Some(
        design[1..]
            .iter()
            .zip(&full[1..])
            .map(
                |(rating, charge)| json!({"design_capacity":rating, "full_charge_capacity":charge}),
            )
            .collect(),
    )
}

/// The existing collector publishes a percentage for the last period only.
/// Unknown units stay in the report and never produce a made-up percentage.
fn health(period: &Value) -> Option<f64> {
    let full = u32::try_from(battery_capacity(&period["full_charge_capacity"])?).ok()?;
    let design = u32::try_from(battery_capacity(&period["design_capacity"])?).ok()?;
    Some((f64::from(full) * 100. / f64::from(design)).round())
}

pub(crate) fn parse(html: &str) -> Value {
    let tables = extract_tables(html);
    let mut summary = json!({"report_generated":true,"batteries":[]});
    let mut columns = tables.iter().filter_map(|table| installed(table));
    if let Some(packs) = columns.next()
        && columns.next().is_none()
    {
        summary["installed_packs"] = Value::Array(packs);
    }
    let mut properties = Vec::new();
    let mut periods = Vec::new();
    for row in tables.iter().flatten().filter(|row| row.len() >= 2) {
        let key = row[0].to_lowercase();
        if [
            "manufacturer",
            "chemistry",
            "design capacity",
            "full charge",
            "serial",
            "cycle",
        ]
        .iter()
        .any(|s| key.contains(s))
        {
            if key.contains("serial") {
                summary["serial_columns"] = json!(row.len() - 1);
            }
            properties.push(json!({"property":row[0],"value":row[1]}));
            continue;
        }
        let [period, full, rating] = row.as_slice() else {
            continue;
        };
        // Usage and runtime tables also contain energy values. A period has
        // two capacity fields. A missing field leaves that period incomplete.
        let capacity_or_missing = |s: &str| s.ends_with("mWh") || matches!(s, "" | "-" | "–");
        if period.bytes().any(|c| c.is_ascii_digit())
            && (full.ends_with("mWh") || rating.ends_with("mWh"))
            && capacity_or_missing(full)
            && capacity_or_missing(rating)
        {
            periods.push(
                json!({"period":period,"full_charge_capacity":full,"design_capacity":rating}),
            );
        }
    }
    summary["batteries"] = Value::Array(properties);
    if let Some(latest) = periods.last() {
        if let Some(pct) = health(latest) {
            summary["battery_health_percentage"] = json!(pct);
            summary["battery_health_status"] = json!(if pct >= 80. {
                "Good"
            } else if pct >= 60. {
                "Fair"
            } else {
                "Poor"
            });
        }
        summary["battery_capacity_history"] = Value::Array(periods);
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = "<table><tr><td>SERIAL NUMBER</td><td>one</td><td>two</td></tr>
        <tr><td>DESIGN CAPACITY</td><td>51,000 mWh</td><td>22,000 mWh</td></tr>
        <tr><td>FULL CHARGE CAPACITY</td><td>48,000 mWh</td><td>17,000 mWh</td></tr></table>";

    #[test]
    fn two_pack_columns_are_never_parsed_as_a_period() {
        let value = parse(TWO);
        assert_eq!(
            value["installed_packs"][1]["full_charge_capacity"],
            "17,000 mWh"
        );
        assert_eq!(value["installed_packs"][0]["design_capacity"], "51,000 mWh");
        assert_eq!(value["serial_columns"], 2);
        assert!(value.get("battery_health_percentage").is_none());
        assert!(value.get("battery_capacity_history").is_none());
        for html in [TWO.replace("<td>22,000 mWh</td>", ""), TWO.repeat(2)] {
            assert!(parse(&html).get("installed_packs").is_none());
        }
    }
    #[test]
    fn later_history_and_missing_capacity_remain_distinct_from_current_packs() {
        let sample = format!(
            "{TWO}<table>
            <tr><td>2026-11-01</td><td>65,700 mWh</td><td>73,000 mWh</td></tr>
            <tr><td>2026-11-02</td><td>58&nbsp;400 mWh</td><td>73,000 mWh</td></tr>
            <tr><td>2026-11-03</td><td>2:30</td><td>3,000 mWh</td></tr></table>"
        );
        let value = parse(&sample);
        assert_eq!(
            value["battery_capacity_history"].as_array().unwrap().len(),
            2
        );
        assert_eq!(value["battery_health_percentage"], 80.);
        assert!(
            parse(&sample.replace("58&nbsp;400 mWh", "-"))
                .get("battery_health_percentage")
                .is_none()
        );
    }
}
