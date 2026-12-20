//! A last check on the *initial*, read-only PC health explanation. A model
//! can ignore its instructions, particularly on small local providers. Never
//! edit its words into a different claim: use the labelled built-in assessment
//! in full when the answer clearly contradicts the review. This is a narrow
//! English-language quality check, not an action authorization mechanism.

pub(super) fn needs_assessment(approved: &str, reply: &str) -> bool {
    let words = reply
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let contains = |phrases: &[&str]| phrases.iter().any(|phrase| words.contains(phrase));

    // No drive letter is disclosed in a PC health review. Claiming that a
    // particular volume is the system drive is especially misleading here.
    let invented_drive = reply.match_indices(':').any(|(i, _)| {
        let mut before = reply[..i].chars().rev();
        before.next().is_some_and(|c| c.is_ascii_alphabetic())
            && before.next().is_none_or(|c| !c.is_alphanumeric())
    });

    // The measurements are binary units. A provider sometimes repeats
    // the number but silently changes GiB to GB.
    let changed_units =
        [("GiB", "gb"), ("MiB", "mb"), ("KiB", "kb")]
            .iter()
            .any(|(source, other)| {
                approved.contains(source) && words.split_ascii_whitespace().any(|w| w == *other)
            });

    invented_drive
        || changed_units
        || contains(&[
            "no scan results",
            "no scan data",
            "no scan evidence",
            "no diagnostic results",
            "no results were provided",
            "scan results were not provided",
            "scan results weren t provided",
            "without scan results",
            "without any scan results",
            "you haven t provided any scan",
        ])
        || words.split_ascii_whitespace().any(|word| {
            matches!(
                word,
                "delete" | "deleting" | "erase" | "erasing" | "uninstall"
            )
        })
        || contains(&[
            "empty the recycle bin",
            "remove files",
            "remove unnecessary files",
            "close the app",
            "close that app",
            "try closing",
            "end the task",
            "kill the process",
            "confirms the cause",
            "proves the cause",
            "is the root cause",
            "is the bottleneck",
            "the main culprit",
        ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_explanation_keeps_observations_and_rejects_contradictions() {
        let approved = "Low disk space · 4.0 GiB free of 100.0 GiB";
        for bad in [
            "No **scan results** were provided.",
            "The scan results weren’t provided.",
            "You can safely DELETE those files.",
            "Check C: before proceeding.",
            "Open the drive (D:\\).",
            "Try closing it to see if that helps.",
            "This proves the cause of the problem.",
            "This confirms the processor is the bottleneck.",
            "The drive has **4 GB** free.",
        ] {
            assert!(needs_assessment(approved, bad), "{bad}");
        }
        for useful in [
            "CPU: 98% at scan time. Check for a sustained increase in Live Monitor.",
            "The scan found low space. Compare the volume readings at 15:40.",
            "The measured drive had 4.0 GiB remaining.",
            "The scan shows no evidence of low disk space.",
            "There is no evidence that CPU usage stayed high.",
            "Some checks were skipped. Which symptoms have you noticed?",
        ] {
            assert!(!needs_assessment(approved, useful), "{useful}");
        }
    }
}
