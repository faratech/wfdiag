//! The hosts collector keeps both the source file and its parsed aliases.
//! Compare mappings by hostname once. Keep text-only edits visible as well.
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use wfdiag_native_projection::json_diff::{
    DifferenceCollector, JsonDifference, JsonDifferenceKind,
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
/// shapes or ambiguous keys fall back to the ordinary lossless JSON walk.
pub(super) fn differences(
    previous: &str,
    current: &str,
    limit: usize,
) -> Option<DifferenceCollector> {
    let old: Hosts<'_> = serde_json::from_str(previous).ok()?;
    let new: Hosts<'_> = serde_json::from_str(current).ok()?;
    let mut places = HashMap::with_capacity(old.entries.len());
    for (i, entry) in old.entries.iter().enumerate() {
        if entry.hostname.is_empty() || places.insert(entry.hostname.as_ref(), i).is_some() {
            return None;
        }
    }
    let mut diffs = DifferenceCollector::new(limit);
    let mut seen = HashSet::with_capacity(new.entries.len());
    for (index, entry) in new.entries.iter().enumerate() {
        if entry.hostname.is_empty() || !seen.insert(entry.hostname.as_ref()) {
            return None;
        }
        if let Some(&prior) = places.get(entry.hostname.as_ref()) {
            let before = &old.entries[prior];
            if before.ip != entry.ip {
                diffs.record(|| JsonDifference {
                    path: format!("entries[{index}].ip"),
                    kind: JsonDifferenceKind::Modified,
                    old_value: Some(json!(before.ip)),
                    new_value: Some(json!(entry.ip)),
                });
            }
        } else {
            diffs.record(|| JsonDifference {
                path: format!("entries[{index}]"),
                kind: JsonDifferenceKind::Added,
                old_value: None,
                new_value: Some(entry.value()),
            });
        }
    }
    for (index, entry) in old.entries.iter().enumerate() {
        if !seen.contains(entry.hostname.as_ref()) {
            diffs.record(|| JsonDifference {
                path: format!("entries[{index}]"),
                kind: JsonDifferenceKind::Removed,
                old_value: Some(entry.value()),
                new_value: None,
            });
        }
    }
    if diffs.total() == 0 && old.content != new.content {
        diffs.record(|| JsonDifference {
            path: "content".into(),
            kind: JsonDifferenceKind::Modified,
            old_value: Some(Value::String(old.content.into_owned())),
            new_value: Some(Value::String(new.content.into_owned())),
        });
    }
    if old.path != new.path {
        diffs.record(|| JsonDifference {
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
        assert!(differences(&old, &document("ambiguous", &[a, a]), 12).is_none());
    }
}
