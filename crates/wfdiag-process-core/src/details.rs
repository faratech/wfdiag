//! Display facts and short-lived local disclosures.
use crate::{Access, Key, Name, Priority};
use std::sync::Arc;
use zeroize::Zeroizing;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Need(u16);
impl Need {
    pub const NONE: Self = Self(0);
    pub const OWNER: Self = Self(1);
    pub const ELEVATED: Self = Self(2);
    pub const ARCH: Self = Self(4);
    pub const CLASS: Self = Self(8);
    pub const ECO: Self = Self(16);
    pub const IMAGE: Self = Self(32);
    pub const GPU: Self = Self(64);
    pub const NPU: Self = Self(128);
    pub const GPU_MEMORY: Self = Self(256);
    pub const NPU_MEMORY: Self = Self(512);
    pub const ADAPTERS: Self = Self(64 + 128 + 256 + 512);
    pub const COMMON: Self = Self(1 + 2 + 4 + 8 + 16 + 32);
    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    #[must_use]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
    #[must_use]
    pub const fn empty(self) -> bool {
        self.0 == 0
    }
}
impl std::ops::BitOr for Need {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd)]
pub enum ImageState {
    Present,
    Changed,
    Missing,
}
impl ImageState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Present => "Present",
            Self::Changed => "Updated on disk",
            Self::Missing => "Missing on disk",
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Accelerators {
    pub gpu: Option<f32>,
    pub npu: Option<f32>,
    pub gpu_bytes: Option<u64>,
    pub npu_bytes: Option<u64>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub owner: Option<Name>,
    pub elevated: Option<bool>,
    pub arch: Option<&'static str>,
    pub class: Option<Priority>,
    pub efficiency: Option<bool>,
    pub image: Option<ImageState>,
    pub adapters: Accelerators,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inspection {
    pub key: Key,
    pub path: Option<Arc<str>>,
    pub affinity: Option<(u16, u64, u64)>,
    pub access: Access,
    pub can_close: bool,
    pub denied: bool,
}
impl Inspection {
    #[must_use]
    pub fn is_owned(&self) -> bool {
        self.access == Access::Owned && !self.denied && self.key.known()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateField {
    CommandLine,
    Environment,
}
/// Never part of a process row, serialized data, audit entry or AI evidence.
pub struct Disclosure {
    pub key: Key,
    pub field: PrivateField,
    pub fields: Vec<(Zeroizing<String>, Zeroizing<String>)>,
}
impl std::fmt::Debug for Disclosure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Disclosure([private])")
    }
}

/// A missing or reset node primes only itself. Other engines stay valid.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn node_percent(
    baseline: &mut Option<i64>,
    current: Option<i64>,
    elapsed: std::time::Duration,
) -> Option<f32> {
    let old = std::mem::replace(baseline, current)?;
    let n = current?.checked_sub(old)?;
    if n < 0 || elapsed.is_zero() || elapsed.as_secs_f64() > 10.0 {
        return None;
    }
    Some(((n as f64) / (elapsed.as_secs_f64() * 100_000.)).clamp(0., 100.) as f32)
}

impl Disclosure {
    /// Parse an already authorized, complete UTF-16 environment. The pseudo
    /// variables starting with '=' have a second '=' as the separator.
    #[must_use]
    pub fn environment(key: Key, words: &[u16]) -> Option<Self> {
        if !key.known() || !words.ends_with(&[0, 0]) || words.len() > 131_072 {
            return None;
        }
        let mut fields = Vec::new();
        for entry in words[..words.len() - 2]
            .split(|w| *w == 0)
            .filter(|line| !line.is_empty())
        {
            let sep = entry
                .iter()
                .enumerate()
                .find(|(i, w)| *i > 0 && **w == u16::from(b'='))
                .map(|(i, _)| i)?;
            if fields.len() >= 4096 {
                return None;
            }
            let k = Zeroizing::new(String::from_utf16(&entry[..sep]).ok()?);
            let v = Zeroizing::new(String::from_utf16(&entry[sep + 1..]).ok()?);
            fields.push((k, v));
        }
        Some(Self {
            key,
            field: PrivateField::Environment,
            fields,
        })
    }
}

impl Accelerators {
    /// Merge only counters requested on this observation. A missing
    /// requested counter drops its stale value. An unrequested sibling stays.
    pub fn merge(&mut self, values: &Self, requested: Need) {
        if requested.has(Need::GPU) {
            self.gpu = values.gpu;
        }
        if requested.has(Need::NPU) {
            self.npu = values.npu;
        }
        if requested.has(Need::GPU_MEMORY) {
            self.gpu_bytes = values.gpu_bytes;
        }
        if requested.has(Need::NPU_MEMORY) {
            self.npu_bytes = values.npu_bytes;
        }
    }
}

/// A metadata sort and an inspector may consume different lanes of the
/// same captured frame. Charge each physical counter once per lifetime.
#[derive(Default)]
pub struct AdapterCache {
    serial: u64,
    measured: Need,
    values: Accelerators,
}
impl AdapterCache {
    pub fn missing(&mut self, serial: u64, need: Need) -> Need {
        if serial != self.serial {
            self.serial = serial;
            self.measured = Need::NONE;
            self.values = Accelerators::default();
        }
        need.and(Need::ADAPTERS).without(self.measured)
    }
    pub fn record(&mut self, requested: Need, values: &Accelerators) {
        self.measured = self.measured | requested;
        self.values.merge(values, requested);
    }
    #[must_use]
    pub const fn values(&self) -> &Accelerators {
        &self.values
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_fields_do_not_enter_debug_or_accept_partial_blocks() {
        let key = Key { pid: 3, created: 7 };
        let list: Vec<_> = "HELLO=private-value\0=C:=C:\\demo\0EMPTY=\0\0"
            .encode_utf16()
            .collect();
        let record = Disclosure::environment(key, &list).unwrap();
        assert_eq!(record.fields.len(), 3);
        assert_eq!(&*record.fields[0].1, "private-value");
        assert_eq!(&*record.fields[1].0, "=C:");
        assert!(!format!("{record:?}").contains("private-value"));
        assert!(Disclosure::environment(key, &list[..list.len() - 1]).is_none());
        assert!(Disclosure::environment(key, &[42, 0, 0]).is_none());
        assert!(Disclosure::environment(Key::default(), &list).is_none());
    }
    #[test]
    fn global_sort_then_selected_accelerator_does_not_resample_or_erase_a_sibling() {
        let mut c = AdapterCache::default();
        assert_eq!(c.missing(1, Need::GPU), Need::GPU);
        c.record(
            Need::GPU,
            &Accelerators {
                gpu: Some(0.),
                ..Accelerators::default()
            },
        );
        let remaining = c.missing(1, Need::ADAPTERS);
        assert_eq!(remaining, Need::NPU | Need::GPU_MEMORY | Need::NPU_MEMORY);
        c.record(
            remaining,
            &Accelerators {
                gpu_bytes: Some(2048),
                ..Accelerators::default()
            },
        );
        assert_eq!(c.values().gpu, Some(0.));
        assert_eq!(c.missing(1, Need::GPU), Need::NONE);
        assert_eq!(c.missing(2, Need::GPU), Need::GPU);
        assert_eq!(c.values().gpu, None);
        assert_eq!(c.values().gpu_bytes, None);
    }
    #[test]
    fn node_priming_reset_and_true_zero_are_independent() {
        use std::time::Duration;
        let mut n = None;
        let mut read = |val| node_percent(&mut n, val, Duration::from_secs(1));
        assert_eq!(read(Some(20)), None);
        assert_eq!(read(Some(20)), Some(0.));
        assert_eq!(read(Some(500_020)), Some(5.));
        assert_eq!(read(None), None);
        assert_eq!(read(Some(20)), None);
        assert_eq!(read(Some(10)), None);
    }
}
