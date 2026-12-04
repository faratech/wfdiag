//! Type ramp, corner radii, spacing and shared font tokens ("Graphite").
//!
//! Whole-pixel sizes only: the previous ramp's 13.5 / 12.5 / 11.5 px values
//! rendered soft at 100 % scale and drifted between screens.

#![deny(unsafe_code)]

/// Uppercase section label (11 px, semibold, muted).
pub(crate) const LABEL: f64 = 11.0;
/// Captions, metadata and table cells (12 px).
pub(crate) const CAPTION: f64 = 12.0;
/// Primary body text and controls (13 px).
pub(crate) const BODY: f64 = 13.0;
/// Section and card titles; chat prose (14 px).
pub(crate) const SECTION: f64 = 14.0;
/// Page title (16 px) — the page header is a compact toolbar row, not a hero.
pub(crate) const TITLE: f64 = 16.0;
/// Empty-state heading (22 px).
pub(crate) const DISPLAY: f64 = 22.0;
/// Metric value (26 px, tabular).
pub(crate) const KPI_VALUE: f64 = 26.0;

/// Badges and status pills.
pub(crate) const BADGE_RADIUS: f64 = 5.0;
/// List rows and nav items.
pub(crate) const ROW_RADIUS: f64 = 6.0;
/// Buttons, inputs, segmented controls.
pub(crate) const CONTROL_RADIUS: f64 = 7.0;
/// Cards and banners.
pub(crate) const CARD_RADIUS: f64 = 8.0;
/// The content panel.
pub(crate) const PANEL_RADIUS: f64 = 10.0;
/// Dialogs and the command palette.
pub(crate) const DIALOG_RADIUS: f64 = 12.0;

/// Standard control height (buttons, filter fields).
pub(crate) const CONTROL_HEIGHT: f64 = 30.0;
/// Horizontal page gutter inside the content panel.
pub(crate) const PAGE_GUTTER: f64 = 20.0;

/// Monospace font family for data: values, JSON, logs, diffs, PIDs.
pub(crate) const MONOSPACE_FONT: &str = "Cascadia Mono, Consolas";

/// Line height of Markdown prose (assistant replies, reports, analyses), px.
/// Plain paragraphs set it directly; formatted ones get it from the implicit
/// `RichTextBlock` style the platform layer installs.
pub(crate) const PROSE_LINE_HEIGHT: u32 = 22;
