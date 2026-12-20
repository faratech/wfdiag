//! Read Windows display preferences at startup and on settings changes.
//! No COM object or subscription leaves the UI thread.
#![deny(unsafe_code)]
use windows::UI::ViewManagement::{AccessibilitySettings, UIElementType, UISettings};
use windows_reactor::Color;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Contrast {
    pub(crate) background: Color,
    pub(crate) foreground: Color,
    pub(crate) link: Color,
    pub(crate) highlight: Color,
    pub(crate) highlighted_text: Color,
    pub(crate) inactive: Color,
}
#[derive(Clone, Copy)]
pub(crate) struct Preferences {
    pub(crate) contrast: Option<Contrast>,
    pub(crate) text_scale: f64,
    pub(crate) reduce_motion: bool,
}

fn contrast(settings: &UISettings) -> Option<Contrast> {
    if !AccessibilitySettings::new()
        .and_then(|s| s.HighContrast())
        .ok()?
    {
        return None;
    }
    let color = |kind| {
        settings
            .UIElementColor(kind)
            .ok()
            .map(|c| Color::rgb(c.R, c.G, c.B))
    };
    let background = color(UIElementType::Window)?;
    let foreground = color(UIElementType::WindowText)?;
    if background == foreground {
        return None;
    }
    Some(Contrast {
        background,
        foreground,
        link: color(UIElementType::Hotlight)
            .filter(|&c| c != background)
            .unwrap_or(foreground),
        highlight: color(UIElementType::Highlight)?,
        highlighted_text: color(UIElementType::HighlightText)?,
        inactive: color(UIElementType::GrayText).unwrap_or(foreground),
    })
}

pub(crate) fn read() -> Preferences {
    let settings = UISettings::new().ok();
    Preferences {
        contrast: settings.as_ref().and_then(contrast),
        text_scale: settings
            .as_ref()
            .and_then(|s| s.TextScaleFactor().ok())
            .filter(|v| v.is_finite() && *v >= 1.)
            .unwrap_or(1.),
        reduce_motion: settings.is_some_and(|s| matches!(s.AnimationsEnabled(), Ok(false))),
    }
}
