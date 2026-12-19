//! Strictly read-only universal discovery of installed Windows browsers
//! (Windows Registry `StartMenuInternet` + `App Paths` + well-known install roots across
//! Chrome, Edge, Firefox, Brave, Vivaldi, Opera, 360安全, 360极速, QQ浏览器, 搜狗高速,
//! UC浏览器, 2345加速, 猎豹安全, 百分浏览器, 星愿浏览器, Waterfox,
//! LibreWolf, and arbitrary registered browsers) and their existing User Data profiles.

use avk_core::kernels::capability_matrix;
use avk_core::model::{KernelKind, KernelRecord, ProfileInspection};
use avk_core::recipes::{inspect_profile_dir, probe_browser_binary};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Read-only summary of an existing installed browser profile directory on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredBrowserProfile {
    pub id: String,
    pub browser_name: String,
    pub kernel_kind: KernelKind,
    pub profile_dir: String,
    pub inspection: ProfileInspection,
}

#[derive(Debug, Clone)]
struct BrowserCandidate {
    exe_path: PathBuf,
    display_name_hint: Option<String>,
    preferred_id_slug: Option<String>,
}

const APP_PATHS_EXES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "vivaldi.exe",
    "opera.exe",
    "360se.exe",
    "360chrome.exe",
    "360chromex.exe",
    "QQBrowser.exe",
    "SogouExplorer.exe",
    "UCBrowser.exe",
    "2345Explorer.exe",
    "liebao.exe",
    "twinkstar.exe",
    "waterfox.exe",
    "librewolf.exe",
];

/// Strictly read-only discovery of installed browsers on Windows via:
/// 1. Registry `StartMenuInternet` (HKLM, HKCU, HKLM WOW6432Node)
/// 2. Registry `App Paths` (HKLM, HKCU, HKLM WOW6432Node)
/// 3. Well-known install paths across mainstream, domestic, and regional browsers
///
/// Deduplicates by case-insensitive normalized absolute path and classifies every
/// discovered binary via `avk_core::recipes::probe_browser_binary`.
pub fn discover_installed_browsers() -> Vec<KernelRecord> {
    let mut candidates: Vec<BrowserCandidate> = Vec::new();

    // 1. Well-known install paths (provide crisp friendly names & canonical slugs first)
    candidates.extend(collect_well_known_candidates());

    // 2. Windows Registry StartMenuInternet (discovers ANY browser registered with Windows)
    candidates.extend(discover_registry_start_menu_internet());

    // 3. Windows Registry App Paths (discovers custom-directory installs of common/domestic browsers)
    candidates.extend(discover_registry_app_paths());

    classify_discovered_candidates(candidates)
}

fn collect_well_known_candidates() -> Vec<BrowserCandidate> {
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let app_data = std::env::var("APPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let pf86 =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());

    let specs: Vec<(&str, &str, Vec<PathBuf>)> = vec![
        (
            "chrome",
            "Google Chrome",
            vec![
                PathBuf::from(&pf).join(r"Google\Chrome\Application\chrome.exe"),
                PathBuf::from(&pf86).join(r"Google\Chrome\Application\chrome.exe"),
                PathBuf::from(&local_app).join(r"Google\Chrome\Application\chrome.exe"),
            ],
        ),
        (
            "edge",
            "Microsoft Edge",
            vec![
                PathBuf::from(&pf86).join(r"Microsoft\Edge\Application\msedge.exe"),
                PathBuf::from(&pf).join(r"Microsoft\Edge\Application\msedge.exe"),
            ],
        ),
        (
            "firefox",
            "Mozilla Firefox",
            vec![
                PathBuf::from(&pf).join(r"Mozilla Firefox\firefox.exe"),
                PathBuf::from(&pf86).join(r"Mozilla Firefox\firefox.exe"),
            ],
        ),
        (
            "brave",
            "Brave Browser",
            vec![
                PathBuf::from(&pf).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
                PathBuf::from(&pf86).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
                PathBuf::from(&local_app)
                    .join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
            ],
        ),
        (
            "vivaldi",
            "Vivaldi",
            vec![
                PathBuf::from(&local_app).join(r"Vivaldi\Application\vivaldi.exe"),
                PathBuf::from(&pf).join(r"Vivaldi\Application\vivaldi.exe"),
            ],
        ),
        (
            "opera",
            "Opera",
            vec![
                PathBuf::from(&local_app).join(r"Programs\Opera\opera.exe"),
                PathBuf::from(&local_app).join(r"Programs\Opera\launcher.exe"),
                PathBuf::from(&pf).join(r"Opera\opera.exe"),
                PathBuf::from(&pf).join(r"Opera\launcher.exe"),
            ],
        ),
        (
            "opera-gx",
            "Opera GX",
            vec![
                PathBuf::from(&local_app).join(r"Programs\Opera GX\opera.exe"),
                PathBuf::from(&local_app).join(r"Programs\Opera GX\launcher.exe"),
            ],
        ),
        (
            "360se",
            "360安全浏览器",
            vec![
                PathBuf::from(&app_data).join(r"360se6\Application\360se.exe"),
                PathBuf::from(&local_app).join(r"360se6\Application\360se.exe"),
                PathBuf::from(&pf86).join(r"360\360se6\Application\360se.exe"),
                PathBuf::from(&pf).join(r"360\360se6\Application\360se.exe"),
            ],
        ),
        (
            "360chrome",
            "360极速浏览器",
            vec![
                PathBuf::from(&local_app).join(r"360Chrome\Chrome\Application\360chrome.exe"),
                PathBuf::from(&pf86).join(r"360\360Chrome\Chrome\Application\360chrome.exe"),
                PathBuf::from(&pf).join(r"360\360Chrome\Chrome\Application\360chrome.exe"),
            ],
        ),
        (
            "360chromex",
            "360极速浏览器X",
            vec![
                PathBuf::from(&local_app).join(r"360ChromeX\Chrome\Application\360chromex.exe"),
                PathBuf::from(&pf).join(r"360\360ChromeX\Chrome\Application\360chromex.exe"),
                PathBuf::from(&pf86).join(r"360\360ChromeX\Chrome\Application\360chromex.exe"),
            ],
        ),
        (
            "qqbrowser",
            "QQ浏览器",
            vec![
                PathBuf::from(&pf86).join(r"Tencent\QQBrowser\QQBrowser.exe"),
                PathBuf::from(&pf).join(r"Tencent\QQBrowser\QQBrowser.exe"),
                PathBuf::from(&local_app).join(r"Tencent\QQBrowser\QQBrowser.exe"),
            ],
        ),
        (
            "sogou",
            "搜狗高速浏览器",
            vec![
                PathBuf::from(&local_app).join(r"SogouExplorer\SogouExplorer.exe"),
                PathBuf::from(&pf86).join(r"SogouExplorer\SogouExplorer.exe"),
                PathBuf::from(&pf).join(r"SogouExplorer\SogouExplorer.exe"),
            ],
        ),
        (
            "ucbrowser",
            "UC浏览器",
            vec![
                PathBuf::from(&pf86).join(r"UCBrowser\Application\UCBrowser.exe"),
                PathBuf::from(&pf).join(r"UCBrowser\Application\UCBrowser.exe"),
                PathBuf::from(&local_app).join(r"UCBrowser\Application\UCBrowser.exe"),
            ],
        ),
        (
            "2345explorer",
            "2345加速浏览器",
            vec![
                PathBuf::from(&pf86).join(r"2345Soft\2345Explorer\2345Explorer.exe"),
                PathBuf::from(&pf).join(r"2345Soft\2345Explorer\2345Explorer.exe"),
                PathBuf::from(&local_app).join(r"2345Explorer\Application\2345Explorer.exe"),
            ],
        ),
        (
            "liebao",
            "猎豹安全浏览器",
            vec![
                PathBuf::from(&local_app).join(r"liebao\liebao.exe"),
                PathBuf::from(&pf86).join(r"liebao\liebao.exe"),
                PathBuf::from(&pf).join(r"liebao\liebao.exe"),
            ],
        ),
        (
            "centbrowser",
            "百分浏览器 (CentBrowser)",
            vec![
                PathBuf::from(&local_app).join(r"CentBrowser\Application\chrome.exe"),
                PathBuf::from(&pf).join(r"CentBrowser\Application\chrome.exe"),
                PathBuf::from(&pf86).join(r"CentBrowser\Application\chrome.exe"),
            ],
        ),
        (
            "twinkstar",
            "星愿浏览器 (Twinkstar)",
            vec![
                PathBuf::from(&local_app).join(r"Twinkstar\Application\twinkstar.exe"),
                PathBuf::from(&pf).join(r"Twinkstar\Application\twinkstar.exe"),
                PathBuf::from(&pf86).join(r"Twinkstar\Application\twinkstar.exe"),
            ],
        ),
        (
            "waterfox",
            "Waterfox",
            vec![
                PathBuf::from(&pf).join(r"Waterfox\waterfox.exe"),
                PathBuf::from(&local_app).join(r"Waterfox\waterfox.exe"),
            ],
        ),
        (
            "librewolf",
            "LibreWolf",
            vec![
                PathBuf::from(&pf).join(r"LibreWolf\librewolf.exe"),
                PathBuf::from(&local_app).join(r"LibreWolf\librewolf.exe"),
            ],
        ),
    ];

    let mut out = Vec::new();
    for (slug, display_name, paths) in specs {
        for p in paths {
            if p.is_file() {
                out.push(BrowserCandidate {
                    exe_path: p,
                    display_name_hint: Some(display_name.to_string()),
                    preferred_id_slug: Some(slug.to_string()),
                });
            }
        }
    }
    out
}

fn classify_discovered_candidates(candidates: Vec<BrowserCandidate>) -> Vec<KernelRecord> {
    let mut found = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut used_ids: HashSet<String> = HashSet::new();

    for cand in candidates {
        if !cand.exe_path.is_file() {
            continue;
        }
        let exe_file_low = cand
            .exe_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        // Skip deprecated IE11 stub which redirects to Edge on Windows 10/11
        if exe_file_low == "iexplore.exe" {
            continue;
        }

        let normalized = normalize_exe_path(&cand.exe_path);
        let dedup_key = normalized.to_string_lossy().to_lowercase();
        if !seen_paths.insert(dedup_key) {
            continue;
        }

        let probe = match probe_browser_binary(&normalized, &[]) {
            Ok(p) => p,
            Err(_) => continue,
        };

        let kind = probe.synthesized_recipe.kernel_kind;
        let recipe_id = probe.matched_recipe_id.clone().or_else(|| {
            match probe.engine_family.as_str() {
                "dualcore_chromium" => Some("universal-dualcore".into()),
                "chromium" => Some("portable-chromium".into()),
                "electron_cef" => Some("electron-generic".into()),
                "gecko" => Some("firefox-gecko".into()),
                "webkit" => Some("webkit-playwright".into()),
                _ => None,
            }
        });

        let clean_hint = cand
            .display_name_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && !s.starts_with('@')
                    && !s.to_lowercase().ends_with(".exe")
            })
            .map(ToString::to_string);

        let name = clean_hint.unwrap_or_else(|| {
            if !probe.synthesized_recipe.name.trim().is_empty() {
                probe.synthesized_recipe.name.clone()
            } else {
                normalized
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Browser")
                    .to_string()
            }
        });

        let base_slug = cand.preferred_id_slug.unwrap_or_else(|| {
            let stem = normalized
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("browser");
            slugify_id(stem)
        });
        let mut id = format!("sys:{base_slug}");
        if !used_ids.insert(id.clone()) {
            let mut idx = 2usize;
            loop {
                let candidate_id = format!("sys:{base_slug}-{idx}");
                if used_ids.insert(candidate_id.clone()) {
                    id = candidate_id;
                    break;
                }
                idx += 1;
            }
        }

        let install_dir = normalized
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let version = detect_version_hint(&normalized);
        let verified = probe.synthesized_recipe.verification_status == "verified"
            || probe.matched_recipe_id.is_some();

        found.push(KernelRecord {
            id,
            name,
            kind,
            source: "system".into(),
            version,
            executable_path: normalized.to_string_lossy().to_string(),
            install_dir,
            recipe_id,
            verified,
            capabilities: capability_matrix(kind),
        });
    }

    found
}

fn normalize_exe_path(path: &Path) -> PathBuf {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canon.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        canon
    }
}

fn slugify_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "browser".into()
    } else {
        trimmed
    }
}

/// Expand Windows `%VAR%` environment placeholders case-insensitively.
fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '%') {
                let end = i + 1 + rel_end;
                let var_name: String = chars[i + 1..end].iter().collect();
                if !var_name.is_empty() {
                    let val = std::env::var(&var_name).ok().or_else(|| {
                        std::env::vars()
                            .find(|(k, _)| k.eq_ignore_ascii_case(&var_name))
                            .map(|(_, v)| v)
                    });
                    if let Some(v) = val {
                        out.push_str(&v);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Parse a Windows registry `shell\open\command` or `App Paths` string into an executable `PathBuf`.
/// Handles quoted paths (`"C:\Program Files\...\chrome.exe" -- "%1"`), unquoted paths with spaces
/// (`C:\Program Files (x86)\...\msedge.exe %1`), and `%ENVVAR%` placeholders.
fn parse_command_exe_path(raw: &str) -> Option<PathBuf> {
    let expanded = expand_env_vars(raw);
    let trimmed = expanded.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Quoted executable path
    if let Some(rest) = trimmed.strip_prefix('"') {
        let exe_part = rest.split('"').next().unwrap_or("").trim();
        if !exe_part.is_empty() {
            return Some(PathBuf::from(exe_part));
        }
    }

    // 2. Unquoted path containing `.exe` (supports embedded spaces before `.exe`)
    let lower = trimmed.to_lowercase();
    let mut search_from = 0usize;
    while let Some(rel_idx) = lower[search_from..].find(".exe") {
        let end_idx = search_from + rel_idx + 4;
        let next_ch = trimmed[end_idx..].chars().next();
        if next_ch.is_none() || next_ch.map(|c| c.is_whitespace() || c == '"').unwrap_or(false) {
            let candidate = trimmed[..end_idx].trim().trim_matches('"');
            if !candidate.is_empty() {
                return Some(PathBuf::from(candidate));
            }
        }
        search_from = end_idx;
    }

    // 3. Fallback: first whitespace token
    let first = trimmed.split_whitespace().next()?.trim_matches('"');
    if first.is_empty() {
        None
    } else {
        Some(PathBuf::from(first))
    }
}

#[cfg(windows)]
pub(crate) fn read_reg_string_value(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: Option<&str>,
) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };

    let sub_w: Vec<u16> = OsStr::new(subkey).encode_wide().chain(Some(0)).collect();
    let val_w: Option<Vec<u16>> =
        value_name.map(|v| OsStr::new(v).encode_wide().chain(Some(0)).collect());
    let val_ptr = val_w
        .as_ref()
        .map(|v| v.as_ptr())
        .unwrap_or(std::ptr::null());

    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
            return None;
        }
        let mut val_type: u32 = 0;
        let mut cb: u32 = 0;
        let rc_size = RegQueryValueExW(
            h,
            val_ptr,
            std::ptr::null_mut(),
            &mut val_type,
            std::ptr::null_mut(),
            &mut cb,
        );
        if rc_size != ERROR_SUCCESS || cb < 2 || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
            RegCloseKey(h);
            return None;
        }
        let mut buf = vec![0u16; (cb as usize / 2) + 2];
        let mut cb2 = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            h,
            val_ptr,
            std::ptr::null_mut(),
            &mut val_type,
            buf.as_mut_ptr() as *mut u8,
            &mut cb2,
        );
        RegCloseKey(h);
        if rc != ERROR_SUCCESS || cb2 < 2 {
            return None;
        }
        let n = (cb2 as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if s.is_empty() {
            None
        } else if val_type == REG_EXPAND_SZ {
            Some(expand_env_vars(&s))
        } else {
            Some(s)
        }
    }
}

#[cfg(windows)]
fn enum_reg_subkeys(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Vec<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, KEY_READ,
    };

    let sub_w: Vec<u16> = OsStr::new(subkey).encode_wide().chain(Some(0)).collect();
    let mut names = Vec::new();

    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
            return names;
        }
        let mut index: u32 = 0;
        let mut name_buf = vec![0u16; 512];
        loop {
            let mut len = name_buf.len() as u32;
            let rc = RegEnumKeyExW(
                h,
                index,
                name_buf.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_SUCCESS && len > 0 {
                let s = String::from_utf16_lossy(&name_buf[..(len as usize)]);
                if !s.trim().is_empty() {
                    names.push(s);
                }
            }
            index = index.saturating_add(1);
            if index > 2048 {
                break;
            }
        }
        RegCloseKey(h);
    }

    names
}

#[cfg(windows)]
fn discover_registry_start_menu_internet() -> Vec<BrowserCandidate> {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let roots: &[(HKEY, &str)] = &[
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Clients\StartMenuInternet"),
        (HKEY_CURRENT_USER, r"SOFTWARE\Clients\StartMenuInternet"),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Clients\StartMenuInternet",
        ),
    ];

    let mut out = Vec::new();
    for &(hive, base_path) in roots {
        for browser_key in enum_reg_subkeys(hive, base_path) {
            let key_path = format!(r"{base_path}\{browser_key}");
            let cmd_path = format!(r"{key_path}\shell\open\command");
            let Some(cmd_raw) = read_reg_string_value(hive, &cmd_path, None) else {
                continue;
            };
            let Some(exe_path) = parse_command_exe_path(&cmd_raw) else {
                continue;
            };
            let cap_path = format!(r"{key_path}\Capabilities");
            let display_name = read_reg_string_value(hive, &cap_path, Some("ApplicationName"))
                .filter(|s| !s.starts_with('@'))
                .or_else(|| read_reg_string_value(hive, &key_path, None).filter(|s| !s.starts_with('@')));

            out.push(BrowserCandidate {
                exe_path,
                display_name_hint: display_name,
                preferred_id_slug: None,
            });
        }
    }
    out
}

#[cfg(not(windows))]
fn discover_registry_start_menu_internet() -> Vec<BrowserCandidate> {
    Vec::new()
}

#[cfg(windows)]
fn discover_registry_app_paths() -> Vec<BrowserCandidate> {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let roots: &[(HKEY, &str)] = &[
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
        ),
        (
            HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths",
        ),
    ];

    let mut out = Vec::new();
    for &(hive, base_path) in roots {
        for exe_name in APP_PATHS_EXES {
            let subkey = format!(r"{base_path}\{exe_name}");
            let parsed = read_reg_string_value(hive, &subkey, None)
                .and_then(|v| parse_command_exe_path(&v))
                .or_else(|| {
                    read_reg_string_value(hive, &subkey, Some("Path")).map(|dir| {
                        let clean_dir = expand_env_vars(dir.trim().trim_matches('"'));
                        PathBuf::from(clean_dir).join(exe_name)
                    })
                });
            if let Some(exe_path) = parsed {
                out.push(BrowserCandidate {
                    exe_path,
                    display_name_hint: None,
                    preferred_id_slug: None,
                });
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn discover_registry_app_paths() -> Vec<BrowserCandidate> {
    Vec::new()
}

fn parse_numeric_version_tuple(raw: &str) -> Option<Vec<u64>> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    Some(nums)
}

/// Strictly offline Chromium version discovery for Windows browsers.
///
/// NEVER executes `chrome.exe --version` (which launches a browser window on Windows).
/// Instead, inspects the directory containing `exe_path` for:
/// 1. Adjacent `<major.minor.build.patch>.manifest` files (highest numeric version), then
/// 2. Adjacent versioned subdirectories such as `144.0.7559.109/` (highest numeric version).
pub fn read_chromium_manifest_version(exe_path: &Path) -> Option<String> {
    let dir = if exe_path.is_dir() {
        exe_path
    } else {
        exe_path.parent()?
    };

    let entries = std::fs::read_dir(dir).ok()?;
    let mut manifest_versions: Vec<(Vec<u64>, String)> = Vec::new();
    let mut subdir_versions: Vec<(Vec<u64>, String)> = Vec::new();

    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        if path.is_file() {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".manifest") && name.len() > ".manifest".len() {
                let stem = &name[..name.len() - ".manifest".len()];
                if let Some(tuple) = parse_numeric_version_tuple(stem) {
                    manifest_versions.push((tuple, stem.to_string()));
                }
            }
        } else if path.is_dir() {
            if let Some(tuple) = parse_numeric_version_tuple(&name) {
                subdir_versions.push((tuple, name));
            }
        }
    }

    if !manifest_versions.is_empty() {
        manifest_versions.sort_by(|a, b| a.0.cmp(&b.0));
        return manifest_versions.pop().map(|(_, v)| v);
    }

    if !subdir_versions.is_empty() {
        subdir_versions.sort_by(|a, b| a.0.cmp(&b.0));
        return subdir_versions.pop().map(|(_, v)| v);
    }

    None
}

fn detect_version_hint(exe: &Path) -> String {
    if let Some(ver) = read_chromium_manifest_version(exe) {
        return ver;
    }
    "system".into()
}

/// Strictly read-only discovery of existing desktop browser profile directories
/// (Chrome, Edge, Firefox, Brave, Vivaldi, Opera, 360极速, 360安全, QQ浏览器, 搜狗,
/// UC, 2345, 猎豹, CentBrowser, Twinkstar) with `ProfileInspection` summaries.
pub fn discover_browser_profiles() -> Vec<DiscoveredBrowserProfile> {
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let app_data = std::env::var("APPDATA").unwrap_or_default();
    discover_browser_profiles_in(&local_app, &app_data)
}

fn discover_browser_profiles_in(local_app: &str, app_data: &str) -> Vec<DiscoveredBrowserProfile> {
    let mut found = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let mut try_add = |id: String, browser_name: String, kind: KernelKind, path: PathBuf| {
        if !path.is_dir() {
            return;
        }
        let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canon) {
            return;
        }
        if let Ok(mut inspection) = inspect_profile_dir(&path) {
            inspection.detected_kind = kind;
            found.push(DiscoveredBrowserProfile {
                id,
                browser_name,
                kernel_kind: kind,
                profile_dir: path.to_string_lossy().to_string(),
                inspection,
            });
        }
    };

    if !local_app.trim().is_empty() {
        let local = Path::new(local_app);
        let local_profiles: &[(&str, &str, KernelKind, &str)] = &[
            ("profile:chrome", "Google Chrome", KernelKind::ExternalChromium, r"Google\Chrome\User Data"),
            ("profile:edge", "Microsoft Edge", KernelKind::ExternalChromium, r"Microsoft\Edge\User Data"),
            ("profile:brave", "Brave Browser", KernelKind::ExternalChromium, r"BraveSoftware\Brave-Browser\User Data"),
            ("profile:vivaldi", "Vivaldi", KernelKind::ExternalChromium, r"Vivaldi\User Data"),
            ("profile:360-chrome", "360极速浏览器", KernelKind::ExternalChromium, r"360Chrome\Chrome\User Data"),
            ("profile:360-chromex", "360极速浏览器X", KernelKind::ExternalChromium, r"360ChromeX\Chrome\User Data"),
            ("profile:360-se-local", "360安全浏览器 (Local)", KernelKind::ExternalChromium, r"360se6\User Data"),
            ("profile:qq-browser", "QQ浏览器", KernelKind::ExternalChromium, r"Tencent\QQBrowser\User Data"),
            ("profile:sogou-local", "搜狗高速浏览器 (Local)", KernelKind::ExternalChromium, r"SogouExplorer\User Data"),
            ("profile:uc-browser", "UC浏览器", KernelKind::ExternalChromium, r"UCBrowser\User Data"),
            ("profile:uc-browser-i18n", "UC浏览器 (i18n)", KernelKind::ExternalChromium, r"UCBrowser\User Data_i18n"),
            ("profile:2345-explorer", "2345加速浏览器", KernelKind::ExternalChromium, r"2345Explorer\User Data"),
            ("profile:cent-browser", "百分浏览器 (CentBrowser)", KernelKind::ExternalChromium, r"CentBrowser\User Data"),
            ("profile:liebao", "猎豹安全浏览器", KernelKind::ExternalChromium, r"liebao\User Data"),
            ("profile:twinkstar", "星愿浏览器 (Twinkstar)", KernelKind::ExternalChromium, r"Twinkstar\User Data"),
        ];
        for &(id, name, kind, rel) in local_profiles {
            try_add(id.into(), name.into(), kind, local.join(rel));
        }
    }

    if !app_data.trim().is_empty() {
        let roaming = Path::new(app_data);
        let roaming_profiles: &[(&str, &str, KernelKind, &str)] = &[
            ("profile:opera", "Opera", KernelKind::ExternalChromium, r"Opera Software\Opera Stable"),
            ("profile:opera-gx", "Opera GX", KernelKind::ExternalChromium, r"Opera Software\Opera GX Stable"),
            ("profile:360-se", "360安全浏览器", KernelKind::ExternalChromium, r"360se6\User Data"),
            ("profile:sogou", "搜狗高速浏览器", KernelKind::ExternalChromium, r"SogouExplorer"),
            ("profile:liebao-roaming", "猎豹安全浏览器 (Roaming)", KernelKind::ExternalChromium, r"liebao\User Data"),
        ];
        for &(id, name, kind, rel) in roaming_profiles {
            try_add(id.into(), name.into(), kind, roaming.join(rel));
        }

        let ff_root = roaming.join(r"Mozilla\Firefox\Profiles");
        if ff_root.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&ff_root) {
                let mut ff_dirs: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_dir()
                            && (p.join("prefs.js").is_file()
                                || p.join("cookies.sqlite").is_file()
                                || p.join("places.sqlite").is_file())
                    })
                    .collect();
                ff_dirs.sort();
                for (idx, pdir) in ff_dirs.into_iter().enumerate() {
                    let pname = pdir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("default");
                    try_add(
                        format!("profile:firefox:{idx}:{pname}"),
                        format!("Mozilla Firefox ({pname})"),
                        KernelKind::Gecko,
                        pdir,
                    );
                }
            }
        }
    }

    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn discover_browser_profiles_reads_chrome_edge_firefox_without_mutation() {
        let tmp = tempdir().unwrap();
        let local = tmp.path().join("Local");
        let roaming = tmp.path().join("Roaming");

        let chrome_def = local.join(r"Google\Chrome\User Data\Default");
        std::fs::create_dir_all(&chrome_def).unwrap();
        std::fs::write(chrome_def.join("Preferences"), "{}").unwrap();

        let edge_def = local.join(r"Microsoft\Edge\User Data\Default");
        std::fs::create_dir_all(&edge_def).unwrap();
        std::fs::write(edge_def.join("Preferences"), "{}").unwrap();

        let ff_prof = roaming.join(r"Mozilla\Firefox\Profiles\abcd1234.default-release");
        std::fs::create_dir_all(&ff_prof).unwrap();
        std::fs::write(ff_prof.join("prefs.js"), "// firefox prefs").unwrap();

        let profiles = discover_browser_profiles_in(
            &local.to_string_lossy(),
            &roaming.to_string_lossy(),
        );
        assert_eq!(profiles.len(), 3);
        assert!(profiles.iter().any(|p| p.id == "profile:chrome"));
        assert!(profiles.iter().any(|p| p.id == "profile:edge"));
        assert!(profiles
            .iter()
            .any(|p| p.id.starts_with("profile:firefox:") && p.kernel_kind == KernelKind::Gecko));
    }

    #[test]
    fn discover_browser_profiles_scans_domestic_and_chromium_family_roots_read_only() {
        let tmp = tempdir().unwrap();
        let local = tmp.path().join("Local");
        let roaming = tmp.path().join("Roaming");

        for rel in [
            r"BraveSoftware\Brave-Browser\User Data\Default",
            r"Vivaldi\User Data\Default",
            r"360Chrome\Chrome\User Data\Default",
            r"Tencent\QQBrowser\User Data\Default",
            r"UCBrowser\User Data\Default",
            r"2345Explorer\User Data\Default",
            r"CentBrowser\User Data\Default",
        ] {
            let d = local.join(rel);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("Preferences"), "{}").unwrap();
        }
        for rel in [
            r"Opera Software\Opera Stable",
            r"360se6\User Data\Default",
            r"SogouExplorer",
        ] {
            let d = roaming.join(rel);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("Preferences"), "{}").unwrap();
        }

        let profiles = discover_browser_profiles_in(
            &local.to_string_lossy(),
            &roaming.to_string_lossy(),
        );
        for expected_id in [
            "profile:brave",
            "profile:vivaldi",
            "profile:opera",
            "profile:360-chrome",
            "profile:360-se",
            "profile:qq-browser",
            "profile:sogou",
            "profile:uc-browser",
            "profile:2345-explorer",
            "profile:cent-browser",
        ] {
            assert!(
                profiles.iter().any(|p| p.id == expected_id),
                "expected profile '{expected_id}' to be discovered"
            );
        }
    }

    #[test]
    fn parse_command_exe_path_handles_quoted_unquoted_and_args() {
        assert_eq!(
            parse_command_exe_path(r#""C:\Program Files\Google\Chrome\Application\chrome.exe" -- "%1""#),
            Some(PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"))
        );
        assert_eq!(
            parse_command_exe_path(r#"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe --single-argument %1"#),
            Some(PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"))
        );
        assert_eq!(
            parse_command_exe_path(r#""D:\Portable\360se6\Application\360se.exe""#),
            Some(PathBuf::from(r"D:\Portable\360se6\Application\360se.exe"))
        );
        assert_eq!(parse_command_exe_path("   "), None);
    }

    #[test]
    fn classify_discovered_candidates_deduplicates_and_probes_unlisted_browser() {
        let tmp = tempdir().unwrap();
        let custom_dir = tmp.path().join("MyCustomBrowser");
        std::fs::create_dir_all(&custom_dir).unwrap();
        let exe = custom_dir.join("MyCustom.exe");
        std::fs::write(&exe, b"bin").unwrap();
        std::fs::write(custom_dir.join("icudtl.dat"), b"icu").unwrap();
        std::fs::write(custom_dir.join("chrome.dll"), b"dll").unwrap();

        let dup_path = PathBuf::from(exe.to_string_lossy().to_uppercase());
        let records = classify_discovered_candidates(vec![
            BrowserCandidate {
                exe_path: exe.clone(),
                display_name_hint: Some("My Custom Registered Browser".into()),
                preferred_id_slug: None,
            },
            BrowserCandidate {
                exe_path: dup_path,
                display_name_hint: Some("Duplicate Entry".into()),
                preferred_id_slug: None,
            },
        ]);

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "My Custom Registered Browser");
        assert_eq!(records[0].kind, KernelKind::ExternalChromium);
        assert_eq!(records[0].recipe_id.as_deref(), Some("portable-chromium"));
    }

    #[test]
    fn read_chromium_manifest_version_reads_manifest_and_versioned_subdirs_offline() {
        // 1. Adjacent `<version>.manifest` files: picks highest numeric version (151 > 99)
        let tmp_manifest = tempdir().unwrap();
        let exe_manifest = tmp_manifest.path().join("chrome.exe");
        std::fs::write(&exe_manifest, b"stub").unwrap();
        std::fs::write(tmp_manifest.path().join("99.0.4844.51.manifest"), b"<xml/>").unwrap();
        std::fs::write(tmp_manifest.path().join("151.0.6900.12.manifest"), b"<xml/>").unwrap();
        std::fs::write(tmp_manifest.path().join("chrome.manifest"), b"<xml/>").unwrap();
        // Even if a stale higher/older subdir exists, active .manifest takes priority
        std::fs::create_dir_all(tmp_manifest.path().join("144.0.7559.109")).unwrap();

        assert_eq!(
            read_chromium_manifest_version(&exe_manifest).as_deref(),
            Some("151.0.6900.12")
        );
        assert_eq!(detect_version_hint(&exe_manifest), "151.0.6900.12");

        // 2. Fallback to versioned subdirectory when no `.manifest` file is present
        let tmp_subdir = tempdir().unwrap();
        let exe_subdir = tmp_subdir.path().join("msedge.exe");
        std::fs::write(&exe_subdir, b"stub").unwrap();
        std::fs::create_dir_all(tmp_subdir.path().join("99.0.1150.30")).unwrap();
        std::fs::create_dir_all(tmp_subdir.path().join("144.0.7559.109")).unwrap();
        std::fs::create_dir_all(tmp_subdir.path().join("SetupMetrics")).unwrap();

        assert_eq!(
            read_chromium_manifest_version(&exe_subdir).as_deref(),
            Some("144.0.7559.109")
        );
        assert_eq!(detect_version_hint(&exe_subdir), "144.0.7559.109");

        // 3. Empty directory with no manifest or versioned subdir yields None
        let tmp_empty = tempdir().unwrap();
        let exe_empty = tmp_empty.path().join("custom.exe");
        std::fs::write(&exe_empty, b"stub").unwrap();
        assert_eq!(read_chromium_manifest_version(&exe_empty), None);
        assert_eq!(detect_version_hint(&exe_empty), "system");
    }
}
