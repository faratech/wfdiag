//! Removes a notice the installed CLI puts at the start of its reply.
//!
//! Claude Code can open a turn with a paragraph of its own, such as
//! "**Warning:** Advisor is deprecated and turns off on January 5. ...".
//! It is about the person's CLI settings, not about the PC, and it would sit
//! at the top of every answer. Only a first paragraph that begins with the
//! warning marker and carries that notice's own wording is dropped; any other
//! text, including a reply that starts with the same marker ("**Warning:**
//! a firewall warning about this PC"), is passed through unchanged.

const MARKER: &str = "**Warning:**";
/// A notice is a short paragraph; anything longer is the model's own text.
const NOTICE_LIMIT: usize = 600;

#[derive(Default)]
enum State {
    #[default]
    Undecided,
    Passing,
}

/// Fed the reply chunk by chunk; returns what may be shown so far.
#[derive(Default)]
pub(crate) struct LeadingNoticeFilter {
    state: State,
    held: String,
}

/// Wording of the notices the CLI is known to print about itself.
const NOTICE_WORDING: [&str; 2] = [
    "Advisor is deprecated",
    "Claude Code has been optimized to run without",
];

fn is_cli_notice(paragraph: &str) -> bool {
    let paragraph = paragraph.trim();
    paragraph.starts_with(MARKER)
        && paragraph.len() <= NOTICE_LIMIT
        && NOTICE_WORDING
            .iter()
            .any(|wording| paragraph.contains(wording))
}

impl LeadingNoticeFilter {
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        if matches!(self.state, State::Passing) {
            return chunk.to_string();
        }
        self.held.push_str(chunk);
        let head = self.held.trim_start();
        // Still no more than a prefix of the marker: wait for more.
        if head.len() < MARKER.len() && MARKER.starts_with(head) {
            return String::new();
        }
        if !head.starts_with(MARKER) {
            return self.release();
        }
        // A notice is one paragraph: decide when it ends, or give up when it
        // is too long to be one.
        if let Some(end) = self.held.find("\n\n") {
            let notice_only = is_cli_notice(&self.held[..end]);
            self.state = State::Passing;
            let rest = if notice_only {
                self.held[end..].trim_start_matches('\n').to_string()
            } else {
                std::mem::take(&mut self.held)
            };
            self.held.clear();
            return rest;
        }
        if self.held.len() > NOTICE_LIMIT {
            return self.release();
        }
        String::new()
    }

    /// The turn ended: whatever is still held is the reply (or the notice).
    pub(crate) fn finish(&mut self) -> String {
        if matches!(self.state, State::Passing) {
            return String::new();
        }
        self.state = State::Passing;
        let held = std::mem::take(&mut self.held);
        if is_cli_notice(&held) {
            String::new()
        } else {
            held
        }
    }

    fn release(&mut self) -> String {
        self.state = State::Passing;
        std::mem::take(&mut self.held)
    }
}

/// The same rule for a reply that is already whole.
pub(crate) fn strip_leading_notice(text: &str) -> String {
    let mut filter = LeadingNoticeFilter::default();
    let mut out = filter.push(text);
    out.push_str(&filter.finish());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&str]) -> String {
        let mut filter = LeadingNoticeFilter::default();
        let mut out: String = chunks.iter().map(|chunk| filter.push(chunk)).collect();
        out.push_str(&filter.finish());
        out
    }

    const NOTICE: &str = "**Warning:** Advisor is deprecated and turns off on January 5. \
                          Claude Code has been optimized to run without Advisor, so we \
                          recommend choosing a single strong model instead.";

    #[test]
    fn a_leading_cli_notice_is_dropped_whatever_the_chunking() {
        let answer = "I can't say what caused the shutdown.";
        let whole = format!("{NOTICE}\n\n{answer}");
        assert_eq!(run(&[&whole]), answer);
        let split: Vec<&str> = whole.split_inclusive(' ').collect();
        assert_eq!(run(&split), answer);
        assert_eq!(run(&[NOTICE, "\n\n", answer]), answer);
        assert_eq!(
            run(&["**Warn", "ing:** Advisor is deprecated.\n\n", answer]),
            answer
        );
    }

    #[test]
    fn ordinary_replies_pass_through_untouched() {
        assert_eq!(run(&["Hello ", "there."]), "Hello there.");
        assert_eq!(run(&["  Leading space kept."]), "  Leading space kept.");
        // The marker alone is not enough: the paragraph must be a notice.
        let own = "**Warning:** low disk space on C: (2% free).\n\nFree some space first.";
        assert_eq!(run(&[own]), own);
        // A notice-like paragraph that is really a long answer is kept.
        let long = format!(
            "**Warning:** Advisor is deprecated {}\n\nafter",
            "x".repeat(700)
        );
        assert_eq!(run(&[&long]), long);
        // A real warning about the PC that happens to say "deprecated" is kept,
        // even as a one-paragraph reply.
        let real = "**Warning:** SMBv1 is deprecated and is still enabled on this PC.";
        assert_eq!(run(&[real]), real);
        let split = format!("{real}\n\nTurn it off in Windows Features.");
        assert_eq!(run(&[real, "\n\nTurn it off in Windows Features."]), split);
    }

    #[test]
    fn a_reply_that_is_only_the_notice_ends_up_empty() {
        assert_eq!(run(&[NOTICE]), "");
    }

    #[test]
    fn nothing_is_held_back_once_the_start_is_not_the_marker() {
        let mut filter = LeadingNoticeFilter::default();
        assert_eq!(filter.push("The scan "), "The scan ");
        assert_eq!(filter.push("**Warning:** later"), "**Warning:** later");
    }
}
