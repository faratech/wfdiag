//! All tools. Keep the ContentDialog mounted for WinUI popup stability,
//! but build the index and rows only during an actual visit.
#![deny(unsafe_code)]
use super::{
    msg::PaletteMsg,
    state::PaletteDialog,
    view::{command_palette_footer, command_palette_key_chip},
};
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv};
use crate::widgets::{
    icons::{self, FaIcon},
    typography::{BODY, CAPTION, ROW_RADIUS},
};
use wfdiag_app::domain::tools::{Choice, Group, ListLayout, Row, Target};
use windows_reactor::*;

fn group_icon(group: Group) -> FaIcon {
    match group {
        Group::Check => FaIcon::Diagnostics,
        Group::Fix => FaIcon::Stethoscope,
        Group::Explore => FaIcon::Desktop,
        Group::Activity => FaIcon::ChartLine,
        Group::Review => FaIcon::History,
        Group::Settings => FaIcon::Settings,
    }
}

impl PaletteDialog {
    fn row(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        index: usize,
        row: Row,
        active: bool,
        layout: ListLayout,
    ) -> KeyedView {
        let p = env.palette;
        let group = matches!(row.choice, Choice::Group(_));
        let more = row.choice == Choice::More;
        let title = if group { p.text } else { p.secondary };
        let color = if !row.enabled {
            p.muted
        } else if active || more {
            p.accent
        } else {
            title
        };
        let mut left: Vec<View> = Vec::new();
        use wfdiag_app::domain::navigation::{Page, SettingsSection};
        let icon = match &row.choice {
            Choice::Group(g) => group_icon(*g),
            Choice::More => FaIcon::AnglesRight,
            Choice::Open(target) => match target {
                Target::Page(Page::Processes)
                | Target::ProcessFilters
                | Target::ProcessView
                | Target::ProcessActions => FaIcon::Processes,
                Target::Page(Page::Ai)
                | Target::AiReport
                | Target::Provider(_)
                | Target::Explanation => FaIcon::Ai,
                Target::Share => FaIcon::ShareNodes,
                Target::Page(Page::Issues) => FaIcon::Issues,
                Target::Results | Target::Full | Target::Checklist => FaIcon::ListCheck,
                Target::Quick => FaIcon::Bolt,
                Target::Settings(SettingsSection::Display) if env.theme == WindowTheme::Dark => {
                    FaIcon::Moon
                }
                Target::Settings(SettingsSection::Display) => FaIcon::Sun,
                Target::About => FaIcon::CircleInfo,
                Target::Area(wfdiag_native_issues::guidance::Area::Storage, _) => FaIcon::HardDrive,
                Target::Area(wfdiag_native_issues::guidance::Area::Network, _)
                | Target::Connections => FaIcon::Globe,
                Target::Check(_) => FaIcon::List,
                Target::Utility(_) | Target::Maintenance => FaIcon::Gear,
                Target::SessionOptions => FaIcon::Pen,
                Target::Timeline => FaIcon::ClockRotateLeft,
                _ => group_icon(row.group.unwrap_or(Group::Check)),
            },
        };
        let side = if group { 17. } else { 14. };
        left.push(
            icons::path(icon)
                .width(side)
                .height(side)
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
        let tooltip = format!("{}\n{}", row.label, row.hint);
        let name = TextBlock::new()
            .text(row.label.clone())
            .font_size(BODY)
            .font_weight(if group {
                FontWeight::SEMI_BOLD
            } else {
                FontWeight::NORMAL
            })
            .foreground(color)
            .text_wrapping(TextWrapping::Wrap)
            .max_lines(layout.lines)
            .text_trimming(TextTrimming::CharacterEllipsis);
        let hint = TextBlock::new()
            .text(row.hint.clone())
            .font_size(CAPTION)
            .foreground(if row.enabled { p.secondary } else { p.muted })
            .text_wrapping(TextWrapping::Wrap)
            .max_lines(layout.lines)
            .text_trimming(TextTrimming::CharacterEllipsis);
        left.push(
            StackPanel::new()
                .grid_column(1)
                .spacing(1.)
                .children((name, hint))
                .into(),
        );
        let tail: View = match row.choice {
            Choice::Open(Target::Page(page))
                if row.enabled && env.window_size.width >= 720. && env.text_scale <= 1.2 =>
            {
                command_palette_key_chip(p, format!("Ctrl+{}", page.shortcut()))
            }
            _ if !row.enabled => icons::path(FaIcon::CircleInfo)
                .width(13.)
                .height(13.)
                .into(),
            _ => icons::path(if more || row.expanded {
                FaIcon::ChevronDown
            } else {
                FaIcon::ChevronRight
            })
            .width(12.)
            .height(12.)
            .into(),
        };
        left.push(
            Border::new()
                .grid_column(2)
                .vertical_alignment(VerticalAlignment::Center)
                .content(tail)
                .into(),
        );
        let expanded = if row.expanded { "Collapse" } else { "Expand" };
        let help = if group {
            format!("{expanded}. {}", row.hint)
        } else {
            row.hint
        };
        // Native subtle-button geometry keeps the system focus rectangle
        // intact, including when the popup is in high-contrast mode.
        let button = Button::new()
            .style(ButtonStyle::Subtle)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .vertical_content_alignment(VerticalAlignment::Center)
            .height(layout.pitch - 2.)
            .padding(Thickness::xy(10., 6.))
            .is_enabled(row.enabled)
            .automation_name(if matches!(row.choice, Choice::Open(Target::Guide(_))) {
                format!("Open guide · {}", row.label)
            } else {
                row.label
            })
            .automation_help_text(help)
            .automation_id(format!("palette-item-{}", row.key.replace(':', "-")))
            .resource_overrides(
                ResourceOverrides::new()
                    .set("ButtonBackground", Color::transparent())
                    .set("ButtonBackgroundPointerOver", p.selected)
                    .set("ButtonBackgroundPressed", p.active)
                    .set("ButtonForeground", color)
                    .set("ButtonForegroundPointerOver", p.text)
                    .set("ButtonForegroundDisabled", p.muted),
            )
            .on_click(vc.message(Message::Palette(PaletteMsg::Select(row.choice))))
            .content(
                Grid::new()
                    .columns([
                        GridLength::Pixel(22.),
                        GridLength::Star(1.),
                        GridLength::Auto,
                    ])
                    .column_spacing(8.)
                    .children(left),
            );
        KeyedView::new(
            row.key,
            Border::new()
                .on_got_focus(
                    vc.callback(move |_| Message::Palette(PaletteMsg::ActiveChanged(index))),
                )
                .background(if active {
                    p.selected
                } else {
                    Color::transparent()
                })
                .corner_radius(ROW_RADIUS)
                .content(button.tooltip(tooltip)),
        )
    }

    pub(crate) fn view(
        &self,
        env: &ShellEnv<'_>,
        rows: Vec<Row>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let layout = ListLayout::fit(
            env.window_size.width,
            env.window_size.height,
            env.text_scale,
        );
        let current = self.browser.active(&rows);
        let top = layout.offset(current, rows.get(current).is_some_and(|r| r.expanded));
        let mut palette_rows = rows
            .into_iter()
            .enumerate()
            .map(|(i, item)| self.row(env, vc, i, item, current == i, layout))
            .collect::<Vec<_>>();
        if self.open && palette_rows.is_empty() {
            palette_rows.push(KeyedView::new(
                "palette-empty",
                TextBlock::new()
                    .text("No matching tools. Try a symptom, or clear the search to browse.")
                    .text_wrapping(TextWrapping::Wrap)
                    .margin(Thickness::uniform(18.))
                    .foreground(env.palette.secondary)
                    .font_size(BODY)
                    .automation_live_setting(AutomationLiveSetting::Polite),
            ));
        }
        // Scrolling the highlight must never take the caret out of the
        // search box. Normal user scrolling does not trigger this effect.
        let scroll = self.scroll.clone();
        let visible = self.open;
        vc.use_effect(
            "tool-row-scroll",
            (visible, self.focus_revision),
            move || {
                if visible {
                    let _ = scroll.request_scroll_to(0., top, false, |_| {});
                }
                None
            },
        );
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
        let palette_width = layout.width;
        let palette_list_height = layout.viewport;
        let content: View = if self.open {
            Border::new()
                .width(palette_width)
                .content(
                    Grid::new()
                        .automation_name("All tools")
                        .rows([GridLength::Auto, GridLength::Auto, GridLength::Auto])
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
                                                .min_height(38.0)
                                                .text(self.browser.query())
                                                .automation_name("Search tools")
                                                .placeholder_text(
                                                    "Search tools, symptoms or settings…",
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
                                                .on_got_focus(vc.callback(|_| {
                                                    Message::Palette(PaletteMsg::CloseFocused(true))
                                                }))
                                                .on_lost_focus(vc.callback(|_| {
                                                    Message::Palette(PaletteMsg::CloseFocused(
                                                        false,
                                                    ))
                                                }))
                                                .content(
                                                    Button::new()
                                                        .style(ButtonStyle::Subtle)
                                                        .automation_name("Close All tools")
                                                        .on_click(vc.message(Message::Palette(
                                                            PaletteMsg::Close,
                                                        )))
                                                        .content(
                                                            icons::path(FaIcon::Xmark)
                                                                .width(14.)
                                                                .height(14.),
                                                        )
                                                        .tooltip("Close All tools (Esc)"),
                                                ),
                                        )),
                                ),
                            ScrollView::new()
                                .element_ref(&self.scroll)
                                .content_orientation(ScrollingContentOrientation::Vertical)
                                .grid_row(1)
                                .max_height(palette_list_height)
                                .margin(Thickness::new(6.0, 2.0, 6.0, 6.0))
                                .horizontal_scroll_bar_visibility(
                                    ScrollingScrollBarVisibility::Hidden,
                                )
                                .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
                                .content(
                                    StackPanel::new().spacing(2.0).keyed_children(palette_rows),
                                ),
                            Border::new()
                                .grid_row(2)
                                .padding(Thickness::xy(14.0, 7.0))
                                .border_brush(env.palette.border)
                                .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                                .content(command_palette_footer(
                                    env.palette,
                                    palette_width >= 450.0 && env.text_scale <= 1.1,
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
