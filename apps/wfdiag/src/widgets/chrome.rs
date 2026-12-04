//! Shell chrome: navigation rail, page header, machine identity, and the
//! small shared building blocks (section labels, filter fields, segmented
//! controls) every page uses.

#![deny(unsafe_code)]

use crate::app::policy::{machine_card_accessibility_name, privilege_label};
use crate::app::state::Page;
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{
    BADGE_RADIUS, BODY, CAPTION, CONTROL_HEIGHT, CONTROL_RADIUS, LABEL, MONOSPACE_FONT,
    PAGE_GUTTER, ROW_RADIUS, TITLE,
};
use wfdiag_native_system::{ArchitectureSnapshot, SystemInfo, short_os_name};
use windows_reactor::*;

/// Zero-size non-interactive placeholder view (replaces `View::empty()` from Reactor 0.100).
pub(crate) fn empty_view() -> View {
    Border::new()
        .width(0.0)
        .height(0.0)
        .is_hit_test_visible(false)
        .into()
}

/// Attaches a `ContentDialog` to a zero-size host view.
pub(crate) fn dialog_host(dialog: ContentDialog) -> View {
    empty_view().content_dialog(dialog)
}

/// An 11 px uppercase, letter-spaced, muted section label.
pub(crate) fn section_label(palette: Palette, label: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(label.as_ref().to_uppercase())
        .font_size(LABEL)
        .font_weight(FontWeight::SEMI_BOLD)
        .character_spacing(60)
        .foreground(palette.muted)
}

/// The inset filter / search field used above lists and tables.
pub(crate) fn filter_field(palette: Palette, placeholder: &str) -> TextBox {
    TextBox::new()
        .placeholder_text(placeholder)
        .min_height(CONTROL_HEIGHT)
        .background(palette.card_strong)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CONTROL_RADIUS)
        .padding(Thickness::new(10.0, 5.0, 10.0, 5.0))
        .automation_name(placeholder.trim_end_matches('…'))
}

/// A monospace keyboard hint (`Ctrl K`).
pub(crate) fn kbd(palette: Palette, keys: impl AsRef<str>) -> View {
    Border::new()
        .border_brush(palette.border_strong)
        .border_thickness(1.0)
        .corner_radius(4.0)
        .padding(Thickness::xy(5.0, 1.0))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(keys)
                .font_family(MONOSPACE_FONT)
                .font_size(LABEL)
                .foreground(palette.muted),
        )
        .into()
}

/// One option of a segmented control (`Output | Raw`, `Assistant | Scan Report`).
pub(crate) fn segment_button(
    palette: Palette,
    label: &'static str,
    selected: bool,
    action: Callback<()>,
) -> View {
    Button::new()
        .height(24.0)
        .on_click(action)
        .automation_name(label)
        .padding(Thickness::xy(10.0, 0.0))
        .background(if selected {
            palette.active
        } else {
            Color::transparent()
        })
        .resource_overrides(
            ResourceOverrides::new()
                .set(
                    "ButtonBackground",
                    if selected {
                        palette.active
                    } else {
                        Color::transparent()
                    },
                )
                .set("ButtonBackgroundPointerOver", palette.selected)
                .set("ButtonBackgroundPressed", palette.active)
                .set(
                    "ButtonForeground",
                    if selected {
                        palette.text
                    } else {
                        palette.muted
                    },
                )
                .set("ButtonForegroundPointerOver", palette.text)
                .set("ButtonForegroundPressed", palette.text)
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                .set("ButtonPadding", Thickness::xy(10.0, 0.0))
                .set("ControlCornerRadius", CornerRadius::uniform(5.0)),
        )
        .content(
            TextBlock::new()
                .text(label)
                .font_size(CAPTION)
                .foreground(if selected {
                    palette.text
                } else {
                    palette.muted
                })
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                }),
        )
        .into()
}

/// The track a row of [`segment_button`]s sits in.
pub(crate) fn segmented(palette: Palette, segments: Vec<View>) -> View {
    Border::new()
        .padding(Thickness::uniform(2.0))
        .background(palette.card_strong)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CONTROL_RADIUS)
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(2.0)
                .children(segments),
        )
        .into()
}

pub(crate) fn nav_section(label: &'static str, expanded: bool, palette: Palette) -> View {
    if expanded {
        Border::new()
            .margin(Thickness::new(10.0, 18.0, 10.0, 6.0))
            .content(section_label(palette, label))
            .into()
    } else {
        Border::new()
            .height(1.0)
            .margin(Thickness::new(14.0, 12.0, 14.0, 11.0))
            .background(palette.border)
            .into()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn nav_button(
    palette: Palette,
    icon: FaIcon,
    label: &'static str,
    selected: bool,
    expanded: bool,
    badge: Option<&str>,
    shortcut: Option<String>,
    action: Callback<()>,
    enabled: bool,
) -> View {
    let content: View = if expanded {
        let badge: View = if let Some(value) = badge {
            // A warning-tinted count, not WinUI's InfoBadge: InfoBadge paints
            // with the *system* accent colour and reads as a notification.
            Border::new()
                .grid_column(2)
                .min_width(18.0)
                .height(18.0)
                .padding(Thickness::xy(5.0, 0.0))
                .background(palette.warn_bg)
                .corner_radius(BADGE_RADIUS)
                .vertical_alignment(VerticalAlignment::Center)
                .content(
                    TextBlock::new()
                        .text(value)
                        .font_family(MONOSPACE_FONT)
                        .font_size(LABEL)
                        .font_weight(FontWeight::MEDIUM)
                        .foreground(palette.warn)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center),
                )
                .into()
        } else {
            empty_view()
        };
        Grid::new()
            .columns([
                GridLength::Pixel(16.0),
                GridLength::Star(1.0),
                GridLength::Auto,
            ])
            .column_spacing(10.0)
            .children((
                icons::path(icon),
                TextBlock::new()
                    .text(label)
                    .grid_column(1)
                    .font_size(BODY)
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .foreground(if !enabled {
                        palette.muted
                    } else if selected {
                        palette.text
                    } else {
                        palette.secondary
                    })
                    .vertical_alignment(VerticalAlignment::Center),
                badge,
            ))
            .into()
    } else {
        // Collapsed: the count survives as a small dot on the icon so a
        // pending issue is never hidden by collapsing the rail.
        match badge {
            Some(_) => Grid::new()
                .width(22.0)
                .height(18.0)
                .children((
                    icons::path(icon).horizontal_alignment(HorizontalAlignment::Center),
                    Ellipse::new()
                        .width(6.0)
                        .height(6.0)
                        .fill(palette.warn)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .vertical_alignment(VerticalAlignment::Top),
                ))
                .into(),
            None => icons::path(icon).into(),
        }
    };

    let button = Button::new()
        .height(32.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(if expanded {
            HorizontalAlignment::Stretch
        } else {
            HorizontalAlignment::Center
        })
        .padding(if expanded {
            Thickness::xy(10.0, 0.0)
        } else {
            Thickness::uniform(0.0)
        })
        .background(if selected {
            palette.selected
        } else {
            Color::transparent()
        })
        .resource_overrides(
            ResourceOverrides::new()
                .set(
                    "ButtonBackground",
                    if selected {
                        palette.selected
                    } else {
                        Color::transparent()
                    },
                )
                .set("ButtonBackgroundDisabled", Color::transparent())
                .set(
                    "ButtonBackgroundPointerOver",
                    if selected {
                        palette.selected
                    } else {
                        palette.subtle_hover
                    },
                )
                .set("ButtonBackgroundPressed", palette.active)
                .set(
                    "ButtonForeground",
                    if selected {
                        palette.text
                    } else {
                        palette.secondary
                    },
                )
                .set("ButtonForegroundPointerOver", palette.text)
                .set("ButtonForegroundPressed", palette.text)
                .set("ButtonForegroundDisabled", palette.muted)
                .set("ButtonBorderBrushDisabled", Color::transparent())
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                .set(
                    "ButtonPadding",
                    if expanded {
                        Thickness::xy(10.0, 0.0)
                    } else {
                        Thickness::uniform(0.0)
                    },
                )
                .set("ControlCornerRadius", CornerRadius::uniform(ROW_RADIUS)),
        )
        .is_enabled(enabled)
        .on_click(action)
        // UIA suites click rail items by their exact label, so the count
        // stays out of the name. They also open Settings through a button
        // named "Open Settings" (the old title-bar gear), so the rail's
        // Settings item answers to that name.
        .automation_name(if label == "Settings" {
            "Open Settings"
        } else {
            label
        })
        .content(content);

    // An icon-only rail item names itself on hover, with its shortcut, as
    // the Store shell's collapsed-rail tooltips do.
    if expanded {
        button.into()
    } else {
        View::from(button).tooltip(match shortcut {
            Some(shortcut) => format!("{label} · {shortcut}"),
            None => label.to_string(),
        })
    }
}

/// The host identity at the foot of the rail: computer name over a compact
/// OS / architecture line, separated from the nav by a hairline rather than
/// boxed in a card. The full strings stay in the tooltip and UIA name.
pub(crate) fn machine_card(
    palette: Palette,
    expanded: bool,
    system_info: &SystemInfo,
    architecture: Option<&ArchitectureSnapshot>,
    system_error: Option<&str>,
) -> View {
    if !expanded {
        return empty_view();
    }
    let mut detail = short_os_name(&system_info.os_version);
    if let Some(architecture) =
        architecture.filter(|architecture| !architecture.native_architecture_name.is_empty())
    {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(&architecture.native_architecture_name);
    }
    let accessibility = machine_card_accessibility_name(system_info, architecture, system_error);
    let full = format!(
        "{}\n{}\n{}",
        system_info.computer_name,
        system_info.os_version,
        privilege_label(system_info.is_admin)
    );

    View::from(
        Border::new()
            .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
            .padding(Thickness::new(10.0, 10.0, 10.0, 2.0))
            .border_brush(palette.border)
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .automation_name(accessibility)
            .content(
                Grid::new()
                    .columns([GridLength::Pixel(16.0), GridLength::Star(1.0)])
                    .column_spacing(10.0)
                    .children((
                        Border::new()
                            .vertical_alignment(VerticalAlignment::Top)
                            .margin(Thickness::new(0.0, 1.0, 0.0, 0.0))
                            .content(icons::path(FaIcon::Desktop)),
                        StackPanel::new().grid_column(1).spacing(1.0).children((
                            TextBlock::new()
                                .text(system_info.computer_name.clone())
                                .font_size(CAPTION)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .text_trimming(TextTrimming::CharacterEllipsis),
                            TextBlock::new()
                                .text(detail)
                                .font_size(LABEL)
                                .foreground(palette.muted)
                                .text_wrapping(TextWrapping::NoWrap)
                                .text_trimming(TextTrimming::CharacterEllipsis),
                        )),
                    )),
            ),
    )
    .tooltip(full)
}

pub(crate) fn fa_icon_label(icon: FaIcon, label: impl Into<String>) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(7.0)
        .children((
            icons::path(icon).vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(label.into())
                .font_size(BODY)
                .font_weight(FontWeight::MEDIUM)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .into()
}

/// The page's toolbar row: title, the page's one-line subtitle as muted
/// metadata, and the page actions on the right, over a full-bleed hairline.
pub(crate) fn page_header(palette: Palette, page: Page, trailing: impl Into<View>) -> View {
    page_header_with(
        palette,
        page,
        TextBlock::new()
            .text(page.subtitle())
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::NoWrap)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .vertical_alignment(VerticalAlignment::Center),
        trailing,
    )
}

/// [`page_header`] with page-specific metadata (a status pill, a count line)
/// in place of the static subtitle.
///
/// The header bleeds to the panel edges (the page host pads the page by
/// [`PAGE_GUTTER`] horizontally) so its hairline runs the full width.
pub(crate) fn page_header_with(
    palette: Palette,
    page: Page,
    meta: impl Into<View>,
    trailing: impl Into<View>,
) -> View {
    Border::new()
        .margin(Thickness::new(-PAGE_GUTTER, 0.0, -PAGE_GUTTER, 16.0))
        .padding(Thickness::new(PAGE_GUTTER, 11.0, 14.0, 11.0))
        .min_height(52.0)
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .children((
                    TextBlock::new()
                        .text(page.title())
                        .font_size(TITLE)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .vertical_alignment(VerticalAlignment::Center)
                        .automation_heading_level(AutomationHeadingLevel::Level1),
                    // Left-aligned: a pill or segmented control in this slot
                    // must keep its own width, not stretch across the header.
                    Border::new()
                        .grid_column(1)
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(meta),
                    Border::new()
                        .grid_column(2)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(trailing),
                )),
        )
        .into()
}

pub(crate) fn placed(view: impl Into<View>, column: i32, row: i32) -> View {
    Border::new()
        .grid_column(column)
        .grid_row(row)
        .content(view)
        .into()
}

/// Estimated width of a short single-line label, for [`flow_rows`]. Segoe UI
/// averages a little over half an em per character at these sizes.
pub(crate) fn estimated_label_width(text: &str, font_size: f64, chrome: f64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let glyphs = text.chars().count() as f64;
    glyphs * font_size * 0.56 + chrome
}

/// Lay chips out in wrapped rows at their own widths.
///
/// WinUI's `VariableSizedWrapGrid` gives every cell the same width, which
/// either clips long chips or leaves uneven gaps after short ones. Reactor
/// has no natural-width wrap panel, so rows are packed here from each item's
/// estimated width; an over-estimate only wraps a chip one row early.
pub(crate) fn flow_rows(
    items: Vec<(View, f64)>,
    max_width: f64,
    spacing: f64,
    alignment: HorizontalAlignment,
) -> View {
    let mut rows: Vec<Vec<View>> = Vec::new();
    let mut current: Vec<View> = Vec::new();
    let mut used = 0.0;
    for (view, width) in items {
        let needed = if current.is_empty() {
            width
        } else {
            used + spacing + width
        };
        if !current.is_empty() && needed > max_width {
            rows.push(std::mem::take(&mut current));
            used = width;
        } else {
            used = needed;
        }
        current.push(view);
    }
    if !current.is_empty() {
        rows.push(current);
    }
    StackPanel::new()
        .spacing(spacing)
        .horizontal_alignment(alignment)
        .children(
            rows.into_iter()
                .map(|row| {
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(spacing)
                        .horizontal_alignment(alignment)
                        .children(row)
                        .into()
                })
                .collect::<Vec<View>>(),
        )
        .into()
}
