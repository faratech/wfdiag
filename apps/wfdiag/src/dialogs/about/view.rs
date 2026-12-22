//! The About dialog.

#![deny(unsafe_code)]

use crate::app::consts::{ABOUT_DESCRIPTION, APP_BADGE, APP_VERSION};
use crate::widgets::buttons::popup_button;
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{BODY, CAPTION, DISPLAY, MONOSPACE_FONT, ROW_RADIUS};
use wfdiag_app::domain::update::AboutCheck;
use wfdiag_native_update::UpdateInfo;
use windows_reactor::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn about_dialog(
    palette: Palette,
    open: bool,
    close_reference: &ElementRef<Button>,
    update: Option<&UpdateInfo>,
    check: AboutCheck,
    action_error: Option<&str>,
    actions_enabled: bool,
    on_closed: Callback<ContentDialogResult>,
    on_download: Callback<()>,
    on_check: Callback<()>,
    on_windowsforum: Callback<()>,
    on_github: Callback<()>,
    on_close: Callback<()>,
) -> View {
    if !open {
        return crate::widgets::chrome::dialog_host(
            ContentDialog::new()
                .title("About")
                .is_open(false)
                .on_closed(on_closed),
        );
    }
    let update_status: View = update.map_or_else(
        || check_status(palette, check),
        |update| {
            Border::new()
                .margin(Thickness::new(0.0, 14.0, 0.0, 0.0))
                .content(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .spacing(6.0)
                        .children((
                            icons::path(FaIcon::CircleUp),
                            TextBlock::new()
                                .text(format!("Version {} is available.", update.version))
                                .font_size(BODY)
                                .foreground(palette.accent),
                        )),
                )
                .into()
        },
    );

    let action_error: View =
        action_error.map_or_else(crate::widgets::chrome::empty_view, |error| {
            TextBlock::new()
                .text(error)
                .font_size(CAPTION)
                .foreground(palette.err)
                .text_wrapping(TextWrapping::Wrap)
                .horizontal_alignment(HorizontalAlignment::Center)
                .margin(Thickness::new(0.0, 10.0, 0.0, 0.0))
                .into()
        });

    let header_close = on_close.clone();
    // The download button gets its own row: four buttons in one row are
    // wider than the dialog and clipped Close.
    let check_row = || {
        if !check.offered {
            return crate::widgets::chrome::empty_view();
        }
        popup_button(palette, false)
            .horizontal_alignment(HorizontalAlignment::Center)
            .margin(Thickness::new(0.0, 12.0, 0.0, 0.0))
            .automation_name("Check for updates")
            .is_enabled(check.ready)
            .on_click(on_check)
            .content("Check for updates")
            .into()
    };
    let download_row: View = update.map_or_else(check_row, |update| {
        popup_button(palette, true)
            .horizontal_alignment(HorizontalAlignment::Center)
            .margin(Thickness::new(0.0, 20.0, 0.0, 0.0))
            .is_enabled(actions_enabled)
            .on_click(on_download)
            .content(format!("Download v{}", update.version))
            .into()
    });
    let mut action_buttons = Vec::new();
    // WindowsForum and GitHub sit beside it, so Close is never the only
    // action: it stays neutral, and the one filled button is the download.
    let close_button = popup_button(palette, false)
        .automation_name("Close")
        .on_click(on_close)
        .content("Close");
    action_buttons.extend([
        KeyedView::new(
            "windowsforum",
            popup_button(palette, false)
                .automation_name("WindowsForum")
                .is_enabled(actions_enabled)
                .on_click(on_windowsforum)
                .content(about_icon_label(FaIcon::Globe, "WindowsForum")),
        ),
        KeyedView::new(
            "github",
            popup_button(palette, false)
                .automation_name("GitHub")
                .is_enabled(actions_enabled)
                .on_click(on_github)
                .content(about_icon_label(FaIcon::Github, "GitHub")),
        ),
        KeyedView::new("close", close_button),
    ]);

    let header_close_button = Button::new()
        .width(30.0)
        .height(30.0)
        .element_ref(close_reference)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Top)
        .padding(Thickness::uniform(7.0))
        .resource_overrides(
            ResourceOverrides::new()
                .set("ButtonBackground", Color::transparent())
                .set("ButtonBackgroundPointerOver", palette.subtle_hover)
                .set("ButtonBackgroundPressed", palette.active)
                .set("ButtonForeground", palette.muted)
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                .set("ButtonPadding", Thickness::uniform(7.0))
                .set("ControlCornerRadius", CornerRadius::uniform(ROW_RADIUS)),
        )
        .horizontal_content_alignment(HorizontalAlignment::Center)
        .vertical_content_alignment(VerticalAlignment::Center)
        .automation_name("Close")
        .automation_id("about-close")
        .on_click(header_close)
        .content(
            Viewbox::new()
                .width(12.0)
                .height(12.0)
                .stretch(Stretch::Uniform)
                .content(FontIcon::new().glyph("\u{E711}")),
        );

    crate::widgets::chrome::dialog_host(
        ContentDialog::new()
            .title("About")
            .is_open(open)
            .on_closed(on_closed)
            .content(
                Grid::new().width(412.0).children((
                    StackPanel::new()
                        .width(385.0)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .spacing(0.0)
                        .children((
                            Border::new()
                                .width(56.0)
                                .height(56.0)
                                .margin(Thickness::new(0.0, 8.0, 0.0, 20.0))
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .content(
                                    Image::new()
                                        .source_data(EncodedImage::from_static(APP_BADGE))
                                        .width(36.0)
                                        .height(36.0),
                                ),
                            TextBlock::new()
                                .text("WindowsForum Diagnostics")
                                .font_size(DISPLAY)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .horizontal_alignment(HorizontalAlignment::Center),
                            TextBlock::new()
                                .text(format!("Version {APP_VERSION}"))
                                .font_family(MONOSPACE_FONT)
                                .font_size(CAPTION)
                                .foreground(palette.muted)
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .margin(Thickness::new(0.0, 4.0, 0.0, 16.0)),
                            TextBlock::new()
                                .text(ABOUT_DESCRIPTION)
                                .automation_name(ABOUT_DESCRIPTION)
                                .font_size(BODY)
                                .foreground(palette.secondary)
                                .text_alignment(TextAlignment::Center)
                                .text_wrapping(TextWrapping::Wrap)
                                .margin(Thickness::new(0.0, 4.0, 0.0, 0.0)),
                            update_status,
                            action_error,
                            download_row,
                            Expander::new()
                                .header(
                                    TextBlock::new()
                                        .font_size(CAPTION)
                                        .text("Third-party notices · htop-win"),
                                )
                                .horizontal_alignment(HorizontalAlignment::Stretch)
                                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                                .margin(Thickness::new(0., 12., 0., 0.))
                                .content(
                                    ScrollViewer::new().max_height(130.).content(
                                        TextBlock::new()
                                            .font_size(CAPTION)
                                            .text(wfdiag_app::domain::processes::core::HTOP_NOTICE)
                                            .is_text_selection_enabled(true)
                                            .text_wrapping(TextWrapping::Wrap),
                                    ),
                                ),
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .spacing(7.0)
                                .margin(Thickness::new(
                                    0.0,
                                    if update.is_some() { 8.0 } else { 20.0 },
                                    0.0,
                                    2.0,
                                ))
                                .keyed_children(action_buttons),
                        )),
                    header_close_button,
                )),
            ),
    )
}

fn check_status(palette: Palette, check: AboutCheck) -> View {
    check
        .line
        .map_or_else(crate::widgets::chrome::empty_view, |line| {
            TextBlock::new()
                .text(line)
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap)
                .horizontal_alignment(HorizontalAlignment::Center)
                .margin(Thickness::new(0.0, 14.0, 0.0, 0.0))
                .into()
        })
}

pub(crate) fn about_icon_label(icon: FaIcon, label: &'static str) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children((icons::path(icon), TextBlock::new().text(label)))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_update_icons_use_the_pinned_font_awesome_sources() {
        assert_eq!(FaIcon::CircleUp.source_name(), "circle-up");
        assert_eq!(FaIcon::Globe.source_name(), "globe");
        assert_eq!(FaIcon::Github.source_name(), "github");
        assert_eq!(FaIcon::CircleUp.data(), icons::CIRCLE_UP);
        assert_eq!(FaIcon::Globe.data(), icons::GLOBE);
        assert_eq!(FaIcon::Github.data(), icons::GITHUB);
    }
}
