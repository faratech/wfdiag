//! View state and typed gestures of the native process manager.
#![deny(unsafe_code)]
use crate::app::{WfdiagShell, message::Message};
use std::{cell::Cell, rc::Rc, sync::Arc};
pub(super) use wfdiag_app::domain::processes::core::Key as Subject;
use wfdiag_app::domain::{
    process_timeline::{History, Rankings},
    processes::{
        Workspace,
        core::{
            self, Column, Edit, Key, Mode, Operation, Preferences, PrivateField, Query, Scale,
            Scope, Selection, Speed, State, Viewport,
        },
    },
};
use windows_reactor::{Button, Callback, ElementRef, ScrollView, View, ViewContext};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    Close,
    Elevate,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Panel {
    Columns,
    Manage(Scope),
    Receipt,
    Exit(Exit),
    Admin,
}
#[derive(Clone)]
pub(crate) enum Ui {
    Refresh,
    Switch(Mode),
    Speed(Speed),
    Filter(String),
    Regex,
    Owner(Option<String>),
    Tools(core::Tools),
    Reveal(Option<core::Tools>),
    ClearFilters,
    State(Option<State>),
    Sort(Column),
    Select(Option<Key>),
    Toggle(Key),
    Follow,
    Step(bool),
    Branch(Key, bool),
    AllBranches(bool),
    Tags(bool),
    ClearTags,
    Viewport(Viewport),
    ShowColumns,
    Column(Column, Edit),
    ResetColumns,
    PickSignal(Column),
    Pin(Key, i64, Option<i64>),
    ShowManage(Scope),
    RowMenu(Key, String),
    Configure(Operation),
    Submit,
    Approve(String, wfdiag_app::domain::processes::Stage),
    Cancel,
    Hide(u64),
    Receipt,
    ClearReceipt,
    Admin,
    AdminChoice,
    ResumeExit(Vec<Key>),
    LeaveSuspended(Vec<Key>),
    Private(Key, PrivateField),
    Conceal,
    ShowField(std::sync::Weak<core::Disclosure>, Option<usize>),
    ShowLocation(Key),
    ToggleOverview,
    Leaders(Column),
    Noop,
}
pub(super) fn msg(action: Ui) -> Message {
    Message::Processes(action)
}
pub(super) fn click(vc: &mut ViewContext<WfdiagShell>, action: Ui) -> Callback<()> {
    vc.message(msg(action))
}
pub(super) fn button(
    p: crate::widgets::palette_colors::Palette,
    vc: &mut ViewContext<WfdiagShell>,
    label: &str,
    action: Ui,
) -> View {
    use crate::widgets::buttons::{Tone, Toned};
    windows_reactor::Button::new()
        .tone(p, Tone::Secondary)
        .automation_name(label)
        .content(label.to_owned())
        .on_click(click(vc, action))
        .into()
}

/// A live refresh never moves keyboard focus. Closing the inspector
/// restores the button for that lifetime, never the next row at its index.
pub(super) struct RowFocus {
    pub revision: u64,
    pub origin: Option<Key>,
    pub row: ElementRef<Button>,
    pub close: ElementRef<Button>,
}
pub(crate) struct Desk {
    pub(super) focus: RowFocus,
    pub(crate) workspace: Workspace,
    pub(super) settings: Preferences,
    pub(super) query: Query,
    pub(super) selection: Selection,
    pub(super) signal: Column,
    pub(super) ranks: Rankings,
    pub(super) leader: Column,
    pub(super) trace: History,
    pub(super) scale: Scale,
    pub(super) menu: Option<Panel>,
    pub(super) modal: u64,
    pub(super) configured: Option<Operation>,
    pub(super) local: Option<Arc<core::Disclosure>>,
    pub(super) field: Option<usize>,
    pub(super) scroll: ElementRef<ScrollView>,
    pub(super) header: ElementRef<ScrollView>,
    pub(super) viewport: Rc<Cell<Viewport>>,
    pub(super) offset: Rc<Cell<f64>>,
    pub(super) row_height: Rc<Cell<f64>>,
    pub(super) revision: u64,
    pub(super) overview: bool,
    pub(crate) tools: Option<core::Tools>,
    pub(super) issue_sort: Option<Column>,
    pub(super) error: Option<String>,
    pub(crate) pending_exit: Option<Exit>,
    pub(crate) exit_accepted: bool,
    pub(super) initialized: bool,
    pub(super) jump: Option<Key>,
}
impl Default for Desk {
    fn default() -> Self {
        Self {
            focus: RowFocus {
                revision: 0,
                origin: None,
                row: ElementRef::new(),
                close: ElementRef::new(),
            },
            workspace: Workspace::default(),
            settings: Preferences::default(),
            query: Query::default(),
            selection: Selection::default(),
            signal: Column::Cpu,
            leader: Column::Cpu,
            ranks: Rankings::default(),
            trace: History::default(),
            scale: Scale::default(),
            menu: None,
            modal: 0,
            configured: None,
            local: None,
            field: None,
            scroll: ElementRef::new(),
            header: ElementRef::new(),
            viewport: Rc::new(Cell::new(Viewport {
                first: 0,
                count: 40,
            })),
            offset: Rc::new(Cell::new(0.)),
            row_height: Rc::new(Cell::new(36.)),
            revision: 0,
            // The overview tab already shows the resource graphs.
            overview: false,
            tools: None,
            issue_sort: None,
            error: None,
            pending_exit: None,
            exit_accepted: false,
            initialized: false,
            jump: None,
        }
    }
}
pub(crate) use Desk as ProcessesScreen;
pub(crate) use Ui as ProcessesMsg;
