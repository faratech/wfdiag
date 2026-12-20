//! Derive positions from exact offsets or dated observations, never row order.
use super::{Dataset, Item, Mark};
use crate::Timestamp;
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub start: f64,
    pub span: f64,
    pub label: String,
}
fn date(at: Timestamp) -> String {
    at.format("%Y-%m-%d %H:%M:%S")
}
impl Band {
    /// Keep the two observed endpoints together. Never draw a partial
    /// interval by clamping a missing endpoint to the chosen time window.
    #[allow(clippy::cast_precision_loss)]
    pub(in crate::guidance) fn timed(item: &Item, from: Timestamp, to: Timestamp) -> Option<Self> {
        let at = item.at?;
        let end = item.until.unwrap_or(at);
        if to <= from || at < from || end < at || end > to {
            return None;
        }
        let period = to.secs.checked_sub(from.secs)?;
        if period <= 0 {
            return None;
        }
        Some(Self {
            start: at.secs.checked_sub(from.secs)? as f64 / period as f64,
            span: end.secs.checked_sub(at.secs)? as f64 / period as f64,
            label: format!("{} – {} UTC", date(from), date(to)),
        })
    }
}
impl Dataset {
    /// Reported intervals only. A range is normalized after integer
    /// subtraction so adjacent addresses beyond 2^53 remain distinct.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn band(&self, item: &Item) -> Option<Band> {
        if let Mark::Interval { start, end } = item.mark {
            if self.partial || self.clipped {
                return None;
            }
            let mut left = start;
            let mut right = end;
            for other in self.items.iter().filter(|v| v.group == item.group) {
                let Mark::Interval { start: a, end: b } = other.mark else {
                    return None;
                };
                if a > b {
                    return None;
                }
                if item.ordinal != other.ordinal && a <= end && b >= start {
                    return None;
                }
                left = left.min(a);
                right = right.max(b);
            }
            if item.group.starts_with("Disk ") {
                left = 0;
            }
            let range = (u128::from(right) - u128::from(left) + 1) as f64;
            let n = u128::from(end) - u128::from(start) + 1;
            return Some(Band {
                start: (start - left) as f64 / range,
                span: n as f64 / range,
                label: format!("{} · {left} – {right} B", item.group),
            });
        }
        let from = self.items.iter().filter_map(|r| r.at).min()?;
        let to = self.items.iter().filter_map(|r| r.until.or(r.at)).max()?;
        Band::timed(item, from, to)
    }
}
