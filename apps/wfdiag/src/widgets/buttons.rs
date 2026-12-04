//! Button tones: the one place a button's colours, border, radius and padding
//! are decided.
//!
//! WinUI's `AccentButtonStyle` paints with the *system* accent colour, so the
//! old primary buttons changed hue with the user's Windows personalisation,
//! and unstyled buttons used the stock elevation border. Every button now
//! picks a [`Tone`] instead and is painted from the [`Palette`].
//!
//! Rule of thumb: one [`Tone::Primary`] per screen; everything else is
//! [`Tone::Secondary`] (outlined neutral) or [`Tone::Ghost`] (text only).

#![deny(unsafe_code)]

use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{CONTROL_HEIGHT, CONTROL_RADIUS};
use windows_reactor::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Tone {
    /// Brand-blue fill. One per screen.
    Primary,
    /// Neutral fill with a hairline border.
    Secondary,
    /// [`Tone::Secondary`] whose *icon* takes the accent colour, for the AI
    /// actions. The button foreground is the accent (a `PathIcon` inherits
    /// it), so pair it with [`accent_icon_label`], whose text sets its own
    /// colour.
    SecondaryAccentIcon,
    /// No fill until hovered.
    Ghost,
    /// Ghost with error-coloured text, for destructive actions.
    Danger,
    /// Ghost for square icon-only buttons (no horizontal padding).
    Icon,
}

/// The lightweight-styling overrides for a tone. Call sites that need extra
/// keys extend the returned value with `.set(..)` and pass it to
/// `resource_overrides` themselves (a second `resource_overrides` call would
/// replace the first).
pub(crate) fn tone_overrides(palette: Palette, tone: Tone) -> ResourceOverrides {
    let transparent = Color::transparent();
    let (bg, bg_hover, bg_pressed, fg, border) = match tone {
        Tone::Primary => (
            palette.accent_fill,
            palette.accent_fill_hover,
            palette.accent_fill_pressed,
            palette.on_accent,
            palette.accent_fill,
        ),
        Tone::Secondary | Tone::SecondaryAccentIcon => (
            palette.subtle_hover,
            palette.active,
            palette.selected,
            if tone == Tone::SecondaryAccentIcon {
                palette.accent
            } else {
                palette.text
            },
            palette.border_strong,
        ),
        Tone::Ghost | Tone::Icon => (
            transparent,
            palette.subtle_hover,
            palette.active,
            palette.secondary,
            transparent,
        ),
        Tone::Danger => (
            transparent,
            palette.err_bg,
            palette.err_bg,
            palette.err,
            transparent,
        ),
    };
    let fg_hover = match tone {
        Tone::Ghost | Tone::Icon => palette.text,
        _ => fg,
    };
    let padding = tone_padding(tone);
    ResourceOverrides::new()
        .set("ButtonBackground", bg)
        .set("ButtonBackgroundPointerOver", bg_hover)
        .set("ButtonBackgroundPressed", bg_pressed)
        .set(
            "ButtonBackgroundDisabled",
            if matches!(
                tone,
                Tone::Primary | Tone::Secondary | Tone::SecondaryAccentIcon
            ) {
                palette.subtle_hover
            } else {
                transparent
            },
        )
        .set("ButtonForeground", fg)
        .set("ButtonForegroundPointerOver", fg_hover)
        .set("ButtonForegroundPressed", fg_hover)
        .set("ButtonForegroundDisabled", palette.muted)
        .set("ButtonBorderBrush", border)
        .set("ButtonBorderBrushPointerOver", border)
        .set("ButtonBorderBrushPressed", border)
        .set("ButtonBorderBrushDisabled", palette.border)
        .set(
            "ButtonBorderThemeThickness",
            Thickness::uniform(if border == transparent { 0.0 } else { 1.0 }),
        )
        .set("ButtonPadding", padding)
        .set("ControlCornerRadius", CornerRadius::uniform(CONTROL_RADIUS))
}

fn tone_background(palette: Palette, tone: Tone) -> Color {
    match tone {
        Tone::Primary => palette.accent_fill,
        Tone::Secondary | Tone::SecondaryAccentIcon => palette.subtle_hover,
        Tone::Ghost | Tone::Icon | Tone::Danger => Color::transparent(),
    }
}

fn tone_padding(tone: Tone) -> Thickness {
    match tone {
        Tone::Icon => Thickness::uniform(0.0),
        Tone::Ghost | Tone::Danger => Thickness::xy(10.0, 0.0),
        Tone::Primary | Tone::Secondary | Tone::SecondaryAccentIcon => Thickness::xy(11.0, 0.0),
    }
}

/// Paint a button in one of the shell's tones.
pub(crate) trait Toned: Sized {
    fn tone(self, palette: Palette, tone: Tone) -> Self;
    /// [`Toned::tone`] for a button of an exact height. `tone` sets a 30 px
    /// minimum height, and in WinUI `MinHeight` beats `Height`, so a smaller
    /// button (title-bar and inline icon buttons) must say so here.
    fn tone_sized(self, palette: Palette, tone: Tone, height: f64) -> Self;
}

impl Toned for Button {
    fn tone(self, palette: Palette, tone: Tone) -> Self {
        // Padding is set as a property as well as a resource: the default
        // Button style reads `ButtonPadding` in a Style setter, which resolves
        // at application scope and never sees a per-button override. Without
        // this every button kept WinUI's 11,5,11,6 padding, which squashed
        // icon buttons and clipped text in buttons shorter than 32 px.
        self.style(ButtonStyle::Default)
            .min_height(CONTROL_HEIGHT)
            .vertical_alignment(VerticalAlignment::Center)
            .padding(tone_padding(tone))
            // The resting fill is a property too: resources set on an element
            // are only read when its template resolves them, so a button whose
            // tone changes at run time (Send: Primary <-> Secondary) would
            // otherwise keep its first colour. Hover and pressed still come
            // from the visual states.
            .background(tone_background(palette, tone))
            .resource_overrides(tone_overrides(palette, tone))
    }

    fn tone_sized(self, palette: Palette, tone: Tone, height: f64) -> Self {
        self.tone(palette, tone).min_height(height).height(height)
    }
}

/// A button for a `ContentDialog`. Popup realization cannot repackage boxed
/// Thickness / CornerRadius values from a local resource dictionary (see the
/// command palette), so dialog buttons take brush overrides only and keep the
/// default style's geometry.
pub(crate) fn popup_button(palette: Palette, primary: bool) -> Button {
    let (bg, hover, pressed, fg, border) = if primary {
        (
            palette.accent_fill,
            palette.accent_fill_hover,
            palette.accent_fill_pressed,
            palette.on_accent,
            palette.accent_fill,
        )
    } else {
        (
            palette.subtle_hover,
            palette.active,
            palette.selected,
            palette.text,
            palette.border_strong,
        )
    };
    Button::new().min_height(30.0).resource_overrides(
        ResourceOverrides::new()
            .set("ButtonBackground", bg)
            .set("ButtonBackgroundPointerOver", hover)
            .set("ButtonBackgroundPressed", pressed)
            .set("ButtonForeground", fg)
            .set("ButtonForegroundPointerOver", fg)
            .set("ButtonForegroundPressed", fg)
            .set("ButtonForegroundDisabled", palette.muted)
            .set("ButtonBorderBrush", border)
            .set("ButtonBorderBrushPointerOver", border)
            .set("ButtonBorderBrushPressed", border),
    )
}

/// Icon + label content for a [`Tone::SecondaryAccentIcon`] button: the icon
/// inherits the accent foreground, the label paints itself in the text colour
/// (muted when the button is disabled).
pub(crate) fn accent_icon_label(
    palette: Palette,
    icon: crate::widgets::icons::FaIcon,
    label: &str,
    enabled: bool,
) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(7.0)
        .children((
            crate::widgets::icons::path(icon).vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(label)
                .font_size(crate::widgets::typography::BODY)
                .font_weight(FontWeight::MEDIUM)
                .foreground(if enabled { palette.text } else { palette.muted })
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .into()
}
