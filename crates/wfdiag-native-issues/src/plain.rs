//! Plain words for every rule in the issue catalog.
//!
//! The catalog's own `title` (for example "Hardware Errors (WHEA)") stays the
//! technical name that shells show under "Technical details". This table is
//! what a person who is not a Windows expert reads first: a short title, one
//! or two sentences on why it matters, and one line for the "Looks good" list
//! when the check passed. Measured values (which drive, how full) come from
//! typed readings, never from this static text.

/// Plain words for one rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlainText {
    /// What is wrong, as a short sentence-case phrase: "A drive is almost full".
    pub title: &'static str,
    /// Why it matters, in one or two sentences.
    pub why: &'static str,
    /// One line for the "Looks good" list when the check passed.
    pub ok: &'static str,
}

const fn text(title: &'static str, why: &'static str, ok: &'static str) -> PlainText {
    PlainText { title, why, ok }
}

/// Plain words for a catalog rule id, or `None` for an unknown id.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn plain(rule_id: &str) -> Option<&'static PlainText> {
    static LOW_DISK_SPACE: PlainText = text(
        "A drive is almost full",
        "Windows needs free space to install updates, and apps can slow down or fail to save files.",
        "Every drive has room to spare",
    );
    static SPACE_CONSUMERS: PlainText = text(
        "Large items you may not need",
        "Some big items on the system drive could be cleaned up or moved. Review them before removing anything.",
        "No large items to review",
    );
    static DISK_FRAGMENTATION: PlainText = text(
        "A drive needs optimizing",
        "Its files are scattered, which slows down a hard drive. Windows usually tidies this up every week.",
        "Drives are optimized",
    );
    static UNSIGNED_DRIVERS: PlainText = text(
        "Some drivers are not signed",
        "Windows can't confirm who made these drivers. Most are harmless, but versions from the device maker are safer.",
        "All drivers are signed",
    );
    static EVENT_LOG_ERRORS: PlainText = text(
        "Windows logged serious errors",
        "Windows recorded critical errors recently. They can explain crashes or features that stop working.",
        "No serious errors in the Windows logs",
    );
    static STOPPED_SERVICES: PlainText = text(
        "Some Windows services are not running",
        "Background services that should start by themselves are stopped, so updates, printing or sound may not work.",
        "Core Windows services are running",
    );
    static HIGH_CPU_USAGE: PlainText = text(
        "The processor is very busy",
        "Something is using almost all of the processor, which makes the PC feel slow.",
        "Processor use is normal",
    );
    static HIGH_MEMORY_USAGE: PlainText = text(
        "Memory is almost full",
        "Open apps are using almost all of the memory, so Windows slows down to make room.",
        "Memory use is normal",
    );
    static PENDING_WINDOWS_UPDATES: PlainText = text(
        "Windows updates are waiting",
        "Updates are ready to install. They often include security fixes.",
        "Windows is up to date",
    );
    static WINDOWS_UPDATE_FAILING: PlainText = text(
        "Windows updates ran into a problem",
        "Checking for or installing an update failed and hasn't worked since, so this PC may be missing security fixes.",
        "Updates are installing normally",
    );
    static WINDOWS_UPDATE_SERVICE_DISABLED: PlainText = text(
        "Windows updates are turned off",
        "The service that installs updates is disabled, so security fixes can't install. Some update blocker tools do this.",
        "Windows updates are allowed to run",
    );
    static FIREWALL_DISABLED: PlainText = text(
        "The firewall is off",
        "Without the firewall, other devices on the network can reach this PC more easily.",
        "The firewall is on",
    );
    static TEMP_FILES: PlainText = text(
        "Lots of temporary files",
        "Leftover temporary files are taking up space. They are safe to clean up.",
        "Temporary files are under control",
    );
    static DNS_MISCONFIGURED: PlainText = text(
        "Website lookups are not set up",
        "The network adapter has no server for looking up website names, so websites may not load.",
        "Website lookups are set up",
    );
    static NO_INTERNET: PlainText = text(
        "No internet connection",
        "This PC couldn't reach the internet. The cause may be the Wi\u{2011}Fi or cable, the router, or your internet provider.",
        "Connected to the internet",
    );
    static GATEWAY_UNREACHABLE: PlainText = text(
        "The router is not answering",
        "This PC can't reach your router, so nothing beyond it works. Reconnecting or restarting the router usually helps.",
        "The router is answering",
    );
    static DNS_RESOLUTION_FAILING: PlainText = text(
        "Website names do not load",
        "The connection works, but website names can't be looked up, so most sites won't open.",
        "Website names load",
    );
    static SMART_FAILURE_PREDICTED: PlainText = text(
        "A drive may fail soon",
        "The drive itself is warning that it may fail. Back up your files now.",
        "No drive is warning of failure",
    );
    static DISK_UNHEALTHY: PlainText = text(
        "A drive reports problems",
        "A drive says its health has dropped. Back up important files and keep an eye on it.",
        "Drives report good health",
    );
    static DISM_CORRUPTION: PlainText = text(
        "Windows system files are damaged",
        "The part of Windows that repairs and updates itself is damaged, so updates and fixes can fail.",
        "Windows system files are healthy",
    );
    static BSOD_RECENT: PlainText = text(
        "The PC crashed recently",
        "Windows stopped with a blue screen in the last 30 days. The crash details point to the likely cause.",
        "No crashes in the last 30 days",
    );
    static KERNEL_POWER_CRASHES: PlainText = text(
        "The PC lost power unexpectedly",
        "Windows restarted without shutting down properly. Power, overheating or a driver crash can cause this.",
        "No sudden power losses this week",
    );
    static UNEXPECTED_SHUTDOWNS: PlainText = text(
        "The PC shut down unexpectedly",
        "Windows recorded shutdowns it did not plan. Comparing their times with crashes or power events helps find the cause.",
        "No unexpected shutdowns this week",
    );
    static DISK_IO_ERRORS: PlainText = text(
        "A drive had read or write errors",
        "Windows logged errors while reading or writing a drive. Back it up and check its cable and health.",
        "No drive errors this week",
    );
    static WHEA_ERRORS: PlainText = text(
        "The hardware reported errors",
        "The processor, memory or another part reported errors. Overclocking, heat or a failing part can cause this.",
        "No hardware errors this week",
    );
    static SERVICE_CRASH_LOOPS: PlainText = text(
        "A background service keeps crashing",
        "A Windows or app service crashed again and again. Updating or reinstalling its app usually helps.",
        "Background services are stable",
    );
    static DEVICE_MANAGER_ERRORS: PlainText = text(
        "Some devices are not working",
        "Windows reports problems with one or more devices. Updating or reinstalling their drivers usually fixes it.",
        "All devices are working",
    );
    static DEFENDER_DISABLED: PlainText = text(
        "Virus protection is off",
        "No antivirus is protecting this PC right now.",
        "Virus protection is on",
    );
    static REALTIME_PROTECTION_OFF: PlainText = text(
        "Real-time virus protection is off",
        "Microsoft Defender is not checking files as they open. If it keeps turning off, run a full scan.",
        "Real-time protection is on",
    );
    static DEFENDER_DEFINITIONS_STALE: PlainText = text(
        "Virus protection is out of date",
        "Microsoft Defender has not updated its list of threats for over a week, so newer threats may not be recognized.",
        "Virus protection is up to date",
    );
    static DEFENDER_QUICK_SCAN_OVERDUE: PlainText = text(
        "No virus scan this month",
        "Microsoft Defender has not scanned this PC for 30 days. A quick scan takes a few minutes.",
        "Scanned for viruses recently",
    );
    static PENDING_REBOOT: PlainText = text(
        "Windows needs a restart",
        "Windows is waiting for a restart to finish installing updates or changes.",
        "No restart needed",
    );
    static PAGE_FILE_PRESSURE: PlainText = text(
        "Memory is running out",
        "Apps have used almost all memory, including the space Windows borrows from the drive, so apps may slow down or close.",
        "Memory has room to spare",
    );
    static BATTERY_DEGRADED: PlainText = text(
        "The battery has worn down",
        "The battery holds much less charge than when it was new, so it runs out sooner.",
        "Battery health is fine",
    );
    static STARTUP_BLOAT: PlainText = text(
        "Many apps start with Windows",
        "Lots of apps open when you sign in, which slows down startup.",
        "A reasonable number of apps start with Windows",
    );
    static OUTDATED_DRIVERS: PlainText = text(
        "Some drivers are very old",
        "A display or network driver is more than five years old. Age alone is not a problem, but an update may help if that device misbehaves.",
        "Drivers are reasonably recent",
    );
    static HOSTS_FILE_HIJACK: PlainText = text(
        "Websites may be redirected",
        "A system file that decides where websites go has suspicious entries. Don't sign in to affected sites, and run a full virus scan.",
        "No suspicious website redirects",
    );

    Some(match rule_id {
        "low_disk_space" => &LOW_DISK_SPACE,
        "space_consumers" => &SPACE_CONSUMERS,
        "disk_fragmentation" => &DISK_FRAGMENTATION,
        "unsigned_drivers" => &UNSIGNED_DRIVERS,
        "event_log_errors" => &EVENT_LOG_ERRORS,
        "stopped_services" => &STOPPED_SERVICES,
        "high_cpu_usage" => &HIGH_CPU_USAGE,
        "high_memory_usage" => &HIGH_MEMORY_USAGE,
        "pending_windows_updates" => &PENDING_WINDOWS_UPDATES,
        "windows_update_failing" => &WINDOWS_UPDATE_FAILING,
        "windows_update_service_disabled" => &WINDOWS_UPDATE_SERVICE_DISABLED,
        "firewall_disabled" => &FIREWALL_DISABLED,
        "temp_files" => &TEMP_FILES,
        "dns_misconfigured" => &DNS_MISCONFIGURED,
        "no_internet" => &NO_INTERNET,
        "gateway_unreachable" => &GATEWAY_UNREACHABLE,
        "dns_resolution_failing" => &DNS_RESOLUTION_FAILING,
        "smart_failure_predicted" => &SMART_FAILURE_PREDICTED,
        "disk_unhealthy" => &DISK_UNHEALTHY,
        "dism_corruption" => &DISM_CORRUPTION,
        "bsod_recent" => &BSOD_RECENT,
        "kernel_power_crashes" => &KERNEL_POWER_CRASHES,
        "unexpected_shutdowns" => &UNEXPECTED_SHUTDOWNS,
        "disk_io_errors" => &DISK_IO_ERRORS,
        "whea_errors" => &WHEA_ERRORS,
        "service_crash_loops" => &SERVICE_CRASH_LOOPS,
        "device_manager_errors" => &DEVICE_MANAGER_ERRORS,
        "defender_disabled" => &DEFENDER_DISABLED,
        "realtime_protection_off" => &REALTIME_PROTECTION_OFF,
        "defender_definitions_stale" => &DEFENDER_DEFINITIONS_STALE,
        "defender_quick_scan_overdue" => &DEFENDER_QUICK_SCAN_OVERDUE,
        "pending_reboot" => &PENDING_REBOOT,
        "page_file_pressure" => &PAGE_FILE_PRESSURE,
        "battery_degraded" => &BATTERY_DEGRADED,
        "startup_bloat" => &STARTUP_BLOAT,
        "outdated_drivers" => &OUTDATED_DRIVERS,
        "hosts_file_hijack" => &HOSTS_FILE_HIJACK,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::plain;
    use crate::issue_catalog::catalog;

    /// Words a person who is not a Windows expert should never meet first.
    const JARGON: [&str; 14] = [
        "SMART", "WHEA", "DISM", "DNS", "Kernel", "I/O", "PSU", "BSOD", "CPU", "RAM", "SFC",
        "wuauserv", "SATA", "NVMe",
    ];
    /// Proper nouns that may keep a capital after the first word.
    const PROPER: [&str; 4] = ["Windows", "Microsoft", "Defender", "PC"];

    #[test]
    fn every_catalog_rule_has_plain_words() {
        for spec in catalog() {
            if spec.id == "test_rule" {
                continue;
            }
            let text = plain(spec.id).unwrap_or_else(|| panic!("no plain words for {}", spec.id));
            assert!(!text.title.is_empty() && !text.why.is_empty() && !text.ok.is_empty());
        }
        assert!(plain("not_a_rule").is_none());
    }

    #[test]
    fn plain_titles_are_short_sentence_case_and_free_of_jargon() {
        for spec in catalog() {
            let Some(text) = plain(spec.id) else { continue };
            for line in [text.title, text.ok] {
                assert!(line.chars().count() <= 48, "too long: {line}");
                assert!(!line.ends_with('.'), "a title, not a sentence: {line}");
                for word in line.split_whitespace().skip(1) {
                    let capital = word.chars().next().is_some_and(char::is_uppercase);
                    assert!(
                        !capital || PROPER.contains(&word),
                        "not sentence case: {line}"
                    );
                }
            }
            for line in [text.title, text.why, text.ok] {
                for term in JARGON {
                    assert!(!line.contains(term), "jargon {term} in: {line}");
                }
            }
            assert!(text.why.ends_with('.'), "why is a sentence: {}", text.why);
        }
    }
}
