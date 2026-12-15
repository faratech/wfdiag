//! Controls and the local recording summary on Live Monitor.
#![deny(unsafe_code)]

use super::state::{MonitorMsg, MonitorScreen};
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv};
use crate::widgets::{
    buttons::{Tone, Toned},
    chrome::{flow_rows, section_label},
    typography::{BODY, CAPTION, CARD_RADIUS},
};
use wfdiag_app::domain::performance::MAX_MARKS;
use windows_reactor::*;

impl MonitorScreen {
    pub(super) fn recording_panel(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        use wfdiag_app::domain::performance::MinimizedRecording;
        let p = env.palette;
        let state = &self.performance;
        let row = |s: String| {
            TextBlock::new()
                .text(s)
                .font_size(BODY)
                .text_wrapping(TextWrapping::Wrap)
                .foreground(p.secondary)
        };
        let mut lines: Vec<View> = vec![section_label(p, "Performance recording").into()];
        let select_mark = vc.callback(|index| Message::Monitor(MonitorMsg::SelectMark(index)));
        let mut buttons = vec![];
        let mut action = |label: &'static str, cmd: MonitorMsg, tone: Tone, enabled: bool| {
            let target = enabled
                && matches!(cmd, MonitorMsg::Record | MonitorMsg::Mark)
                && self.visit.as_ref().is_some_and(|link| {
                    link.recorder() == wfdiag_app::domain::recording_link::Recorder::Performance
                });
            let view = Button::new()
                .tone(p, tone)
                .automation_name(label)
                .content(label)
                .is_enabled(enabled && !env.deterministic_visual)
                .on_click(vc.message(Message::Monitor(cmd)));
            let view = if target {
                view.element_ref(&self.recorder_focus)
            } else {
                view
            };
            buttons.push((view.into(), label.len() as f64 * 8.0 + 42.0));
        };
        if state.recording {
            lines.push(row(format!("{} · {} samples · {} marks. Mark the moment the PC feels slow. Recording ends after two minutes.",if self.paused{"Sampling paused"}else{"Recording"},state.samples,state.marks)).foreground(p.accent).into());
            lines.push(row(if state.minimized==MinimizedRecording::Allowed {
                "Recording can continue while minimized. Use the tray icon to mark, stop or discard. Hiding the window or locking the PC pauses sampling."
            } else {
                "Keep this window visible while reproducing the problem. Minimizing pauses this recording."
            }.into()).into());
            action(
                "Mark slowdown",
                MonitorMsg::Mark,
                Tone::Primary,
                !self.paused && state.marks < MAX_MARKS,
            );
            action("Finish recording", MonitorMsg::Stop, Tone::Secondary, true);
            action("Discard", MonitorMsg::Discard, Tone::Ghost, true);
        } else if let Some(report) = &state.report {
            lines.push(
                row(report.summary.clone())
                    .is_text_selection_enabled(true)
                    .into(),
            );
            if let Some(detail) = report.mark_detail(self.mark_index) {
                lines.push(section_label(p, "Around the slowdown").into());
                let marks = report
                    .marks
                    .iter()
                    .enumerate()
                    .map(|(i, mark)| format!("Mark {} · {} UTC", i + 1, mark.format("%H:%M:%S")))
                    .collect::<Vec<_>>();
                lines.push(
                    ComboBox::new()
                        .items_source(marks)
                        .selected_index(Some(self.mark_index))
                        .automation_name("Review slowdown mark")
                        .on_selection_changed(select_mark)
                        .into(),
                );
                if let Some(at) = report.marks.get(self.mark_index) {
                    use crate::screens::diagnostics::state::DiagnosticsMsg;
                    use wfdiag_native_issues::guidance::IncidentAction;
                    lines.push(
                        Button::new()
                            .tone(p, Tone::Secondary)
                            .content("Show this mark on the timeline")
                            .automation_name("Show this mark on the timeline")
                            .on_click(vc.message(Message::Diagnostics(DiagnosticsMsg::Incident(
                                IncidentAction::Around(*at),
                            ))))
                            .into(),
                    );
                }
                lines.push(row(detail).is_text_selection_enabled(true).into());
            } else {
                for nearby in &report.nearby {
                    lines.push(
                        row(format!(
                            "{} UTC · {} · {}",
                            nearby.at.format("%H:%M:%S"),
                            nearby.title,
                            nearby.detail
                        ))
                        .into(),
                    );
                }
            }
            if state.checking_events {
                lines.push(row("Checking nearby Windows events…".into()).into());
            } else if state.samples == 0 {
                lines.push(row("No recording was attached to the session.".into()).into());
            } else if state.attached {
                lines.push(
                    row("Summary linked to the current troubleshooting session.".into()).into(),
                );
            } else if env.scan.overview.is_some() {
                action(
                    "Attach to session",
                    MonitorMsg::Attach,
                    Tone::Secondary,
                    true,
                );
            } else {
                lines.push(row("This summary is in memory. Run a scan and return here to attach it to a session.".into()).into());
            }
            action(
                "Record again",
                MonitorMsg::Record,
                Tone::Secondary,
                !self.user_paused && !state.checking_events,
            );
            action("Discard recording", MonitorMsg::Discard, Tone::Ghost, true);
        } else {
            lines.push(row("Record for up to two minutes while you reproduce a slowdown. The local summary can include process names and nearby events.".into()).into());
            action(
                "Record a slowdown",
                MonitorMsg::Record,
                Tone::Secondary,
                !self.user_paused,
            );
        }
        if !state.recording {
            if state.minimized == MinimizedRecording::Available {
                lines.push(row("The regular recording pauses when minimized. To capture another app full screen, start a separate recording below. A red tray icon means recording, amber means paused.".into()).font_size(CAPTION).into());
                action(
                    "Record while minimized",
                    MonitorMsg::RecordMinimized,
                    Tone::Secondary,
                    !self.user_paused && !state.checking_events,
                );
            } else {
                lines.push(row("Keep this window visible. Recording while minimized needs Windows tray controls and session notifications.".into()).font_size(CAPTION).into());
            }
        }
        let alerts = env.settings.proactive_monitoring;
        action(
            if alerts {
                "Turn off pressure alerts"
            } else {
                "Enable pressure alerts"
            },
            MonitorMsg::PressureAlerts(!alerts),
            Tone::Secondary,
            true,
        );
        let width = env.window_size.width - if env.pane_expanded { 320.0 } else { 160.0 };
        lines.push(flow_rows(
            buttons,
            width.max(250.0),
            8.0,
            HorizontalAlignment::Left,
        ));
        if let Some(warning) = &state.pressure {
            lines.push(row(warning.clone()).foreground(p.warn).into());
        }
        let mut footer=if alerts{"Alerts on · System sampling continues on other pages while visible. No automatic changes."}else{"Alerts off · Turn on to watch for sustained resource pressure while the app is visible."}.to_owned();
        if let Some(s) = &self.stats
            && !self.paused
        {
            if let Some(busy) = s.disk_busy_percent {
                footer.push_str(&format!("  Disk busy {busy:.0}%."));
            }
            if let Some(latency) = s.disk_latency_ms {
                footer.push_str(&format!("  {latency:.1} ms/transfer."));
            }
        }
        lines.push(row(footer).font_size(CAPTION).into());
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
            .padding(Thickness::uniform(12.0))
            .corner_radius(CARD_RADIUS)
            .background(p.card)
            .border_brush(p.border)
            .border_thickness(1.0)
            .content(StackPanel::new().spacing(8.0).children(lines))
            .into()
    }
}
