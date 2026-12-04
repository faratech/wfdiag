//! The keyboard-shortcut help overlay.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::Message;
use crate::app::screen::ShellEnv;
use crate::dialogs::shortcuts_help::state::{SHORTCUT_ROWS, ShortcutHelpDialog, ShortcutHelpMsg};
use crate::widgets::typography::{BODY, LABEL, MONOSPACE_FONT};
use windows_reactor::*;

impl ShortcutHelpDialog {
    /// The shortcut list.
    ///
    /// The dialog node stays mounted and toggles its native open property:
    /// inserting a late `ContentDialog` after several empty overlay siblings
    /// can desynchronize the current windows-reactor child index, and a stable
    /// node also preserves clean row geometry across repeated opens.
    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let content: View = if self.open {
            Border::new()
                .width(400.0)
                .padding(Thickness::new(0.0, 4.0, 0.0, 4.0))
                .content(
                    StackPanel::new().spacing(0.0).keyed_children(
                        SHORTCUT_ROWS
                            .iter()
                            .map(|(keys, description)| {
                                KeyedView::new(
                                    *keys,
                                    Grid::new()
                                        .min_height(34.0)
                                        .columns([GridLength::Star(1.0), GridLength::Auto])
                                        .column_spacing(16.0)
                                        .children((
                                            TextBlock::new()
                                                .text(*description)
                                                .font_size(BODY)
                                                .foreground(env.palette.secondary)
                                                .text_wrapping(TextWrapping::Wrap)
                                                .vertical_alignment(VerticalAlignment::Center),
                                            // One chip, one text element per chord: the UIA
                                            // regression finds the chord by its full name.
                                            Border::new()
                                                .grid_column(1)
                                                .border_brush(env.palette.border_strong)
                                                .border_thickness(1.0)
                                                .corner_radius(4.0)
                                                .padding(Thickness::xy(6.0, 1.0))
                                                .vertical_alignment(VerticalAlignment::Center)
                                                .content(
                                                    TextBlock::new()
                                                        .text(*keys)
                                                        .font_family(MONOSPACE_FONT)
                                                        .font_size(LABEL)
                                                        .foreground(env.palette.muted),
                                                ),
                                        )),
                                )
                            })
                            .collect::<Vec<_>>(),
                    ),
                )
                .into()
        } else {
            crate::widgets::chrome::empty_view()
        };
        crate::widgets::chrome::dialog_host(
            ContentDialog::new()
                .title("Keyboard Shortcuts")
                .is_open(self.open)
                .close_button_text("Close")
                .on_closed(vc.callback(|_| Message::Shortcuts(ShortcutHelpMsg::Close)))
                .content(content),
        )
    }
}
