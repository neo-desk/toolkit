//! Neo Flow's runtime: flows of apps' commands and events, programs and
//! combinators, written as templates and run in the background, every run
//! logged so that it can be looked at and resumed. See the Neo Flow design
//! doc; this is its phase 1.

pub mod agent;
pub mod apps;
pub mod daemon;
pub mod draft;
pub mod engine;
pub mod grants;
pub mod graph;
pub mod log;
pub mod nodes;
pub mod palette;
pub mod peer;
pub mod secrets;
pub mod value;

use std::path::PathBuf;

/// Where Neo keeps data that is not settings: `$NEO_DATA_DIR`, else
/// `%LOCALAPPDATA%\Neo` on Windows, `~/Library/Application Support/Neo` on
/// macOS, `$XDG_DATA_HOME/neo` or `~/.local/share/neo` elsewhere.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("NEO_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let home = neo_desktop::fs::home_dir();
    if cfg!(windows)
        && let Some(d) = std::env::var_os("LOCALAPPDATA")
    {
        return PathBuf::from(d).join("Neo");
    }
    if cfg!(target_os = "macos") {
        return home.join("Library/Application Support/Neo");
    }
    match std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d).join("neo"),
        None => home.join(".local/share/neo"),
    }
}

/// Where flow templates are: `<config>/flows`.
pub fn flows_dir() -> PathBuf {
    neo_desktop::config_dir().join("flows")
}
