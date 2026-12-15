//! The command palette overlay.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::Message;
use crate::app::screen::ShellEnv;
use crate::dialogs::palette::msg::PaletteMsg;
use crate::dialogs::palette::state::PaletteDialog;
use crate::dialogs::palette::view::{
    PaletteCommandSpec, command_palette_footer, command_palette_highlighted_label,
    command_palette_key_chip, palette_visible_matches,
};
use crate::widgets::chrome::section_label;
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::typography::{BODY, ROW_RADIUS};
use windows_reactor::*;

impl PaletteDialog {
    /// The palette overlay: its rows, its query box, and its footer.
    ///
    /// Kept in a permanently mounted `ContentDialog`. Reactor's dialog
    /// lifecycle is designed for live open/close transitions; a conditional
    /// `Grid` subtree can fail a native `Children` insertion. Expensive result
    /// rows are still created only while it is open.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn view(
        &self,
        env: &ShellEnv<'_>,
        specs: Vec<PaletteCommandSpec>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let palette_rows = if self.open {
            let palette_matches = palette_visible_matches(specs, &self.query);
            let palette_match_count = palette_matches.len();
            let active_palette_index = self.active_index.min(palette_match_count.saturating_sub(1));
            let mut palette_rows = Vec::new();
            let mut previous_section = None;
            for (index, matched) in palette_matches.into_iter().enumerate() {
                let match_indices = matched.indices;
                let command = matched.command;
                if previous_section != Some(command.section) {
                    previous_section = Some(command.section);
                    palette_rows.push(KeyedView::new(
                        format!("palette-section:{}", command.section),
                        section_label(env.palette, command.section)
                            .margin(Thickness::new(10.0, 12.0, 10.0, 4.0))
                            .automation_heading_level(AutomationHeadingLevel::Level3),
                    ));
                }
                let tag = command.tag.into_owned();
                let execute = vc.message(Message::Palette(PaletteMsg::Command(tag.clone())));
                let activate =
                    vc.callback(move |_| Message::Palette(PaletteMsg::ActiveChanged(index)));
                let active = index == active_palette_index;
                let icon = command.icon;
                let label = command.label.into_owned();
                let automation_label = label.clone();
                let automation_id = format!("palette-item-{}", tag.replace(':', "-"));
                let enabled = command.enabled;
                let label_view =
                    command_palette_highlighted_label(env.palette, label, &match_indices, enabled);
                let shortcut: View = command
                    .shortcut
                    .map_or_else(crate::widgets::chrome::empty_view, |shortcut| {
                        command_palette_key_chip(env.palette, shortcut.into_owned())
                    });
                palette_rows.push(KeyedView::new(
                    tag,
                    Border::new()
                        .background(if active {
                            env.palette.selected
                        } else {
                            Color::transparent()
                        })
                        .corner_radius(ROW_RADIUS)
                        .on_pointer_entered(activate)
                        .content(
                            Button::new()
                                .height(32.0)
                                .style(ButtonStyle::Subtle)
                                .horizontal_alignment(HorizontalAlignment::Stretch)
                                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                                .vertical_content_alignment(VerticalAlignment::Center)
                                // Popup realization in WinUI 3 cannot repackage
                                // boxed Thickness/CornerRadius values from a local
                                // resource dictionary. Keep only brush overrides;
                                // the Subtle style supplies native geometry.
                                .resource_overrides(
                                    ResourceOverrides::new()
                                        .set("ButtonBackground", Color::transparent())
                                        .set("ButtonBackgroundPointerOver", env.palette.selected)
                                        .set("ButtonBackgroundPressed", env.palette.active)
                                        .set(
                                            "ButtonForeground",
                                            if active {
                                                env.palette.text
                                            } else {
                                                env.palette.secondary
                                            },
                                        )
                                        .set("ButtonForegroundPointerOver", env.palette.text)
                                        .set("ButtonForegroundDisabled", env.palette.muted),
                                )
                                .is_enabled(enabled)
                                .automation_name(automation_label)
                                .automation_id(automation_id)
                                .on_click(execute)
                                .content(
                                    Grid::new()
                                        .columns([
                                            GridLength::Pixel(22.0),
                                            GridLength::Star(1.0),
                                            GridLength::Auto,
                                        ])
                                        .column_spacing(8.0)
                                        .children((
                                            icons::path(icon)
                                                .width(14.0)
                                                .height(14.0)
                                                .vertical_alignment(VerticalAlignment::Center),
                                            label_view,
                                            Border::new()
                                                .grid_column(2)
                                                .horizontal_alignment(HorizontalAlignment::Right)
                                                .vertical_alignment(VerticalAlignment::Center)
                                                .content(shortcut),
                                        )),
                                ),
                        ),
                ));
            }
            if palette_rows.is_empty() {
                palette_rows.push(KeyedView::new(
                    "palette-empty",
                    TextBlock::new()
                        .text("No matching commands")
                        .margin(Thickness::new(16.0, 30.0, 16.0, 30.0))
                        .font_size(BODY)
                        .foreground(env.palette.muted)
                        .horizontal_alignment(HorizontalAlignment::Center),
                ));
            }
            palette_rows
        } else {
            Vec::new()
        };
        let palette_open = self.open;
        let palette_epoch = self.epoch;
        let palette_query_reference = self.query_reference.clone();
        vc.use_effect(
            "command-palette-focus",
            (palette_open, palette_epoch),
            move || {
                if palette_open {
                    let _ = palette_query_reference.request_focus();
                }
                None
            },
        );
        // Keep the palette in a permanently mounted ContentDialog. Reactor's
        // dialog lifecycle is designed for live open/close transitions; a
        // conditional Grid subtree can fail a native Children insertion.
        // Expensive result rows are still created only while it is open.
        // ContentDialog caps itself at 548 px including its 24 px side
        // padding, so content wider than 500 px is clipped on the right
        // (the Esc chip and the row shortcuts).
        let palette_width = (env.window_size.width - 48.0).clamp(360.0, 500.0);
        let palette_list_height = (env.window_size.height * 0.60 - 94.0).clamp(220.0, 430.0);
        let content: View = if self.open {
            Border::new()
                .width(palette_width)
                .content(
                    Grid::new()
                        .automation_name("Command palette")
                        .rows([
                            GridLength::Pixel(48.0),
                            GridLength::Auto,
                            GridLength::Pixel(36.0),
                        ])
                        .children((
                            Border::new()
                                .padding(Thickness::new(14.0, 4.0, 12.0, 4.0))
                                .border_brush(env.palette.border)
                                .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
                                .content(
                                    Grid::new()
                                        .columns([
                                            GridLength::Pixel(16.0),
                                            GridLength::Star(1.0),
                                            GridLength::Auto,
                                        ])
                                        .column_spacing(9.0)
                                        .children((
                                            icons::path(FaIcon::MagnifyingGlass)
                                                .width(14.0)
                                                .height(14.0)
                                                .vertical_alignment(VerticalAlignment::Center),
                                            TextBox::new()
                                                .grid_column(1)
                                                .height(38.0)
                                                .text(self.query.clone())
                                                .automation_name("Search commands")
                                                .placeholder_text(
                                                    "Search commands, symptoms and diagnostics…",
                                                )
                                                .background(Color::transparent())
                                                .border_thickness(Thickness::uniform(0.0))
                                                .on_text_changed(vc.callback(
                                                    |value: std::rc::Rc<str>| {
                                                        Message::Palette(PaletteMsg::QueryChanged(
                                                            value.to_string(),
                                                        ))
                                                    },
                                                ))
                                                .element_ref(&self.query_reference),
                                            Border::new()
                                                .grid_column(2)
                                                .horizontal_alignment(HorizontalAlignment::Right)
                                                .vertical_alignment(VerticalAlignment::Center)
                                                .content(command_palette_key_chip(
                                                    env.palette,
                                                    "Esc",
                                                )),
                                        )),
                                ),
                            ScrollViewer::new()
                                .grid_row(1)
                                .max_height(palette_list_height)
                                .margin(Thickness::new(6.0, 2.0, 6.0, 6.0))
                                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                                .content(
                                    StackPanel::new().spacing(2.0).keyed_children(palette_rows),
                                ),
                            Border::new()
                                .grid_row(2)
                                .padding(Thickness::xy(14.0, 0.0))
                                .border_brush(env.palette.border)
                                .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                                .content(command_palette_footer(
                                    env.palette,
                                    palette_width >= 450.0,
                                )),
                        )),
                )
                .into()
        } else {
            crate::widgets::chrome::empty_view()
        };
        crate::widgets::chrome::dialog_host(
            ContentDialog::new()
                .is_open(self.open)
                .on_closed(vc.callback(|_| Message::Palette(PaletteMsg::Close)))
                .content(content),
        )
    }
}
