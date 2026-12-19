//! A History worker prepares the expandable comparison once. The host only
//! selects bounded pages of the original outputs and renders a few rows.

use crate::TaskDiffDetail;
use std::borrow::Cow;
use wfdiag_native_projection::json_diff::{
    DifferenceCollector, HistoryDifference, JsonDifference, MAX_VISIBLE_JSON_DIFFERENCES,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputSide {
    Previous,
    Current,
}

#[derive(Debug)]
pub struct OutputPage<'a> {
    pub text: &'a str,
    pub index: usize,
    pub pages: usize,
}

#[derive(Debug)]
pub struct TaskDiffProjection {
    pub detail: TaskDiffDetail,
    pub rows: Vec<HistoryDifference>,
    pub count: Option<usize>,
    // Successful outputs borrow the original. For a failed collection format
    // the reason and any partial output once, on the worker.
    previous_failure: Option<String>,
    current_failure: Option<String>,
}

impl std::ops::Deref for TaskDiffProjection {
    type Target = TaskDiffDetail;
    fn deref(&self) -> &Self::Target {
        &self.detail
    }
}

impl From<TaskDiffDetail> for TaskDiffProjection {
    fn from(detail: TaskDiffDetail) -> Self {
        let diffs = detail.collect_differences(MAX_VISIBLE_JSON_DIFFERENCES);
        let count = diffs.as_ref().map(DifferenceCollector::total);
        let rows = diffs
            .into_iter()
            .flat_map(DifferenceCollector::into_rows)
            .map(JsonDifference::history_row)
            .collect();
        let failure = |text: Cow<'_, str>| match text {
            Cow::Borrowed(_) => None,
            Cow::Owned(text) => Some(text),
        };
        Self {
            previous_failure: failure(detail.previous_text()),
            current_failure: failure(detail.current_text()),
            detail,
            rows,
            count,
        }
    }
}

impl TaskDiffProjection {
    #[must_use]
    pub fn page(&self, side: OutputSide, page: usize) -> OutputPage<'_> {
        const BYTES: usize = 4096;
        let text = match side {
            OutputSide::Previous => self
                .previous_failure
                .as_deref()
                .unwrap_or(&self.detail.previous_output),
            OutputSide::Current => self
                .current_failure
                .as_deref()
                .unwrap_or(&self.detail.current_output),
        };
        let pages = text.len().div_ceil(BYTES).max(1);
        let index = page.min(pages - 1);
        let start = index * BYTES;
        let end = (start + BYTES).min(text.len());
        OutputPage {
            text: &text[text.floor_char_boundary(start)..text.floor_char_boundary(end)],
            index,
            pages,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counts_every_change_but_bounds_the_display_and_preserves_every_raw_byte() {
        let text = format!("{}🪟{}", "a".repeat(4085), "🪟".repeat(5000));
        let previous = json!({"value":text, "list":[]}).to_string();
        let current = json!({"value":"short","list":(1..50).collect::<Vec<_>>()} ).to_string();
        let view = TaskDiffProjection::from(TaskDiffDetail {
            task_id: "event_logs".into(),
            previous_output: previous.clone(),
            current_output: current.clone(),
            previous_error: None,
            current_error: None,
        });
        assert_eq!(view.count, Some(50));
        assert_eq!(view.rows.len(), MAX_VISIBLE_JSON_DIFFERENCES);
        assert!(view.rows[0].label.contains('…'));
        assert!(view.rows.iter().all(|row| row.label.len() < 1400));
        for (side, expected) in [
            (OutputSide::Previous, previous),
            (OutputSide::Current, current),
        ] {
            let last = view.page(side, usize::MAX);
            assert_eq!(last.index + 1, last.pages);
            let joined: String = (0..last.pages)
                .map(|index| {
                    let page = view.page(side, index);
                    assert!(page.text.len() <= 4099);
                    page.text
                })
                .collect();
            assert_eq!(joined, expected);
        }
    }

    #[test]
    fn unstructured_and_failed_results_are_available_as_raw_pages() {
        let view = TaskDiffProjection::from(TaskDiffDetail {
            task_id: "sample".into(),
            previous_output: "partial".into(),
            current_output: "raw".into(),
            previous_error: Some("timeout".into()),
            current_error: None,
        });
        assert!(view.count.is_none());
        assert_eq!(view.rows, [] as [HistoryDifference; 0]);
        let page = view.page(OutputSide::Previous, 0);
        assert!(page.text.contains("timeout") && page.text.contains("partial"));
        assert_eq!(view.page(OutputSide::Current, 0).text, "raw");
    }
}
