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
use crate::dialogs::palette::msg::PaletteMsg;
use crate::dialogs::settings::msg::SettingsMsg;
use crate::widgets::badges::status_dot;
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::chrome::{kbd, machine_card, nav_button};
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::typography::{CAPTION, CONTROL_RADIUS, LABEL, MONOSPACE_FONT};
use windows_reactor::*;

impl WfdiagShell {
    /// Ongoing operations and elevated process access remain visible
    /// outside the current page's scroller.
    pub(crate) fn activity_strip(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<Self>) -> View {
        let p = env.palette;
        let mut items = vec![self.monitor.recording_strip(env, vc)];
        if let Some(run) = &self.issues.active_run
            && (self.shell.page != Page::Diagnostics || !self.diagnostics.guide_active(env))
        {
            // A running fix is visible from every page, with its Stop.
            items.push(
                Border::new()
                    .background(p.info_bg)
                    .padding(Thickness::xy(14., 5.))
                    .content(
                        Grid::new()
                            .columns([GridLength::Star(1.), GridLength::Auto])
                            .column_spacing(7.)
                            .children((
                                crate::widgets::cards::caption(
                                    p,
                                    format!(
                                        "Fixing · {}",
                                        run.current_index
                                            .and_then(|i| run.actions.get(i))
                                            .or_else(|| run.actions.first())
                                            .map_or("a problem", |item| item.label.as_str())
                                    ),
                                )
                                .foreground(p.text)
                                .vertical_alignment(VerticalAlignment::Center),
                                Button::new()
                                    .tone(p, Tone::Secondary)
                                    .grid_column(1)
                                    .automation_name("Stop the running fix")
                                    .content("Stop")
                                    .on_click(vc.message(Message::Issues(
                                        crate::screens::issues::state::IssuesMsg::CancelActionRun,
                                    ))),
                            )),
                    )
                    .into(),
            );
        }
        if let Some(plan) = &self.ai.workflow
            && (!self.shell.assistant_open
                || self.ai.plan_tucked
                || self.ai.mode != crate::app::state::AiMode::Assistant)
        {
            items.push(crate::screens::ai::workflow::return_strip(p, plan, vc));
        }
        if self.processes.workspace.admin && self.shell.page != Page::Processes {
            items.push(
                Border::new()
                    .background(p.warn_bg)
                    .padding(Thickness::xy(14., 5.))
                    .content(
                        Grid::new()
                            .columns([GridLength::Star(1.), GridLength::Auto])
                            .column_spacing(7.)
                            .children((
                                crate::widgets::cards::caption(
                                    p,
                                    "Administrator mode is on for process controls",
                                )
                                .foreground(p.text)
                                .vertical_alignment(VerticalAlignment::Center),
                                Button::new()
                                    .tone(p, Tone::Secondary)
                                    .grid_column(1)
                                    .automation_name("Leave process administrator mode")
                                    .content("Leave admin mode")
                                    .is_enabled(self.processes.workspace.busy.is_none())
                                    .on_click(vc.message(Message::Processes(
                                        crate::screens::processes::state::Ui::Admin,
                                    ))),
                            )),
                    )
                    .into(),
            );
        }
        StackPanel::new().children(items).into()
    }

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
            .grid_column_span(3)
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
        let current = self.shell.page.section();
        // Which rail entry is open now: PC health's own tools first, then
        // the Performance tab, then the page.
        let here = {
            use crate::screens::diagnostics::state::GuideTab as Tab;
            use wfdiag_app::domain::navigation::{PerformanceTab, RailEntry as R};
            match self.shell.page {
                Page::Diagnostics | Page::Issues => match self.diagnostics.tab {
                    Tab::Problems => R::Troubleshoot,
                    Tab::Applications => R::AppCrashes,
                    Tab::Maintenance => R::Maintenance,
                    Tab::Areas | Tab::Area(_) => R::PcDetails,
                    Tab::Details | Tab::Check => R::ScanResults,
                    _ => R::Health,
                },
                Page::Monitor | Page::Processes => {
                    match PerformanceTab::current(self.shell.page, self.navigator.panel) {
                        Some(PerformanceTab::Apps) => R::Apps,
                        Some(PerformanceTab::Network) => R::Network,
                        _ => R::Performance,
                    }
                }
                Page::History | Page::Ai => R::History,
            }
        };
        let availability = self.tool_availability();
        let mut primary_nav = Vec::new();
        let mut group = None;
        for entry in wfdiag_app::domain::navigation::RailEntry::ALL {
            use wfdiag_app::domain::navigation::RailEntry as R;
            if group != Some(entry.group()) {
                group = Some(entry.group());
                let heading: View = if env.pane_expanded {
                    TextBlock::new()
                        .text(entry.group().label())
                        .font_size(crate::widgets::typography::LABEL)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .foreground(env.palette.muted)
                        .margin(Thickness::new(10.0, 10.0, 0.0, 2.0))
                        .into()
                } else {
                    Border::new()
                        .height(1.0)
                        .margin(Thickness::new(8.0, 6.0, 8.0, 6.0))
                        .background(env.palette.border)
                        .into()
                };
                primary_nav.push(KeyedView::new(entry.group().label(), heading));
            }
            let icon = match entry {
                R::Health => FaIcon::Diagnostics,
                R::Troubleshoot => FaIcon::MagnifyingGlass,
                R::AppCrashes => FaIcon::TriangleExclamation,
                R::Maintenance => FaIcon::Broom,
                R::PcDetails => FaIcon::Desktop,
                R::ScanResults => FaIcon::ListCheck,
                R::Performance => FaIcon::Monitor,
                R::Apps => FaIcon::Processes,
                R::Network => FaIcon::Globe,
                R::History => FaIcon::History,
            };
            let enabled = entry
                .tool()
                .is_none_or(|target| target.unavailable(availability).is_none());
            let selected = here == entry && self.shell.page != Page::Ai;
            primary_nav.push(KeyedView::new(
                entry.label(),
                nav_button(
                    env.palette,
                    icon,
                    entry.label(),
                    selected,
                    env.pane_expanded,
                    (entry == R::Health)
                        .then_some(issue_badge.as_deref())
                        .flatten(),
                    entry.page().map(|page| format!("Ctrl+{}", page.shortcut())),
                    vc.message(Message::Shell(ShellMsg::Rail(entry))),
                    enabled,
                    (selected && entry.page() == Some(current)).then_some(&self.navigator.rail),
                ),
            ));
        }
        let item = |page: Page, vc: &mut ViewContext<Self>| {
            nav_button(
                env.palette,
                FaIcon::Ai,
                page.nav_label(),
                self.shell.assistant_open,
                env.pane_expanded,
                None,
                Some(format!("Ctrl+{}", page.shortcut())),
                vc.message(Message::Shell(ShellMsg::Navigate(Some(
                    page.tag().to_string(),
                )))),
                true,
                None,
            )
        };
        let mut footer_children = vec![nav_button(
            env.palette,
            FaIcon::List,
            "All tools",
            false,
            env.pane_expanded,
            None,
            Some("Ctrl+K".into()),
            vc.message(Message::Palette(PaletteMsg::Toggle)),
            true,
            None,
        )];
        if env.settings.ai_enabled {
            footer_children.push(item(Page::Ai, vc));
        }
        footer_children.push(nav_button(
            env.palette,
            FaIcon::Settings,
            "Settings",
            false,
            env.pane_expanded,
            None,
            None,
            vc.message(Message::Settings(SettingsMsg::Open)),
            true,
            None,
        ));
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
                    .rows([GridLength::Star(1.0), GridLength::Auto])
                    .row_spacing(6.0)
                    .children((
                        ScrollViewer::new()
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                            .content(StackPanel::new().spacing(2.).keyed_children(primary_nav)),
                        Border::new().grid_row(1).content(pane_footer),
                    )),
            )
            .into()
    }

    /// The title bar: rail toggle and brand on the left, a labelled
    /// command search in the middle and the native window controls.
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
                    .element_ref(&self.palette.sidebar)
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
        let roomy = env.window_size.width / env.text_scale >= 860.;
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
                            .text(if !roomy {
                                "WFDiag"
                            } else {
                                "WindowsForum Diagnostics"
                            })
                            .font_size(CAPTION)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(palette.text)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            );

        let search = Button::new()
            .height(28.0)
            .min_width(if roomy { 168. } else { 110. })
            .max_width(310.0)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .on_click(vc.message(Message::Palette(PaletteMsg::Toggle)))
            .element_ref(&self.palette.button_reference)
            .automation_name("Search all tools")
            .automation_help_text("Find a check, setting or tool. Ctrl+K")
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
                            .text("Search tools")
                            .font_size(CAPTION)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .vertical_alignment(VerticalAlignment::Center),
                        Border::new().grid_column(2).content(if roomy {
                            kbd(palette, "Ctrl K")
                        } else {
                            crate::widgets::chrome::empty_view()
                        }),
                    )),
            );

        TitleBar::new()
            .grid_row(0)
            .height(40.0)
            .min_height(40.0)
            .max_height(40.0)
            .preferred_height(WindowTitleBarHeight::Standard)
            .title("")
            .subtitle("")
            .is_back_button_visible(self.navigator.can_return() && self.monitor.visit.is_none())
            .is_back_button_enabled(!self.diagnostics.busy() && !self.blocking_overlay_open())
            .on_back_requested(vc.message(Message::Shell(ShellMsg::Back)))
            .is_pane_toggle_button_visible(false)
            .left_header(left_brand)
            .content(search)
            .into()
    }
}
