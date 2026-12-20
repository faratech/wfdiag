//! The keyboard-shortcut help dialog's state.

#![deny(unsafe_code)]

/// The shortcut list overlay. It has no state beyond being open, and no
/// message of its own: the shell opens and closes it.
#[derive(Default)]
pub(crate) struct ShortcutHelpDialog {
    pub(crate) open: bool,
}

/// The rows the dialog prints, in display order.
pub(crate) const SHORTCUT_ROWS: &[(&str, &str)] = &[
    ("Ctrl+K", "Search or browse All tools"),
    ("Ctrl+1", "Open PC health"),
    ("Ctrl+2 / Ctrl+3", "Performance / Apps and processes"),
    ("Ctrl+4", "Open the assistant panel"),
    ("Ctrl+5 / Ctrl+6", "PC health problems / History"),
    ("Ctrl+Shift+Q", "Run a Quick Scan"),
    ("Ctrl+Shift+F", "Run a Full Scan"),
    ("Ctrl+R", "Refresh"),
    ("Ctrl+N / Ctrl+P", "Next or previous process match"),
    ("Ctrl+Space", "Tag or untag the selected process"),
    ("Ctrl+Enter", "Review process controls"),
    ("Enter", "Send the chat message (Shift+Enter adds a line)"),
    ("Ctrl+/", "Show this shortcut list"),
    ("Esc", "Close dialogs and overlays"),
];

/// Everything the shortcut help overlay can ask for.
#[derive(Clone, Copy)]
pub(crate) enum ShortcutHelpMsg {
    Show,
    Close,
}
