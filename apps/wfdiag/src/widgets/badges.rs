//! Shared status pills, tags and dots.

#![deny(unsafe_code)]

use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{BADGE_RADIUS, CAPTION, LABEL};
use windows_reactor::*;

/// A tinted status pill: `Scan complete`, `Warning`, `Collected`.
pub(crate) fn status_pill(label: impl AsRef<str>, foreground: Color, background: Color) -> View {
    Border::new()
        .min_height(22.0)
        .background(background)
        .corner_radius(BADGE_RADIUS)
        .padding(Thickness::xy(8.0, 0.0))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(label)
                .foreground(foreground)
                .font_size(CAPTION)
                .font_weight(FontWeight::MEDIUM)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .into()
}

/// A status pill led by a 6 px dot in the same colour (live / complete states).
pub(crate) fn dot_status_pill(
    label: impl AsRef<str>,
    foreground: Color,
    dot: Color,
    background: Color,
) -> View {
    Border::new()
        .min_height(22.0)
        .background(background)
        .corner_radius(BADGE_RADIUS)
        .padding(Thickness::xy(8.0, 0.0))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    status_dot(dot),
                    TextBlock::new()
                        .text(label)
                        .foreground(foreground)
                        .font_size(CAPTION)
                        .font_weight(FontWeight::MEDIUM)
                        .vertical_alignment(VerticalAlignment::Center),
                )),
        )
        .into()
}

/// A neutral outlined tag (`Performance`, `Auto-safe`, `Latest`).
pub(crate) fn tag(palette: Palette, label: impl AsRef<str>) -> View {
    Border::new()
        .min_height(20.0)
        .border_brush(palette.border_strong)
        .border_thickness(1.0)
        .corner_radius(BADGE_RADIUS)
        .padding(Thickness::xy(7.0, 0.0))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(label)
                .foreground(palette.secondary)
                .font_size(LABEL)
                .font_weight(FontWeight::MEDIUM)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .into()
}

/// A 6 px status dot.
pub(crate) fn status_dot(color: Color) -> View {
    Ellipse::new()
        .width(6.0)
        .height(6.0)
        .fill(color)
        .vertical_alignment(VerticalAlignment::Center)
        .into()
}
