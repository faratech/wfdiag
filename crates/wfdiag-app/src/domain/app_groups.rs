//! Processes grouped into the apps a person recognises.
//!
//! Windows lists every process separately: a browser can be twenty of them.
//! The Performance page's "Using the most right now" shows apps instead:
//! processes with the same image name are one app, well-known images get
//! their product name, and Windows' own service processes are pooled as
//! "Windows background tasks". Only names are used, never a process action:
//! controls still target one verified lifetime.

use super::processes::core::{Key, Row};

/// One app and the processes behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct AppGroup {
    /// The name a person recognises: "Google Chrome", "Windows background tasks".
    pub name: String,
    /// Every process lifetime in the group, busiest first.
    pub keys: Vec<Key>,
    /// Summed processor share, when any member was measured.
    pub cpu: Option<f32>,
    /// Summed working set in bytes.
    pub memory: u64,
    /// Summed disk and other I/O, bytes per second, when measured.
    pub io: Option<u64>,
    /// The pooled Windows background group.
    pub background: bool,
}

/// The product name for a well-known image, or the image name without
/// `.exe`. Matching ignores case.
#[must_use]
pub fn friendly_name(image: &str) -> String {
    let stem = image
        .strip_suffix(".exe")
        .or_else(|| image.strip_suffix(".EXE"))
        .unwrap_or(image);
    let known = match stem.to_ascii_lowercase().as_str() {
        "chrome" => "Google Chrome",
        "msedge" => "Microsoft Edge",
        "firefox" => "Firefox",
        "ms-teams" | "teams" => "Microsoft Teams",
        "code" => "Visual Studio Code",
        "explorer" => "File Explorer",
        "msmpeng" | "mpdefendercoreservice" | "nissrv" => "Microsoft Defender",
        "onedrive" => "OneDrive",
        "outlook" | "olk" => "Outlook",
        "winword" => "Word",
        "excel" => "Excel",
        "powerpnt" => "PowerPoint",
        "spotify" => "Spotify",
        "discord" => "Discord",
        "slack" => "Slack",
        "steam" | "steamwebhelper" => "Steam",
        "searchhost" | "searchindexer" => "Windows Search",
        "wfdiag" => "WindowsForum Diagnostics",
        _ => return stem.to_owned(),
    };
    known.to_owned()
}

/// Windows' own background processes, pooled into one group.
fn is_background(stem: &str) -> bool {
    matches!(
        stem,
        "svchost"
            | "system"
            | "registry"
            | "smss"
            | "csrss"
            | "wininit"
            | "services"
            | "lsass"
            | "winlogon"
            | "fontdrvhost"
            | "dwm"
            | "spoolsv"
            | "wudfhost"
            | "dllhost"
            | "conhost"
            | "runtimebroker"
            | "sihost"
            | "taskhostw"
            | "ctfmon"
            | "audiodg"
            | "memory compression"
            | "secure system"
            | "idle"
            | "system idle process"
    )
}

/// Group rows into apps, busiest (by processor, then memory) first.
#[must_use]
pub fn group_by_app<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<AppGroup> {
    let mut groups: Vec<AppGroup> = Vec::new();
    for row in rows {
        let image = &row.sample.name.text;
        let stem = image
            .strip_suffix(".exe")
            .unwrap_or(image)
            .to_ascii_lowercase();
        let background = is_background(&stem);
        let name = if background {
            "Windows background tasks".to_owned()
        } else {
            friendly_name(image)
        };
        let index = groups
            .iter()
            .position(|g| g.name == name)
            .unwrap_or_else(|| {
                groups.push(AppGroup {
                    name,
                    keys: Vec::new(),
                    cpu: None,
                    memory: 0,
                    io: None,
                    background,
                });
                groups.len() - 1
            });
        let group = &mut groups[index];
        group.keys.push(row.sample.key);
        if let Some(cpu) = row.cpu {
            group.cpu = Some(group.cpu.unwrap_or(0.) + cpu);
        }
        group.memory = group.memory.saturating_add(row.sample.working_set);
        if let Some(io) = row.io_rate() {
            group.io = Some(group.io.unwrap_or(0).saturating_add(io));
        }
    }
    groups.sort_by(|a, b| {
        b.cpu
            .unwrap_or(0.)
            .total_cmp(&a.cpu.unwrap_or(0.))
            .then(b.memory.cmp(&a.memory))
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::super::processes::core::{Name, Sample};
    use super::*;

    fn row(name: &str, cpu: f32, memory: u64) -> Row {
        Row {
            sample: Sample {
                name: Name::new(name),
                working_set: memory,
                ..Sample::default()
            },
            cpu: Some(cpu),
            ..Row::default()
        }
    }

    #[test]
    fn processes_become_the_apps_people_recognise() {
        let rows = [
            row("chrome.exe", 2.0, 300),
            row("chrome.exe", 4.0, 700),
            row("svchost.exe", 1.0, 100),
            row("svchost.exe", 0.5, 100),
            row("Spotify.exe", 0.2, 400),
        ];
        let groups = group_by_app(rows.iter());
        assert_eq!(groups[0].name, "Google Chrome");
        assert_eq!(groups[0].keys.len(), 2);
        assert_eq!(groups[0].cpu, Some(6.0));
        assert_eq!(groups[0].memory, 1000);
        let background = groups.iter().find(|g| g.background).unwrap();
        assert_eq!(background.name, "Windows background tasks");
        assert_eq!(background.keys.len(), 2);
        assert!(groups.iter().any(|g| g.name == "Spotify"));
        assert_eq!(friendly_name("MsMpEng.exe"), "Microsoft Defender");
        assert_eq!(friendly_name("unknown-tool.exe"), "unknown-tool");
    }
}
