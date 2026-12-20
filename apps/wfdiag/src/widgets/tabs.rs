//! The underline tab bar: one row of destinations under a page header.
#![deny(unsafe_code)]

use crate::widgets::{
    buttons::{Tone, Toned},
    palette_colors::Palette,
    typography::BODY,
};
use windows_reactor::*;

/// One tab: its label, whether it is showing, and what selecting it does.
pub(crate) struct TabItem {
    pub(crate) label: &'static str,
    pub(crate) selected: bool,
    pub(crate) on_click: Callback<()>,
    /// The button to style, carrying a focus reference when Back returns
    /// focus to this tab.
    pub(crate) button: Button,
}

/// A row of tabs with an accent underline under the selected one.
pub(crate) fn tab_bar(p: Palette, tabs: Vec<TabItem>) -> View {
    let items: Vec<View> =
        tabs.into_iter()
            .map(|tab| {
                tab.button
                    .tone(p, Tone::Ghost)
                    .padding(Thickness::xy(0., 0.))
                    .automation_name(tab.label)
                    .on_click(tab.on_click)
                    .content(
                        StackPanel::new().spacing(8.).children((
                            TextBlock::new()
                                .text(tab.label)
                                .font_size(BODY)
                                .font_weight(if tab.selected {
                                    FontWeight::SEMI_BOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .foreground(if tab.selected { p.text } else { p.secondary }),
                            Border::new().height(2.).corner_radius(1.).background(
                                if tab.selected {
                                    p.accent
                                } else {
                                    Color::argb(0, 0, 0, 0)
                                },
                            ),
                        )),
                    )
                    .into()
            })
            .collect();
    Border::new()
        .border_brush(p.border)
        .border_thickness(Thickness::new(0., 0., 0., 1.))
        .margin(Thickness::new(0., 0., 0., 12.))
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(24.)
                .children(items),
        )
        .into()
}
