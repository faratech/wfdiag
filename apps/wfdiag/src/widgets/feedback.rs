//! Palette-painted feedback surfaces: callouts, toasts, spinners and
//! progress lines.
//!
//! WinUI's `InfoBar`, `ProgressRing` and `ProgressBar` paint their
//! informational / progress states with the *system* accent colour, which
//! Reactor exposes no property to change. These replacements keep every
//! status surface on the shell's own palette.

#![deny(unsafe_code)]

use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{BODY, CAPTION, CARD_RADIUS};
use windows_reactor::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

impl Severity {
    fn colors(self, palette: Palette) -> (Color, Color) {
        match self {
            Self::Info => (palette.accent, palette.info_bg),
            Self::Success => (palette.ok, palette.ok_bg),
            Self::Warning => (palette.warn, palette.warn_bg),
            Self::Error => (palette.err, palette.err_bg),
        }
    }

    /// Segoe Fluent Icons glyph for the severity.
    pub(crate) const fn glyph(self) -> &'static str {
        match self {
            Self::Info => "\u{E946}",
            Self::Success => "\u{E73E}",
            Self::Warning => "\u{E7BA}",
            Self::Error => "\u{EA39}",
        }
    }
}

fn callout_body(
    palette: Palette,
    severity: Severity,
    title: &str,
    message: &str,
    trailing: View,
) -> Grid {
    let (foreground, _) = severity.colors(palette);
    let mut text: Vec<View> = Vec::with_capacity(2);
    if !title.is_empty() {
        text.push(
            TextBlock::new()
                .text(title)
                .font_size(BODY)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(palette.text)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    }
    if !message.is_empty() {
        text.push(
            TextBlock::new()
                .text(message)
                .font_size(CAPTION)
                .foreground(palette.secondary)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    }
    Grid::new()
        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(10.0)
        .children((
            FontIcon::new()
                .glyph(severity.glyph())
                .font_size(14.0)
                .foreground(foreground)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(0.0, 2.0, 0.0, 0.0)),
            StackPanel::new().grid_column(1).spacing(2.0).children(text),
            Border::new()
                .grid_column(2)
                .vertical_alignment(VerticalAlignment::Center)
                .content(trailing),
        ))
}

/// An inline, non-dismissable status callout (replaces a closed-off
/// `InfoBar`).
pub(crate) fn callout(
    palette: Palette,
    severity: Severity,
    title: impl AsRef<str>,
    message: impl AsRef<str>,
) -> View {
    let (foreground, background) = severity.colors(palette);
    let title = title.as_ref();
    Border::new()
        .background(background)
        .border_brush(Color {
            a: 70,
            ..foreground
        })
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .padding(Thickness::new(12.0, 9.0, 12.0, 9.0))
        .automation_name(title)
        .content(callout_body(
            palette,
            severity,
            title,
            message.as_ref(),
            crate::widgets::chrome::empty_view(),
        ))
        .into()
}

/// A floating, dismissable toast (replaces a closable `InfoBar`). It sits on
/// an opaque card so it reads over any page.
pub(crate) fn toast(
    palette: Palette,
    severity: Severity,
    title: impl AsRef<str>,
    message: impl AsRef<str>,
    on_close: Callback<()>,
) -> View {
    let (foreground, _) = severity.colors(palette);
    let title = title.as_ref();
    let close = View::from(
        Button::new()
            .width(26.0)
            .tone_sized(palette, Tone::Icon, 26.0)
            .on_click(on_close)
            .automation_name("Close")
            .content(FontIcon::new().glyph("\u{E711}").font_size(11.0)),
    )
    .tooltip("Close");
    Border::new()
        .background(palette.card)
        .border_brush(Color {
            a: 110,
            ..foreground
        })
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .padding(Thickness::new(12.0, 10.0, 8.0, 10.0))
        .automation_name(title)
        .content(callout_body(
            palette,
            severity,
            title,
            message.as_ref(),
            close,
        ))
        .into()
}

/// An indeterminate spinner in the palette's accent.
///
/// `ProgressRing` has no foreground property in Reactor. WinUI's default
/// ProgressRing style (`controls/dev/ProgressRing/ProgressRing.xaml` in
/// microsoft-ui-xaml) sets `Foreground="{ThemeResource
/// ProgressRingForegroundThemeBrush}"`, which `ProgressRing_themeresources.xaml`
/// points at `AccentFillColorDefaultBrush` (`SystemControlHighlightAccentBrush`
/// in high contrast). The ring therefore sits in an inert, chrome-less button
/// whose resource dictionary redefines those keys: lightweight styling
/// resolves `ThemeResource` lookups through ancestor dictionaries. The same
/// inert-button technique already tints the Monitor charts.
pub(crate) fn spinner(palette: Palette, size: f64) -> View {
    // WinUI's ProgressRing cannot be smaller than 20 px; smaller spinners
    // scale a 20 px ring down through a Viewbox instead of clipping it.
    const RING: f64 = 20.0;
    let accent = palette.accent;
    Viewbox::new()
        .width(size)
        .height(size)
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            Button::new()
                .width(RING)
                .height(RING)
                .min_height(RING)
                .is_enabled(false)
                .is_hit_test_visible(false)
                .padding(Thickness::uniform(0.0))
                .resource_overrides(
                    ResourceOverrides::new()
                        .set("ButtonBackgroundDisabled", Color::transparent())
                        .set("ButtonForegroundDisabled", accent)
                        .set("ButtonBorderBrushDisabled", Color::transparent())
                        .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                        .set("ButtonPadding", Thickness::uniform(0.0))
                        .set("ProgressRingForegroundThemeBrush", accent)
                        .set("AccentFillColorDefaultBrush", accent)
                        .set("SystemControlHighlightAccentBrush", accent),
                )
                .content(
                    ProgressRing::new()
                        .is_active(true)
                        .width(RING)
                        .height(RING)
                        .automation_name("Working"),
                ),
        )
        .into()
}

/// A determinate 4 px progress line (`fraction` in 0..=1).
pub(crate) fn progress_line(palette: Palette, fraction: f64) -> View {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Border::new()
        .height(4.0)
        .background(palette.track)
        .corner_radius(2.0)
        .content(
            Grid::new()
                .columns([
                    GridLength::Star(fraction.max(0.0001)),
                    GridLength::Star((1.0 - fraction).max(0.0001)),
                ])
                .children((Border::new()
                    .background(if fraction > 0.0 {
                        palette.accent_fill
                    } else {
                        Color::transparent()
                    })
                    .corner_radius(2.0),)),
        )
        .into()
}
