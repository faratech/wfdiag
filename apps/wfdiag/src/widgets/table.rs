//! Shared table primitives.
//!
//! Headers are 11 px uppercase labels; cells are 12 px. Numeric cells use the
//! monospace face and right alignment so columns of figures line up.

#![deny(unsafe_code)]

use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{CAPTION, LABEL, MONOSPACE_FONT};
use windows_reactor::*;

pub(crate) fn table_header(label: &str, column: i32) -> TextBlock {
    TextBlock::new()
        .text(label.to_uppercase())
        .grid_column(column)
        .margin(Thickness::new(10.0, 9.0, 10.0, 9.0))
        .font_size(LABEL)
        .font_weight(FontWeight::SEMI_BOLD)
        .character_spacing(60)
        .vertical_alignment(VerticalAlignment::Center)
}

pub(crate) fn table_cell(text: impl AsRef<str>, column: i32) -> TextBlock {
    TextBlock::new()
        .text(text)
        .grid_column(column)
        .margin(Thickness::xy(10.0, 0.0))
        .font_size(CAPTION)
        .text_wrapping(TextWrapping::NoWrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center)
}

/// A right-aligned, tabular (monospace) numeric cell that never wraps.
pub(crate) fn number_cell(text: impl AsRef<str>, column: i32) -> TextBlock {
    table_cell(text, column)
        .font_family(MONOSPACE_FONT)
        .horizontal_alignment(HorizontalAlignment::Right)
}

/// The shaded header strip every table sits under.
pub(crate) fn table_header_strip(palette: Palette, row: impl Into<View>) -> View {
    Border::new()
        .background(palette.card_strong)
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(row)
        .into()
}
