//! Safe deletion via Windows Recycle Bin (`SHFileOperationW` + `FOF_ALLOWUNDO`).
//! Hard deletion is strictly prohibited by project redlines.

use avk_core::error::{AvkError, Result};
use std::path::Path;

#[cfg(windows)]
pub fn send_to_recycle_bin(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };

    if !path.exists() {
        return Ok(());
    }

    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // Strip extended `\\?\` prefix because SHFileOperationW dislikes verbatim paths
    let clean = abs.to_string_lossy();
    let trimmed = clean.strip_prefix(r"\\?\").unwrap_or(&clean);

    let mut wide: Vec<u16> = std::ffi::OsStr::new(trimmed).encode_wide().collect();
    wide.push(0);
    wide.push(0); // double null terminated

    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: wide.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };

    let ret = unsafe { SHFileOperationW(&mut op) };
    if ret != 0 || op.fAnyOperationsAborted != 0 {
        return Err(AvkError::Runtime(format!(
            "SHFileOperationW recycle bin failed (code={ret}) for {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn send_to_recycle_bin(path: &Path) -> Result<()> {
    Err(AvkError::Unsupported(format!(
        "recycle bin not implemented on non-Windows for {}",
        path.display()
    )))
}
