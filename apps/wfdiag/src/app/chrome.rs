//! The shell chrome: the status bar, the navigation rail, the title-bar
//! actions, and the themed wallpapers.
//!
//! These are the parts of the window that belong to no page. Keeping them here
//! is what lets [`crate::app::WfdiagShell::view`] read as chrome plus one
//! `match page`.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::{APP_BADGE, APP_VERSION};
use crate::app::message::Message;
use crate::app::policy::privilege_label;
use crate::app::screen::ShellEnv;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::Page;
use crate::dialogs::about::state::AboutMsg;
use crate::dialogs::palette::msg::PaletteMsg;
use crate::dialogs::settings::msg::SettingsMsg;
use crate::dialogs::shortcuts_help::state::ShortcutHelpMsg;
use crate::widgets::badges::status_dot;
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::chrome::{kbd, machine_card, nav_button, nav_section};
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::typography::{CAPTION, CONTROL_RADIUS, LABEL, MONOSPACE_FONT};
use windows_reactor::*;

impl WfdiagShell {
    /// The one-line status bar along the foot of the window.
    ///
    /// It carries only what no page header already shows: the latest status
    /// message, the privilege level and the version. (It used to repeat the
    /// scan's duration and counts, which the Diagnostics header owns.)
    pub(crate) fn status_bar(&self, env: &ShellEnv<'_>) -> View {
        // The dot speaks for the scan only while the line beside it is the
        // scan's own summary; next to any other message (a refusal, an
        // export result) a green dot would contradict the text.
        let scan_line = self.shell.status.contains(" collected");
        let status_color = if !scan_line || self.diagnostics.results.is_empty() {
            env.palette.muted
        } else if self.diagnostics.errors > 0 {
            env.palette.warn
        } else {
            env.palette.ok
        };
        let privilege = privilege_label(env.is_admin);

        Border::new()
            .grid_row(1)
            .grid_column_span(2)
            .height(28.0)
            .padding(Thickness::xy(14.0, 0.0))
            .content(
                // The status text lives in a bounded Star column so a long
                // message trims with an ellipsis instead of pushing the
                // version stamp off the window.
                Grid::new()
                    .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(7.0)
                    .children((
                        status_dot(status_color),
                        TextBlock::new()
                            .text(self.shell.status.clone())
                            .grid_column(1)
                            .foreground(env.palette.muted)
                            .font_size(CAPTION)
                            .text_wrapping(TextWrapping::NoWrap)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .vertical_alignment(VerticalAlignment::Center),
                        StackPanel::new()
                            .grid_column(2)
                            .orientation(Orientation::Horizontal)
                            .spacing(14.0)
                            .margin(Thickness::new(12.0, 0.0, 0.0, 0.0))
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                TextBlock::new()
                                    .text(privilege)
                                    .foreground(env.palette.muted)
                                    .font_size(CAPTION),
                                TextBlock::new()
                                    .text(format!("wfdiag {APP_VERSION}"))
                                    .foreground(env.palette.muted)
                                    .font_family(MONOSPACE_FONT)
                                    .font_size(LABEL),
                            )),
                    )),
            )
            .into()
    }

    /// The navigation rail: pages, tools, the pane toggle, and the host card.
    pub(crate) fn navigation_rail(
        &self,
        env: &ShellEnv<'_>,
        issue_projection_current: bool,
        _rail_forced_collapsed: bool,
        vc: &mut ViewContext<Self>,
    ) -> View {
        let issue_badge = issue_projection_current
            .then_some(self.issues.cached_nav_badge_count)
            .flatten()
            .map(|count| count.to_string());
        let primary_nav = Page::ALL
            .into_iter()
            .enumerate()
            .map(|(index, page)| {
                KeyedView::new(
                    page.tag(),
                    nav_button(
                        env.palette,
                        page.icon(),
                        page.nav_label(),
                        page == self.shell.page,
                        env.pane_expanded,
                        if page == Page::Issues {
                            issue_badge.as_deref()
                        } else {
                            None
                        },
                        Some(format!("Ctrl+{}", index + 1)),
                        vc.message(Message::Shell(ShellMsg::Navigate(Some(
                            page.tag().to_string(),
                        )))),
                        true,
                    ),
                )
            })
            .collect::<Vec<_>>();

        let tools_enabled = !self.diagnostics.results.is_empty() && self.export.pending.is_none();
        let tools_nav = [
            (FaIcon::FileExport, "Export Report", "export"),
            (FaIcon::ShareNodes, "Share to Forum", "share"),
        ]
        .into_iter()
        .map(|(symbol, label, tag)| {
            KeyedView::new(
                tag,
                nav_button(
                    env.palette,
                    symbol,
                    label,
                    false,
                    env.pane_expanded,
                    None,
                    None,
                    vc.message(Message::Shell(ShellMsg::Navigate(Some(tag.to_string())))),
                    tools_enabled,
                ),
            )
        })
        .collect::<Vec<_>>();

        let mut footer_children: Vec<View> = vec![
            nav_button(
                env.palette,
                FaIcon::Settings,
                "Settings",
                false,
                env.pane_expanded,
                None,
                None,
                vc.message(Message::Settings(SettingsMsg::Open)),
                true,
            ),
            nav_button(
                env.palette,
                FaIcon::CircleInfo,
                "About",
                false,
                env.pane_expanded,
                None,
                None,
                vc.message(Message::About(AboutMsg::Open)),
                true,
            ),
        ];
        if env.pane_expanded {
            footer_children.push(machine_card(
                env.palette,
                env.pane_expanded,
                &self.shell.system_info,
                self.shell.architecture.as_ref(),
                self.shell.system_error.as_deref(),
            ));
        }
        let pane_footer = StackPanel::new().spacing(2.0).children(footer_children);

        Border::new()
            .grid_column(0)
            .padding(Thickness::new(8.0, 4.0, 8.0, 6.0))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                    .children((
                        StackPanel::new().children((
                            StackPanel::new().spacing(2.0).keyed_children(primary_nav),
                            nav_section("TOOLS", env.pane_expanded, env.palette),
                            StackPanel::new().spacing(2.0).keyed_children(tools_nav),
                        )),
                        Border::new().grid_row(2).content(pane_footer),
                    )),
            )
            .into()
    }

    /// The title bar: rail toggle and brand on the left, a labelled
    /// command-palette field in the middle, theme and shortcut help on the
    /// right. (Settings lives in the rail; a third gear here was redundant.)
    pub(crate) fn title_bar(
        &self,
        env: &ShellEnv<'_>,
        rail_forced_collapsed: bool,
        vc: &mut ViewContext<Self>,
    ) -> View {
        let palette = env.palette;
        let pane_toggle: View = if rail_forced_collapsed {
            // Same slot, no width: the negative margin cancels the row's
            // 8 px spacing so the brand does not sit 8 px further in.
            Border::new()
                .width(0.0)
                .margin(Thickness::new(0.0, 0.0, -8.0, 0.0))
                .into()
        } else {
            let label = if env.pane_expanded {
                "Collapse sidebar"
            } else {
                "Expand sidebar"
            };
            View::from(
                Button::new()
                    .width(30.0)
                    .tone_sized(palette, Tone::Icon, 28.0)
                    .on_click(vc.message(Message::Shell(ShellMsg::TogglePane)))
                    .automation_name(label)
                    .content(icons::path(if env.pane_expanded {
                        FaIcon::AnglesLeft
                    } else {
                        FaIcon::AnglesRight
                    })),
            )
            .tooltip(label)
        };
        let left_brand = Border::new()
            .padding(Thickness::new(8.0, 0.0, 0.0, 0.0))
            .vertical_alignment(VerticalAlignment::Center)
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        pane_toggle,
                        Image::new()
                            .source_data(EncodedImage::from_static(APP_BADGE))
                            .width(18.0)
                            .height(18.0)
                            .vertical_alignment(VerticalAlignment::Center),
                        TextBlock::new()
                            .text("WindowsForum Diagnostics")
                            .font_size(CAPTION)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(palette.text)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            );

        let search = Button::new()
            .height(28.0)
            .min_width(220.0)
            .max_width(380.0)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .on_click(vc.message(Message::Palette(PaletteMsg::Toggle)))
            .element_ref(&self.palette.button_reference)
            .automation_name("Search or run a command")
            .padding(Thickness::new(10.0, 0.0, 6.0, 0.0))
            .resource_overrides(
                ResourceOverrides::new()
                    .set("ButtonBackground", palette.panel)
                    .set("ButtonBackgroundPointerOver", palette.subtle_hover)
                    .set("ButtonBackgroundPressed", palette.selected)
                    .set("ButtonForeground", palette.muted)
                    .set("ButtonForegroundPointerOver", palette.secondary)
                    .set("ButtonForegroundPressed", palette.secondary)
                    .set("ButtonBorderBrush", palette.border)
                    .set("ButtonBorderBrushPointerOver", palette.border_strong)
                    .set("ButtonBorderBrushPressed", palette.border_strong)
                    .set("ButtonBorderThemeThickness", Thickness::uniform(1.0))
                    .set("ButtonPadding", Thickness::new(10.0, 0.0, 6.0, 0.0))
                    .set("ControlCornerRadius", CornerRadius::uniform(CONTROL_RADIUS)),
            )
            .content(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(8.0)
                    .children((
                        icons::path(FaIcon::MagnifyingGlass)
                            .width(13.0)
                            .height(13.0)
                            .vertical_alignment(VerticalAlignment::Center),
                        TextBlock::new()
                            .grid_column(1)
                            .text("Search or run a command")
                            .font_size(CAPTION)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .vertical_alignment(VerticalAlignment::Center),
                        Border::new().grid_column(2).content(kbd(palette, "Ctrl K")),
                    )),
            );

        let (theme_icon, theme_tooltip) = if env.theme == WindowTheme::Dark {
            (FaIcon::Sun, "Switch to light theme")
        } else {
            (FaIcon::Moon, "Switch to dark theme")
        };
        let title_actions = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(2.0)
            .margin(Thickness::new(0.0, 0.0, 6.0, 0.0))
            .vertical_alignment(VerticalAlignment::Center)
            .children((
                View::from(
                    Button::new()
                        .width(30.0)
                        .tone_sized(palette, Tone::Icon, 28.0)
                        .on_click(vc.message(Message::Shell(ShellMsg::ToggleTheme)))
                        .automation_name(theme_tooltip)
                        .content(icons::path(theme_icon)),
                )
                .tooltip(theme_tooltip),
                View::from(
                    Button::new()
                        .width(30.0)
                        .tone_sized(palette, Tone::Icon, 28.0)
                        .on_click(vc.message(Message::Shortcuts(ShortcutHelpMsg::Show)))
                        .automation_name("Keyboard shortcuts")
                        // Segoe Fluent "Keyboard": the info circle it used to
                        // share with About said nothing about shortcuts.
                        .content(FontIcon::new().glyph("\u{E765}").font_size(15.0)),
                )
                .tooltip("Keyboard shortcuts (?)"),
            ));

        TitleBar::new()
            .grid_row(0)
            .height(40.0)
            .min_height(40.0)
            .max_height(40.0)
            .preferred_height(WindowTitleBarHeight::Standard)
            .title("")
            .subtitle("")
            .is_back_button_visible(false)
            .is_pane_toggle_button_visible(false)
            .left_header(left_brand)
            .content(search)
            .right_header(title_actions)
            .into()
    }
}
