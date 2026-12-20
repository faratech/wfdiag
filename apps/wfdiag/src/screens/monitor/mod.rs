//! The Monitor page.

mod connections;
mod dropout;
mod recording;
pub(crate) mod state;
pub(crate) mod update;
pub(crate) mod view;

/// The tab bar shared by the three Performance views.
pub(crate) fn performance_tabs(
    env: &crate::app::screen::ShellEnv<'_>,
    vc: &mut windows_reactor::ViewContext<crate::app::WfdiagShell>,
    current: wfdiag_app::domain::navigation::PerformanceTab,
) -> windows_reactor::View {
    use crate::app::{message::Message, shell_msg::ShellMsg};
    use crate::widgets::tabs::{TabItem, tab_bar};
    use wfdiag_app::domain::navigation::PerformanceTab;
    let tabs = PerformanceTab::ALL
        .into_iter()
        .map(|tab| TabItem {
            label: tab.label(),
            selected: tab == current,
            on_click: vc.message(Message::Shell(ShellMsg::Performance(tab))),
            // Back from Network connections returns focus to its tab.
            button: if tab == PerformanceTab::Network {
                env.navigator
                    .button(crate::app::navigation::Anchor::Connections)
            } else {
                windows_reactor::Button::new()
            },
        })
        .collect();
    tab_bar(env.palette, tabs)
}
