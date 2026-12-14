//! Decode the XML returned by `EvtRender`. A missing required field invalidates
//! that record so the collector can mark the corresponding query incomplete.

use serde::Deserialize;
use serde_json::{Map, Value};
use wfdiag_native_issues::Timestamp;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EventRecord {
    pub source: String,
    pub code: u64,
    pub time_iso: String,
    pub time_secs: i64,
    pub level: Option<u64>,
    pub sample_message: String,
    pub event_data: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Event {
    system: System,
    #[serde(default)]
    event_data: EventData,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct System {
    provider: Provider,
    #[serde(rename = "EventID")]
    code: u64,
    time_created: Created,
    level: Option<u64>,
}

#[derive(Deserialize)]
struct Provider {
    #[serde(rename = "@Name")]
    name: String,
}

#[derive(Deserialize)]
struct Created {
    #[serde(rename = "@SystemTime")]
    time: String,
}

#[derive(Default, Deserialize)]
struct EventData {
    #[serde(default, rename = "Data")]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    #[serde(rename = "@Name")]
    name: Option<String>,
    #[serde(default, rename = "$text")]
    value: String,
}

impl EventRecord {
    pub(crate) fn parse(xml: &str) -> Option<Self> {
        let event: Event = quick_xml::de::from_str(xml).ok()?;
        let source = event.system.provider.name;
        if source.trim().is_empty() {
            return None;
        }
        let code = event.system.code;
        let time_iso = event.system.time_created.time;
        let time_secs = Timestamp::from_iso_string(&time_iso).ok()?.secs;
        let mut event_data = Map::new();
        let mut unnamed = 0;
        for field in event.event_data.fields {
            let name = field.name.unwrap_or_else(|| {
                unnamed += 1;
                format!("Data{unnamed}")
            });
            event_data.insert(name, Value::String(field.value.trim().to_owned()));
        }
        let summary = event_data
            .iter()
            .filter_map(|(key, value)| {
                let text = value.as_str()?;
                (!text.is_empty()).then(|| format!("{key}={text}"))
            })
            .take(6)
            .collect::<Vec<_>>()
            .join("; ");
        let sample_message = if summary.is_empty() {
            format!("{source} event {code}")
        } else {
            summary.chars().take(300).collect()
        };
        Some(Self {
            source,
            code,
            time_iso,
            time_secs,
            level: event.system.level,
            sample_message,
            event_data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: &str = r"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
        <System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{abc}'/>
        <EventID Qualifiers='0'>41</EventID><Level>1</Level>
        <TimeCreated SystemTime='2026-12-13T07:01:02.1234567Z'/></System>
        <EventData><Data Name='BugcheckCode'>55</Data><Data> a &amp; b </Data>
        <Data Name='empty'/></EventData></Event>";

    #[test]
    fn both_attribute_delimiters_decode_the_same_crash() {
        let event = EventRecord::parse(EVENT).expect("single quotes");
        assert_eq!(
            Some(&event),
            EventRecord::parse(&EVENT.replace('\'', "\"")).as_ref()
        );
        assert_eq!(event.source, "Microsoft-Windows-Kernel-Power");
        assert_eq!(event.code, 41);
        assert_eq!(event.level, Some(1));
        assert_eq!(event.event_data["BugcheckCode"], "55");
        assert_eq!(event.event_data["Data1"], "a & b");
        assert_eq!(event.event_data["empty"], "");
    }

    #[test]
    fn missing_or_malformed_required_fields_are_not_empty_search_results() {
        assert!(EventRecord::parse(&EVENT.replace("SystemTime=", "Other=")).is_none());
        assert!(EventRecord::parse(&EVENT.replace(">41<", ">bad<")).is_none());
        assert!(EventRecord::parse(&EVENT.replace("Name=", "OtherName=")).is_none());
        assert!(EventRecord::parse("<Event><System>").is_none());
    }
}
