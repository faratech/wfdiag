//! Scope advice to the selected symptom. Device labels are local evidence.
//! A shared service or device inventory does not make every row relevant.
use super::{Case, RuleState, Symptom};
use crate::{DetectCtx, IssueStatus, issue_detector::json_u64};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    Queue,
    Printer,
    Sound,
    Bluetooth,
    Network,
    Display,
}

impl DeviceKind {
    fn from_class(value: &Value) -> Option<Self> {
        match value.as_str()?.to_ascii_lowercase().as_str() {
            "printer" | "printqueue" => Some(Self::Printer),
            "media" | "audioendpoint" => Some(Self::Sound),
            "bluetooth" => Some(Self::Bluetooth),
            "net" => Some(Self::Network),
            "display" => Some(Self::Display),
            _ => None,
        }
    }

    fn matches(self, symptom: Symptom) -> bool {
        matches!(
            (self, symptom),
            (Self::Queue | Self::Printer, Symptom::Printer)
                | (Self::Sound | Self::Bluetooth, Symptom::Audio)
                | (Self::Network, Symptom::Internet)
                | (Self::Display, Symptom::Gaming)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceKey {
    pub kind: DeviceKind,
    pub name: String,
}

impl DeviceKey {
    #[must_use]
    pub fn label(&self) -> String {
        let kind = match self.kind {
            DeviceKind::Queue => "Queue",
            DeviceKind::Printer => "Printer",
            DeviceKind::Sound => "Audio",
            DeviceKind::Bluetooth => "Bluetooth",
            DeviceKind::Network => "Adapter",
            DeviceKind::Display => "Display",
        };
        format!("{kind} · {}", self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Device {
    key: DeviceKey,
    code: Option<u64>,
    offline: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusEvidence {
    devices: Vec<Device>,
    stopped: Vec<Symptom>,
}

impl FocusEvidence {
    pub(super) fn collect(ctx: &DetectCtx<'_>) -> Self {
        let mut evidence = Self::default();
        if let Some(data) = ctx.cached_task_json("services") {
            for row in data.as_array().into_iter().flatten() {
                if row["StartMode"] != "Auto" || row["State"] != "Stopped" {
                    continue;
                }
                let symptom = match row["Name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "spooler" => Symptom::Printer,
                    "audiosrv" => Symptom::Audio,
                    "bits" | "wuauserv" => Symptom::Update,
                    _ => continue,
                };
                if !evidence.stopped.contains(&symptom) {
                    evidence.stopped.push(symptom);
                }
            }
        }
        for source in ["printer", "media_devices", "device_errors"] {
            let Some(data) = ctx.cached_task_json(source) else {
                continue;
            };
            for row in data.as_array().into_iter().flatten().take(256) {
                let kind = if source == "printer" {
                    DeviceKind::Queue
                } else if let Some(kind) = DeviceKind::from_class(&row["PNPClass"]) {
                    kind
                } else {
                    continue;
                };
                let Some(name) = super::evidence::string(&row["Name"]).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let key = DeviceKey { kind, name };
                let code = crate::issue_detector::device_code(row)
                    .filter(|code| *code > 0)
                    .map(u64::from);
                if let Some(existing) = evidence.devices.iter_mut().find(|d| d.key == key) {
                    existing.code = existing.code.or(code);
                } else if evidence
                    .devices
                    .iter()
                    .filter(|d| d.key.kind == kind)
                    .count()
                    < 32
                {
                    evidence.devices.push(Device {
                        key,
                        code,
                        offline: kind == DeviceKind::Queue
                            && (row["WorkOffline"] == true
                                || json_u64(&row["PrinterStatus"]) == Some(7)),
                    });
                }
            }
        }
        evidence
    }
}

impl Case {
    #[must_use]
    pub fn devices(&self) -> Vec<DeviceKey> {
        let Some(symptom @ (Symptom::Printer | Symptom::Audio)) = self.symptom else {
            return vec![];
        };
        self.insights
            .focus
            .devices
            .iter()
            .filter(|d| d.key.kind.matches(symptom))
            .map(|d| d.key.clone())
            .collect()
    }

    fn matches_device(&self, symptom: Symptom, device: &Device) -> bool {
        device.key.kind.matches(symptom)
            && self
                .device
                .as_ref()
                .is_none_or(|selected| *selected == device.key)
    }

    /// Scope headlines, next steps and both explanation paths consistently.
    /// Global health and critical warnings remain independent.
    #[must_use]
    pub fn relevant(&self, id: &str) -> bool {
        self.applies(id, &self.insights.focus, false)
    }

    /// Whether a rule's clean or unverified result belongs to this case.
    /// `relevant` needs positive evidence for the symptom or device, so it
    /// can never accept a clean or missing device-scoped rule; a completed
    /// or failed check is still in scope.
    #[must_use]
    pub fn in_scope(&self, id: &str) -> bool {
        self.applies(id, &self.insights.focus, true)
    }

    /// Compare both sides in the selected scope. A healthy inventory can
    /// establish a baseline without a warning, but a detected condition must
    /// belong to this symptom and device on the side where it was observed.
    pub(super) fn comparable(&self, rule: &RuleState, evidence: &FocusEvidence) -> bool {
        self.applies(&rule.id, evidence, rule.status == IssueStatus::Ok)
    }

    fn applies(&self, id: &str, evidence: &FocusEvidence, clear: bool) -> bool {
        let Some(symptom) = self.symptom else {
            return true;
        };
        if !symptom.includes_rule(id) {
            return false;
        }
        match id {
            "stopped_services" => {
                (clear || evidence.stopped.contains(&symptom))
                    && !self
                        .device
                        .as_ref()
                        .is_some_and(|d| d.kind == DeviceKind::Bluetooth)
            }
            "device_manager_errors" if symptom != Symptom::Crash => {
                clear
                    || evidence.devices.iter().any(|d| {
                        self.matches_device(symptom, d) && d.code.is_some_and(|code| code != 22)
                    })
            }
            _ => true,
        }
    }

    /// Local-only guidance. Do not send these display names to AI or to
    /// reviewed public reports. No service start or device change is implied.
    #[must_use]
    pub fn device_advice(&self) -> Option<String> {
        let symptom = self.symptom?;
        if !matches!(symptom, Symptom::Printer | Symptom::Audio) {
            return None;
        }
        let mut devices = self
            .insights
            .focus
            .devices
            .iter()
            .filter(|d| self.matches_device(symptom, d));
        let device = devices.next();
        if self.device.is_some() && device.is_none() {
            return Some("The previously selected device is no longer listed. Check its connection or choose another device.".into());
        }
        if self.relevant("stopped_services") {
            return Some(if symptom==Symptom::Printer {
                "Print Spooler is stopped. Check its status in Services before retrying the selected queue."
            } else {
                "Windows Audio is stopped. Check this service before testing your sound output again."
            }.into());
        }
        if devices.next().is_some() {
            return Some(
                if symptom == Symptom::Printer {
                    "Which printer or queue is affected?"
                } else {
                    "Which audio or Bluetooth device is affected?"
                }
                .into(),
            );
        }
        let row = device?;
        let name = &row.key.name;
        if row.offline {
            return Some(format!(
                "{name} is marked offline. Check its connection and the queue’s offline setting, then try a test page."
            ));
        }
        if let Some(code) = row.code {
            if code == 22 {
                return Some(format!(
                    "{name} is disabled. Check whether that was intentional before changing it."
                ));
            }
            return Some(format!(
                "{name} reports device code {code}. Review that device in Device Manager, then recheck."
            ));
        }
        Some(match row.key.kind {
            DeviceKind::Bluetooth => format!(
                "Check that {name} is connected and paired. A Bluetooth service can be idle when unused."
            ),
            DeviceKind::Sound => format!("Select {name} in Sound settings and play a test sound."),
            _ => format!("Try a test page for {name}. Check for a paused queue or a stuck job."),
        })
    }
}
