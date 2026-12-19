//! `avk-core` — Cross-platform, zero-Win32 core engine for Avalokite (观世音).
//!
//! Models the 7-component Avatar graph, SQLite persistence, 4 official presets,
//! Playwright kernel management & capability matrix, browser takeover recipes,
//! identity JS governance, Fajuan (法卷) component/full packaging, semantic
//! freeze/thaw snapshots, and the shared Pumen (普门) protocol types.

pub mod adblock;
pub mod bookmarks;
pub mod cookies_io;
pub mod deconstruct;
pub mod error;
pub mod extensions;
pub mod history;
pub mod identity_js;
pub mod kernels;
pub mod launch;
pub mod library;
pub mod model;
pub mod pack;
pub mod prefs;
pub mod presets;
pub mod pumen;
pub mod recipes;
pub mod scripts;
pub mod snapshot;
pub mod store;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_NAME_ZH: &str = "观世音";
pub const APP_NAME_EN: &str = "Avalokite";
pub const DEFAULT_SEED_COLOR: &str = "#5A7052";
pub const DEFAULT_PUMEN_PORT: u16 = 17890;

pub use error::{AvkError, Result};
pub use model::*;
pub use store::AvkStore;
