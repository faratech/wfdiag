//! Native checklist editor. The engine owns validation and the executable scope.
#![deny(unsafe_code)]
use super::{
    DiagnosticsScreen, Message, Msg, ShellEnv, WfdiagShell, button, grid, heading, panel, text,
    title, width,
};
use crate::widgets::buttons::{Tone, Toned};
use wfdiag_app::domain::checklist::{Action, CHECKS, MAX_BYTES, Permission};
use windows_reactor::*;

impl DiagnosticsScreen {
    pub(super) fn checklist_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let msg = |action| Message::Diagnostics(Msg::Checklist(action));
        views.push(heading(p, "WindowsForum checklist"));
        views.push(text(p,"Use up to eight built-in checks. A checklist contains only check IDs. Nothing runs when you paste, review or copy it.").into());
        if let Some(problem) = &self.checklist.error {
            views.push(text(p, problem).foreground(p.warn).into());
        }
        if let Some(review) = &self.checklist.review {
            let mut rows = vec![
                title(p, "Review requested checks").into(),
                text(p, review.code())
                    .is_text_selection_enabled(true)
                    .into(),
                button(
                    p,
                    "Copy checklist",
                    vc.message(Message::Diagnostics(Msg::CopyChecklist)),
                ),
            ];
            rows.extend(review.descriptions().iter().map(|s| text(p, s).into()));
            rows.push(text(p,"Runs as a new scan. No elevation, repair, automatic fixes, AI request or upload. Sharing results is a separate decision.").into());
            rows.push(text(p, review.storage_notice()).into());
            if review.has_local() {
                rows.push(
                    Button::new()
                        .tone(p, Tone::Primary)
                        .automation_name("Run local checks only")
                        .content("Run local checks only")
                        .on_click(vc.message(msg(review.run(Permission::LocalOnly))))
                        .into(),
                );
            }
            if let Some(disclosure) = review.network_disclosure() {
                rows.push(text(p, disclosure).foreground(p.warn).into());
                rows.push(button(
                    p,
                    "Run with one connection test",
                    vc.message(msg(review.run(Permission::IncludeOneConnectionTest))),
                ));
            }
            rows.push(button(p, "Edit checklist", vc.message(msg(Action::Back))));
            views.push(panel(p, rows));
            return;
        }
        let input = vc.callback(|raw: std::rc::Rc<str>| {
            Message::Diagnostics(Msg::Checklist(Action::Edit(
                raw.chars().take(MAX_BYTES + 1).collect(),
            )))
        });
        views.push(panel(
            p,
            vec![
                title(p, "Paste a checklist or choose checks below").into(),
                TextBox::new()
                    .min_height(48.0)
                    .max_height(112.0)
                    .accepts_return(true)
                    .text_wrapping(TextWrapping::Wrap)
                    .automation_name("Checklist text")
                    .text(self.checklist.draft())
                    .placeholder_text("WFDIAG/1 os_info,performance")
                    .on_text_changed(input)
                    .into(),
                button(p, "Review checklist", vc.message(msg(Action::Review))),
                button(p, "Clear checklist", vc.message(msg(Action::Clear))),
            ],
        ));
        let selected = self.checklist.checked();
        let boxes = CHECKS
            .iter()
            .map(|&(id, label)| {
                CheckBox::new()
                    .content(text(p, label))
                    .is_checked(selected.contains(&id))
                    .automation_name(format!("Checklist · {label}"))
                    .on_click(vc.message(msg(Action::Toggle(id.into()))))
                    .into()
            })
            .collect();
        views.push(grid(
            boxes,
            if width(env) >= 850.0 {
                3
            } else if width(env) >= 520.0 {
                2
            } else {
                1
            },
        ));
        views.push(button(
            p,
            "Review selected checks",
            vc.message(msg(Action::Review)),
        ));
    }
}
