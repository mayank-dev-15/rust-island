//! Windows Run registry helper (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
//!
//! Uses only per-user HKCU keys (never requires elevation / admin privileges),
//! cleanly quotes the current executable path, and handles errors safely.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

use crate::ui::helpers::{from_wide, to_wide};

pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "RustIsland";

/// Formats a Windows Run registry command string cleanly with quotes.
pub fn format_run_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let trimmed = raw.trim().trim_matches('"');
    // Paths on Windows cannot contain literal double quotes, but strip any defensively.
    let sanitized: String = trimmed.chars().filter(|&c| c != '"').collect();
    format!("\"{sanitized}\"")
}

/// Extracts the executable path portion from a Run registry command value.
pub fn extract_command_exe(command: &str) -> &str {
    let s = command.trim();
    if let Some(rest) = s.strip_prefix('"') {
        match rest.find('"') {
            Some(end) => &rest[..end],
            None => rest,
        }
    } else {
        s.split_whitespace().next().unwrap_or("")
    }
}

/// Checks (case-insensitively, ignoring surrounding quotes) whether a Run command
/// points at `exe_path`.
pub fn is_command_for_exe(command: &str, exe_path: &Path) -> bool {
    let cmd_exe = extract_command_exe(command).replace('/', "\\");
    let target = exe_path
        .to_string_lossy()
        .trim()
        .trim_matches('"')
        .replace('/', "\\");
    !cmd_exe.is_empty() && cmd_exe.eq_ignore_ascii_case(&target)
}

/// Resolves the canonical path to the currently running executable.
pub fn resolve_current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("failed to resolve current exe path: {e}"))
}

/// Reads the current `RustIsland` command string from `HKCU\...\Run`, if present.
pub fn read_command() -> Option<String> {
    let subkey = to_wide(RUN_SUBKEY);
    let value_name = to_wide(VALUE_NAME);
    let mut hkey = HKEY::default();

    // SAFETY: Standard HKCU registry read with bounded buffer and handle cleanup.
    unsafe {
        let open_status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if open_status.is_err() {
            return None;
        }

        let mut value_type = 0u32;
        let mut byte_len = 0u32;
        let query_len = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(std::ptr::addr_of_mut!(value_type) as *mut _),
            None,
            Some(&mut byte_len),
        );
        if query_len.is_err() || byte_len == 0 || byte_len > 16 * 1024 {
            let _ = RegCloseKey(hkey);
            return None;
        }

        let mut buf = vec![0u16; (byte_len as usize + 1) / 2];
        let mut actual_bytes = (buf.len() * 2) as u32;
        let query_val = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(std::ptr::addr_of_mut!(value_type) as *mut _),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut actual_bytes),
        );
        let _ = RegCloseKey(hkey);

        if query_val.is_err() || value_type != REG_SZ.0 {
            return None;
        }
        Some(from_wide(&buf))
    }
}

/// Returns `true` if `RustIsland` is registered under `HKCU\...\Run`.
/// Matches presence of a valid non-empty entry pointing to the current exe
/// (or returns `false` cleanly if unreadable/absent).
pub fn is_enabled() -> bool {
    let Some(cmd) = read_command() else {
        return false;
    };
    match resolve_current_exe() {
        Ok(exe) => is_command_for_exe(&cmd, &exe),
        Err(_) => !cmd.trim().is_empty(),
    }
}

/// Adds or removes the `RustIsland` Run entry in `HKCU\...\Run`.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let exe = resolve_current_exe()?;
    set_enabled_for_exe(enabled, &exe)
}

/// Adds or removes the `RustIsland` Run entry pointing to `exe_path`.
pub fn set_enabled_for_exe(enabled: bool, exe_path: &Path) -> Result<(), String> {
    let subkey = to_wide(RUN_SUBKEY);
    let value_name = to_wide(VALUE_NAME);
    let mut hkey = HKEY::default();

    // SAFETY: Standard HKCU registry write/delete with guaranteed RegCloseKey.
    unsafe {
        if enabled {
            let status = RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), &mut hkey);
            if status.is_err() {
                return Err(format!("RegCreateKeyW failed: {:?}", status));
            }

            let command = format_run_command(exe_path);
            let wide_cmd = to_wide(&command);
            let bytes = std::slice::from_raw_parts(
                wide_cmd.as_ptr() as *const u8,
                wide_cmd.len() * std::mem::size_of::<u16>(),
            );
            let set_status = RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                Some(0),
                REG_SZ,
                Some(bytes),
            );
            let _ = RegCloseKey(hkey);
            if set_status.is_err() {
                return Err(format!("RegSetValueExW failed: {:?}", set_status));
            }
            Ok(())
        } else {
            let status = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_SET_VALUE,
                &mut hkey,
            );
            if status.is_err() {
                if status == ERROR_FILE_NOT_FOUND {
                    return Ok(());
                }
                return Err(format!("RegOpenKeyExW failed: {:?}", status));
            }
            let del_status = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
            let _ = RegCloseKey(hkey);
            if del_status.is_ok() || del_status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!("RegDeleteValueW failed: {:?}", del_status))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_with_spaces_cleanly() {
        let p = Path::new(r"C:\Program Files\Rust Island\rust-island.exe");
        assert_eq!(
            format_run_command(p),
            r#""C:\Program Files\Rust Island\rust-island.exe""#
        );
    }

    #[test]
    fn strips_embedded_or_duplicate_quotes() {
        let p = Path::new(r#""C:\Apps\rust-island.exe""#);
        assert_eq!(format_run_command(p), r#""C:\Apps\rust-island.exe""#);
    }

    #[test]
    fn extracts_and_matches_command_exe_case_insensitively() {
        let exe = Path::new(r"C:\Program Files\Rust Island\rust-island.exe");
        assert_eq!(
            extract_command_exe(r#""C:\Program Files\Rust Island\rust-island.exe" --hidden"#),
            r"C:\Program Files\Rust Island\rust-island.exe"
        );
        assert!(is_command_for_exe(
            r#""c:\program files\rust island\RUST-ISLAND.EXE""#,
            exe
        ));
        assert!(is_command_for_exe(
            r#""C:\Program Files\Rust Island\rust-island.exe" --minimized"#,
            exe
        ));
        assert!(!is_command_for_exe(
            r#""C:\Other\rust-island.exe""#,
            exe
        ));
        assert_eq!(
            extract_command_exe(r"C:\Tools\app.exe --flag"),
            r"C:\Tools\app.exe"
        );
        assert!(!is_command_for_exe("", exe));
    }
}
