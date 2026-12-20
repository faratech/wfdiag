//! A bounded, read-only view of the latest local TCP and UDP tables.
#![deny(unsafe_code)]
use super::state::{MonitorMsg, MonitorScreen};
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv, state::Page};
use crate::widgets::{
    badges::dot_status_pill,
    buttons::{Tone, Toned},
    cards::caption,
    chrome::{
        empty_view, filter_field, page_header_with, section_label, segment_button, segmented,
    },
    palette_colors::Palette,
    table::{table_header, table_header_strip},
    typography::{CAPTION, CARD_RADIUS, MONOSPACE_FONT},
};
use wfdiag_app::{
    domain::{
        connections::{Filter, local_address, owner, plain_status, used_for},
        telemetry,
    },
    ports::monitor::NetworkConnection,
};
use windows_reactor::*;

fn columns(scale: f64) -> [GridLength; 4] {
    [
        GridLength::Star(1.),
        GridLength::Star(1.1),
        GridLength::Pixel(170. * scale),
        GridLength::Pixel(150. * scale),
    ]
}

fn text(p: Palette, value: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(value)
        .font_size(CAPTION)
        .foreground(p.text)
        .is_text_selection_enabled(true)
        .text_wrapping(TextWrapping::Wrap)
        .vertical_alignment(VerticalAlignment::Center)
}

fn row(p: Palette, item: &NetworkConnection, compact: bool, scale: f64) -> View {
    let local = local_address(item);
    let app = owner(item);
    let ink = match item.status.as_str() {
        "ESTABLISHED" => p.ok,
        "LISTENING" => p.text,
        _ => p.secondary,
    };
    let status = plain_status(item);
    let purpose = used_for(item);
    let content: View = if compact {
        StackPanel::new()
            .spacing(3.)
            .margin(Thickness::xy(12., 8.))
            .children((
                text(p, &app).font_weight(FontWeight::SEMI_BOLD),
                text(p, format!("{status} · {purpose}")).foreground(ink),
                text(p, format!("To  {}", item.remote_addr)).font_family(MONOSPACE_FONT),
                text(p, format!("From  {local} · {}", item.protocol))
                    .font_family(MONOSPACE_FONT)
                    .foreground(p.muted),
            ))
            .into()
    } else {
        let cell = |value: &str, i| text(p, value).grid_column(i).margin(Thickness::xy(10., 7.));
        Grid::new()
            .min_height(36. * scale)
            .columns(columns(scale))
            .children((
                cell(&app, 0).font_weight(FontWeight::SEMI_BOLD),
                StackPanel::new()
                    .grid_column(1)
                    .margin(Thickness::xy(10., 6.))
                    .children((
                        text(p, &item.remote_addr).font_family(MONOSPACE_FONT),
                        text(p, format!("from {local} · {}", item.protocol))
                            .font_family(MONOSPACE_FONT)
                            .foreground(p.muted),
                    )),
                cell(purpose, 2),
                cell(&status, 3)
                    .foreground(ink)
                    .font_weight(FontWeight::MEDIUM),
            ))
            .into()
    };
    Border::new()
        .border_thickness(Thickness::new(0., 0., 0., 1.))
        .border_brush(p.border)
        .content(content)
        .into()
}

impl MonitorScreen {
    fn connection_table(&self, env: &ShellEnv<'_>) -> View {
        let p = env.palette;
        let compact = env.readout_width() < 730.;
        let scale = env.text_scale;
        let heading = if compact {
            empty_view()
        } else {
            table_header_strip(
                p,
                Grid::new().columns(columns(scale)).children((
                    table_header("App", 0).foreground(p.secondary),
                    table_header("Connected to", 1).foreground(p.secondary),
                    table_header("Used for", 2).foreground(p.secondary),
                    table_header("Status", 3).foreground(p.secondary),
                )),
            )
        };
        let table = self.connections.clone();
        let mut parts = vec![heading];
        if table.count() == 0 {
            let message = match table.total() {
                Some(0) if self.connection_status.notice.is_some() => {
                    "No endpoints in the available tables."
                }
                Some(0) => "No TCP or UDP endpoints found.",
                Some(_) => "No matches. Clear the search or select All.",
                None if env.deterministic_visual => {
                    "Live connections are unavailable in a preview."
                }
                None if self.connection_status.notice.is_some() => "Refresh to try again.",
                None if self.user_paused => "Paused. Refresh once or resume to see connections.",
                None => "Reading the local connection table…",
            };
            parts.push(
                caption(p, message)
                    .grid_row(1)
                    .margin(Thickness::uniform(16.))
                    .into(),
            );
        } else {
            let source = VirtualSource::new(table.revision(), table.count(), Key::from, move |i| {
                table
                    .row(i)
                    .map_or_else(empty_view, |item| row(p, item, compact, scale))
            });
            parts.push(
                ScrollView::new()
                    .grid_row(1)
                    .element_ref(&self.connections_scroll)
                    .content_orientation(ScrollingContentOrientation::Vertical)
                    .vertical_anchor_ratio(f64::NAN)
                    .automation_name("Connection results")
                    .content(ItemsRepeater::new().virtual_source(source))
                    .into(),
            );
        }
        Border::new()
            .grid_row(2)
            .corner_radius(CARD_RADIUS)
            .background(p.card)
            .border_brush(p.border)
            .border_thickness(1.)
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::Star(1.)])
                    .children(parts),
            )
            .into()
    }

    fn connection_search(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let search = filter_field(p, "App, PID, address or port")
            .text(self.connections.query())
            .automation_name("Filter network connections")
            .automation_help_text("Try a name, an address, pid:42 or port:443")
            .on_text_changed(vc.callback(|s: std::rc::Rc<str>| {
                Message::Monitor(MonitorMsg::SearchConnections(s.to_string()))
            }));
        let options = segmented(
            p,
            Filter::OPTIONS
                .into_iter()
                .map(|f| {
                    segment_button(
                        p,
                        f.label(),
                        self.connections.filter() == f,
                        vc.message(Message::Monitor(MonitorMsg::FilterConnections(f))),
                    )
                })
                .collect(),
        );
        if env.readout_width() < 690. {
            StackPanel::new()
                .spacing(8.)
                .children((search, options))
                .into()
        } else {
            Grid::new()
                .column_spacing(10.)
                .columns([GridLength::Star(1.), GridLength::Auto])
                .children((
                    search,
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(options),
                ))
                .into()
        }
    }

    pub(super) fn connection_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let p = env.palette;
        let pause = if self.user_paused { "Resume" } else { "Pause" };
        let actions = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.)
            .children((
                Button::new()
                    .tone(p, Tone::Secondary)
                    .content(pause)
                    .automation_name(pause)
                    .is_enabled(self.watching_connections)
                    .on_click(vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring))),
                Button::new()
                    .tone(p, Tone::Secondary)
                    .content("Refresh")
                    .automation_name("Refresh connections")
                    .is_enabled(self.watching_connections && !self.connection_status.loading)
                    .on_click(vc.message(Message::Monitor(MonitorMsg::RequestNetworkConnections))),
            ));
        let pill = if self.user_paused {
            dot_status_pill("Paused", p.muted, p.secondary, p.subtle_hover)
        } else if self.connection_status.notice.is_some() {
            dot_status_pill("Check table", p.warn, p.warn, p.warn_bg)
        } else if self.connections.total().is_none() {
            dot_status_pill("Waiting", p.muted, p.secondary, p.subtle_hover)
        } else {
            dot_status_pill("Live · 2 s", p.ok, p.ok, p.ok_bg)
        };
        let header = page_header_with(p, Page::Monitor, pill, actions);
        let mut rows = vec![
            super::performance_tabs(
                env,
                vc,
                wfdiag_app::domain::navigation::PerformanceTab::Network,
            ),
            self.connection_search(env, vc),
        ];
        let mut detail = match self.connections.total() {
            Some(total) if total == self.connections.count() => format!("{total} endpoints"),
            Some(total) => format!("{} of {total} endpoints", self.connections.count()),
            None => "TCP and UDP".to_owned(),
        };
        if env.readout_width() >= 600. {
            detail.insert_str(0, "Netstat · ");
        }
        if let Some(at) = self.connection_status.captured_at {
            detail.push_str(&format!(" · Last read {} UTC", telemetry::time(at)));
        }
        rows.push(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.)])
                .column_spacing(12.)
                .children((
                    section_label(p, "Network connections"),
                    caption(p, detail)
                        .grid_column(1)
                        .horizontal_alignment(HorizontalAlignment::Right),
                ))
                .into(),
        );
        if let Some(message) = &self.connection_status.notice {
            rows.push(caption(p, message).foreground(p.warn).into());
        }
        Border::new()
            .is_tab_stop(true)
            .automation_name("Live netstat")
            .element_ref(&env.navigator.panel_focus)
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::Auto, GridLength::Star(1.)])
                    .children((
                        header,
                        StackPanel::new()
                            .grid_row(1)
                            .spacing(10.)
                            .margin(Thickness::new(0., 0., 0., 10.))
                            .children(rows),
                        self.connection_table(env),
                    )),
            )
            .into()
    }
}
