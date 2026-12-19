//! HKCU-only Protocol & Link Dispatcher registration ("which avatar opens this link?").
//!
//! Strictly operates under `HKCU\Software\Classes` only when explicitly requested by the user.
//! Never touches HKLM and never silently hijacks existing browser defaults.

use avk_core::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolRegistrationStatus {
    pub scheme: String,
    pub registered: bool,
    pub command: Option<String>,
}

#[cfg(windows)]
pub fn register_hkcu_dispatcher(scheme: &str, avk_cli_exe: &Path) -> Result<ProtocolRegistrationStatus> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let clean = scheme.trim().trim_end_matches("://").to_lowercase();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '+')
    {
        return Err(AvkError::InvalidArg(format!(
            "invalid protocol scheme: {scheme}"
        )));
    }

    let base_key = format!(r"Software\Classes\{clean}");
    let cmd_key = format!(r"Software\Classes\{clean}\shell\open\command");
    let command_str = format!("\"{}\" dispatch \"%1\"", avk_cli_exe.display());

    unsafe {
        let mut h_base: HKEY = std::ptr::null_mut();
        let base_w: Vec<u16> = OsStr::new(&base_key).encode_wide().chain(Some(0)).collect();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            base_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut h_base,
            std::ptr::null_mut(),
        );
        if rc != 0 {
            return Err(AvkError::Runtime(format!("RegCreateKeyExW failed: {rc}")));
        }
        let desc: Vec<u16> = OsStr::new(&format!("URL:Avalokite {clean} Dispatcher"))
            .encode_wide()
            .chain(Some(0))
            .collect();
        RegSetValueExW(
            h_base,
            std::ptr::null(),
            0,
            REG_SZ,
            desc.as_ptr() as *const u8,
            (desc.len() * 2) as u32,
        );
        let url_proto_name: Vec<u16> = OsStr::new("URL Protocol")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let empty_w: [u16; 1] = [0];
        RegSetValueExW(
            h_base,
            url_proto_name.as_ptr(),
            0,
            REG_SZ,
            empty_w.as_ptr() as *const u8,
            2,
        );
        RegCloseKey(h_base);

        let mut h_cmd: HKEY = std::ptr::null_mut();
        let cmd_k_w: Vec<u16> = OsStr::new(&cmd_key).encode_wide().chain(Some(0)).collect();
        let rc2 = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            cmd_k_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut h_cmd,
            std::ptr::null_mut(),
        );
        if rc2 != 0 {
            return Err(AvkError::Runtime(format!(
                "RegCreateKeyExW command key failed: {rc2}"
            )));
        }
        let cmd_val: Vec<u16> = OsStr::new(&command_str)
            .encode_wide()
            .chain(Some(0))
            .collect();
        RegSetValueExW(
            h_cmd,
            std::ptr::null(),
            0,
            REG_SZ,
            cmd_val.as_ptr() as *const u8,
            (cmd_val.len() * 2) as u32,
        );
        RegCloseKey(h_cmd);
    }

    Ok(ProtocolRegistrationStatus {
        scheme: clean,
        registered: true,
        command: Some(command_str),
    })
}

#[cfg(windows)]
pub fn unregister_hkcu_dispatcher(scheme: &str) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};

    let clean = scheme.trim().trim_end_matches("://").to_lowercase();
    if clean.is_empty() || clean == "http" || clean == "https" {
        return Err(AvkError::SecurityBlocked(
            "refusing to delete core http/https classes tree".into(),
        ));
    }
    let key = format!(r"Software\Classes\{clean}");
    let key_w: Vec<u16> = OsStr::new(&key).encode_wide().chain(Some(0)).collect();
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, key_w.as_ptr());
    }
    Ok(())
}

#[cfg(windows)]
pub fn protocol_handler_status(scheme: &str) -> ProtocolRegistrationStatus {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let clean = scheme.trim().trim_end_matches("://").to_lowercase();
    let cmd_key = format!(r"Software\Classes\{clean}\shell\open\command");
    let key_w: Vec<u16> = OsStr::new(&cmd_key).encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_READ, &mut h) != 0 {
            return ProtocolRegistrationStatus {
                scheme: clean,
                registered: false,
                command: None,
            };
        }
        let mut buf = vec![0u16; 1024];
        let mut cb = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            h,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut cb,
        );
        RegCloseKey(h);
        if rc == 0 && cb >= 2 {
            let n = (cb as usize / 2).min(buf.len());
            let s = String::from_utf16_lossy(&buf[..n])
                .trim_end_matches('\0')
                .to_string();
            return ProtocolRegistrationStatus {
                scheme: clean,
                registered: true,
                command: Some(s),
            };
        }
    }
    ProtocolRegistrationStatus {
        scheme: clean,
        registered: false,
        command: None,
    }
}

#[cfg(not(windows))]
pub fn register_hkcu_dispatcher(scheme: &str, _exe: &Path) -> Result<ProtocolRegistrationStatus> {
    Err(AvkError::Unsupported(format!(
        "HKCU protocol dispatcher not supported on non-Windows ({scheme})"
    )))
}
#[cfg(not(windows))]
pub fn unregister_hkcu_dispatcher(_scheme: &str) -> Result<()> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn protocol_handler_status(scheme: &str) -> ProtocolRegistrationStatus {
    ProtocolRegistrationStatus {
        scheme: scheme.to_string(),
        registered: false,
        command: None,
    }
}

#[cfg(test)]
mod tests {
    use crate::process::is_anticheat_or_protected;

    #[test]
    fn anticheat_guard_and_browser_discovery_work() {
        assert!(is_anticheat_or_protected("EasyAntiCheat.exe"));
        assert!(is_anticheat_or_protected("vgk.sys"));
        assert!(is_anticheat_or_protected("SGuard64.exe"));
        assert!(is_anticheat_or_protected("lsass.exe"));
        assert!(!is_anticheat_or_protected("chrome.exe"));
        assert!(!is_anticheat_or_protected("browser.exe"));

        let discovered = crate::browsers::discover_installed_browsers();
        // On Windows dev machine we expect at least Edge or Chrome
        #[cfg(windows)]
        assert!(!discovered.is_empty(), "expected at least one installed Windows browser");
    }
}
