//! `avk-win` — Windows 10+ privileged & native platform layer for Avalokite.
//!
//! All Win32 APIs live strictly in this crate so `avk-core`, `avk-cdp`, `avk-proxy`,
//! and `avk-mcp` remain 100% cross-platform.

use avk_core::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

pub mod browsers;
pub mod job;
pub mod process;
pub mod protocol;
pub mod recycle;
pub mod window;

pub use browsers::{
    discover_browser_profiles, discover_installed_browsers, read_chromium_manifest_version,
    DiscoveredBrowserProfile,
};
pub use job::{spawn_managed_browser, ManagedBrowserProcess};
pub use process::{
    collect_tree_metrics, enumerate_process_tree, extract_process_strings, inspect_memory_regions,
    inspect_process_modules, is_anticheat_or_protected, read_process_memory_preview,
    resume_process_tree, search_process_memory, suspend_process_tree, MemoryPreview,
    MemoryRegionInfo, MemorySearchMatch, MemoryStringMatch, ModuleInfo, ProcessMetricNode,
    ProcessNode, ProcessTreeMetrics,
};
pub use protocol::{
    protocol_handler_status, register_hkcu_dispatcher, unregister_hkcu_dispatcher,
    ProtocolRegistrationStatus,
};
pub use recycle::send_to_recycle_bin;
pub use window::{
    apply_agent_offscreen_window, arrange_windows, get_window_capture_protection,
    is_dwm_composition_enabled, list_tree_windows, set_self_capture_protection,
    CaptureProtectionMode, CaptureProtectionStatus, WindowArrangeMode, WindowInfo,
};

/// Structured offline-only Windows environment diagnostics snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowsDoctorInfo {
    pub platform: String,
    pub os_version: String,
    pub os_build: u32,
    pub supports_exclude_from_capture: bool,
    pub dwm_enabled: bool,
    pub webview2_installed: bool,
    pub webview2_version: Option<String>,
    pub recycle_bin_api_ready: bool,
}

fn is_transient_rename_error(err: &std::io::Error) -> bool {
    if matches!(
        err.kind(),
        std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
    ) {
        return true;
    }
    // Windows ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33)
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

/// Atomically rename a directory with retry/backoff to mitigate transient Windows Defender,
/// Search Indexer, or Explorer `PermissionDenied` handle locks when moving extracted kernel
/// or snapshot directories.
///
/// Non-transient errors (such as missing source `NotFound`) fail immediately without retrying.
pub fn rename_dir_with_retry(
    src: &Path,
    dst: &Path,
    max_attempts: u32,
    delay_ms: u64,
) -> Result<()> {
    let attempts = max_attempts.max(1);
    for attempt in 1..=attempts {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < attempts && is_transient_rename_error(&err) => {
                tracing::debug!(
                    "rename_dir_with_retry transient error on attempt {attempt}/{attempts} ({} -> {}): {err}; retrying in {delay_ms}ms",
                    src.display(),
                    dst.display()
                );
                if delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
            }
            Err(err) => return Err(AvkError::Io(err)),
        }
    }
    unreachable!("attempts is always >= 1")
}

#[cfg(windows)]
fn query_windows_os_version() -> (String, u32) {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;

    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    let mut major = 0u32;
    let mut minor = 0u32;
    let mut build = 0u32;

    let ntdll_w: Vec<u16> = "ntdll.dll".encode_utf16().chain(Some(0)).collect();
    unsafe {
        let h_ntdll = GetModuleHandleW(ntdll_w.as_ptr());
        if !h_ntdll.is_null() {
            if let Some(proc_addr) = GetProcAddress(h_ntdll, b"RtlGetVersion\0".as_ptr()) {
                let rtl_get_version: RtlGetVersionFn = std::mem::transmute(proc_addr);
                let mut info = RtlOsVersionInfoW {
                    dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
                    dw_major_version: 0,
                    dw_minor_version: 0,
                    dw_build_number: 0,
                    dw_platform_id: 0,
                    sz_csd_version: [0; 128],
                };
                if rtl_get_version(&mut info) == 0 {
                    major = info.dw_major_version;
                    minor = info.dw_minor_version;
                    build = info.dw_build_number;
                }
            }
        }
    }

    const NT_CURVER: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    if build == 0 {
        if let Some(raw_build) =
            browsers::read_reg_string_value(HKEY_LOCAL_MACHINE, NT_CURVER, Some("CurrentBuildNumber"))
        {
            if let Ok(parsed) = raw_build.trim().parse::<u32>() {
                build = parsed;
            }
        }
    }

    let display_ver = browsers::read_reg_string_value(HKEY_LOCAL_MACHINE, NT_CURVER, Some("DisplayVersion"))
        .or_else(|| browsers::read_reg_string_value(HKEY_LOCAL_MACHINE, NT_CURVER, Some("ReleaseId")));

    let family = if build >= 22000 {
        "Windows 11"
    } else if major == 10 || build >= 10240 {
        "Windows 10"
    } else if major > 0 {
        "Windows"
    } else {
        "Windows (unknown)"
    };

    let version_str = match (major, build, display_ver) {
        (m, b, Some(dv)) if m > 0 && b > 0 => format!("{family} {dv} ({m}.{minor}.{b})"),
        (m, b, None) if m > 0 && b > 0 => format!("{family} ({m}.{minor}.{b})"),
        (_, b, Some(dv)) if b > 0 => format!("{family} {dv} (build {b})"),
        (_, b, None) if b > 0 => format!("{family} (build {b})"),
        _ => family.to_string(),
    };

    (version_str, build)
}

#[cfg(windows)]
fn query_webview2_runtime_version() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    const WEBVIEW2_CLIENT_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    let candidates: &[(HKEY, String)] = &[
        (
            HKEY_LOCAL_MACHINE,
            format!(r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
        ),
        (
            HKEY_LOCAL_MACHINE,
            format!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
        ),
        (
            HKEY_CURRENT_USER,
            format!(r"Software\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
        ),
    ];

    for (hive, subkey) in candidates {
        if let Some(pv) = browsers::read_reg_string_value(*hive, subkey, Some("pv")) {
            let trimmed = pv.trim();
            if !trimmed.is_empty() && trimmed != "0.0.0.0" {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(windows)]
fn check_recycle_bin_api_ready() -> bool {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    let dll_w: Vec<u16> = "shell32.dll".encode_utf16().chain(Some(0)).collect();
    unsafe {
        let module = LoadLibraryW(dll_w.as_ptr());
        if module.is_null() {
            return false;
        }
        let ready = GetProcAddress(module, b"SHFileOperationW\0".as_ptr()).is_some();
        FreeLibrary(module);
        ready
    }
}

/// Collect structured offline-only Windows platform facts (ZERO outbound network calls).
#[cfg(windows)]
pub fn collect_windows_doctor_info() -> WindowsDoctorInfo {
    let (os_version, os_build) = query_windows_os_version();
    let dwm_enabled = is_dwm_composition_enabled();
    let webview2_version = query_webview2_runtime_version();
    let webview2_installed = webview2_version.is_some();
    let recycle_bin_api_ready = check_recycle_bin_api_ready();

    WindowsDoctorInfo {
        platform: "windows".into(),
        os_version,
        os_build,
        supports_exclude_from_capture: os_build >= 19041,
        dwm_enabled,
        webview2_installed,
        webview2_version,
        recycle_bin_api_ready,
    }
}

/// Collect structured offline-only platform facts on non-Windows hosts.
#[cfg(not(windows))]
pub fn collect_windows_doctor_info() -> WindowsDoctorInfo {
    WindowsDoctorInfo {
        platform: std::env::consts::OS.into(),
        os_version: format!("non-windows ({})", std::env::consts::OS),
        os_build: 0,
        supports_exclude_from_capture: false,
        dwm_enabled: false,
        webview2_installed: false,
        webview2_version: None,
        recycle_bin_api_ready: false,
    }
}

/// Collect offline-only Windows diagnostic checks as `(id, status, summary, detail)` tuples.
///
/// Status values are `"ok"`, `"warn"`, or `"info"`. Performs ZERO outbound network calls.
pub fn collect_windows_doctor_checks() -> Vec<(String, String, String, Option<String>)> {
    let info = collect_windows_doctor_info();

    if info.platform != "windows" {
        return vec![(
            "win.platform".into(),
            "info".into(),
            format!("Non-Windows host ({})", info.platform),
            Some("Win32 native diagnostics only apply on Windows 10/11.".into()),
        )];
    }

    let os_status = if info.os_build >= 19041 {
        "ok"
    } else {
        "warn"
    };
    let os_detail = if info.supports_exclude_from_capture {
        "Build >= 19041: full JobObject and WDA_EXCLUDEFROMCAPTURE (0x11) support.".into()
    } else {
        "Build < 19041 (pre-2004): WDA_EXCLUDEFROMCAPTURE degrades to WDA_MONITOR (0x01).".into()
    };

    let (dwm_status, dwm_summary, dwm_detail) = if info.dwm_enabled {
        (
            "ok",
            "DWM desktop composition enabled".to_string(),
            Some("Required for Win32 capture protection and Windows 11 rounded corners.".into()),
        )
    } else {
        (
            "warn",
            "DWM desktop composition disabled or unavailable".to_string(),
            Some("Capture protection (SetWindowDisplayAffinity) may not function without DWM.".into()),
        )
    };

    let (wv2_status, wv2_summary, wv2_detail) = match &info.webview2_version {
        Some(ver) => (
            "ok",
            format!("WebView2 Runtime installed ({ver})"),
            Some("Detected offline via HKLM/HKCU EdgeUpdate Clients registry key.".into()),
        ),
        None => (
            "warn",
            "WebView2 Runtime not detected in registry".to_string(),
            Some("Checked HKLM/HKCU EdgeUpdate Clients {F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}.".into()),
        ),
    };

    let (rb_status, rb_summary, rb_detail) = if info.recycle_bin_api_ready {
        (
            "ok",
            "Recycle Bin API ready (SHFileOperationW)".to_string(),
            Some("Soft-delete via FOF_ALLOWUNDO is available in shell32.dll.".into()),
        )
    } else {
        (
            "warn",
            "Recycle Bin API unavailable".to_string(),
            Some("Could not resolve shell32.dll!SHFileOperationW.".into()),
        )
    };

    vec![
        (
            "win.os_build".into(),
            os_status.into(),
            info.os_version,
            Some(os_detail),
        ),
        ("win.dwm".into(), dwm_status.into(), dwm_summary, dwm_detail),
        (
            "win.webview2".into(),
            wv2_status.into(),
            wv2_summary,
            wv2_detail,
        ),
        (
            "win.recycle_bin".into(),
            rb_status.into(),
            rb_summary,
            rb_detail,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn rename_dir_with_retry_succeeds_and_fails_fast_on_missing_source() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("extracted_kernel_tmp");
        let dst = tmp.path().join("extracted_kernel_final");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("marker.txt"), b"ok").unwrap();

        rename_dir_with_retry(&src, &dst, 5, 10).unwrap();
        assert!(!src.exists());
        assert!(dst.join("marker.txt").is_file());

        // Nonexistent source must return NotFound IO error immediately without retrying
        let missing_src = tmp.path().join("does_not_exist");
        let missing_dst = tmp.path().join("target_unused");
        let started = std::time::Instant::now();
        let err = rename_dir_with_retry(&missing_src, &missing_dst, 10, 250).unwrap_err();
        let elapsed = started.elapsed();

        match err {
            AvkError::Io(io_err) => {
                assert_eq!(io_err.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected AvkError::Io(NotFound), got {other:?}"),
        }
        assert!(
            elapsed < Duration::from_millis(500),
            "non-transient NotFound should fail immediately, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn collect_windows_doctor_info_and_checks_return_valid_offline_facts() {
        let info = collect_windows_doctor_info();
        let json = serde_json::to_string(&info).unwrap();
        let roundtrip: WindowsDoctorInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.platform, info.platform);
        assert_eq!(roundtrip.os_build, info.os_build);
        assert_eq!(roundtrip.dwm_enabled, info.dwm_enabled);

        let checks = collect_windows_doctor_checks();
        assert!(!checks.is_empty());

        #[cfg(windows)]
        {
            assert_eq!(info.platform, "windows");
            assert!(info.os_build >= 10240, "expected valid Windows 10/11 build number, got {}", info.os_build);
            assert!(!info.os_version.trim().is_empty());
            assert!(info.recycle_bin_api_ready);
            assert_eq!(checks.len(), 4);

            for expected_id in ["win.os_build", "win.dwm", "win.webview2", "win.recycle_bin"] {
                let found = checks
                    .iter()
                    .find(|(id, _, _, _)| id == expected_id)
                    .unwrap_or_else(|| panic!("missing doctor check '{expected_id}'"));
                assert!(
                    matches!(found.1.as_str(), "ok" | "warn" | "info"),
                    "unexpected status '{}' for {expected_id}",
                    found.1
                );
                assert!(!found.2.trim().is_empty());
            }
        }
    }
}
