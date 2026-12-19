//! Pure JSON leaf-diff projection for the native History screen.
//!
//! The legacy projection mirrors the observable contract of the shipping React
//! `useJsonDiff.ts` hook: malformed input has no structured projection,
//! objects use dot paths, arrays use bracketed indexes, null changes are
//! modifications, and type changes use JavaScript `typeof` names. The raw
//! Previous/Current payloads remain the caller's responsibility.

#![deny(unsafe_code)]

use serde_json::{Map, Value};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Comparison {
    JavaScript,
    Stored,
}

/// The shipping History screen shows at most twelve structured changes before
/// its "more changes" summary.
pub const MAX_VISIBLE_JSON_DIFFERENCES: usize = 12;

/// Closed set of leaf-change categories emitted by the shipping JSON diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonDifferenceKind {
    Added,
    Removed,
    Modified,
    TypeChanged,
}

/// The name and prior location of a row compared by identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedRow {
    pub name: String,
    pub previous_path: String,
}

/// One addressable JSON change.
///
/// Added values have no `old_value`; removed values have no `new_value`.
/// Modified and type-changed values carry both sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonDifference {
    pub path: String,
    /// Present for a keyed comparison whose source rows need distinct labels.
    pub matched_row: Option<Box<MatchedRow>>,
    pub kind: JsonDifferenceKind,
    pub old_value: Option<Value>,
    pub new_value: Option<Value>,
}

/// The bounded visual and accessibility text for a single History row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryDifference {
    pub label: String,
    pub previous: Option<String>,
    pub current: Option<String>,
}

// A single JSON leaf can contain the entire source file. A fixed-size
// writer stops serialization without allocating another copy of that file.
fn preview_value(value: &Value) -> String {
    let mut bytes = [0_u8; 512];
    let mut remaining = bytes.as_mut_slice();
    let truncated = serde_json::to_writer(&mut remaining, value).is_err();
    let used = 512 - remaining.len();
    let prefix = &bytes[..used];
    let mut rendered = match std::str::from_utf8(prefix) {
        Ok(s) => s.to_owned(),
        Err(error) => String::from_utf8_lossy(&prefix[..error.valid_up_to()]).into_owned(),
    };
    if truncated {
        rendered.push('…');
    }
    rendered
}

impl JsonDifference {
    #[must_use]
    pub fn history_row(mut self) -> HistoryDifference {
        fn bound(label: &mut String) {
            if label.len() > 256 {
                label.truncate(label.floor_char_boundary(256));
                label.push('…');
            }
        }
        bound(&mut self.path);
        if let Some(row) = &mut self.matched_row {
            bound(&mut row.previous_path);
            bound(&mut row.name);
        }
        let line = |path: &str, value: &Value| {
            let prefix = self
                .matched_row
                .as_ref()
                .map_or_else(String::new, |row| format!("{} · ", row.name));
            format!("{prefix}{path}: {}", preview_value(value))
        };
        let previous = self
            .matched_row
            .as_ref()
            .map_or(&self.path, |row| &row.previous_path);
        HistoryDifference {
            label: format_with(&self, preview_value),
            previous: self.old_value.as_ref().map(|v| line(previous, v)),
            current: self.new_value.as_ref().map(|v| line(&self.path, v)),
        }
    }

    #[must_use]
    pub fn formatted(&self) -> String {
        format_difference(self)
    }

    /// Render stored values without rounding 64-bit Windows counters.
    #[must_use]
    pub fn formatted_for_history(&self) -> String {
        format_with(self, Value::to_string)
    }
}

/// A summary only needs a count. A detail view needs the same count and a
/// small prefix. Delay copying values until we know that a row will be used.
#[derive(Debug)]
pub struct DifferenceCollector {
    limit: usize,
    total: usize,
    rows: Vec<JsonDifference>,
}

impl DifferenceCollector {
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            total: 0,
            rows: Vec::new(),
        }
    }

    pub fn record(&mut self, make: impl FnOnce() -> JsonDifference) {
        if self.total < self.limit {
            self.rows.push(make());
        }
        self.total += 1;
    }

    #[must_use]
    pub const fn total(&self) -> usize {
        self.total
    }

    #[must_use]
    pub fn into_rows(self) -> Vec<JsonDifference> {
        self.rows
    }

    pub fn compare_stored(&mut self, previous: &Value, current: &Value) {
        compare_values(Some(previous), Some(current), "", self, Comparison::Stored);
    }
}

/// Parse and compare two JSON strings.
///
/// `None` deliberately means at least one side was not valid JSON, matching the
/// React hook's raw-output-only fallback. `Some(Vec::new())` means both inputs
/// were valid JSON and had no observable leaf differences.
#[must_use]
pub fn find_json_differences(
    previous_json: &str,
    current_json: &str,
) -> Option<Vec<JsonDifference>> {
    let previous = serde_json::from_str::<Value>(previous_json).ok()?;
    let current = serde_json::from_str::<Value>(current_json).ok()?;
    Some(compare_json_values(&previous, &current))
}

/// Compare two already-parsed JSON values with the shipping hook's path and
/// classification rules.
#[must_use]
pub fn compare_json_values(previous: &Value, current: &Value) -> Vec<JsonDifference> {
    let mut differences = DifferenceCollector::new(usize::MAX);
    compare_values(
        Some(previous),
        Some(current),
        "",
        &mut differences,
        Comparison::JavaScript,
    );
    differences.into_rows()
}

/// Compare persisted diagnostic results using the same numeric and
/// container semantics as the History summary.
#[must_use]
pub fn compare_stored_values(previous: &Value, current: &Value) -> Vec<JsonDifference> {
    let mut differences = DifferenceCollector::new(usize::MAX);
    differences.compare_stored(previous, current);
    differences.into_rows()
}

/// Retain exact integer comparisons. A float spelling such as 1.0 can still
/// match an integer within the lossless range.
#[must_use]
pub fn stored_numbers_equal(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    const MAX_SAFE_F64_INTEGER: u64 = 9_007_199_254_740_991;

    if a == b {
        return true;
    }

    let a_is_integer = a.as_i64().is_some() || a.as_u64().is_some();
    let b_is_integer = b.as_i64().is_some() || b.as_u64().is_some();

    // Distinct JSON integers must stay distinct even when they are larger
    // than f64 can represent exactly.
    if a_is_integer && b_is_integer {
        return false;
    }

    let integer_is_safe = |n: &serde_json::Number| {
        n.as_i64()
            .map(|i| i.unsigned_abs() <= MAX_SAFE_F64_INTEGER)
            .or_else(|| n.as_u64().map(|u| u <= MAX_SAFE_F64_INTEGER))
            .unwrap_or(true)
    };

    if !integer_is_safe(a) || !integer_is_safe(b) {
        return false;
    }

    match (a.as_f64(), b.as_f64()) {
        // Exact equality is the point: this decides whether two stored JSON
        // numbers are the SAME value, not whether they are close enough.
        #[allow(clippy::float_cmp)]
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Format one difference exactly as the shipping History screen does.
#[must_use]
pub fn format_difference(difference: &JsonDifference) -> String {
    format_with(difference, javascript_stringify)
}

fn format_with(difference: &JsonDifference, stringify: fn(&Value) -> String) -> String {
    let stringify_optional =
        |value: Option<&Value>| value.map_or_else(|| "undefined".to_string(), stringify);
    match difference.kind {
        JsonDifferenceKind::Added => format!(
            "Added: {} = {}",
            difference.path,
            stringify_optional(difference.new_value.as_ref())
        ),
        JsonDifferenceKind::Removed => format!(
            "Removed: {} = {}",
            difference.path,
            stringify_optional(difference.old_value.as_ref())
        ),
        JsonDifferenceKind::Modified if let Some(row) = &difference.matched_row => format!(
            "Changed: {} from {} = {} to {} = {}",
            row.name,
            row.previous_path,
            stringify_optional(difference.old_value.as_ref()),
            difference.path,
            stringify_optional(difference.new_value.as_ref())
        ),
        JsonDifferenceKind::Modified => format!(
            "Changed: {} from {} to {}",
            difference.path,
            stringify_optional(difference.old_value.as_ref()),
            stringify_optional(difference.new_value.as_ref())
        ),
        JsonDifferenceKind::TypeChanged => format!(
            "Type changed: {} from {} to {}",
            difference.path,
            javascript_type_optional(difference.old_value.as_ref()),
            javascript_type_optional(difference.new_value.as_ref())
        ),
    }
}

/// Split a complete diff into the shipping screen's visible prefix and hidden
/// count. Invalid JSON is represented before this boundary by `None`.
#[must_use]
pub fn visible_differences(differences: &[JsonDifference]) -> (&[JsonDifference], usize) {
    let visible_count = differences.len().min(MAX_VISIBLE_JSON_DIFFERENCES);
    (
        &differences[..visible_count],
        differences.len() - visible_count,
    )
}

fn compare_values(
    previous: Option<&Value>,
    current: Option<&Value>,
    path: &str,
    differences: &mut DifferenceCollector,
    mode: Comparison,
) {
    let (Some(previous), Some(current)) = (previous, current) else {
        let kind = match (previous, current) {
            (None, Some(_)) => JsonDifferenceKind::Added,
            (Some(_), None) => JsonDifferenceKind::Removed,
            _ => return,
        };
        differences.record(|| JsonDifference {
            matched_row: None,
            path: root_path(path),
            kind,
            old_value: previous.cloned(),
            new_value: current.cloned(),
        });
        return;
    };

    // Serde equality implies identical values for both comparison modes.
    // Fast-path top-level equality only; running `previous == current` at every
    // recursion level would re-scan unchanged siblings O(depth) times along any
    // differing branch.
    if path.is_empty() && previous == current {
        return;
    }

    if mode == Comparison::Stored
        && matches!(
            (previous, current),
            (Value::Array(_), Value::Object(_)) | (Value::Object(_), Value::Array(_))
        )
    {
        differences.record(|| modified(path, previous, current));
        return;
    }
    if scalar_equal(previous, current, mode) {
        return;
    }

    // The React hook classifies every null/non-null transition as modified,
    // even when JavaScript `typeof` would otherwise differ.
    if previous.is_null() || current.is_null() {
        differences.record(|| modified(path, previous, current));
        return;
    }

    if javascript_type(previous) != javascript_type(current) {
        differences.record(|| JsonDifference {
            matched_row: None,
            path: root_path(path),
            kind: JsonDifferenceKind::TypeChanged,
            old_value: Some(previous.clone()),
            new_value: Some(current.clone()),
        });
        return;
    }

    if let (Value::Array(previous), Value::Array(current)) = (previous, current) {
        let count = previous.len().max(current.len());
        for index in 0..count {
            let current_path = format!("{path}[{index}]");
            compare_values(
                previous.get(index),
                current.get(index),
                &current_path,
                differences,
                mode,
            );
        }
        return;
    }

    // JavaScript reports both arrays and ordinary objects as `typeof object`.
    // Consequently an array-vs-object pair reaches the object-key walk rather
    // than becoming a type-changed leaf. Preserve that slightly surprising but
    // user-visible shipping behavior.
    if is_object_like(previous) && is_object_like(current) {
        for key in union_object_keys(previous, current) {
            let current_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            compare_values(
                object_like_get(previous, &key),
                object_like_get(current, &key),
                &current_path,
                differences,
                mode,
            );
        }
        return;
    }

    differences.record(|| modified(path, previous, current));
}

fn modified(path: &str, previous: &Value, current: &Value) -> JsonDifference {
    JsonDifference {
        matched_row: None,
        path: root_path(path),
        kind: JsonDifferenceKind::Modified,
        old_value: Some(previous.clone()),
        new_value: Some(current.clone()),
    }
}

fn root_path(path: &str) -> String {
    if path.is_empty() {
        "root".to_string()
    } else {
        path.to_string()
    }
}

fn scalar_equal(left: &Value, right: &Value, mode: Comparison) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Number(left), Value::Number(right)) if mode == Comparison::Stored => {
            stored_numbers_equal(left, right)
        }
        // Exact bit-equality is the contract here: JavaScript `===` on two
        // numbers is an exact comparison, so an epsilon would report equal
        // values that the shipping hook reports as changed.
        #[allow(clippy::float_cmp)]
        (Value::Number(left), Value::Number(right)) => left
            .as_f64()
            .zip(right.as_f64())
            .is_some_and(|(left, right)| left == right),
        (Value::String(left), Value::String(right)) => left == right,
        // Independently parsed arrays/objects are never reference-equal in the
        // React hook. Recursion below establishes structural equality instead.
        _ => false,
    }
}

fn javascript_type(value: &Value) -> &'static str {
    match value {
        Value::Null | Value::Array(_) | Value::Object(_) => "object",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
    }
}

fn javascript_type_optional(value: Option<&Value>) -> &'static str {
    value.map_or("undefined", javascript_type)
}

fn is_object_like(value: &Value) -> bool {
    matches!(value, Value::Array(_) | Value::Object(_))
}

fn union_object_keys(previous: &Value, current: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for key in object_like_keys(previous)
        .into_iter()
        .chain(object_like_keys(current))
    {
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

fn object_like_keys(value: &Value) -> Vec<String> {
    match value {
        Value::Array(values) => (0..values.len()).map(|index| index.to_string()).collect(),
        Value::Object(values) => javascript_object_keys(values),
        _ => Vec::new(),
    }
}

fn object_like_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Array(values) => javascript_array_index(key)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| values.get(index)),
        Value::Object(values) => values.get(key),
        _ => None,
    }
}

/// `Object.keys` puts canonical array-index property names first in ascending
/// order, followed by the remaining keys in insertion order.
fn javascript_object_keys(values: &Map<String, Value>) -> Vec<String> {
    let mut indexes = Vec::new();
    let mut ordinary = Vec::new();
    for key in values.keys() {
        if let Some(index) = javascript_array_index(key) {
            indexes.push((index, key.clone()));
        } else {
            ordinary.push(key.clone());
        }
    }
    indexes.sort_unstable_by_key(|(index, _)| *index);
    indexes
        .into_iter()
        .map(|(_, key)| key)
        .chain(ordinary)
        .collect()
}

fn javascript_array_index(key: &str) -> Option<u32> {
    if key == "0" {
        return Some(0);
    }
    if key.is_empty() || key.starts_with('0') {
        return None;
    }
    let index = key.parse::<u32>().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

/// JSON.stringify-compatible rendering for parsed JSON values.
///
/// In particular, numbers are compared and rendered as JavaScript `Number`
/// values rather than preserving `serde_json`'s wider integer representation.
fn javascript_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value
            .as_f64()
            .map_or_else(|| "null".to_string(), javascript_number_to_string),
        Value::String(value) => {
            serde_json::to_string(value).expect("serializing a JSON string cannot fail")
        }
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(javascript_stringify)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(values) => {
            let entries = javascript_object_keys(values)
                .into_iter()
                .filter_map(|key| {
                    values.get(&key).map(|value| {
                        let key = serde_json::to_string(&key)
                            .expect("serializing a JSON object key cannot fail");
                        format!("{key}:{}", javascript_stringify(value))
                    })
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{entries}}}")
        }
    }
}

/// Format a finite f64 with the notation thresholds used by ECMAScript's
/// Number-to-string operation. Rust's shortest decimal supplies the digits;
/// this function only applies the JavaScript fixed/scientific layout rules.
fn javascript_number_to_string(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }

    let negative = value.is_sign_negative();
    let decimal = value.abs().to_string();
    let (whole, fraction) = decimal
        .split_once('.')
        .map_or((decimal.as_str(), ""), |(whole, fraction)| {
            (whole, fraction)
        });
    let mut digits = format!("{whole}{fraction}");
    let mut scale = -i32::try_from(fraction.len()).expect("f64 decimal length fits in i32");

    let first_nonzero = digits.find(|character| character != '0').unwrap_or(0);
    digits.drain(..first_nonzero);
    while digits.ends_with('0') {
        digits.pop();
        scale += 1;
    }

    let digit_count = i32::try_from(digits.len()).expect("f64 decimal length fits in i32");
    let decimal_position = digit_count + scale;
    let magnitude = if decimal_position > 0 && decimal_position <= 21 {
        if digit_count <= decimal_position {
            let zero_count = usize::try_from(decimal_position - digit_count)
                .expect("non-negative fixed-decimal padding");
            format!("{digits}{}", "0".repeat(zero_count))
        } else {
            let split = usize::try_from(decimal_position).expect("positive decimal position");
            format!("{}.{}", &digits[..split], &digits[split..])
        }
    } else if decimal_position <= 0 && decimal_position > -6 {
        let zero_count =
            usize::try_from(-decimal_position).expect("non-negative fractional zero padding");
        format!("0.{}{digits}", "0".repeat(zero_count))
    } else {
        let mut scientific = digits[..1].to_string();
        if digits.len() > 1 {
            scientific.push('.');
            scientific.push_str(&digits[1..]);
        }
        let exponent = decimal_position - 1;
        if exponent >= 0 {
            format!("{scientific}e+{exponent}")
        } else {
            format!("{scientific}e{exponent}")
        }
    };

    if negative {
        format!("-{magnitude}")
    } else {
        magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed_differences(previous: &str, current: &str) -> Vec<JsonDifference> {
        find_json_differences(previous, current).expect("fixtures must be valid JSON")
    }

    #[test]
    fn malformed_input_uses_the_raw_output_fallback() {
        assert_eq!(find_json_differences("{bad json", "{}"), None);
        assert_eq!(find_json_differences("{}", "[unterminated"), None);
    }

    #[test]
    fn valid_identical_json_is_distinct_from_invalid_json() {
        assert_eq!(find_json_differences("null", "null"), Some(Vec::new()));
        assert_eq!(
            find_json_differences(
                r#"{"system":{"cpu":8},"items":[true,null]}"#,
                r#"{"system":{"cpu":8},"items":[true,null]}"#,
            ),
            Some(Vec::new())
        );
    }

    #[test]
    fn nested_object_changes_keep_shipping_paths_order_and_categories() {
        let differences = parsed_differences(
            r#"{"system":{"cpu":{"cores":8},"name":"old"},"removed":{"x":1}}"#,
            r#"{"system":{"cpu":{"cores":12},"name":"old","new":true},"added":[1,2]}"#,
        );

        assert_eq!(
            differences,
            vec![
                JsonDifference {
                    matched_row: None,
                    path: "system.cpu.cores".to_string(),
                    kind: JsonDifferenceKind::Modified,
                    old_value: Some(Value::from(8)),
                    new_value: Some(Value::from(12)),
                },
                JsonDifference {
                    matched_row: None,
                    path: "system.new".to_string(),
                    kind: JsonDifferenceKind::Added,
                    old_value: None,
                    new_value: Some(Value::Bool(true)),
                },
                JsonDifference {
                    matched_row: None,
                    path: "removed".to_string(),
                    kind: JsonDifferenceKind::Removed,
                    old_value: Some(serde_json::json!({"x": 1})),
                    new_value: None,
                },
                JsonDifference {
                    matched_row: None,
                    path: "added".to_string(),
                    kind: JsonDifferenceKind::Added,
                    old_value: None,
                    new_value: Some(serde_json::json!([1, 2])),
                },
            ]
        );
    }

    #[test]
    fn arrays_use_bracket_paths_and_whole_values_for_added_or_removed_slots() {
        let differences = parsed_differences(
            r#"[1,{"state":"old"},3,4]"#,
            r#"[1,{"state":"new"},3,{"replacement":true},5]"#,
        );

        assert_eq!(
            differences
                .iter()
                .map(|difference| (difference.path.as_str(), difference.kind))
                .collect::<Vec<_>>(),
            vec![
                ("[1].state", JsonDifferenceKind::Modified),
                ("[3]", JsonDifferenceKind::TypeChanged),
                ("[4]", JsonDifferenceKind::Added),
            ]
        );
        assert_eq!(differences[2].new_value, Some(Value::from(5)));

        let removed = parsed_differences("[1,2]", "[1]");
        assert_eq!(removed[0].path, "[1]");
        assert_eq!(removed[0].kind, JsonDifferenceKind::Removed);
        assert_eq!(removed[0].old_value, Some(Value::from(2)));
    }

    #[test]
    fn null_transitions_are_modified_before_type_classification() {
        let differences = parsed_differences("null", r#"{"ready":true}"#);
        assert_eq!(differences[0].kind, JsonDifferenceKind::Modified);
        assert_eq!(differences[0].path, "root");
        assert_eq!(
            differences[0].formatted(),
            r#"Changed: root from null to {"ready":true}"#
        );
    }

    #[test]
    fn primitive_type_changes_use_javascript_typeof_names() {
        let differences = parsed_differences("true", "42");
        assert_eq!(differences[0].kind, JsonDifferenceKind::TypeChanged);
        assert_eq!(
            differences[0].formatted(),
            "Type changed: root from boolean to number"
        );
    }

    #[test]
    fn array_to_object_uses_the_shipping_object_key_walk() {
        let differences = parsed_differences(r"[1]", r#"{"0":2,"extra":true}"#);
        assert_eq!(
            differences
                .iter()
                .map(|difference| (difference.path.as_str(), difference.kind))
                .collect::<Vec<_>>(),
            vec![
                ("0", JsonDifferenceKind::Modified),
                ("extra", JsonDifferenceKind::Added),
            ]
        );
    }

    #[test]
    fn javascript_object_key_order_puts_array_indexes_first() {
        let differences = parsed_differences(
            r#"{"b":0,"2":0,"1":0,"a":0,"01":0,"4294967294":0,"4294967295":0}"#,
            r#"{"b":1,"2":1,"1":1,"a":1,"01":1,"4294967294":1,"4294967295":1}"#,
        );
        assert_eq!(
            differences
                .iter()
                .map(|difference| difference.path.as_str())
                .collect::<Vec<_>>(),
            vec!["1", "2", "4294967294", "b", "a", "01", "4294967295"]
        );
    }

    #[test]
    fn paths_are_intentionally_unescaped_like_the_react_hook() {
        let differences = parsed_differences(r#"{"a.b":{"x":1}}"#, r#"{"a.b":{"x":2}}"#);
        assert_eq!(differences[0].path, "a.b.x");
    }

    #[test]
    fn formatting_matches_added_removed_and_modified_strings() {
        let differences = parsed_differences(
            r#"{"old":"gone","changed":"before"}"#,
            r#"{"changed":"after","new":{"ok":true}}"#,
        );
        assert_eq!(differences[0].formatted(), r#"Removed: old = "gone""#);
        assert_eq!(
            differences[1].formatted(),
            r#"Changed: changed from "before" to "after""#
        );
        assert_eq!(differences[2].formatted(), r#"Added: new = {"ok":true}"#);
    }

    #[test]
    fn native_changes_render_exact_values_even_inside_an_added_object() {
        use serde_json::json;
        let old = json!({"max": u64::MAX, "min": i64::MIN, "shape": [], "same": 1});
        let current = json!({"max": u64::MAX - 1, "min": i64::MIN + 1, "shape": {}, "same": 1.0, "new": {"counter": u64::MAX}});
        let changes = compare_stored_values(&old, &current);
        assert_eq!(changes.len(), 4);
        let display = |key| {
            changes
                .iter()
                .find(|d| d.path == key)
                .unwrap()
                .formatted_for_history()
        };
        assert!(display("max").contains("18446744073709551615 to 18446744073709551614"));
        assert!(display("min").contains("-9223372036854775808 to -9223372036854775807"));
        assert!(display("shape").contains("[] to {}"));
        assert!(display("new").contains("18446744073709551615"));
    }

    #[test]
    fn numbers_follow_javascript_precision_and_stringification() {
        // JSON.parse rounds both integers to the same JavaScript Number.
        assert_eq!(
            parsed_differences("9007199254740992", "9007199254740993").len(),
            0
        );
        assert_eq!(parsed_differences("-0", "0").len(), 0);
        assert_eq!(parsed_differences("1", "1.0").len(), 0);

        assert_eq!(javascript_number_to_string(1e20), "100000000000000000000");
        assert_eq!(javascript_number_to_string(1e21), "1e+21");
        assert_eq!(javascript_number_to_string(1e-6), "0.000001");
        assert_eq!(javascript_number_to_string(1e-7), "1e-7");
        assert_eq!(javascript_number_to_string(-0.0), "0");

        let changed = parsed_differences("9007199254740993", r#""large""#);
        assert_eq!(
            changed[0].formatted(),
            "Type changed: root from number to string"
        );
        let added = parsed_differences("{}", r#"{"large":9007199254740993}"#);
        assert_eq!(added[0].formatted(), "Added: large = 9007199254740992");
    }

    #[test]
    fn visible_projection_is_capped_at_twelve_with_an_exact_hidden_count() {
        let previous = format!(
            "[{}]",
            (0..15)
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let current = format!(
            "[{}]",
            (100..115)
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let differences = parsed_differences(&previous, &current);
        let (visible, hidden) = visible_differences(&differences);

        assert_eq!(visible.len(), MAX_VISIBLE_JSON_DIFFERENCES);
        assert_eq!(hidden, 3);
        assert_eq!(
            visible.first().map(|difference| difference.path.as_str()),
            Some("[0]")
        );
        assert_eq!(
            visible.last().map(|difference| difference.path.as_str()),
            Some("[11]")
        );

        let (visible, hidden) = visible_differences(&differences[..2]);
        assert_eq!(visible.len(), 2);
        assert_eq!(hidden, 0);
    }

    #[test]
    fn identical_nested_subtrees_are_skipped_regardless_of_key_order() {
        // Object equality is key-order-insensitive; the serde-equality fast
        // path must agree with the recursive walk on reordered objects.
        let differences = parsed_differences(
            r#"{"outer":{"a":1,"b":{"x":[1,2,{"deep":true}],"y":null},"c":"same"},"list":[1,{"k":"v"}]}"#,
            r#"{"list":[1,{"k":"v"}],"outer":{"c":"same","b":{"y":null,"x":[1,2,{"deep":true}]},"a":1}}"#,
        );
        assert!(differences.is_empty(), "got: {differences:?}");

        // Representation-only numeric differences still take the
        // JavaScript-equality path rather than the serde fast path.
        assert_eq!(parsed_differences(r#"{"n":1}"#, r#"{"n":1.0}"#).len(), 0);
    }

    #[test]
    fn large_identical_history_shaped_input_has_no_differences() {
        // Perf-shaped correctness: a large identical structure must diff to
        // empty via the fast path (no timing assertion; this only pins that
        // the skip stays correct at history-scan scale).
        let tasks: Vec<Value> = (0..120)
            .map(|index| {
                serde_json::json!({
                    "task": format!("task-{index}"),
                    "status": "ok",
                    "duration_ms": index * 7,
                    "details": {
                        "items": (0..40).map(|item| serde_json::json!({
                            "name": format!("item-{item}"),
                            "value": item,
                            "flags": [true, false, null],
                        })).collect::<Vec<_>>(),
                        "summary": "unchanged",
                    },
                })
            })
            .collect();
        let document = serde_json::json!({ "tasks": tasks, "version": 3 });
        let current = document.clone();
        assert_eq!(compare_json_values(&document, &current).len(), 0);

        // One deep leaf change is still found at its exact path.
        let mut changed = document.clone();
        changed["tasks"][57]["details"]["items"][13]["value"] = Value::from(999);
        let differences = compare_json_values(&document, &changed);
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].path, "tasks[57].details.items[13].value");
        assert_eq!(differences[0].kind, JsonDifferenceKind::Modified);
    }
}
