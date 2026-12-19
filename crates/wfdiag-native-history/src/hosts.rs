//! The hosts collector keeps both the source file and its parsed aliases.
//! Compare mappings by hostname once. Keep text-only edits visible as well.
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use wfdiag_native_projection::json_diff::{
    DifferenceCollector, JsonDifference, JsonDifferenceKind, MatchedRow,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosts<'a> {
    #[serde(borrow)]
    path: Cow<'a, str>,
    #[serde(borrow)]
    content: Cow<'a, str>,
    #[serde(borrow)]
    entries: Vec<Entry<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry<'a> {
    #[serde(borrow)]
    hostname: Cow<'a, str>,
    #[serde(borrow)]
    ip: Cow<'a, str>,
}

impl Entry<'_> {
    fn value(&self) -> Value {
        json!({"hostname":self.hostname, "ip":self.ip})
    }
}

/// Borrow ordinary hostnames and IPs directly from the two inputs. Unknown
/// shapes fall back to the ordinary lossless JSON walk. Repeated names
/// (notably localhost on both IP families) are normal hosts-file data.
pub(super) fn differences(
    previous: &str,
    current: &str,
    limit: usize,
) -> Option<DifferenceCollector> {
    let old: Hosts<'_> = serde_json::from_str(previous).ok()?;
    let new: Hosts<'_> = serde_json::from_str(current).ok()?;
    // Consume exact occurrences first. An incoming address cannot steal a
    // match from a later row of the same hostname. Link duplicate indices
    // rather than allocating a vector for every ordinary, unique entry.
    let mut exact = HashMap::with_capacity(old.entries.len());
    let mut next = vec![None; old.entries.len()];
    for (index, entry) in old.entries.iter().enumerate().rev() {
        if entry.hostname.is_empty() {
            return None;
        }
        next[index] = exact.insert((entry.hostname.as_ref(), entry.ip.as_ref()), index);
    }
    let mut used = vec![false; old.entries.len()];
    let mut unmatched = Vec::new();
    for (index, entry) in new.entries.iter().enumerate() {
        if entry.hostname.is_empty() {
            return None;
        }
        let key = (entry.hostname.as_ref(), entry.ip.as_ref());
        if let Some(prior) = exact.remove(&key) {
            used[prior] = true;
            if let Some(duplicate) = next[prior] {
                exact.insert(key, duplicate);
            }
        } else {
            unmatched.push(index);
        }
    }
    drop(exact);
    // Within each remaining group, pair old and new addresses in file
    // order. Excess occurrences become additions or removals.
    let mut by_name = HashMap::new();
    for (index, entry) in old.entries.iter().enumerate().rev() {
        if !used[index] {
            next[index] = by_name.insert(entry.hostname.as_ref(), index);
        }
    }
    let mut diffs = DifferenceCollector::new(limit);
    for index in unmatched {
        let entry = &new.entries[index];
        if let Some(prior) = by_name.remove(entry.hostname.as_ref()) {
            used[prior] = true;
            if let Some(duplicate) = next[prior] {
                by_name.insert(entry.hostname.as_ref(), duplicate);
            }
            diffs.record(|| JsonDifference {
                path: format!("entries[{index}].ip"),
                matched_row: Some(Box::new(MatchedRow {
                    name: entry.hostname.to_string(),
                    previous_path: format!("entries[{prior}].ip"),
                })),
                kind: JsonDifferenceKind::Modified,
                old_value: Some(json!(old.entries[prior].ip)),
                new_value: Some(json!(entry.ip)),
            });
        } else {
            diffs.record(|| JsonDifference {
                path: format!("entries[{index}]"),
                matched_row: None,
                kind: JsonDifferenceKind::Added,
                old_value: None,
                new_value: Some(entry.value()),
            });
        }
    }
    for (index, entry) in old.entries.iter().enumerate() {
        if !used[index] {
            diffs.record(|| JsonDifference {
                path: format!("entries[{index}]"),
                matched_row: None,
                kind: JsonDifferenceKind::Removed,
                old_value: Some(entry.value()),
                new_value: None,
            });
        }
    }
    if diffs.total() == 0 && old.content != new.content {
        diffs.record(|| JsonDifference {
            matched_row: None,
            path: "content".into(),
            kind: JsonDifferenceKind::Modified,
            old_value: Some(Value::String(old.content.into_owned())),
            new_value: Some(Value::String(new.content.into_owned())),
        });
    }
    if old.path != new.path {
        diffs.record(|| JsonDifference {
            matched_row: None,
            path: "path".into(),
            kind: JsonDifferenceKind::Modified,
            old_value: Some(Value::String(old.path.into_owned())),
            new_value: Some(Value::String(new.path.into_owned())),
        });
    }
    Some(diffs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(content: &str, entries: &[(&str, &str)]) -> String {
        let records = entries
            .iter()
            .map(|(hostname, ip)| json!({"hostname":hostname,"ip":ip}))
            .collect::<Vec<_>>();
        json!({"path":"hosts","entries":records,"content":content}).to_string()
    }

    #[test]
    fn moved_rows_keep_their_identity_and_comment_edits_remain_visible() {
        let a = ("a.test", "127.0.0.1");
        let b = ("b.test", "127.0.0.1");
        let old = document("old", &[a, b]);
        let changed = document("changed", &[("b.test", "0.0.0.0"), a]);
        let diffs = differences(&old, &changed, 12).unwrap().into_rows();
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "entries[0].ip");
        assert_eq!(diffs[0].kind, JsonDifferenceKind::Modified);
        let removed = differences(&old, &document("short", &[b]), 12)
            .unwrap()
            .into_rows();
        assert_eq!(removed[0].kind, JsonDifferenceKind::Removed);
        let comment = differences(&old, &document("new comment", &[a, b]), 12)
            .unwrap()
            .into_rows();
        assert_eq!(comment[0].path, "content");
        let counted = differences(&old, &changed, 0).unwrap();
        assert_eq!(counted.total(), 1);
        assert_eq!(counted.into_rows(), [] as [JsonDifference; 0]);
        let line = diffs.into_iter().next().unwrap().history_row();
        assert_eq!(
            line.previous.as_deref(),
            Some(r#"b.test · entries[1].ip: "127.0.0.1""#)
        );
        assert_eq!(
            line.current.as_deref(),
            Some(r#"b.test · entries[0].ip: "0.0.0.0""#)
        );
        assert!(line.label.contains("b.test") && line.label.contains("entries[1]"));
    }

    #[test]
    fn duplicate_addresses_cancel_one_for_one_before_pairing_edits() {
        let ipv4 = ("localhost", "127.0.0.1");
        let ipv6 = ("localhost", "::1");
        let new_ip = ("localhost", "192.0.2.1");
        let alias = ("test", "192.0.2.2");
        let old = document("before", &[ipv4, ipv6, ipv4, alias]);
        let inserted = document("inserted", &[new_ip, ipv6, alias, ipv4, ipv4]);
        let changes = differences(&old, &inserted, 12).unwrap().into_rows();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, JsonDifferenceKind::Added);
        assert_eq!(changes[0].new_value.as_ref().unwrap()["ip"], new_ip.1);
        let one_less = document("less", &[ipv4, alias, ipv6]);
        let changes = differences(&old, &one_less, 12).unwrap().into_rows();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, JsonDifferenceKind::Removed);
        let edited = document("edited", &[new_ip, ipv4, alias, ipv4]);
        let changes = differences(&old, &edited, 12).unwrap().into_rows();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].old_value, Some(json!("::1")));
        assert_eq!(changes[0].new_value, Some(json!("192.0.2.1")));
        assert_eq!(differences(&old, &edited, 0).unwrap().total(), 1);
        let comment = document("new comment", &[ipv4, ipv6, ipv4, alias]);
        assert_eq!(
            differences(&old, &comment, 1).unwrap().into_rows()[0].path,
            "content"
        );
        assert!(differences(&old, &document("empty", &[("", "0.0.0.0")]), 12).is_none());
    }
}
