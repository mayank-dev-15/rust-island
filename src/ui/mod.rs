//! Native Win32 tray icon, dark-mode settings window, config hot-reload watcher,
//! and HKCU auto-start registry helper (owned by `ui-config`).

pub mod helpers;
pub mod settings;
pub mod startup;
pub mod tray;
pub mod watcher;

pub use settings::SettingsWindow;
pub use tray::{TrayAction, TrayController, menu_id_to_action, open_config_file};
pub use watcher::ConfigWatcher;

/// Windows Run registry key toggle (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
pub mod autostart {
    pub use crate::ui::startup::{
        RUN_SUBKEY, VALUE_NAME, extract_command_exe, format_run_command, is_command_for_exe,
        is_enabled, read_command, resolve_current_exe, set_enabled, set_enabled_for_exe,
    };
}
