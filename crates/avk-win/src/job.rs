//! Job Object process tree management + optional Tier 2 `AvalokiteHook.dll` browser-only bridge.
//!
//! Guarantees clean, PID/Job-scoped termination — NEVER uses image-name killing (`taskkill /IM`).

use avk_core::error::{AvkError, Result};
use avk_core::launch::LaunchSpec;
use avk_core::model::{PossessionTier, WindowMode};
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub struct ManagedBrowserProcess {
    pub pid: u32,
    pub effective_tier: PossessionTier,
    child: Option<Child>,
    #[cfg(windows)]
    job_handle: isize,
}

unsafe impl Send for ManagedBrowserProcess {}
unsafe impl Sync for ManagedBrowserProcess {}

impl ManagedBrowserProcess {
    pub fn is_alive(&mut self) -> bool {
        if let Some(ref mut child) = self.child {
            matches!(child.try_wait(), Ok(None))
        } else {
            #[cfg(windows)]
            {
                is_pid_alive(self.pid)
            }
            #[cfg(not(windows))]
            {
                false
            }
        }
    }

    /// Enforce a hard per-Job memory ceiling (minimum 256 MB) while preserving
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub fn set_job_memory_limit(&self, max_memory_mb: u64) -> Result<()> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::{
                JobObjectExtendedLimitInformation, SetInformationJobObject,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_JOB_MEMORY,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            };
            if self.job_handle == 0 {
                return Err(AvkError::Runtime(
                    "managed process has no active Windows Job Object".into(),
                ));
            }
            let clamped_mb = max_memory_mb.max(256);
            let limit_bytes: usize = clamped_mb
                .saturating_mul(1024 * 1024)
                .try_into()
                .unwrap_or(usize::MAX);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.JobMemoryLimit = limit_bytes;
            let ok = unsafe {
                SetInformationJobObject(
                    self.job_handle as _,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(AvkError::Runtime(format!(
                    "SetInformationJobObject(JOB_OBJECT_LIMIT_JOB_MEMORY={clamped_mb}MB) failed"
                )));
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = max_memory_mb;
            Err(AvkError::Unsupported(
                "Windows Job Object memory limit is only supported on Windows".into(),
            ))
        }
    }

    pub fn terminate(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if self.job_handle != 0 {
                unsafe {
                    TerminateJobObject(self.job_handle as _, 0);
                    CloseHandle(self.job_handle as _);
                }
                self.job_handle = 0;
            }
        }
        if let Some(ref mut child) = self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
    }
}

impl Drop for ManagedBrowserProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Spawn a managed browser process inside a Windows Job Object (with `KILL_ON_JOB_CLOSE`),
/// applying optional Tier 2 browser-only hook injection with automatic Fire fallback to Tier 3.
pub fn spawn_managed_browser(
    spec: &LaunchSpec,
    hook_dll_path: Option<&Path>,
) -> Result<ManagedBrowserProcess> {
    #[cfg(windows)]
    {
        if spec.possession_tier == PossessionTier::Tier2Hook {
            if let Some(dll) = hook_dll_path.filter(|p| p.is_file()) {
                match spawn_with_tier2_hook(spec, dll) {
                    Ok(proc) => return Ok(proc),
                    Err(e) => {
                        tracing::warn!(
                            "Tier 2 hook fallback to Tier 3 for avatar {}: {}",
                            spec.avatar_id,
                            e
                        );
                    }
                }
            }
        }
        spawn_in_job(spec)
    }

    #[cfg(not(windows))]
    {
        let _ = hook_dll_path;
        let mut cmd = Command::new(&spec.executable);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in &spec.env_overrides {
            cmd.env(k, v);
        }
        let child = cmd.spawn()?;
        let pid = child.id();
        Ok(ManagedBrowserProcess {
            pid,
            effective_tier: PossessionTier::Tier3Baseline,
            child: Some(child),
        })
    }
}

#[cfg(windows)]
fn create_kill_on_close_job() -> Result<isize> {
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(AvkError::Runtime("CreateJobObjectW failed".into()));
    }
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(job) };
        return Err(AvkError::Runtime("SetInformationJobObject failed".into()));
    }
    Ok(job as isize)
}

#[cfg(windows)]
fn spawn_in_job(spec: &LaunchSpec) -> Result<ManagedBrowserProcess> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let job = create_kill_on_close_job()?;
    let mut cmd = Command::new(&spec.executable);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if spec.window_mode == WindowMode::Headless {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    for (k, v) in &spec.env_overrides {
        cmd.env(k, v);
    }

    let child = cmd.spawn().map_err(|e| {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(job as _) };
        AvkError::Io(e)
    })?;
    let pid = child.id();
    let raw_proc = child.as_raw_handle();
    unsafe {
        // Best-effort assign; some browsers break away or self-relaunch, which is still tracked by PID
        AssignProcessToJobObject(job as _, raw_proc as _);
    }

    Ok(ManagedBrowserProcess {
        pid,
        effective_tier: PossessionTier::Tier3Baseline,
        child: Some(child),
        job_handle: job,
    })
}

/// Tier 2 browser-only pre-resume DLL injection using `AvalokiteHook.dll`, guarded by Safety Guard.
/// Strictly injects ONLY into the root browser process (never sandbox children, per T82/T101 findings).
#[cfg(windows)]
fn spawn_with_tier2_hook(spec: &LaunchSpec, dll_path: &Path) -> Result<ManagedBrowserProcess> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CreateRemoteThread, ResumeThread, TerminateProcess, WaitForSingleObject,
        CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW,
    };

    // Safety Guard: verify target exe is not a protected/anti-cheat process
    let exe_name = spec
        .executable
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if crate::process::is_anticheat_or_protected(exe_name) {
        return Err(AvkError::SecurityBlocked(format!(
            "Safety Guard blocked Tier 2 hook on protected process: {exe_name}"
        )));
    }

    let job = create_kill_on_close_job()?;

    // Build quoted Windows command line
    let mut cmdline = quote_win_arg(&spec.executable.to_string_lossy());
    for a in &spec.args {
        cmdline.push(' ');
        cmdline.push_str(&quote_win_arg(a));
    }
    let mut cmd_wide: Vec<u16> = OsStr::new(&cmdline).encode_wide().chain(Some(0)).collect();

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let created = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmd_wide.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_SUSPENDED,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };
    if created == 0 {
        unsafe { CloseHandle(job as _) };
        return Err(AvkError::Runtime("CreateProcessW(CREATE_SUSPENDED) failed".into()));
    }

    unsafe {
        AssignProcessToJobObject(job as _, pi.hProcess);
    }

    // Inject DLL path via LoadLibraryW in root browser process only
    let dll_wide: Vec<u16> = dll_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let byte_len = dll_wide.len() * std::mem::size_of::<u16>();

    let injected_ok = unsafe {
        let remote_mem = VirtualAllocEx(
            pi.hProcess,
            std::ptr::null(),
            byte_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_mem.is_null() {
            false
        } else {
            let mut written = 0usize;
            let w_ok = WriteProcessMemory(
                pi.hProcess,
                remote_mem,
                dll_wide.as_ptr() as *const _,
                byte_len,
                &mut written,
            );
            let k32_name: Vec<u16> = OsStr::new("kernel32.dll").encode_wide().chain(Some(0)).collect();
            let k32 = GetModuleHandleW(k32_name.as_ptr());
            let load_lib = GetProcAddress(k32, b"LoadLibraryW\0".as_ptr());
            let ok = if w_ok != 0 && load_lib.is_some() {
                let mut tid = 0u32;
                let h_thread = CreateRemoteThread(
                    pi.hProcess,
                    std::ptr::null(),
                    0,
                    std::mem::transmute(load_lib),
                    remote_mem,
                    0,
                    &mut tid,
                );
                if !h_thread.is_null() {
                    let wait = WaitForSingleObject(h_thread, 4000);
                    CloseHandle(h_thread);
                    wait == WAIT_OBJECT_0
                } else {
                    false
                }
            } else {
                false
            };
            VirtualFreeEx(pi.hProcess, remote_mem, 0, MEM_RELEASE);
            ok
        }
    };

    if !injected_ok {
        unsafe {
            TerminateProcess(pi.hProcess, 1);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            CloseHandle(job as _);
        }
        return Err(AvkError::Runtime(
            "Tier 2 LoadLibraryW injection did not succeed; falling back to Tier 3".into(),
        ));
    }

    unsafe {
        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }

    Ok(ManagedBrowserProcess {
        pid: pi.dwProcessId,
        effective_tier: PossessionTier::Tier2Hook,
        child: None,
        job_handle: job,
    })
}

#[cfg(windows)]
fn quote_win_arg(arg: &str) -> String {
    if arg.is_empty() || arg.contains([' ', '\t', '"']) {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn set_job_memory_limit_applies_to_windows_job_object() {
        let job_handle = create_kill_on_close_job().unwrap();
        let proc = ManagedBrowserProcess {
            pid: 0,
            effective_tier: PossessionTier::Tier3Baseline,
            child: None,
            job_handle,
        };
        // Values below 256MB clamp safely to 256MB; larger values apply directly.
        proc.set_job_memory_limit(128).unwrap();
        proc.set_job_memory_limit(1024).unwrap();
        // Drop terminates the empty job object and closes its handle cleanly.
    }
}
