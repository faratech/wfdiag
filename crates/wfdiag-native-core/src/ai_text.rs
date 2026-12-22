//! Text that an on-device model marked as AI-generated.
//!
//! Since October 2026 Windows AI puts an invisible sequence into its output,
//! at places that vary and any number of times
//! (<https://learn.microsoft.com/windows/ai/apis/text-watermarking>). Text a
//! person reads keeps it. Text the app parses is read without it.

use std::borrow::Cow;

/// The published sequence.
pub const WATERMARK: &str = "\u{200B}\u{034F}\u{2060}\u{200B}";

/// Whether `c` is one of the code points of the sequence. None of them is
/// visible, so two texts that differ only in these read the same.
#[must_use]
pub const fn is_watermark_char(c: char) -> bool {
    matches!(c, '\u{200B}' | '\u{034F}' | '\u{2060}')
}

/// `text` without the sequence, for parsing only.
#[must_use]
pub fn without_watermark(text: &str) -> Cow<'_, str> {
    if text.contains(WATERMARK) {
        Cow::Owned(text.replace(WATERMARK, ""))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_sequence_is_removed() {
        assert_eq!(
            without_watermark(&format!("{WATERMARK}{{\"a\":{WATERMARK}1}}{WATERMARK}")),
            "{\"a\":1}"
        );
        assert_eq!(without_watermark("a\u{200B}b"), "a\u{200B}b");
        assert!(WATERMARK.chars().all(is_watermark_char));
    }
}
