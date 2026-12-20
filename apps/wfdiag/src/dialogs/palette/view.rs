//! Shared key hints for All tools.
#![deny(unsafe_code)]

use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{LABEL, MONOSPACE_FONT};
use windows_reactor::*;

pub(crate) fn command_palette_key_chip(palette: Palette, keys: impl Into<String>) -> View {
    Border::new()
        .min_height(18.0)
        .padding(Thickness::xy(5.0, 1.0))
        .border_brush(palette.border_strong)
        .border_thickness(1.0)
        .corner_radius(4.0)
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(keys.into())
                .font_family(MONOSPACE_FONT)
                .font_size(LABEL)
                .foreground(palette.muted)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .into()
}

pub(crate) fn command_palette_footer(palette: Palette, expanded: bool) -> View {
    if !expanded {
        return TextBlock::new()
            .text("↑ ↓ Navigate   ·   Enter Open   ·   Esc Close")
            .font_size(LABEL)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::Wrap)
            .vertical_alignment(VerticalAlignment::Center)
            .into();
    }

    let footer_label = |label: &'static str| {
        TextBlock::new()
            .text(label)
            .font_size(LABEL)
            .foreground(palette.muted)
            .vertical_alignment(VerticalAlignment::Center)
    };
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(14.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(4.0)
                .children((
                    command_palette_key_chip(palette, "↑"),
                    command_palette_key_chip(palette, "↓"),
                    footer_label("Navigate"),
                )),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(5.0)
                .children((
                    command_palette_key_chip(palette, "Enter"),
                    footer_label("Open"),
                )),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(5.0)
                .children((
                    command_palette_key_chip(palette, "Esc"),
                    footer_label("Close"),
                )),
        ))
        .into()
}
