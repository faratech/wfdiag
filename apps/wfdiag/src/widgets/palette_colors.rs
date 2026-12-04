//! The shell's colour palette and its theme derivation.
//!
//! "Graphite": opaque near-black (or near-white) neutral surfaces separated by
//! hairlines instead of shadows or a wallpaper backdrop, one brand accent
//! (WindowsForum blue `#0F6CBD`) reserved for the single primary action and
//! selection, and status colours kept for state only.

#![deny(unsafe_code)]

use windows_reactor::*;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Palette {
    /// The window ground behind the rail, title bar and content panel.
    pub(crate) ground: Color,
    /// The content panel the open page sits on.
    pub(crate) panel: Color,
    /// Raised cards and banners inside the panel.
    pub(crate) card: Color,
    /// Table headers and inset wells (filter fields, diff blocks).
    pub(crate) card_strong: Color,
    /// Neutral control fill (secondary buttons, segmented tracks) and hover.
    pub(crate) subtle_hover: Color,
    /// The selected row / nav item.
    pub(crate) selected: Color,
    /// Progress and meter tracks.
    pub(crate) track: Color,
    /// Hairline separators and card borders.
    pub(crate) border: Color,
    /// Control borders.
    pub(crate) border_strong: Color,
    /// Modal scrim.
    pub(crate) dim: Color,
    /// Pressed neutral control.
    pub(crate) active: Color,
    /// Accent used as TEXT or a glyph (contrast-safe on the panel).
    pub(crate) accent: Color,
    /// The brand blue fill of the one primary button.
    pub(crate) accent_fill: Color,
    pub(crate) accent_fill_hover: Color,
    pub(crate) accent_fill_pressed: Color,
    pub(crate) on_accent: Color,
    /// Neutral chip / segmented-selection surface and its text.
    pub(crate) accent_surface: Color,
    pub(crate) accent_on_surface: Color,
    pub(crate) ok: Color,
    pub(crate) ok_bg: Color,
    pub(crate) warn: Color,
    pub(crate) warn_bg: Color,
    pub(crate) err: Color,
    pub(crate) err_bg: Color,
    pub(crate) info_bg: Color,
    pub(crate) text: Color,
    /// Secondary body text (descriptions, unselected nav labels).
    pub(crate) secondary: Color,
    pub(crate) muted: Color,
    /// The one telemetry series colour: every metric has its own chart, so a
    /// hue per metric carried no information.
    pub(crate) series: Color,
    pub(crate) series_fill: Color,
    /// Chart gridlines.
    pub(crate) grid_line: Color,
}

impl Palette {
    pub(crate) fn for_theme(theme: WindowTheme) -> Self {
        if theme == WindowTheme::Light {
            Self {
                ground: Color::rgb(244, 244, 245),
                panel: Color::rgb(255, 255, 255),
                card: Color::rgb(247, 247, 248),
                card_strong: Color::rgb(244, 244, 245),
                subtle_hover: Color::rgb(234, 234, 236),
                selected: Color::rgb(228, 228, 231),
                track: Color::rgb(228, 228, 231),
                border: Color::rgb(224, 224, 228),
                border_strong: Color::rgb(208, 208, 214),
                dim: Color::argb(102, 24, 24, 27),
                active: Color::rgb(224, 224, 228),
                accent: Color::rgb(13, 98, 173),
                accent_fill: Color::rgb(15, 108, 189),
                accent_fill_hover: Color::rgb(12, 90, 160),
                accent_fill_pressed: Color::rgb(7, 66, 111),
                on_accent: Color::rgb(255, 255, 255),
                accent_surface: Color::rgb(228, 228, 231),
                accent_on_surface: Color::rgb(24, 24, 27),
                ok: Color::rgb(18, 110, 67),
                ok_bg: Color::argb(26, 30, 158, 99),
                warn: Color::rgb(140, 82, 0),
                warn_bg: Color::argb(30, 217, 140, 20),
                err: Color::rgb(196, 38, 46),
                err_bg: Color::argb(24, 220, 38, 38),
                info_bg: Color::argb(22, 15, 108, 189),
                text: Color::rgb(24, 24, 27),
                secondary: Color::rgb(69, 69, 77),
                muted: Color::rgb(98, 98, 108),
                series: Color::rgb(15, 108, 189),
                series_fill: Color::argb(28, 15, 108, 189),
                grid_line: Color::rgb(232, 232, 236),
            }
        } else {
            Self {
                ground: Color::rgb(11, 11, 13),
                panel: Color::rgb(16, 16, 18),
                card: Color::rgb(20, 20, 23),
                card_strong: Color::rgb(14, 14, 16),
                subtle_hover: Color::rgb(23, 23, 26),
                selected: Color::rgb(28, 28, 32),
                track: Color::rgb(34, 34, 38),
                border: Color::rgb(34, 34, 38),
                border_strong: Color::rgb(46, 46, 52),
                dim: Color::argb(168, 5, 5, 6),
                active: Color::rgb(32, 32, 36),
                accent: Color::rgb(108, 180, 247),
                accent_fill: Color::rgb(15, 108, 189),
                accent_fill_hover: Color::rgb(20, 100, 175),
                accent_fill_pressed: Color::rgb(12, 84, 150),
                on_accent: Color::rgb(255, 255, 255),
                accent_surface: Color::rgb(32, 32, 36),
                accent_on_surface: Color::rgb(237, 237, 239),
                ok: Color::rgb(91, 209, 154),
                ok_bg: Color::argb(31, 76, 195, 138),
                warn: Color::rgb(240, 176, 63),
                warn_bg: Color::argb(36, 240, 176, 63),
                err: Color::rgb(242, 119, 122),
                err_bg: Color::argb(33, 242, 119, 122),
                info_bg: Color::argb(31, 108, 180, 247),
                text: Color::rgb(237, 237, 239),
                secondary: Color::rgb(180, 180, 189),
                muted: Color::rgb(138, 138, 148),
                series: Color::rgb(74, 155, 234),
                series_fill: Color::argb(31, 74, 155, 234),
                grid_line: Color::rgb(38, 38, 43),
            }
        }
    }

    /// WinUI theme-brush keys the shell re-points at this palette for the
    /// whole application (see `platform::focus::apply_theme_brushes`): the
    /// controls Reactor cannot style per element.
    pub(crate) fn theme_brush_overrides(self) -> Vec<(&'static str, [u8; 4])> {
        let transparent = Color::transparent();
        [
            // TextBox / PasswordBox / NumberBox / AutoSuggestBox
            ("TextControlBackground", self.card_strong),
            ("TextControlBackgroundPointerOver", self.subtle_hover),
            ("TextControlBackgroundFocused", self.card_strong),
            ("TextControlBackgroundDisabled", self.card_strong),
            ("TextControlBorderBrush", self.border),
            ("TextControlBorderBrushPointerOver", self.border_strong),
            ("TextControlBorderBrushFocused", self.accent),
            ("TextControlBorderBrushDisabled", self.border),
            ("TextControlForeground", self.text),
            ("TextControlForegroundPointerOver", self.text),
            ("TextControlForegroundFocused", self.text),
            ("TextControlForegroundDisabled", self.muted),
            ("TextControlPlaceholderForeground", self.muted),
            ("TextControlPlaceholderForegroundPointerOver", self.muted),
            ("TextControlPlaceholderForegroundFocused", self.muted),
            ("TextControlPlaceholderForegroundDisabled", self.muted),
            // The default button of a ContentDialog (AccentButtonStyle)
            ("AccentButtonBackground", self.accent_fill),
            ("AccentButtonBackgroundPointerOver", self.accent_fill_hover),
            ("AccentButtonBackgroundPressed", self.accent_fill_pressed),
            ("AccentButtonBackgroundDisabled", self.subtle_hover),
            ("AccentButtonForeground", self.on_accent),
            ("AccentButtonForegroundPointerOver", self.on_accent),
            ("AccentButtonForegroundPressed", self.on_accent),
            ("AccentButtonForegroundDisabled", self.muted),
            ("AccentButtonBorderBrush", transparent),
            ("AccentButtonBorderBrushPointerOver", transparent),
            ("AccentButtonBorderBrushPressed", transparent),
            ("AccentButtonBorderBrushDisabled", transparent),
            // ToggleSwitch, on state
            ("ToggleSwitchFillOn", self.accent_fill),
            ("ToggleSwitchFillOnPointerOver", self.accent_fill_hover),
            ("ToggleSwitchFillOnPressed", self.accent_fill_pressed),
            ("ToggleSwitchStrokeOn", self.accent_fill),
            ("ToggleSwitchStrokeOnPointerOver", self.accent_fill_hover),
            ("ToggleSwitchStrokeOnPressed", self.accent_fill_pressed),
            ("ToggleSwitchKnobFillOn", self.on_accent),
            ("ToggleSwitchKnobFillOnPointerOver", self.on_accent),
            ("ToggleSwitchKnobFillOnPressed", self.on_accent),
            // Progress
            ("ProgressRingForegroundThemeBrush", self.accent),
            ("ProgressBarForeground", self.accent_fill),
            // ComboBox selected-item pill
            ("ComboBoxItemPillFillBrush", self.accent),
            // ContentDialog chrome
            ("ContentDialogBackground", self.panel),
            ("ContentDialogTopOverlay", self.panel),
            ("ContentDialogBorderBrush", self.border_strong),
            ("ContentDialogSmokeFill", self.dim),
            // ToolTip
            ("ToolTipBackground", self.card),
            ("ToolTipBorderBrush", self.border_strong),
            ("ToolTipForeground", self.text),
        ]
        .into_iter()
        .map(|(key, color)| (key, [color.a, color.r, color.g, color.b]))
        .collect()
    }
}
