//! Process data only. No Windows handles, UI objects, or authority to act.
//! Portions adapted from htop-win v0.3.0 (MIT), see LICENSE-htop-win.
#![deny(unsafe_code)]

mod actions;
mod details;
mod filter;
mod inventory;
mod layout;
mod projection;

pub use actions::*;
pub use details::*;
pub use inventory::*;
pub use layout::*;
pub use projection::*;
pub mod windows_records;

mod source;
pub use source::*;

mod image;
pub use image::native_volume_path;

mod watch;
pub use watch::Watch;

mod display;
pub use display::{Scale, Viewport, bytes, share};

/// Attribution distributed with both the source and the native application.
pub const HTOP_NOTICE: &str = include_str!("../LICENSE-htop-win");
