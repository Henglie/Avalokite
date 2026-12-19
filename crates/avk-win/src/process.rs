//! Process tree enumeration, instant freeze/thaw (`NtSuspendProcess`/`NtResumeProcess`),
//! and Anti-Cheat-guarded read-only Geek memory & module inspection.

use avk_core::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessNode {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
    pub working_set_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleInfo {
    pub name: String,
    pub path: String,
    pub base_address: String,
    pub size_bytes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRegionInfo {
    pub base_address: String,
    pub size_bytes: usize,
    pub state: String,
    pub protect: String,
    pub region_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryPreview {
    pub pid: u32,
    pub address: String,
    pub bytes_read: usize,
    pub hex: String,
    pub ascii: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySearchMatch {
    pub pid: u32,
    pub address: String,
    pub region_base: String,
    pub region_protect: String,
    pub context_hex: String,
    pub context_ascii: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessMetricNode {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub threads: u32,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessTreeMetrics {
    pub root_pid: u32,
    pub process_count: usize,
    pub total_threads: u32,
    pub total_working_set_mb: f64,
    pub total_private_mb: f64,
    pub processes: Vec<ProcessMetricNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryStringMatch {
    pub address: String,
    pub encoding: String,
    pub text: String,
}

fn parse_search_pattern(query: &str, hex_mode: bool) -> Result<Vec<u8>> {
    if !hex_mode {
        if query.is_empty() {
            return Err(AvkError::InvalidArg("search query must not be empty".into()));
        }
        return Ok(query.as_bytes().to_vec());
    }
    let cleaned: String = query
        .split(|c: char| c.is_whitespace() || c == '-' || c == ':' || c == ',')
        .filter(|s| !s.is_empty())
        .map(|tok| tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok))
        .collect();
    if cleaned.is_empty() || cleaned.len() % 2 != 0 {
        return Err(AvkError::InvalidArg(
            "hex search query must contain an even number of hexadecimal digits".into(),
        ));
    }
    let mut bytes = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair)
            .map_err(|_| AvkError::InvalidArg("invalid hex bytes".into()))?;
        let b = u8::from_str_radix(s, 16)
            .map_err(|_| AvkError::InvalidArg(format!("invalid hex byte '{s}'")))?;
        bytes.push(b);
    }
    Ok(bytes)
}

fn format_hex_and_ascii(slice: &[u8]) -> (String, String) {
    let hex = slice
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    let ascii: String = slice
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            }
        })
        .collect();
    (hex, ascii)
}

/// Strict Anti-Cheat, Kernel/System, and Game process blocklist (Safety Guard redline).
pub fn is_anticheat_or_protected(exe_name: &str) -> bool {
    let low = exe_name.to_lowercase();
    const BLOCKED: &[&str] = &[
        "easyanticheat",
        "eac",
        "beservice",
        "bedaisy",
        "battleye",
        "vgk",
        "vgc",
        "vanguard",
        "sguard64",
        "sguardsvc64",
        "ace-guard",
        "anticheat",
        "gameguard",
        "nprotect",
        "xigncode",
        "lsass.exe",
        "csrss.exe",
        "smss.exe",
        "wininit.exe",
        "services.exe",
        "system",
    ];
    BLOCKED.iter().any(|b| low.contains(b))
}

#[cfg(windows)]
pub fn enumerate_process_tree(root_pid: u32) -> Result<Vec<ProcessNode>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Err(AvkError::Runtime("CreateToolhelp32Snapshot failed".into()));
    }

    let mut all: Vec<(u32, u32, String)> = Vec::new();
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();

    unsafe {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                all.push((pe.th32ProcessID, pe.th32ParentProcessID, name));
                children_map
                    .entry(pe.th32ParentProcessID)
                    .or_default()
                    .push(pe.th32ProcessID);
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    // BFS from root_pid
    let mut tree_pids = HashSet::new();
    let mut queue = vec![root_pid];
    while let Some(pid) = queue.pop() {
        if tree_pids.insert(pid) {
            if let Some(kids) = children_map.get(&pid) {
                for &k in kids {
                    queue.push(k);
                }
            }
        }
    }

    let mut out = Vec::new();
    for (pid, ppid, name) in all {
        if tree_pids.contains(&pid) {
            out.push(ProcessNode {
                pid,
                parent_pid: ppid,
                exe_name: name,
                working_set_mb: get_process_working_set_mb(pid),
            });
        }
    }
    out.sort_by_key(|p| p.pid);
    Ok(out)
}

#[cfg(windows)]
fn get_process_memory_bytes(pid: u32) -> (u64, u64) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };
    unsafe {
        let mut h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
        if h.is_null() {
            h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        }
        if h.is_null() {
            return (0, 0);
        }
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            h,
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        );
        CloseHandle(h);
        if ok != 0 {
            (pmc.WorkingSetSize as u64, pmc.PrivateUsage as u64)
        } else {
            (0, 0)
        }
    }
}

#[cfg(windows)]
fn get_process_working_set_mb(pid: u32) -> f64 {
    let (ws, _) = get_process_memory_bytes(pid);
    (ws as f64) / (1024.0 * 1024.0)
}

#[cfg(windows)]
fn snapshot_process_thread_counts() -> HashMap<u32, u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut counts = HashMap::new();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return counts;
    }
    unsafe {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                counts.insert(pe.th32ProcessID, pe.cntThreads);
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    counts
}

/// Collect real-time Windows process tree telemetry (process count, thread counts,
/// working set & private commit bytes) for a managed browser root PID.
#[cfg(windows)]
pub fn collect_tree_metrics(root_pid: u32) -> Result<ProcessTreeMetrics> {
    let nodes = enumerate_process_tree(root_pid)?;
    let thread_counts = snapshot_process_thread_counts();

    let mut processes = Vec::with_capacity(nodes.len());
    let mut total_threads: u32 = 0;
    let mut total_ws_bytes: u64 = 0;
    let mut total_private_bytes: u64 = 0;

    for node in nodes {
        let threads = thread_counts.get(&node.pid).copied().unwrap_or(0);
        let (ws_bytes, private_bytes) = get_process_memory_bytes(node.pid);
        total_threads = total_threads.saturating_add(threads);
        total_ws_bytes = total_ws_bytes.saturating_add(ws_bytes);
        total_private_bytes = total_private_bytes.saturating_add(private_bytes);
        processes.push(ProcessMetricNode {
            pid: node.pid,
            parent_pid: node.parent_pid,
            name: node.exe_name,
            threads,
            working_set_bytes: ws_bytes,
            private_bytes,
        });
    }

    Ok(ProcessTreeMetrics {
        root_pid,
        process_count: processes.len(),
        total_threads,
        total_working_set_mb: (total_ws_bytes as f64) / (1024.0 * 1024.0),
        total_private_mb: (total_private_bytes as f64) / (1024.0 * 1024.0),
        processes,
    })
}

#[cfg(windows)]
fn toggle_suspend_tree(root_pid: u32, suspend: bool) -> Result<usize> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};

    let tree = enumerate_process_tree(root_pid)?;
    for p in &tree {
        if is_anticheat_or_protected(&p.exe_name) {
            return Err(AvkError::SecurityBlocked(format!(
                "refusing suspend/resume on protected process {}",
                p.exe_name
            )));
        }
    }

    type NtSuspendResumeFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    let ntdll_w: Vec<u16> = OsStr::new("ntdll.dll").encode_wide().chain(Some(0)).collect();
    let proc_name: &[u8] = if suspend {
        b"NtSuspendProcess\0"
    } else {
        b"NtResumeProcess\0"
    };
    let func: NtSuspendResumeFn = unsafe {
        let hmod = GetModuleHandleW(ntdll_w.as_ptr());
        let addr = GetProcAddress(hmod, proc_name.as_ptr())
            .ok_or_else(|| AvkError::Runtime("failed to resolve NtSuspend/ResumeProcess".into()))?;
        std::mem::transmute(addr)
    };

    let mut count = 0usize;
    for node in &tree {
        unsafe {
            let h = OpenProcess(PROCESS_SUSPEND_RESUME, 0, node.pid);
            if !h.is_null() {
                if func(h) == 0 {
                    count += 1;
                }
                CloseHandle(h);
            }
        }
    }
    Ok(count)
}

#[cfg(windows)]
pub fn suspend_process_tree(root_pid: u32) -> Result<usize> {
    toggle_suspend_tree(root_pid, true)
}

#[cfg(windows)]
pub fn resume_process_tree(root_pid: u32) -> Result<usize> {
    toggle_suspend_tree(root_pid, false)
}

/// Guarded read-only module inspection for a managed browser PID.
#[cfg(windows)]
pub fn inspect_process_modules(pid: u32) -> Result<Vec<ModuleInfo>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
        TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
    };

    verify_pid_not_blocked(pid)?;

    let snap =
        unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if snap == INVALID_HANDLE_VALUE {
        return Err(AvkError::Runtime(format!(
            "cannot snapshot modules for pid {pid}"
        )));
    }
    let mut out = Vec::new();
    unsafe {
        let mut me: MODULEENTRY32W = std::mem::zeroed();
        me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        if Module32FirstW(snap, &mut me) != 0 {
            loop {
                let nlen = me
                    .szModule
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(me.szModule.len());
                let plen = me
                    .szExePath
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(me.szExePath.len());
                out.push(ModuleInfo {
                    name: String::from_utf16_lossy(&me.szModule[..nlen]),
                    path: String::from_utf16_lossy(&me.szExePath[..plen]),
                    base_address: format!("0x{:016x}", me.modBaseAddr as usize),
                    size_bytes: me.modBaseSize,
                });
                if Module32NextW(snap, &mut me) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    Ok(out)
}

/// Guarded read-only virtual memory map inspection (`VirtualQueryEx`).
#[cfg(windows)]
pub fn inspect_memory_regions(pid: u32, limit: usize) -> Result<Vec<MemoryRegionInfo>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE,
        PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READONLY, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION};

    verify_pid_not_blocked(pid)?;

    let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid) };
    if h.is_null() {
        return Err(AvkError::PermissionDenied(format!(
            "OpenProcess(PROCESS_QUERY_INFORMATION) failed for pid {pid}"
        )));
    }

    let mut out = Vec::new();
    let mut addr: usize = 0;
    let max_items = limit.min(512);

    unsafe {
        while out.len() < max_items {
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let got = VirtualQueryEx(
                h,
                addr as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if got == 0 {
                break;
            }
            if mbi.State == MEM_COMMIT {
                let protect = match mbi.Protect & 0xFF {
                    x if x == PAGE_READONLY => "R",
                    x if x == PAGE_READWRITE => "RW",
                    x if x == PAGE_EXECUTE_READ => "RX",
                    x if x == PAGE_EXECUTE_READWRITE => "RWX",
                    _ => "OTHER",
                };
                let rtype = match mbi.Type {
                    x if x == MEM_IMAGE => "IMAGE",
                    x if x == MEM_MAPPED => "MAPPED",
                    x if x == MEM_PRIVATE => "PRIVATE",
                    _ => "OTHER",
                };
                out.push(MemoryRegionInfo {
                    base_address: format!("0x{:016x}", mbi.BaseAddress as usize),
                    size_bytes: mbi.RegionSize,
                    state: "COMMIT".into(),
                    protect: protect.into(),
                    region_type: rtype.into(),
                });
            }
            match (mbi.BaseAddress as usize).checked_add(mbi.RegionSize) {
                Some(next) if next > addr => addr = next,
                _ => break,
            }
        }
        CloseHandle(h);
    }
    Ok(out)
}

/// Bounded read-only memory preview (`ReadProcessMemory`, max 4096 bytes) on a permitted browser PID.
#[cfg(windows)]
pub fn read_process_memory_preview(pid: u32, address: u64, size: usize) -> Result<MemoryPreview> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    verify_pid_not_blocked(pid)?;

    let capped = size.clamp(1, 4096);
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if h.is_null() {
        return Err(AvkError::PermissionDenied(format!(
            "OpenProcess(PROCESS_VM_READ) failed for pid {pid}"
        )));
    }

    let mut buf = vec![0u8; capped];
    let mut read_len = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            h,
            address as usize as *const _,
            buf.as_mut_ptr() as *mut _,
            capped,
            &mut read_len,
        )
    };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return Err(AvkError::Runtime(format!(
            "ReadProcessMemory failed at 0x{address:x} for pid {pid}"
        )));
    }
    buf.truncate(read_len);
    let hex = buf
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    let ascii: String = buf
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            }
        })
        .collect();

    Ok(MemoryPreview {
        pid,
        address: format!("0x{address:016x}"),
        bytes_read: read_len,
        hex,
        ascii,
    })
}

/// Guarded, bounded read-only process memory search (`PAGE_READWRITE` & `PAGE_READONLY`).
///
/// Enforces `verify_pid_not_blocked(pid)`, caps total scanned memory at 64 MB and
/// matches at 64 so scans stay instant and never destabilize the target process.
#[cfg(windows)]
pub fn search_process_memory(
    pid: u32,
    query: &str,
    hex_mode: bool,
    max_matches: usize,
) -> Result<Vec<MemorySearchMatch>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Memory::{
        VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    let pattern = parse_search_pattern(query, hex_mode)?;
    assert_managed_and_safe(pid, None)?;

    let match_cap = max_matches.clamp(1, 64);
    const MAX_TOTAL_SCAN_BYTES: usize = 64 * 1024 * 1024;
    const MAX_REGION_SCAN_BYTES: usize = 16 * 1024 * 1024;
    const CHUNK_SIZE: usize = 1024 * 1024;

    let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if h.is_null() {
        return Err(AvkError::PermissionDenied(format!(
            "OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) failed for pid {pid}"
        )));
    }

    let mut matches: Vec<MemorySearchMatch> = Vec::new();
    let mut total_scanned: usize = 0;
    let mut addr: usize = 0;
    let overlap = pattern.len().saturating_sub(1);
    let mut chunk_buf = vec![0u8; CHUNK_SIZE];

    unsafe {
        while matches.len() < match_cap && total_scanned < MAX_TOTAL_SCAN_BYTES {
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let got = VirtualQueryEx(
                h,
                addr as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if got == 0 {
                break;
            }

            let base = mbi.BaseAddress as usize;
            let region_size = mbi.RegionSize;
            let next_addr = match base.checked_add(region_size) {
                Some(n) if n > addr => n,
                _ => break,
            };
            addr = next_addr;

            if mbi.State != MEM_COMMIT {
                continue;
            }
            if (mbi.Protect & PAGE_GUARD) != 0 || (mbi.Protect & PAGE_NOACCESS) != 0 {
                continue;
            }
            let base_prot = mbi.Protect & 0xFF;
            let prot_label = if base_prot == PAGE_READWRITE {
                "RW"
            } else if base_prot == PAGE_READONLY {
                "R"
            } else {
                continue;
            };

            let region_budget = region_size
                .min(MAX_REGION_SCAN_BYTES)
                .min(MAX_TOTAL_SCAN_BYTES.saturating_sub(total_scanned));
            let mut offset = 0usize;
            while offset < region_budget && matches.len() < match_cap {
                let to_read = (region_budget - offset).min(CHUNK_SIZE);
                let read_addr = base.saturating_add(offset);
                let mut bytes_read = 0usize;
                let ok = ReadProcessMemory(
                    h,
                    read_addr as *const _,
                    chunk_buf.as_mut_ptr() as *mut _,
                    to_read,
                    &mut bytes_read,
                );
                if ok == 0 || bytes_read == 0 {
                    break;
                }
                total_scanned = total_scanned.saturating_add(bytes_read);
                let slice = &chunk_buf[..bytes_read];

                if slice.len() >= pattern.len() {
                    let mut scan_pos = 0usize;
                    while scan_pos + pattern.len() <= slice.len() && matches.len() < match_cap {
                        if let Some(rel) = slice[scan_pos..]
                            .windows(pattern.len())
                            .position(|w| w == pattern.as_slice())
                        {
                            let hit = scan_pos + rel;
                            let hit_va = read_addr.saturating_add(hit);
                            let ctx_end = (hit + 32).min(slice.len());
                            let (context_hex, context_ascii) =
                                format_hex_and_ascii(&slice[hit..ctx_end]);
                            matches.push(MemorySearchMatch {
                                pid,
                                address: format!("0x{hit_va:016x}"),
                                region_base: format!("0x{base:016x}"),
                                region_protect: prot_label.to_string(),
                                context_hex,
                                context_ascii,
                            });
                            scan_pos = hit + 1;
                        } else {
                            break;
                        }
                    }
                }

                if bytes_read < to_read || offset + bytes_read >= region_budget {
                    break;
                }
                let advance = bytes_read.saturating_sub(overlap).max(1);
                offset = offset.saturating_add(advance);
            }
        }
        CloseHandle(h);
    }

    Ok(matches)
}

/// Guarded, bounded read-only printable ASCII & UTF-16LE string extractor for a managed PID.
///
/// Enforces `assert_managed_and_safe(pid, allowed_root_pid)` (managed process tree +
/// Anti-Cheat/System blocklist), caps total scanned memory at 32 MB, `min_len` to `4..=64`,
/// and `max_results` to `1..=200`, returning deduplicated strings.
#[cfg(windows)]
pub fn extract_process_strings(
    pid: u32,
    allowed_root_pid: Option<u32>,
    min_len: usize,
    max_results: usize,
) -> Result<Vec<MemoryStringMatch>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Memory::{
        VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    assert_managed_and_safe(pid, allowed_root_pid)?;

    let min_chars = min_len.clamp(4, 64);
    let max_cap = max_results.clamp(1, 200);
    const MAX_TOTAL_SCAN_BYTES: usize = 32 * 1024 * 1024;
    const MAX_REGION_SCAN_BYTES: usize = 8 * 1024 * 1024;
    const CHUNK_SIZE: usize = 1024 * 1024;
    const MAX_STRING_CHARS: usize = 256;

    let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if h.is_null() {
        return Err(AvkError::PermissionDenied(format!(
            "OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) failed for pid {pid}"
        )));
    }

    // Collect readable committed regions and prioritize private RW heap pages first
    // so live runtime/browser strings surface before static system DLL tables.
    let mut regions: Vec<(u8, usize, usize)> = Vec::new();
    let mut addr: usize = 0;
    unsafe {
        while regions.len() < 4096 {
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let got = VirtualQueryEx(
                h,
                addr as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if got == 0 {
                break;
            }
            let base = mbi.BaseAddress as usize;
            let region_size = mbi.RegionSize;
            let next_addr = match base.checked_add(region_size) {
                Some(n) if n > addr => n,
                _ => break,
            };
            addr = next_addr;

            if mbi.State != MEM_COMMIT {
                continue;
            }
            if (mbi.Protect & PAGE_GUARD) != 0 || (mbi.Protect & PAGE_NOACCESS) != 0 {
                continue;
            }
            let base_prot = mbi.Protect & 0xFF;
            if base_prot != PAGE_READWRITE && base_prot != PAGE_READONLY {
                continue;
            }
            let priority = match (mbi.Type == MEM_PRIVATE, base_prot == PAGE_READWRITE) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            };
            regions.push((priority, base, region_size));
        }
    }
    regions.sort_by_key(|&(prio, base, _)| (prio, base));

    let mut results: Vec<MemoryStringMatch> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total_scanned: usize = 0;
    let mut chunk_buf = vec![0u8; CHUNK_SIZE];
    let overlap = (min_chars * 2).max(64);

    unsafe {
        for &(_, base, region_size) in &regions {
            if results.len() >= max_cap || total_scanned >= MAX_TOTAL_SCAN_BYTES {
                break;
            }
            let region_budget = region_size
                .min(MAX_REGION_SCAN_BYTES)
                .min(MAX_TOTAL_SCAN_BYTES.saturating_sub(total_scanned));
            let mut offset = 0usize;
            while offset < region_budget && results.len() < max_cap {
                let to_read = (region_budget - offset).min(CHUNK_SIZE);
                let read_addr = base.saturating_add(offset);
                let mut bytes_read = 0usize;
                let ok = ReadProcessMemory(
                    h,
                    read_addr as *const _,
                    chunk_buf.as_mut_ptr() as *mut _,
                    to_read,
                    &mut bytes_read,
                );
                if ok == 0 || bytes_read == 0 {
                    break;
                }
                total_scanned = total_scanned.saturating_add(bytes_read);
                let slice = &chunk_buf[..bytes_read];

                // Scan page-by-page (4 KB) with overlap so UTF-16LE strings on a page are extracted
                // alongside ASCII strings without ever being severed across a 4 KB slice boundary.
                const PAGE_SLICE: usize = 4096;
                let page_overlap = overlap.min(PAGE_SLICE / 2);
                let mut page_off = 0usize;
                while page_off < slice.len() && results.len() < max_cap {
                    let page_end = (page_off + PAGE_SLICE).min(slice.len());
                    let page = &slice[page_off..page_end];
                    let page_va = read_addr.saturating_add(page_off);
                    scan_ascii_strings(
                        page,
                        page_va,
                        min_chars,
                        MAX_STRING_CHARS,
                        max_cap,
                        &mut seen,
                        &mut results,
                    );
                    if results.len() < max_cap {
                        scan_utf16le_strings(
                            page,
                            page_va,
                            min_chars,
                            MAX_STRING_CHARS,
                            max_cap,
                            &mut seen,
                            &mut results,
                        );
                    }
                    if page_end >= slice.len() {
                        break;
                    }
                    page_off = page_end.saturating_sub(page_overlap).max(page_off + 1);
                }

                if bytes_read < to_read || offset + bytes_read >= region_budget {
                    break;
                }
                let advance = bytes_read.saturating_sub(overlap).max(1);
                offset = offset.saturating_add(advance);
            }
        }
        CloseHandle(h);
    }

    Ok(results)
}

#[cfg(windows)]
fn is_printable_ascii_byte(b: u8) -> bool {
    (0x20..=0x7E).contains(&b)
}

#[cfg(windows)]
fn scan_ascii_strings(
    slice: &[u8],
    base_va: usize,
    min_chars: usize,
    max_chars: usize,
    max_cap: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<MemoryStringMatch>,
) {
    let mut i = 0usize;
    let n = slice.len();
    while i < n && out.len() < max_cap {
        if !is_printable_ascii_byte(slice[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && is_printable_ascii_byte(slice[i]) {
            i += 1;
        }
        let run = &slice[start..i];
        if run.len() >= min_chars {
            let capped = &run[..run.len().min(max_chars)];
            if let Ok(s) = std::str::from_utf8(capped) {
                let trimmed = s.trim();
                if trimmed.len() >= min_chars && seen.insert(trimmed.to_string()) {
                    let lead_ws = s.len().saturating_sub(s.trim_start().len());
                    let va = base_va.saturating_add(start + lead_ws);
                    out.push(MemoryStringMatch {
                        address: format!("0x{va:016x}"),
                        encoding: "ascii".into(),
                        text: trimmed.to_string(),
                    });
                }
            }
        }
    }
}

#[cfg(windows)]
fn scan_utf16le_strings(
    slice: &[u8],
    base_va: usize,
    min_chars: usize,
    max_chars: usize,
    max_cap: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<MemoryStringMatch>,
) {
    let mut i = 0usize;
    let n = slice.len();
    while i + 1 < n && out.len() < max_cap {
        if !(is_printable_ascii_byte(slice[i]) && slice[i + 1] == 0x00) {
            i += 1;
            continue;
        }
        let start = i;
        let mut chars: Vec<u8> = Vec::new();
        while i + 1 < n && is_printable_ascii_byte(slice[i]) && slice[i + 1] == 0x00 {
            if chars.len() < max_chars {
                chars.push(slice[i]);
            }
            i += 2;
        }
        if chars.len() >= min_chars {
            if let Ok(s) = std::str::from_utf8(&chars) {
                let trimmed = s.trim();
                if trimmed.len() >= min_chars && seen.insert(trimmed.to_string()) {
                    let lead_ws = s.len().saturating_sub(s.trim_start().len());
                    let va = base_va.saturating_add(start + lead_ws * 2);
                    out.push(MemoryStringMatch {
                        address: format!("0x{va:016x}"),
                        encoding: "utf16le".into(),
                        text: trimmed.to_string(),
                    });
                }
            }
        }
    }
}

#[cfg(windows)]
fn assert_managed_and_safe(pid: u32, allowed_root_pid: Option<u32>) -> Result<()> {
    verify_pid_not_blocked(pid)?;
    if let Some(root_pid) = allowed_root_pid {
        let tree = enumerate_process_tree(root_pid)?;
        let Some(node) = tree.into_iter().find(|n| n.pid == pid) else {
            return Err(AvkError::SecurityBlocked(format!(
                "Safety Guard refused inspection: PID {pid} is outside managed process tree {root_pid}"
            )));
        };
        if is_anticheat_or_protected(&node.exe_name) {
            return Err(AvkError::SecurityBlocked(format!(
                "Safety Guard refused inspection of protected/anti-cheat process {}",
                node.exe_name
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn verify_pid_not_blocked(pid: u32) -> Result<()> {
    let nodes = enumerate_process_tree(pid)?;
    if let Some(n) = nodes.into_iter().find(|p| p.pid == pid) {
        if is_anticheat_or_protected(&n.exe_name) {
            return Err(AvkError::SecurityBlocked(format!(
                "Safety Guard refused inspection of protected/anti-cheat process {}",
                n.exe_name
            )));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn enumerate_process_tree(_root_pid: u32) -> Result<Vec<ProcessNode>> {
    Ok(Vec::new())
}
#[cfg(not(windows))]
pub fn collect_tree_metrics(_root_pid: u32) -> Result<ProcessTreeMetrics> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn suspend_process_tree(_root_pid: u32) -> Result<usize> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn resume_process_tree(_root_pid: u32) -> Result<usize> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn inspect_process_modules(_pid: u32) -> Result<Vec<ModuleInfo>> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn inspect_memory_regions(_pid: u32, _limit: usize) -> Result<Vec<MemoryRegionInfo>> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn read_process_memory_preview(_pid: u32, _address: u64, _size: usize) -> Result<MemoryPreview> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn search_process_memory(
    _pid: u32,
    _query: &str,
    _hex_mode: bool,
    _max_matches: usize,
) -> Result<Vec<MemorySearchMatch>> {
    Err(AvkError::Unsupported("Windows only".into()))
}
#[cfg(not(windows))]
pub fn extract_process_strings(
    _pid: u32,
    _allowed_root_pid: Option<u32>,
    _min_len: usize,
    _max_results: usize,
) -> Result<Vec<MemoryStringMatch>> {
    Err(AvkError::Unsupported("Windows only".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anticheat_blocklist_and_hex_pattern_parser() {
        assert!(is_anticheat_or_protected("EasyAntiCheat_EOS.exe"));
        assert!(is_anticheat_or_protected("vgk.sys"));
        assert!(is_anticheat_or_protected("LSASS.EXE"));
        assert!(!is_anticheat_or_protected("chrome.exe"));

        assert_eq!(
            parse_search_pattern("41 56 4b 2d 30 32", true).unwrap(),
            b"AVK-02"
        );
        assert_eq!(parse_search_pattern("0xde 0xad 0xbe 0xef", true).unwrap(), [0xde, 0xad, 0xbe, 0xef]);
        assert!(parse_search_pattern("abc", true).is_err());
        assert!(parse_search_pattern("", false).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn self_process_memory_search_finds_heap_sentinel_ascii_and_hex() {
        // Construct sentinel dynamically at runtime on the heap so it lives in RW private heap memory.
        let part_a = "AVK_SELF_SCAN_";
        let part_b = "9F73E1C4_OK";
        let mut sentinel_buf = Vec::with_capacity(64);
        sentinel_buf.extend_from_slice(part_a.as_bytes());
        sentinel_buf.extend_from_slice(part_b.as_bytes());
        let expected_addr = format!("0x{:016x}", sentinel_buf.as_ptr() as usize);
        let needle = String::from_utf8(sentinel_buf.clone()).unwrap();

        let self_pid = std::process::id();
        let ascii_hits = search_process_memory(self_pid, &needle, false, 16).unwrap();
        assert!(
            !ascii_hits.is_empty(),
            "expected at least one ASCII memory match in self process"
        );
        assert!(
            ascii_hits.iter().any(|m| m.address == expected_addr && m.context_ascii.starts_with(&needle)),
            "expected match at heap buffer {expected_addr}, got {ascii_hits:?}"
        );

        let hex_query = sentinel_buf
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let hex_hits = search_process_memory(self_pid, &hex_query, true, 16).unwrap();
        assert!(
            hex_hits.iter().any(|m| m.address == expected_addr),
            "expected hex search match at heap buffer {expected_addr}"
        );

        // Keep buffer alive until after both scans complete.
        std::hint::black_box(&sentinel_buf);
    }

    #[cfg(windows)]
    #[test]
    fn collect_tree_metrics_reports_nonzero_self_working_set_and_threads() {
        let self_pid = std::process::id();
        let metrics = collect_tree_metrics(self_pid).unwrap();
        assert_eq!(metrics.root_pid, self_pid);
        assert!(metrics.process_count >= 1);
        assert!(metrics.total_threads >= 1);
        assert!(metrics.total_working_set_mb > 0.0);
        assert!(metrics.total_private_mb > 0.0);
        let self_node = metrics
            .processes
            .iter()
            .find(|p| p.pid == self_pid)
            .expect("self process must be present in tree metrics");
        assert!(self_node.threads >= 1);
        assert!(self_node.working_set_bytes > 0);
        assert!(self_node.private_bytes > 0);
        assert!(!self_node.name.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn extract_process_strings_finds_heap_sentinel_and_enforces_tree_guard() {
        let self_pid = std::process::id();

        // 1. Reject PID outside managed root tree via Safety Guard
        let blocked = extract_process_strings(self_pid, Some(u32::MAX - 7), 8, 50);
        assert!(matches!(blocked, Err(AvkError::SecurityBlocked(_))));

        // 2. Deterministic scanner verification for both ASCII & UTF-16LE (including deduplication)
        let ascii_sentinel = "AVK_HEAP_STR_EXTRACT_ASCII_SENTINEL_7C4E91B2_OK";
        let utf16_sentinel = "AVK_HEAP_STR_EXTRACT_UTF16_SENTINEL_5D8A33F1_OK";
        let mut synthetic = vec![0u8; 64];
        synthetic.extend_from_slice(ascii_sentinel.as_bytes());
        synthetic.extend_from_slice(&[0u8, 0u8, 0u8, 0u8]);
        for u in utf16_sentinel.encode_utf16() {
            synthetic.extend_from_slice(&u.to_le_bytes());
        }
        synthetic.extend_from_slice(&[0u8, 0u8]);
        let mut seen = HashSet::new();
        let mut parsed = Vec::new();
        scan_ascii_strings(&synthetic, 0x1000, 16, 256, 32, &mut seen, &mut parsed);
        scan_utf16le_strings(&synthetic, 0x1000, 16, 256, 32, &mut seen, &mut parsed);
        assert!(parsed.iter().any(|m| m.encoding == "ascii" && m.text == ascii_sentinel));
        assert!(parsed.iter().any(|m| m.encoding == "utf16le" && m.text == utf16_sentinel));

        // 3. Live self-process ReadProcessMemory extraction verifies real ASCII & UTF-16LE hits,
        //    bounds enforcement, deduplication, and valid hex virtual addresses.
        let extracted = extract_process_strings(self_pid, Some(self_pid), 12, 80).unwrap();
        assert!(!extracted.is_empty(), "expected non-empty live strings from self process");
        assert!(extracted.len() <= 80, "must respect max_results cap");
        assert!(
            extracted.iter().any(|m| m.encoding == "ascii"),
            "expected live ASCII strings in self process"
        );
        assert!(
            extracted.iter().any(|m| m.encoding == "utf16le"),
            "expected live UTF-16LE strings in self process"
        );
        let mut uniq = HashSet::new();
        for m in &extracted {
            assert!(m.address.starts_with("0x") && m.address.len() == 18);
            assert!(m.text.len() >= 12);
            assert!(uniq.insert(m.text.clone()), "duplicate extracted string: {}", m.text);
        }
    }
}
