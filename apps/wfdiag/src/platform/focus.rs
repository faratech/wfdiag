//! UI-thread WinUI focus helpers missing from Reactor's current public surface.
//!
//! The narrow generated projection lives in `winui_focus_bindings`; all app
//! policy stays here so this module can disappear once Reactor exposes focus
//! observation and arbitrary focus restoration directly.

use std::cell::RefCell;

use windows_core::{IInspectable, Interface};

use super::winui_focus_bindings::{
    AppWindow, Application, Color, ComboBox, CornerRadius, FocusManager, FocusState,
    IResourceDictionary, NumberBox, PasswordBox, SolidColorBrush, TextBox, UIElement, WindowId,
    XamlReader,
};

thread_local! {
    /// The brushes this shell put into `Application.Resources`, by key. They
    /// are XAML objects, so they stay on the UI thread.
    static THEME_BRUSHES: RefCell<Vec<(&'static str, SolidColorBrush)>> =
        const { RefCell::new(Vec::new()) };
    static PROSE_STYLE_APPLIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PRE_PALETTE_FOCUS: RefCell<Option<IInspectable>> = const { RefCell::new(None) };
}

/// Query the real focused XAML object on the component/UI thread.
///
/// WinUI controls are windowless, so `GetFocus`/HWND class checks cannot
/// identify a focused TextBox, PasswordBox, or ComboBox.
#[must_use]
pub fn editable_control_focused() -> bool {
    focused_element().is_some_and(|focused| {
        focused.cast::<TextBox>().is_ok()
            || focused.cast::<PasswordBox>().is_ok()
            || focused.cast::<ComboBox>().is_ok()
            || focused.cast::<NumberBox>().is_ok()
    })
}

/// Capture the exact element focused immediately before the palette opens.
pub fn capture_pre_palette_focus() {
    PRE_PALETTE_FOCUS.with(|slot| {
        let mut slot = slot.borrow_mut();
        // A rapid close/reopen can occur before the asynchronous ContentDialog
        // hide has restored focus. Keep the original non-popup target instead
        // of replacing it with the retiring palette TextBox.
        if slot.is_none() {
            *slot = focused_element();
        }
    });
}

/// Restore the captured element if it is still in a live XAML tree.
///
/// Returns false when there was no element, it was removed by the selected
/// command, or WinUI rejected focus. The caller can then use a stable fallback.
#[must_use]
pub fn restore_pre_palette_focus() -> bool {
    PRE_PALETTE_FOCUS.with(|slot| {
        let Some(element) = slot.borrow_mut().take() else {
            return false;
        };
        element
            .cast::<UIElement>()
            .ok()
            .and_then(|element| element.Focus(FocusState::Programmatic).ok())
            .unwrap_or(false)
    })
}

/// Release any captured XAML focus reference before window/WinRT teardown.
pub fn clear_pre_palette_focus() {
    PRE_PALETTE_FOCUS.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn focused_element() -> Option<IInspectable> {
    FocusManager::GetFocusedElement().ok()
}

/// Point WinUI's own theme brushes at the shell's palette, application-wide.
///
/// Reactor 0.101 exposes lightweight styling only on `Button` and `Expander`,
/// so a `TextBox`'s hover/focus states, a `ContentDialog`'s default button, a
/// `ToggleSwitch` and a `ProgressRing` otherwise paint with the *system*
/// accent. An entry placed directly in `Application.Resources` wins every
/// `{ThemeResource}` lookup for its key, which is WinUI's documented
/// app-level lightweight styling.
///
/// Each key gets one `SolidColorBrush` for the life of the process; a theme
/// change only recolours it, so controls that already resolved the brush
/// repaint without being rebuilt. `entries` are `(key, [a, r, g, b])`.
///
/// Returns `false` when WinUI refused any step; the stock colours then stay.
#[must_use]
pub fn apply_theme_brushes(entries: &[(&'static str, [u8; 4])]) -> bool {
    apply_theme_brushes_inner(entries).is_ok()
}

fn apply_theme_brushes_inner(entries: &[(&'static str, [u8; 4])]) -> windows_core::Result<()> {
    use windows::Foundation::Collections::IMap;
    use windows::Foundation::PropertyValue;

    THEME_BRUSHES.with(|slot| {
        let mut brushes = slot.borrow_mut();
        let mut resources: Option<IMap<IInspectable, IInspectable>> = None;
        for &(key, [a, r, g, b]) in entries {
            let color = Color { a, r, g, b };
            if let Some((_, brush)) = brushes.iter().find(|(known, _)| *known == key) {
                brush.SetColor(color)?;
                continue;
            }
            let map = match resources.as_ref() {
                Some(map) => map.clone(),
                None => {
                    let map = Application::Current()?
                        .Resources()?
                        .cast::<IMap<IInspectable, IInspectable>>()?;
                    resources = Some(map.clone());
                    map
                }
            };
            let brush = SolidColorBrush::new()?;
            brush.SetColor(color)?;
            let boxed_key = PropertyValue::CreateString(&windows_core::HSTRING::from(key))?;
            map.Insert(&boxed_key, &brush.cast::<IInspectable>()?)?;
            brushes.push((key, brush));
        }
        Ok(())
    })
}

/// Release the theme brushes before window/WinRT teardown.
pub fn clear_theme_brushes() {
    THEME_BRUSHES.with(|slot| slot.borrow_mut().clear());
}

/// Give every `RichTextBlock` a prose line height, once per process.
///
/// Reactor 0.101's `RichTextBlock` has no line-height property, so formatted
/// Markdown paragraphs would keep WinUI's tight default while plain ones
/// (rendered as `TextBlock`) get the shell's. An implicit style merged into
/// `Application.Resources` applies to every `RichTextBlock` that has no
/// style of its own, which is all of them.
///
/// Returns `false` when WinUI refused; the default line height then stays.
#[must_use]
pub fn apply_prose_line_height(line_height: u32) -> bool {
    if PROSE_STYLE_APPLIED.with(std::cell::Cell::get) {
        return true;
    }
    let applied = (|| -> windows_core::Result<()> {
        let xaml = format!(
            "<ResourceDictionary \
             xmlns='http://schemas.microsoft.com/winfx/2006/xaml/presentation'>\
             <Style TargetType='RichTextBlock'>\
             <Setter Property='LineHeight' Value='{line_height}'/>\
             </Style></ResourceDictionary>"
        );
        let dictionary = XamlReader::Load(&xaml)?.cast::<IResourceDictionary>()?;
        Application::Current()?
            .Resources()?
            .cast::<IResourceDictionary>()?
            .MergedDictionaries()?
            .Append(&dictionary)
    })()
    .is_ok();
    PROSE_STYLE_APPLIED.with(|flag| flag.set(applied));
    applied
}

/// Colour the caption buttons (minimize / maximize / close) of the window.
///
/// With content extended into the title bar the glyphs follow the *system*
/// app mode, not the shell's theme: a light shell on a dark-mode desktop drew
/// white glyphs on a light bar. `window` is the top-level HWND value;
/// colours are `[a, r, g, b]`. Returns `false` when WinUI refused.
#[must_use]
pub fn set_caption_button_colors(window: isize, active: [u8; 4], inactive: [u8; 4]) -> bool {
    (|| -> windows_core::Result<()> {
        let color = |[a, r, g, b]: [u8; 4]| Color { a, r, g, b };
        #[allow(clippy::cast_sign_loss)]
        let title_bar = AppWindow::GetFromWindowId(WindowId {
            value: window as u64,
        })?
        .TitleBar()?;
        title_bar.SetButtonForegroundColor(Some(color(active)))?;
        title_bar.SetButtonHoverForegroundColor(Some(color(active)))?;
        title_bar.SetButtonPressedForegroundColor(Some(color(active)))?;
        title_bar.SetButtonInactiveForegroundColor(Some(color(inactive)))
    })()
    .is_ok()
}

/// Set WinUI's `ControlCornerRadius` for the whole application.
///
/// Reactor's `Button` has no corner-radius property and a per-button
/// resource override never reaches the Style setter that reads it, so the
/// shell's control radius can only be set at application scope. Controls
/// read it when their style is applied: call this before the first view.
///
/// Returns `false` when WinUI refused; the stock 4 px radius then stays.
#[must_use]
pub fn apply_control_corner_radius(radius: f64) -> bool {
    use windows::Foundation::Collections::IMap;
    use windows::Foundation::{IReference, PropertyValue};

    (|| -> windows_core::Result<()> {
        let map = Application::Current()?
            .Resources()?
            .cast::<IMap<IInspectable, IInspectable>>()?;
        let value = IReference::<CornerRadius>::from(CornerRadius {
            TopLeft: radius,
            TopRight: radius,
            BottomRight: radius,
            BottomLeft: radius,
        })
        .cast::<IInspectable>()?;
        let key = PropertyValue::CreateString(&windows_core::HSTRING::from("ControlCornerRadius"))?;
        map.Insert(&key, &value).map(|_| ())
    })()
    .is_ok()
}
