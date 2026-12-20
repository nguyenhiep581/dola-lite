//! Dola Lite for Windows — pure Rust + GPUI.
//!
//! The platform-independent core (`provider`, `settings`, `history`,
//! `selection`) is shared logic ported unchanged from the former Tauri
//! build; `app` owns the GPUI windows (pill / result / settings / history),
//! `tray` the system-tray icon + global hotkeys, and `windows_shell` the
//! raw Win32 window plumbing (non-activating pill, raw-input watcher,
//! clipboard, single-instance guard).

// The Win32/UIA modules were ported from the edition-2021 Tauri build,
// where unsafe operations inside `unsafe fn` needed no inner block.
#![allow(unsafe_op_in_unsafe_fn)]

pub mod app;
pub mod autostart;
pub mod history;
pub mod provider;
pub mod selection;
pub mod settings;
pub mod tray;
pub mod windows_shell;

pub const APP_NAME: &str = "Dola Lite";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Directory holding settings.json / history.json.
///
/// Windows: `%APPDATA%\DolaLite` (same folder the Tauri build used via its
/// app-data dir fallback, so existing settings/history carry over).
/// Other platforms (dev builds): `$XDG_DATA_HOME/DolaLite` or `~/.local/share`.
pub fn app_data_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("DOLA_LITE_DATA_DIR") {
        if !dir.trim().is_empty() {
            return std::path::PathBuf::from(dir);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return std::path::PathBuf::from(appdata).join("DolaLite");
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return std::path::PathBuf::from(xdg).join("DolaLite");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return std::path::PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("DolaLite");
        }
    }
    std::env::temp_dir().join("DolaLite")
}
