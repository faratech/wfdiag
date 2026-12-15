//! Local per-application evidence. Names are hints. Only a consistent
//! executable location joins independent Windows failure records.
use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Accept a complete, displayable executable name only. Never truncate a
/// machine value into a different image or interpret a command line.
#[must_use]
pub fn image_name(raw: &str) -> Option<String> {
    if !(5..=128).contains(&raw.len()) || raw != raw.trim()
        || raw.chars().any(|c| c.is_control() || matches!(c,
            '\\' | '/' | ':' | '"' | '|' | '<' | '>' | '*' | '?' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    let name = raw.to_lowercase();
    std::path::Path::new(&name)
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("exe"))
        .then_some(name)
}

fn location(name: &str, path: &str) -> Option<[u8; 32]> {
    if !(5..=32767).contains(&path.len())
        || !matches!(
            path.as_bytes(),
            [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
        )
        || path.chars().any(char::is_control)
        || path.split('\\').any(|part| matches!(part, "." | ".." | ""))
        || image_name(path.rsplit('\\').next()?)? != name
    {
        return None;
    }
    // Do not persist another raw path alongside the local assessment.
    Some(Sha256::digest(path.to_lowercase().as_bytes()).into())
}

fn version(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    (s.len() <= 48
        && s.split('.').count() <= 6
        && s.split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
    .then(|| s.to_owned())
}

/// Opaque selector validated against retained evidence before use.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Identity {
    image: String,
    location: Option<[u8; 32]>,
    isolated: Option<(Timestamp, u64, Option<String>)>,
}
impl Identity {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.image
    }
    #[must_use]
    pub const fn isolated(&self) -> bool {
        self.isolated.is_some()
    }
}

/// A Windows Error Reporting entry is separate corroboration. It is never
/// counted as another crash or hang.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Failure {
    pub at: Timestamp,
    pub id: Identity,
    pub code: u64,
    pub version: Option<String>,
}

/// One interpretation shared by incident, recording and application views.
/// A legacy application event may have a display label but no usable image.
pub(super) struct ApplicationEvent {
    pub title: &'static str,
    pub display: String,
    pub failure: Option<Failure>,
}

impl ApplicationEvent {
    pub(super) fn parse(data: &Value, source: &str, code: u64, at: Timestamp) -> Option<Self> {
        let (name, build) = match (source, code) {
            ("Application Error", 1000) | ("Application Hang", 1002) => (
                data.get("AppName")
                    .or_else(|| data.get("ExeFileName"))
                    .unwrap_or(&data["Data1"]),
                data.get("AppVersion")
                    .or_else(|| data.get("ExeVersion"))
                    .unwrap_or(&data["Data2"]),
            ),
            ("Windows Error Reporting", 1001)
                if matches!(
                    data["EventName"].as_str(),
                    Some(
                        "APPCRASH"
                            | "BEX"
                            | "BEX64"
                            | "AppHangB1"
                            | "AppHangXProcB1"
                            | "MoAppCrash"
                            | "MoAppHang"
                    )
                ) =>
            {
                (&data["P1"], &data["P2"])
            }
            _ => return None,
        };
        let title = match code {
            1000 => "App crash",
            1002 => "App stopped responding",
            _ => "Windows error report",
        };
        let failure = name
            .as_str()
            .and_then(image_name)
            .map(|image| Failure::from_image(data, image, build, code, at));
        // A generic error report has no application identity. Neither its
        // bucket nor an arbitrary parameter is an executable name.
        if code == 1001 && failure.is_none() {
            return None;
        }
        let display = if failure.is_some() {
            name.as_str()?.to_owned()
        } else {
            super::evidence::string(&data["AppName"])
                .filter(|label| !label.contains(['\\', '/', ':']))
                .unwrap_or_else(|| source.to_owned())
        };
        Some(Self {
            title,
            display,
            failure,
        })
    }
}

impl Failure {
    fn from_image(data: &Value, image: String, build: &Value, code: u64, at: Timestamp) -> Self {
        let version = version(build);
        let location = ["AppPath", "ExeFilePath", "ApplicationPath", "ExeFileName"]
            .into_iter()
            .find_map(|key| data[key].as_str())
            .and_then(|p| location(&image, p));
        let isolated = location.is_none().then(|| (at, code, version.clone()));
        Self {
            at,
            id: Identity {
                image,
                location,
                isolated,
            },
            code,
            version,
        }
    }

    #[must_use]
    pub fn description(&self) -> String {
        let what = match self.code {
            1000 => "Crash",
            1002 => "Hang",
            _ => "Windows error report",
        };
        format!(
            "{} UTC · {what} · Event {} · {}",
            self.at.format("%Y-%m-%d %H:%M:%S"),
            self.code,
            self.version
                .as_ref()
                .map_or_else(|| "Version unknown".into(), |v| format!("Version {v}"))
        )
    }
}

/// Process name seen among resource leaders near a user mark. This is
/// independent of the instance or path from any Windows error event.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MarkLead {
    pub at: Timestamp,
    pub image: String,
    pub cpu: bool,
    pub memory: bool,
    pub gpu: bool,
}
impl MarkLead {
    #[must_use]
    pub fn description(&self) -> String {
        let fields = [
            (self.cpu, "CPU"),
            (self.memory, "memory"),
            (self.gpu, "GPU"),
        ]
        .into_iter()
        .filter_map(|(seen, label)| seen.then_some(label))
        .collect::<Vec<_>>();
        format!(
            "{} UTC · Among the leaders for {} within 10 seconds of this mark.",
            self.at.format("%Y-%m-%d %H:%M:%S"),
            fields.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_failure(data: &Value, source: &str, code: u64, at: Timestamp) -> Option<Failure> {
        ApplicationEvent::parse(data, source, code, at)?.failure
    }

    #[test]
    fn paths_split_names_and_missing_locations_stay_ungrouped() {
        let parse = |t, path: &str| {
            parse_failure(
                &json!({"AppName":"Test.EXE","AppVersion":"2.6.3.0","AppPath":path}),
                "Application Hang",
                1002,
                Timestamp::from_secs(t),
            )
            .unwrap()
        };
        let x = parse(1, r"C:\private\test.exe");
        assert_eq!(x.id, parse(2, r"c:\PRIVATE\test.EXE").id);
        assert_ne!(x.id, parse(2, r"D:\other\test.exe").id);
        assert_ne!(parse(1, "").id, parse(2, "").id);
        assert!(parse(1, r"C:\private\something.exe").id.isolated());
        assert!(!serde_json::to_string(&x).unwrap().contains("private"));
        assert!(x.description().contains("2.6.3.0"));
    }

    #[test]
    fn no_arguments_paths_free_text_or_unsupported_error_reports() {
        for raw in [
            "demo.exe /arg",
            r"C:\demo.exe",
            "bad\n.exe",
            "x\u{202e}a.exe",
            "unknown",
        ] {
            assert!(image_name(raw).is_none());
        }
        let at = Timestamp::from_secs(1);
        let data = json!({"EventName":"APPCRASH","P1":"demo.exe","P2":"private note"});
        let wer = parse_failure(&data, "Windows Error Reporting", 1001, at).unwrap();
        assert!(wer.version.is_none() && wer.id.isolated());
        assert!(parse_failure(&data, "Windows Error Reporting", 1000, at).is_none());
        assert!(
            parse_failure(
                &json!({"Data1":"other.exe"}),
                "Windows Error Reporting",
                1001,
                at
            )
            .is_none()
        );
    }
}
