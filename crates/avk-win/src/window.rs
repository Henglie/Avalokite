//! Window enumeration, tiling/cascading/focusing, non-stealing offscreen positioning,
//! and zero-injection self-window capture protection (`SetWindowDisplayAffinity`).

use avk_core::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureProtectionMode {
    #[default]
    None,
    MonitorBlack,
    ExcludeTransparent,
}

impl CaptureProtectionMode {
    /// Parse a snake_case capture protection mode string (`none`, `monitor_black`,
    /// or `exclude_transparent`).
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "monitor_black" => Some(Self::MonitorBlack),
            "exclude_transparent" => Some(Self::ExcludeTransparent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureProtectionStatus {
    pub hwnd: isize,
    pub requested_mode: CaptureProtectionMode,
    pub applied_mode: CaptureProtectionMode,
    pub dwm_enabled: bool,
    pub degraded_to_monitor_black: bool,
    pub supported: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub visible: bool,
    #[serde(default)]
    pub capture_protection: CaptureProtectionMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowArrangeMode {
    Tile,
    Cascade,
    Minimize,
    Restore,
    Focus,
}

#[cfg(windows)]
const WDA_NONE_FLAG: u32 = 0x0000_0000;
#[cfg(windows)]
const WDA_MONITOR_FLAG: u32 = 0x0000_0001;
#[cfg(windows)]
const WDA_EXCLUDEFROMCAPTURE_FLAG: u32 = 0x0000_0011;

#[cfg(windows)]
fn affinity_to_mode(affinity: u32) -> CaptureProtectionMode {
    if affinity == WDA_EXCLUDEFROMCAPTURE_FLAG {
        CaptureProtectionMode::ExcludeTransparent
    } else if affinity == WDA_MONITOR_FLAG {
        CaptureProtectionMode::MonitorBlack
    } else {
        CaptureProtectionMode::None
    }
}

#[cfg(windows)]
fn mode_to_affinity(mode: CaptureProtectionMode) -> u32 {
    match mode {
        CaptureProtectionMode::None => WDA_NONE_FLAG,
        CaptureProtectionMode::MonitorBlack => WDA_MONITOR_FLAG,
        CaptureProtectionMode::ExcludeTransparent => WDA_EXCLUDEFROMCAPTURE_FLAG,
    }
}

/// Dynamically query `dwmapi.dll!DwmIsCompositionEnabled` without hard-linking `dwmapi`.
#[cfg(windows)]
pub fn is_dwm_composition_enabled() -> bool {
    use windows_sys::Win32::Foundation::{FreeLibrary, BOOL};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    type DwmIsCompositionEnabledFn = unsafe extern "system" fn(*mut BOOL) -> i32;

    let dll_wide: Vec<u16> = "dwmapi.dll".encode_utf16().chain(Some(0)).collect();
    unsafe {
        let module = LoadLibraryW(dll_wide.as_ptr());
        if module.is_null() {
            return false;
        }
        let mut enabled: BOOL = 0;
        let ok = if let Some(proc_addr) =
            GetProcAddress(module, b"DwmIsCompositionEnabled\0".as_ptr())
        {
            let func: DwmIsCompositionEnabledFn = std::mem::transmute(proc_addr);
            func(&mut enabled) >= 0 && enabled != 0
        } else {
            false
        };
        FreeLibrary(module);
        ok
    }
}

#[cfg(not(windows))]
pub fn is_dwm_composition_enabled() -> bool {
    false
}

/// Apply Win32 `SetWindowDisplayAffinity` to a top-level window owned by the current process.
///
/// Strictly zero-injection and self-window only: refuses handles belonging to other processes.
/// Automatically degrades `ExcludeTransparent` (`0x11`) to `MonitorBlack` (`0x01`) on older
/// Windows 10 builds (`< 2004`) where `WDA_EXCLUDEFROMCAPTURE` is unsupported.
#[cfg(windows)]
pub fn set_self_capture_protection(
    hwnd: isize,
    mode: CaptureProtectionMode,
) -> Result<CaptureProtectionStatus> {
    use windows_sys::Win32::Foundation::{GetLastError, HWND};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindowDisplayAffinity, GetWindowThreadProcessId, IsWindow,
        SetWindowDisplayAffinity, GA_ROOT,
    };

    if hwnd == 0 {
        return Err(AvkError::InvalidArg(
            "invalid window handle: null HWND".into(),
        ));
    }

    let raw_hwnd = hwnd as HWND;
    if unsafe { IsWindow(raw_hwnd) } == 0 {
        return Err(AvkError::InvalidArg(format!(
            "invalid window handle: {hwnd}"
        )));
    }

    let mut owner_pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(raw_hwnd, &mut owner_pid);
    }
    let current_pid = unsafe { GetCurrentProcessId() };
    if owner_pid != current_pid {
        return Err(AvkError::PermissionDenied(format!(
            "capture protection can only be applied to windows owned by the current process (hwnd_pid={owner_pid}, self_pid={current_pid})"
        )));
    }

    if unsafe { GetAncestor(raw_hwnd, GA_ROOT) } != raw_hwnd {
        return Err(AvkError::InvalidArg(format!(
            "capture protection requires a top-level root window handle (hwnd={hwnd})"
        )));
    }

    let dwm_enabled = is_dwm_composition_enabled();
    let target_affinity = mode_to_affinity(mode);

    let mut degraded_to_monitor_black = false;
    let mut initial_error: u32 = 0;

    let applied_ok = if unsafe { SetWindowDisplayAffinity(raw_hwnd, target_affinity) } != 0 {
        true
    } else {
        initial_error = unsafe { GetLastError() };
        if mode == CaptureProtectionMode::ExcludeTransparent {
            if unsafe { SetWindowDisplayAffinity(raw_hwnd, WDA_MONITOR_FLAG) } != 0 {
                degraded_to_monitor_black = true;
                true
            } else {
                false
            }
        } else {
            false
        }
    };

    let mut actual_affinity: u32 = 0;
    let queried = unsafe { GetWindowDisplayAffinity(raw_hwnd, &mut actual_affinity) } != 0;
    let applied_mode = if queried {
        affinity_to_mode(actual_affinity)
    } else if applied_ok && degraded_to_monitor_black {
        CaptureProtectionMode::MonitorBlack
    } else if applied_ok {
        mode
    } else {
        CaptureProtectionMode::None
    };

    if mode == CaptureProtectionMode::ExcludeTransparent
        && applied_mode == CaptureProtectionMode::MonitorBlack
    {
        degraded_to_monitor_black = true;
    }

    let note = if !applied_ok {
        format!(
            "窗口捕获保护未能生效 (Win32 error {initial_error}, DWM={dwm_enabled})。DWM 捕获排除保护依赖 Windows 桌面合成器与标准采集 API。 / Capture protection could not be applied (Win32 error {initial_error}, DWM={dwm_enabled}). Protection relies on DWM composition and standard Windows capture APIs."
        )
    } else if degraded_to_monitor_black {
        format!(
            "当前 Windows 版本不支持透明排除模式 WDA_EXCLUDEFROMCAPTURE (0x11，需 Windows 10 2004+，错误码 {initial_error})，已自动降级为黑屏保护模式 WDA_MONITOR (0x01)。该机制仅保护当前进程自有窗口免受标准 Windows 捕获 API 录制，实际效果取决于 DWM 与采集后端。 / WDA_EXCLUDEFROMCAPTURE (0x11, Windows 10 2004+) failed (Win32 error {initial_error}); automatically degraded to WDA_MONITOR (0x01, black capture). Protects this process's own window from standard Windows capture APIs; effectiveness depends on DWM and capture backend."
        )
    } else {
        match applied_mode {
            CaptureProtectionMode::ExcludeTransparent => {
                "已启用窗口透明捕获排除 (WDA_EXCLUDEFROMCAPTURE / 0x11)。该机制保护当前进程自有窗口免受标准 Windows 捕获 API 录制，实际效果取决于 DWM 合成器与采集后端。 / Capture exclusion enabled (WDA_EXCLUDEFROMCAPTURE). Protects this process's own window from standard Windows capture APIs; effectiveness depends on DWM composition and the capture backend.".into()
            }
            CaptureProtectionMode::MonitorBlack => {
                "已启用窗口黑屏捕获保护 (WDA_MONITOR / 0x01)。标准 Windows 捕获 API 将此窗口采集为纯黑区域，实际效果取决于 DWM 合成器与采集后端。 / Monitor-black protection enabled (WDA_MONITOR). Standard Windows capture APIs render this window as black; effectiveness depends on DWM composition and the capture backend.".into()
            }
            CaptureProtectionMode::None => {
                "已关闭窗口捕获保护 (WDA_NONE / 0x00)，窗口对标准屏幕捕获 API 恢复可见。 / Capture protection disabled (WDA_NONE); window is visible to standard Windows capture APIs.".into()
            }
        }
    };

    Ok(CaptureProtectionStatus {
        hwnd,
        requested_mode: mode,
        applied_mode,
        dwm_enabled,
        degraded_to_monitor_black,
        supported: applied_ok,
        note,
    })
}

#[cfg(not(windows))]
pub fn set_self_capture_protection(
    hwnd: isize,
    mode: CaptureProtectionMode,
) -> Result<CaptureProtectionStatus> {
    Ok(CaptureProtectionStatus {
        hwnd,
        requested_mode: mode,
        applied_mode: CaptureProtectionMode::None,
        dwm_enabled: false,
        degraded_to_monitor_black: false,
        supported: false,
        note: "当前非 Windows 平台，不支持 Win32 SetWindowDisplayAffinity 窗口捕获保护。 / Win32 SetWindowDisplayAffinity capture protection is only supported on Windows.".into(),
    })
}

/// Strictly read-only query of `GetWindowDisplayAffinity` for any valid HWND
/// (works across processes on Windows for inspecting managed browser windows).
#[cfg(windows)]
pub fn get_window_capture_protection(hwnd: isize) -> Result<CaptureProtectionStatus> {
    use windows_sys::Win32::Foundation::{GetLastError, HWND};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowDisplayAffinity, IsWindow};

    if hwnd == 0 {
        return Err(AvkError::InvalidArg(
            "invalid window handle: null HWND".into(),
        ));
    }

    let raw_hwnd = hwnd as HWND;
    if unsafe { IsWindow(raw_hwnd) } == 0 {
        return Err(AvkError::InvalidArg(format!(
            "invalid window handle: {hwnd}"
        )));
    }

    let dwm_enabled = is_dwm_composition_enabled();
    let mut actual_affinity: u32 = 0;
    if unsafe { GetWindowDisplayAffinity(raw_hwnd, &mut actual_affinity) } != 0 {
        let applied_mode = affinity_to_mode(actual_affinity);
        let note = match applied_mode {
            CaptureProtectionMode::ExcludeTransparent => {
                "当前窗口处于透明捕获排除状态 (WDA_EXCLUDEFROMCAPTURE / 0x11)，实际效果取决于 DWM 与采集后端。 / Window currently has WDA_EXCLUDEFROMCAPTURE (0x11); effectiveness depends on DWM and capture backend.".into()
            }
            CaptureProtectionMode::MonitorBlack => {
                "当前窗口处于黑屏捕获保护状态 (WDA_MONITOR / 0x01)，实际效果取决于 DWM 与采集后端。 / Window currently has WDA_MONITOR (0x01); effectiveness depends on DWM and capture backend.".into()
            }
            CaptureProtectionMode::None => {
                "当前窗口未启用捕获保护 (WDA_NONE / 0x00)。 / Window has no capture protection applied (WDA_NONE).".into()
            }
        };
        Ok(CaptureProtectionStatus {
            hwnd,
            requested_mode: applied_mode,
            applied_mode,
            dwm_enabled,
            degraded_to_monitor_black: false,
            supported: true,
            note,
        })
    } else {
        let err = unsafe { GetLastError() };
        Ok(CaptureProtectionStatus {
            hwnd,
            requested_mode: CaptureProtectionMode::None,
            applied_mode: CaptureProtectionMode::None,
            dwm_enabled,
            degraded_to_monitor_black: false,
            supported: false,
            note: format!(
                "无法读取窗口捕获保护状态 (Win32 error {err}, DWM={dwm_enabled})。 / Unable to query GetWindowDisplayAffinity (Win32 error {err}, DWM={dwm_enabled})."
            ),
        })
    }
}

#[cfg(not(windows))]
pub fn get_window_capture_protection(hwnd: isize) -> Result<CaptureProtectionStatus> {
    Ok(CaptureProtectionStatus {
        hwnd,
        requested_mode: CaptureProtectionMode::None,
        applied_mode: CaptureProtectionMode::None,
        dwm_enabled: false,
        degraded_to_monitor_black: false,
        supported: false,
        note: "当前非 Windows 平台，不支持 Win32 GetWindowDisplayAffinity 查询。 / Win32 GetWindowDisplayAffinity inspection is only supported on Windows.".into(),
    })
}

#[cfg(windows)]
pub fn list_tree_windows(root_pids: &[u32]) -> Result<Vec<WindowInfo>> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowDisplayAffinity, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible,
    };

    let mut allowed = HashSet::new();
    for &rpid in root_pids {
        allowed.insert(rpid);
        if let Ok(nodes) = crate::process::enumerate_process_tree(rpid) {
            for n in nodes {
                allowed.insert(n.pid);
            }
        }
    }

    struct Ctx {
        allowed: HashSet<u32>,
        out: Vec<WindowInfo>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if !ctx.allowed.contains(&pid) {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let title = String::from_utf16_lossy(&buf[..got as usize]);
        let visible = IsWindowVisible(hwnd) != 0;
        let mut affinity: u32 = 0;
        let capture_protection = if GetWindowDisplayAffinity(hwnd, &mut affinity) != 0 {
            affinity_to_mode(affinity)
        } else {
            CaptureProtectionMode::None
        };
        ctx.out.push(WindowInfo {
            hwnd: hwnd as isize,
            pid,
            title,
            visible,
            capture_protection,
        });
        1
    }

    let mut ctx = Ctx {
        allowed,
        out: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM);
    }
    Ok(ctx.out)
}

#[cfg(windows)]
pub fn arrange_windows(root_pids: &[u32], mode: WindowArrangeMode) -> Result<usize> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_NOTOPMOST,
        HWND_TOPMOST, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SW_MINIMIZE, SW_RESTORE,
    };

    let wins: Vec<WindowInfo> = list_tree_windows(root_pids)?
        .into_iter()
        .filter(|w| w.visible)
        .collect();
    if wins.is_empty() {
        return Ok(0);
    }

    let mut area: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut _ as *mut _, 0);
    }
    let work_w = (area.right - area.left).max(800);
    let work_h = (area.bottom - area.top).max(600);

    match mode {
        WindowArrangeMode::Minimize => {
            for w in &wins {
                unsafe { ShowWindow(w.hwnd as _, SW_MINIMIZE) };
            }
        }
        WindowArrangeMode::Restore => {
            for w in &wins {
                unsafe { ShowWindow(w.hwnd as _, SW_RESTORE) };
            }
        }
        WindowArrangeMode::Focus => {
            if let Some(first) = wins.first() {
                unsafe {
                    ShowWindow(first.hwnd as _, SW_RESTORE);
                    SetWindowPos(
                        first.hwnd as _,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE,
                    );
                    SetWindowPos(
                        first.hwnd as _,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE,
                    );
                    SetForegroundWindow(first.hwnd as _);
                }
            }
        }
        WindowArrangeMode::Tile => {
            let n = wins.len();
            let cols = (n as f64).sqrt().ceil() as i32;
            let rows = ((n as i32) + cols - 1) / cols;
            let cell_w = work_w / cols.max(1);
            let cell_h = work_h / rows.max(1);
            for (i, w) in wins.iter().enumerate() {
                let c = (i as i32) % cols;
                let r = (i as i32) / cols;
                unsafe {
                    ShowWindow(w.hwnd as _, SW_RESTORE);
                    SetWindowPos(
                        w.hwnd as _,
                        std::ptr::null_mut(),
                        area.left + c * cell_w,
                        area.top + r * cell_h,
                        cell_w,
                        cell_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
        WindowArrangeMode::Cascade => {
            let w_sz = (work_w * 3) / 4;
            let h_sz = (work_h * 3) / 4;
            for (i, w) in wins.iter().enumerate() {
                let step = (i as i32 % 8) * 40;
                unsafe {
                    ShowWindow(w.hwnd as _, SW_RESTORE);
                    SetWindowPos(
                        w.hwnd as _,
                        std::ptr::null_mut(),
                        area.left + step,
                        area.top + step,
                        w_sz,
                        h_sz,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    Ok(wins.len())
}

/// Move a headed Agent browser window offscreen without activating it so it renders and takes
/// real screenshots while NEVER stealing the user's physical mouse or keyboard focus.
#[cfg(windows)]
pub fn apply_agent_offscreen_window(root_pid: u32, width: i32, height: i32) -> Result<usize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNOACTIVATE,
    };
    let wins = list_tree_windows(&[root_pid])?;
    for w in &wins {
        unsafe {
            ShowWindow(w.hwnd as _, SW_SHOWNOACTIVATE);
            SetWindowPos(
                w.hwnd as _,
                std::ptr::null_mut(),
                -2400,
                -2400,
                width.max(800),
                height.max(600),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    Ok(wins.len())
}

#[cfg(not(windows))]
pub fn list_tree_windows(_root_pids: &[u32]) -> Result<Vec<WindowInfo>> {
    Ok(Vec::new())
}
#[cfg(not(windows))]
pub fn arrange_windows(_root_pids: &[u32], _mode: WindowArrangeMode) -> Result<usize> {
    Ok(0)
}
#[cfg(not(windows))]
pub fn apply_agent_offscreen_window(_root_pid: u32, _width: i32, _height: i32) -> Result<usize> {
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_protection_mode_serde_and_parse_roundtrip() {
        let cases = [
            (CaptureProtectionMode::None, "\"none\"", "none"),
            (
                CaptureProtectionMode::MonitorBlack,
                "\"monitor_black\"",
                "monitor_black",
            ),
            (
                CaptureProtectionMode::ExcludeTransparent,
                "\"exclude_transparent\"",
                "exclude_transparent",
            ),
        ];

        for (mode, expected_json, raw) in cases {
            let serialized = serde_json::to_string(&mode).unwrap();
            assert_eq!(serialized, expected_json);
            let deserialized: CaptureProtectionMode = serde_json::from_str(&serialized).unwrap();
            assert_eq!(deserialized, mode);
            assert_eq!(CaptureProtectionMode::parse_str(raw), Some(mode));
            assert_eq!(
                CaptureProtectionMode::parse_str(&format!("  {}  ", raw.to_uppercase())),
                Some(mode)
            );
        }

        assert_eq!(CaptureProtectionMode::parse_str("invalid"), None);
        assert_eq!(CaptureProtectionMode::parse_str(""), None);
    }

    #[test]
    fn window_info_deserializes_backwards_compatibly_without_capture_protection() {
        let legacy_json = r#"{"hwnd":12345,"pid":4242,"title":"Avalokite","visible":true}"#;
        let info: WindowInfo = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(info.hwnd, 12345);
        assert_eq!(info.pid, 4242);
        assert_eq!(info.title, "Avalokite");
        assert!(info.visible);
        assert_eq!(info.capture_protection, CaptureProtectionMode::None);
    }

    #[test]
    fn capture_protection_status_serde_roundtrip() {
        let status = CaptureProtectionStatus {
            hwnd: 0x1234,
            requested_mode: CaptureProtectionMode::ExcludeTransparent,
            applied_mode: CaptureProtectionMode::MonitorBlack,
            dwm_enabled: true,
            degraded_to_monitor_black: true,
            supported: true,
            note: "degraded test note".into(),
        };
        let json = serde_json::to_string(&status).unwrap();
        let parsed: CaptureProtectionStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.hwnd, 0x1234);
        assert_eq!(
            parsed.requested_mode,
            CaptureProtectionMode::ExcludeTransparent
        );
        assert_eq!(parsed.applied_mode, CaptureProtectionMode::MonitorBlack);
        assert!(parsed.dwm_enabled);
        assert!(parsed.degraded_to_monitor_black);
        assert!(parsed.supported);
        assert_eq!(parsed.note, "degraded test note");
    }

    #[cfg(windows)]
    #[test]
    fn get_and_set_capture_protection_validate_handles_and_self_window() {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetDesktopWindow, WS_OVERLAPPEDWINDOW,
        };

        // Null and invalid HWND must return InvalidArg
        assert!(matches!(
            get_window_capture_protection(0),
            Err(AvkError::InvalidArg(_))
        ));
        assert!(matches!(
            set_self_capture_protection(0, CaptureProtectionMode::ExcludeTransparent),
            Err(AvkError::InvalidArg(_))
        ));
        assert!(matches!(
            get_window_capture_protection(-1),
            Err(AvkError::InvalidArg(_))
        ));

        // Cross-process HWND (Desktop window) is rejected for set_self_capture_protection
        // but allowed for read-only get_window_capture_protection.
        let desktop = unsafe { GetDesktopWindow() };
        if !desktop.is_null() {
            let desktop_hwnd = desktop as isize;
            let err = set_self_capture_protection(
                desktop_hwnd,
                CaptureProtectionMode::ExcludeTransparent,
            )
            .unwrap_err();
            assert!(
                matches!(err, AvkError::PermissionDenied(_)),
                "expected PermissionDenied for cross-process HWND, got {err:?}"
            );
            let queried = get_window_capture_protection(desktop_hwnd).unwrap();
            assert_eq!(queried.hwnd, desktop_hwnd);
        }

        // Create a temporary hidden top-level window owned by this test process
        struct OwnedHwnd(HWND);
        impl Drop for OwnedHwnd {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
        }

        let class_w: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
        let title_w: Vec<u16> = "AvalokiteCaptureTest".encode_utf16().chain(Some(0)).collect();
        let raw = unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                title_w.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!raw.is_null(), "CreateWindowExW failed in test");
        let _guard = OwnedHwnd(raw);
        let hwnd = raw as isize;

        let initial = get_window_capture_protection(hwnd).unwrap();
        assert_eq!(initial.hwnd, hwnd);
        assert_eq!(initial.applied_mode, CaptureProtectionMode::None);

        let applied =
            set_self_capture_protection(hwnd, CaptureProtectionMode::ExcludeTransparent).unwrap();
        assert_eq!(applied.hwnd, hwnd);
        assert_eq!(
            applied.requested_mode,
            CaptureProtectionMode::ExcludeTransparent
        );
        assert!(!applied.note.is_empty());
        if applied.supported {
            assert!(
                applied.applied_mode == CaptureProtectionMode::ExcludeTransparent
                    || (applied.applied_mode == CaptureProtectionMode::MonitorBlack
                        && applied.degraded_to_monitor_black)
            );
            let verified = get_window_capture_protection(hwnd).unwrap();
            assert_eq!(verified.applied_mode, applied.applied_mode);
        }

        let cleared = set_self_capture_protection(hwnd, CaptureProtectionMode::None).unwrap();
        if cleared.supported {
            assert_eq!(cleared.applied_mode, CaptureProtectionMode::None);
        }
    }
}
