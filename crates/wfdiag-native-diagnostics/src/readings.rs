//! What the collectors conclude from text and values Windows returned.
//! Nothing here calls Windows, so every rule is tested on any host.

use serde_json::{Value, json};
use std::fmt::Write as _;

/// The number of a line or field that ends in `0x…`.
fn trailing_hex(line: &str) -> Option<u32> {
    let digits = line.split_whitespace().next_back()?.strip_prefix("0x")?;
    u32::from_str_radix(digits, 16).ok()
}

/// Driver Verifier settings from `verifier /querysettings`. `None` when the
/// text holds no flags value: unread settings are not "off".
///
/// Each flag is listed as `[X]` or `[ ]` with its value, followed by a legend
/// line that also starts with `[X]`. Only the flags value says whether the
/// verifier is on. It is found by its shape, since its label is translated.
pub(crate) fn driver_verifier(output: &str) -> Option<Value> {
    let lines = || output.lines().map(str::trim);
    let flags = lines()
        .filter(|line| !line.starts_with('['))
        .find_map(trailing_hex)?;
    let enabled_flags: Vec<&str> = lines()
        .filter_map(|line| line.strip_prefix("[X]").map(str::trim))
        .filter(|flag| flag.starts_with("0x"))
        .collect();
    let boot_mode = section(output, "Boot Mode:").and_then(|values| values.into_iter().next());
    let drivers = section(output, "Verified Drivers:").map(|mut values| {
        values.retain(|name| !name.eq_ignore_ascii_case("None"));
        values
    });
    let status = match &drivers {
        _ if flags == 0 => "Inactive",
        Some(names) if names.is_empty() => "Active - No drivers specified",
        Some(_) => "Active - Monitoring drivers",
        None => "Active",
    };
    Some(json!({
        "enabled": flags != 0,
        "status": status,
        "verifier_flags": format!("0x{flags:08X}"),
        "enabled_flags": enabled_flags,
        "verified_drivers": drivers.unwrap_or_default(),
        "boot_mode": boot_mode.unwrap_or_default(),
        "raw_output": output,
    }))
}

/// The values under a heading: on its own line, or on the lines after it.
/// Blank lines separate the heading from its values and end the list.
fn section<'a>(output: &'a str, heading: &str) -> Option<Vec<&'a str>> {
    let mut lines = output.lines().map(str::trim);
    let inline = lines.find_map(|line| line.strip_prefix(heading))?.trim();
    let mut values = Vec::new();
    if !inline.is_empty() {
        values.push(inline);
    }
    let rest = lines.skip_while(|line| line.is_empty());
    values.extend(rest.take_while(|line| !line.is_empty() && !line.ends_with(':')));
    Some(values)
}

/// The text of a hosts file. Editors save it with a byte-order mark or in an
/// older code page. Neither may hide its entries or become part of one. The
/// encoding goes with it, because Windows may not read every one.
pub(crate) fn hosts_text(bytes: &[u8]) -> (String, &'static str) {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|b| unit(*b)).collect();
        (String::from_utf16_lossy(&units), "UTF-16")
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] | rest => (
            String::from_utf8_lossy(rest).into_owned(),
            if std::str::from_utf8(rest).is_ok() {
                "UTF-8"
            } else {
                "ANSI"
            },
        ),
    }
}

/// An OLE automation date (days since 1899-12-30, local time) as
/// `YYYY-MM-DD HH:MM:SS`. `None` for the placeholders Task Scheduler reports
/// for a task that never ran or has no next run: 0 and 1999-11-30.
pub(crate) fn ole_date(days: f64) -> Option<String> {
    const FIRST_REAL: f64 = 36_526.0; // 2000-01-01
    const LAST: f64 = 2_958_465.0; // 9999-12-31
    if !(FIRST_REAL..=LAST).contains(&days) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded above
    let seconds = (days * 86_400.0).round() as u64;
    let (day, time) = (seconds / 86_400, seconds % 86_400);
    // Civil date from a day count (Howard Hinnant), from 0000-03-01.
    let day = day + 693_899;
    let era = day / 146_097;
    let of_era = day % 146_097;
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let date = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year + era * 400 + u64::from(month <= 2);
    let mut text = format!("{year:04}-{month:02}-{date:02}");
    let _ = write!(
        text,
        " {:02}:{:02}:{:02}",
        time / 3_600,
        time / 60 % 60,
        time % 60
    );
    Some(text)
}

/// One reading for a PC with several processor packages: their mean load and
/// all their cores. The rest describes the first one.
pub(crate) fn merged_processors(
    rows: Vec<serde_json::Map<String, Value>>,
) -> Option<serde_json::Map<String, Value>> {
    let numbers = |key: &str| -> Vec<u64> {
        rows.iter()
            .filter_map(|row| row.get(key)?.as_u64())
            .collect()
    };
    let loads = numbers("LoadPercentage");
    let cores = numbers("NumberOfCores");
    let count = rows.len();
    let mut merged = rows.into_iter().next()?;
    if count > 1 {
        if !loads.is_empty() {
            let mean = loads.iter().sum::<u64>() / loads.len() as u64;
            merged.insert("LoadPercentage".into(), json!(mean));
        }
        if cores.len() == count {
            merged.insert("NumberOfCores".into(), json!(cores.iter().sum::<u64>()));
        }
    }
    Some(merged)
}

/// Where Windows records whether a startup entry is turned on.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ApprovalKey {
    /// The account's hive under `HKEY_USERS`; `None` for the whole PC.
    pub account: Option<String>,
    /// Keys below `Explorer\StartupApproved`, in the order to try.
    pub lists: &'static [&'static str],
}

/// `None` for entries Windows keeps no such choice for, such as `RunOnce`.
pub(crate) fn approval_key(location: &str, user_sid: Option<&str>) -> Option<ApprovalKey> {
    let place = location.trim().to_ascii_uppercase();
    if place == "COMMON STARTUP" {
        return Some(ApprovalKey {
            account: None,
            lists: &["StartupFolder"],
        });
    }
    if place == "STARTUP" {
        return Some(ApprovalKey {
            account: Some(user_sid?.to_owned()),
            lists: &["StartupFolder"],
        });
    }
    if !place.ends_with(r"\CURRENTVERSION\RUN") {
        return None;
    }
    if place.starts_with(r"HKLM\") {
        return Some(ApprovalKey {
            account: None,
            // A 32-bit entry can be listed under the plain key's name.
            lists: if place.contains("WOW6432NODE") {
                &["Run32"]
            } else {
                &["Run", "Run32"]
            },
        });
    }
    let account = place.strip_prefix(r"HKU\")?.split('\\').next()?;
    Some(ApprovalKey {
        account: Some(account.to_owned()),
        lists: &["Run"],
    })
}

/// A recorded choice: the entry's name, and the state Windows wrote for it.
type Choice = (String, Vec<u8>);

/// Whether a startup entry is turned on, from what each list in
/// [`ApprovalKey::lists`] recorded. Windows records a choice only once one was
/// made, so no record means on. `shared`: another entry has the same name and
/// place, one of them in each list. Which is which is not known, so then the
/// answer is `None` unless both have the same state.
pub(crate) fn startup_state(
    entry: &str,
    lists: &[(&str, Vec<Choice>)],
    shared: bool,
) -> Option<bool> {
    let states = lists.iter().map(|(list, recorded)| {
        let exact = |(name, _): &&Choice| name.eq_ignore_ascii_case(entry);
        // Folder items are recorded by file name, but listed without the
        // extension. Registry entries have the same name in both.
        let stem = |(name, _): &&Choice| {
            *list == "StartupFolder"
                && name
                    .rsplit_once('.')
                    .is_some_and(|(stem, _)| stem.eq_ignore_ascii_case(entry))
        };
        let found = recorded.iter().find(exact);
        let found = found.or_else(|| recorded.iter().find(stem));
        // An odd first byte means the entry is turned off.
        found.map(|(_, choice)| choice.first().map(|state| state % 2 == 0))
    });
    let states: Vec<Option<bool>> = if shared {
        states.map(|state| state.unwrap_or(Some(true))).collect()
    } else {
        states.flatten().collect()
    };
    let Some(first) = states.first() else {
        return Some(true);
    };
    first.filter(|_| states.iter().all(|other| other == first))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real output of Windows 11 with the verifier off, shortened.
    const OFF: &str = "\r\nVerifier Flags: 0x00000000\r\n\r\n  Standard Flags:\r\n\r\n    [ ] 0x00000001 Special pool.\r\n    [ ] 0x00000002 Force IRQL checking.\r\n\r\n    [X] Indicates flag is enabled.\r\n\r\n  Active Rule Classes:\r\n\r\n    None\r\n\r\n  Boot Mode:\r\n\r\n    Persistent\r\n\r\n  Rules:\r\n\r\n    All rules are using default settings\r\n\r\n  Verified Drivers:\r\n\r\n    None\r\n";

    #[test]
    fn the_legend_does_not_turn_the_verifier_on() {
        let off = driver_verifier(OFF).unwrap();
        assert_eq!(off["enabled"], false);
        assert_eq!(off["status"], "Inactive");
        assert_eq!(off["enabled_flags"], json!([]));
        assert_eq!(off["verified_drivers"], json!([]));
        assert_eq!(off["boot_mode"], "Persistent");
    }

    #[test]
    fn an_active_verifier_lists_its_flags_and_drivers() {
        let on = OFF
            .replace("0x00000000", "0x00000001")
            .replace("[ ] 0x00000001", "[X] 0x00000001")
            .replace(
                "Verified Drivers:\r\n\r\n    None",
                "Verified Drivers:\r\n\r\n    one.sys\r\n    two.sys\r\n\r\n    after",
            );
        let on = driver_verifier(&on).unwrap();
        assert_eq!(on["status"], "Active - Monitoring drivers");
        assert_eq!(on["enabled_flags"], json!(["0x00000001 Special pool."]));
        assert_eq!(on["verified_drivers"], json!(["one.sys", "two.sys"]));
        let inline =
            driver_verifier("Verifier Flags: 0x9\nVerified Drivers: a.sys\nb.sys").unwrap();
        assert_eq!(inline["verified_drivers"], json!(["a.sys", "b.sys"]));
        let bare = driver_verifier("Verifier Flags: 0x9\nVerified Drivers: None").unwrap();
        assert_eq!(bare["status"], "Active - No drivers specified");
    }

    #[test]
    fn unread_verifier_settings_are_not_reported_as_off() {
        assert!(driver_verifier("").is_none());
        assert!(driver_verifier("Access is denied.").is_none());
        assert!(driver_verifier("[X] 0x00000001 Special pool.").is_none());
        // Translated headings: the value is known, the driver list is not.
        let translated = driver_verifier("Überprüfungsflags: 0x00000001").unwrap();
        assert_eq!(translated["status"], "Active");
    }

    #[test]
    fn a_hosts_file_is_read_whatever_saved_it() {
        let line = "127.0.0.1 example.com";
        assert_eq!(hosts_text(line.as_bytes()), (line.into(), "UTF-8"));
        let marked = format!("\u{feff}{line}");
        assert_eq!(hosts_text(marked.as_bytes()).0, line);
        let wide: Vec<u8> = [0xFEFF]
            .into_iter()
            .chain(line.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(hosts_text(&wide), (line.into(), "UTF-16"));
        let old = [b"# caf\xE9\r\n".as_slice(), line.as_bytes()].concat();
        let (text, encoding) = hosts_text(&old);
        assert!(text.ends_with(line));
        assert_eq!(encoding, "ANSI");
    }

    #[test]
    fn task_dates_are_readable_and_placeholders_are_left_out() {
        assert_eq!(ole_date(0.0), None);
        assert_eq!(ole_date(36_494.0), None, "1999-11-30: never ran");
        assert_eq!(ole_date(f64::NAN), None);
        assert_eq!(ole_date(36_526.0).unwrap(), "2000-01-01 00:00:00");
        assert_eq!(ole_date(45_351.5).unwrap(), "2024-02-29 12:00:00");
        assert_eq!(ole_date(45_352.0).unwrap(), "2024-03-01 00:00:00");
        // 12:59:02 is not exact in days.
        let days = 46_354.0 + 46_742.0 / 86_400.0;
        assert_eq!(ole_date(days).unwrap(), "2026-11-28 12:59:02");
    }

    #[test]
    fn several_processors_are_read_as_one() {
        let row = |load: Value| {
            json!({"Name":"CPU","LoadPercentage":load,"NumberOfCores":8})
                .as_object()
                .cloned()
                .unwrap()
        };
        let both = merged_processors(vec![row(json!(10)), row(json!(90))]).unwrap();
        assert_eq!(both["LoadPercentage"], 50);
        assert_eq!(both["NumberOfCores"], 16);
        let partly = merged_processors(vec![row(json!(null)), row(json!(90))]).unwrap();
        assert_eq!(partly["LoadPercentage"], 90);
        let one = merged_processors(vec![row(json!(null))]).unwrap();
        assert!(one["LoadPercentage"].is_null());
        assert!(merged_processors(Vec::new()).is_none());
    }

    #[test]
    fn startup_choices_are_looked_up_where_windows_keeps_them() {
        let run = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
        let key = approval_key(&format!(r"HKU\S-1-5-21-1\{run}"), None).unwrap();
        assert_eq!(key.account.as_deref(), Some("S-1-5-21-1"));
        assert_eq!(key.lists, ["Run"]);
        let pc = approval_key(&format!(r"HKLM\{run}"), None).unwrap();
        assert_eq!((pc.account, pc.lists), (None, &["Run", "Run32"][..]));
        let folder = approval_key("Startup", Some("S-1-5-21-1")).unwrap();
        assert_eq!(folder.account.as_deref(), Some("S-1-5-21-1"));
        assert_eq!(approval_key("Startup", None), None);
        assert_eq!(
            approval_key("Common Startup", None).unwrap().lists,
            ["StartupFolder"]
        );
        assert_eq!(approval_key(&format!(r"HKLM\{run}Once"), None), None);
    }

    #[test]
    fn a_startup_entry_never_takes_the_choice_of_another_one() {
        let list = |name, rows: &[(&str, &[u8])]| {
            let rows = rows.iter().map(|(n, b)| ((*n).into(), b.to_vec()));
            (name, rows.collect::<Vec<Choice>>())
        };
        let folder = list(
            "StartupFolder",
            &[("tool.lnk", &[3]), ("Tool Helper.lnk", &[2])],
        );
        assert_eq!(
            startup_state("Tool", std::slice::from_ref(&folder), false),
            Some(false)
        );
        assert_eq!(startup_state("Tool Helper", &[folder], false), Some(true));
        // Registry entries are recorded under their full name.
        let run = list("Run", &[("Tool.Updater", &[3]), ("Other", &[])]);
        assert_eq!(
            startup_state("Tool", std::slice::from_ref(&run), false),
            Some(true)
        );
        assert_eq!(
            startup_state("Tool.Updater", std::slice::from_ref(&run), false),
            Some(false)
        );
        assert_eq!(
            startup_state("Other", std::slice::from_ref(&run), false),
            None
        );
        // Two entries with one name, of which only one was turned off.
        let one = [list("Run", &[]), list("Run32", &[("Tool", &[3])])];
        assert_eq!(startup_state("Tool", &one, false), Some(false));
        assert_eq!(startup_state("Tool", &one, true), None);
        assert_eq!(startup_state("Untouched", &one, true), Some(true));
        // The same name in the 64-bit and the 32-bit list.
        let same = list("Run32", &[("Tool.Updater", &[1])]);
        let differs = list("Run32", &[("Tool.Updater", &[6])]);
        assert_eq!(
            startup_state("Tool.Updater", &[run.clone(), same], false),
            Some(false)
        );
        assert_eq!(startup_state("Tool.Updater", &[run, differs], false), None);
    }
}
