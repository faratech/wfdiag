//! Pure state machines shared by every shell.
//!
//! Nothing in this module performs I/O, reads the clock, or touches a worker
//! runtime: every environmental input is a parameter. That is what makes the
//! scan transaction, the issue guard, and the startup gate unit-testable on a
//! Linux CI box with no Windows and no GUI.

pub mod actions;
pub mod ai_intent;
pub mod app_groups;
pub mod applications;
pub mod automation;
pub mod cases;
pub mod catalog;
pub mod checklist;
pub mod confirmation;
pub mod connections;
pub mod consent;
pub mod dashboard;
pub mod dropout;
pub mod fix_outcome;
pub mod follow_up;
pub mod health;
pub mod health_view;
pub mod history;
pub mod history_changes;
pub mod invalidation;
pub mod issues;
pub mod navigation;
pub mod performance;
pub mod problem_card;
pub mod process_chart;
pub mod processes;
pub mod providers;
pub mod recording_link;
pub mod scan;
pub mod startup;
pub mod storage;
pub mod subscriptions;
pub mod telemetry;
pub mod tools;
pub mod update;
pub mod vocabulary;
pub mod workflow;

pub mod process_timeline;
