//! A last check on the *initial*, read-only PC health explanation. A model
//! can ignore its instructions, particularly on small local providers. Never
//! edit its words into a different claim: use the labelled built-in assessment
//! in full when the answer clearly contradicts the review. This is a narrow
//! English-language quality check, not an action authorization mechanism.

/// Words that put a letter and a colon in front of a list item ("Option A:").
/// Only words that name a list entry belong here: a word like "path" or "fix"
/// can sit in front of a real drive ("the path C:\\Windows", "Fix C: first").
const LABEL_WORDS: &[&str] = &[
    "option", "choice", "step", "plan", "method", "approach", "scenario", "solution", "idea",
    "tip", "phase", "stage", "question", "answer",
];

/// A lone letter and a colon ("C:", "(D:\\)"), other than a list label such
/// as "Option A:" or a "Q:" / "A:" opening a line or a list item. A colon
/// followed by a path separator is a drive whatever comes before it.
fn mentions_drive_letter(reply: &str) -> bool {
    reply.match_indices(':').any(|(i, _)| {
        let head = &reply[..i];
        let mut before = head.chars().rev();
        let Some(letter) = before.next().filter(char::is_ascii_alphabetic) else {
            return false;
        };
        if before.next().is_some_and(char::is_alphanumeric) {
            return false;
        }
        if reply[i + 1..].starts_with(['\\', '/']) {
            return true;
        }
        let words_before = head[..head.len() - 1].trim_end_matches([' ', '\t']);
        // Markdown bullets, numbering and quote marks do not move a label off
        // the start of its line.
        let line = words_before.rsplit('\n').next().unwrap_or("");
        let line_start = line
            .chars()
            .all(|c| c.is_whitespace() || c.is_ascii_digit() || "-*>#•.)".contains(c));
        if line_start && matches!(letter.to_ascii_uppercase(), 'A' | 'Q') {
            return false;
        }
        let previous_word = words_before
            .rsplit(|c: char| !c.is_alphabetic())
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        !LABEL_WORDS.contains(&previous_word.as_str())
    })
}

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
    let invented_drive = mentions_drive_letter(reply);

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
            "Free space on the path C:\\Users\\you.",
            "Fix C: first, then restart.",
            "In this case C: is full.",
            "Example C: shows the problem.",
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
            "Option A: compare the readings in Live Monitor.",
            "Step B: record the slowdown, then Option C: ask for help.",
            "Q: What changed?\nA: Nothing in the scan.",
            "- Q: Did the scan finish?\n- A: Yes.",
            "1. A: Nothing changed.",
        ] {
            assert!(!needs_assessment(approved, useful), "{useful}");
        }
    }
}
