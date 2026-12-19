//! True Browser Component Deconstruction & Physical Slice Transplant.
//!
//! Strictly read-only inspection of Chromium (User Data `Default/` or direct profile root)
//! and Gecko profile directories into typed physical slices (`HomeSliceKind`), plus safe,
//! lock-skipping selective slice transplant into a target avatar directory without ever
//! mutating the source profile.

use crate::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Physical profile slices that can be inspected and selectively transplanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeSliceKind {
    Bookmarks,
    Preferences,
    Extensions,
    LocalStorage,
    IndexedDb,
    Cache,
    History,
    CookiesDb,
}

impl HomeSliceKind {
    pub const ALL: [HomeSliceKind; 8] = [
        HomeSliceKind::Bookmarks,
        HomeSliceKind::Preferences,
        HomeSliceKind::Extensions,
        HomeSliceKind::LocalStorage,
        HomeSliceKind::IndexedDb,
        HomeSliceKind::Cache,
        HomeSliceKind::History,
        HomeSliceKind::CookiesDb,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            HomeSliceKind::Bookmarks => "bookmarks",
            HomeSliceKind::Preferences => "preferences",
            HomeSliceKind::Extensions => "extensions",
            HomeSliceKind::LocalStorage => "local_storage",
            HomeSliceKind::IndexedDb => "indexed_db",
            HomeSliceKind::Cache => "cache",
            HomeSliceKind::History => "history",
            HomeSliceKind::CookiesDb => "cookies_db",
        }
    }
}

/// Inspection report for a single physical slice inside a browser profile directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeSliceReport {
    pub kind: HomeSliceKind,
    pub exists: bool,
    pub rel_path: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub portable: bool,
    pub note: String,
}

/// Read-only deconstruction summary of a browser profile directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeconstructedHome {
    pub source_dir: String,
    /// `"chromium"` | `"gecko"` | `"unknown"`
    pub engine_guess: String,
    pub total_bytes: u64,
    pub slices: Vec<HomeSliceReport>,
}

/// Summary of a physical slice transplant operation from `source_dir` into `target_dir`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransplantReport {
    pub source_dir: String,
    pub target_dir: String,
    pub copied_slices: Vec<HomeSliceKind>,
    pub skipped_slices: Vec<String>,
    pub files_copied: usize,
    pub bytes_copied: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProfileLayout {
    /// Chromium User Data directory containing a `Default/` profile folder.
    ChromiumDefault,
    /// Direct Chromium profile folder (e.g. `Bookmarks` / `Preferences` sit directly in `source_dir`).
    ChromiumDirect,
    /// Firefox / Gecko profile folder (`places.sqlite`, `prefs.js`, `user.js`, `extensions`, `storage`).
    Gecko,
    /// Empty or unrecognized directory layout.
    Unknown,
}

fn detect_layout(source_dir: &Path) -> ProfileLayout {
    if source_dir.join("Default").is_dir() || source_dir.join("Local State").is_file() {
        return ProfileLayout::ChromiumDefault;
    }

    // Check unambiguous Gecko profile files first (avoids NTFS/APFS case-insensitive collision
    // between Chromium `Extensions` and Gecko `extensions`).
    let gecko_files = [
        "places.sqlite",
        "prefs.js",
        "user.js",
        "cookies.sqlite",
        "compatibility.ini",
    ];
    if gecko_files.iter().any(|m| source_dir.join(m).is_file()) {
        return ProfileLayout::Gecko;
    }

    let chromium_direct_markers = [
        "Bookmarks",
        "Preferences",
        "History",
        "Network/Cookies",
        "Cookies",
        "Local Storage",
        "IndexedDB",
    ];
    if chromium_direct_markers
        .iter()
        .any(|m| source_dir.join(m).exists())
    {
        return ProfileLayout::ChromiumDirect;
    }

    if source_dir.join("storage").is_dir() {
        return ProfileLayout::Gecko;
    }

    // Disambiguate bare `Extensions` vs `extensions` using actual directory entry casing.
    if let Ok(entries) = std::fs::read_dir(source_dir) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    if name == "Extensions" {
                        return ProfileLayout::ChromiumDirect;
                    }
                    if name == "extensions" {
                        return ProfileLayout::Gecko;
                    }
                }
            }
        }
    }

    ProfileLayout::Unknown
}

fn has_chrome_abe_key(source_dir: &Path) -> bool {
    let candidates = [
        source_dir.join("Local State"),
        source_dir
            .parent()
            .map(|p| p.join("Local State"))
            .unwrap_or_default(),
    ];
    for c in candidates {
        if c.is_file() {
            if let Ok(content) = std::fs::read_to_string(&c) {
                if content.contains("app_bound_encrypted_key") {
                    return true;
                }
            }
        }
    }
    false
}

fn measure_path(path: &Path) -> (usize, u64) {
    if path.is_file() {
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        return (1, len);
    }
    if path.is_dir() {
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in WalkDir::new(path).into_iter().flatten() {
            if entry.file_type().is_file() {
                count += 1;
                bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
        return (count, bytes);
    }
    (0, 0)
}

fn measure_total_dir_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    for entry in WalkDir::new(dir).into_iter().flatten() {
        if entry.file_type().is_file() {
            total = total.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
        }
    }
    total
}

fn prefix_rel(layout: ProfileLayout, sub: &str) -> String {
    match layout {
        ProfileLayout::ChromiumDefault => format!("Default/{sub}"),
        _ => sub.to_string(),
    }
}

fn chromium_base_dir(source_dir: &Path, layout: ProfileLayout) -> PathBuf {
    match layout {
        ProfileLayout::ChromiumDefault => source_dir.join("Default"),
        _ => source_dir.to_path_buf(),
    }
}

fn is_transient_lock_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let low = name.to_ascii_lowercase();
    low == "lock"
        || low == "lockfile"
        || low == "parent.lock"
        || low == ".parentlock"
        || low == "singletonlock"
        || low == "singletoncookie"
        || low == "singletonsocket"
        || low.ends_with(".lock")
        || low.ends_with(".lck")
}

/// Strictly read-only inspection of a browser profile directory into physical component slices.
///
/// Supports Chromium User Data (`Default/...`), direct Chromium profile roots (`Bookmarks`,
/// `Preferences`, etc. directly inside `source_dir`), and Gecko (`places.sqlite`, `prefs.js`,
/// `user.js`, `extensions`, `storage`).
pub fn deconstruct_home_dir(source_dir: &Path) -> Result<DeconstructedHome> {
    if !source_dir.is_dir() {
        return Err(AvkError::NotFound(format!(
            "source profile directory not found: {}",
            source_dir.display()
        )));
    }

    let layout = detect_layout(source_dir);
    let engine_guess = match layout {
        ProfileLayout::ChromiumDefault | ProfileLayout::ChromiumDirect => "chromium".to_string(),
        ProfileLayout::Gecko => "gecko".to_string(),
        ProfileLayout::Unknown => "unknown".to_string(),
    };

    let abe_detected = matches!(
        layout,
        ProfileLayout::ChromiumDefault | ProfileLayout::ChromiumDirect
    ) && has_chrome_abe_key(source_dir);

    let mut slices = Vec::with_capacity(HomeSliceKind::ALL.len());
    for kind in HomeSliceKind::ALL {
        slices.push(inspect_slice(source_dir, layout, kind, abe_detected));
    }

    let total_bytes = measure_total_dir_bytes(source_dir);

    Ok(DeconstructedHome {
        source_dir: source_dir.to_string_lossy().to_string(),
        engine_guess,
        total_bytes,
        slices,
    })
}

fn inspect_slice(
    source_dir: &Path,
    layout: ProfileLayout,
    kind: HomeSliceKind,
    abe_detected: bool,
) -> HomeSliceReport {
    match layout {
        ProfileLayout::ChromiumDefault | ProfileLayout::ChromiumDirect => {
            let base = chromium_base_dir(source_dir, layout);
            match kind {
                HomeSliceKind::Bookmarks => {
                    let p = base.join("Bookmarks");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_file(),
                        rel_path: prefix_rel(layout, "Bookmarks"),
                        file_count,
                        total_bytes,
                        portable: true,
                        note: "Chromium JSON bookmarks store".into(),
                    }
                }
                HomeSliceKind::Preferences => {
                    let p = base.join("Preferences");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_file(),
                        rel_path: prefix_rel(layout, "Preferences"),
                        file_count,
                        total_bytes,
                        portable: true,
                        note: "Chromium JSON preferences".into(),
                    }
                }
                HomeSliceKind::Extensions => {
                    let p = base.join("Extensions");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_dir(),
                        rel_path: prefix_rel(layout, "Extensions"),
                        file_count,
                        total_bytes,
                        portable: true,
                        note: "Installed Chromium extensions directory".into(),
                    }
                }
                HomeSliceKind::LocalStorage => {
                    let p = base.join("Local Storage");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_dir(),
                        rel_path: prefix_rel(layout, "Local Storage"),
                        file_count,
                        total_bytes,
                        portable: true,
                        note: "Chromium Local Storage (LevelDB; transient LOCK skipped on transplant)"
                            .into(),
                    }
                }
                HomeSliceKind::IndexedDb => {
                    let p = base.join("IndexedDB");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_dir(),
                        rel_path: prefix_rel(layout, "IndexedDB"),
                        file_count,
                        total_bytes,
                        portable: true,
                        note: "Chromium IndexedDB storage (transient LOCK skipped on transplant)"
                            .into(),
                    }
                }
                HomeSliceKind::Cache => {
                    let p = base.join("Cache");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_dir(),
                        rel_path: prefix_rel(layout, "Cache"),
                        file_count,
                        total_bytes,
                        portable: false,
                        note: "Volatile HTTP disk cache (optional; regenerated automatically)".into(),
                    }
                }
                HomeSliceKind::History => {
                    let p = base.join("History");
                    let (file_count, total_bytes) = measure_path(&p);
                    HomeSliceReport {
                        kind,
                        exists: p.is_file(),
                        rel_path: prefix_rel(layout, "History"),
                        file_count,
                        total_bytes,
                        portable: true,
                        note: "Chromium History SQLite database".into(),
                    }
                }
                HomeSliceKind::CookiesDb => {
                    let net_cookies = base.join("Network").join("Cookies");
                    let legacy_cookies = base.join("Cookies");
                    let (p, rel_sub) = if net_cookies.is_file() {
                        (net_cookies, "Network/Cookies")
                    } else if legacy_cookies.is_file() {
                        (legacy_cookies, "Cookies")
                    } else {
                        (net_cookies, "Network/Cookies")
                    };
                    let (file_count, total_bytes) = measure_path(&p);
                    let note = if abe_detected {
                        "WARNING: Chrome 127+ App-Bound Encryption (ABE) key detected in Local State; raw Cookies DB is bound to the original browser binary/OS context and is NOT portable. Prefer CDP semantic cookie snapshot/export."
                            .to_string()
                    } else {
                        "WARNING: Chrome 127+ App-Bound Encryption (ABE) and DPAPI bind raw Chromium Cookies DB to the original browser/user context; prefer CDP semantic cookie export for reliable portability."
                            .to_string()
                    };
                    HomeSliceReport {
                        kind,
                        exists: p.is_file(),
                        rel_path: prefix_rel(layout, rel_sub),
                        file_count,
                        total_bytes,
                        portable: false,
                        note,
                    }
                }
            }
        }
        ProfileLayout::Gecko => match kind {
            HomeSliceKind::Bookmarks => {
                let p = source_dir.join("places.sqlite");
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.is_file(),
                    rel_path: "places.sqlite".into(),
                    file_count,
                    total_bytes,
                    portable: true,
                    note: "Gecko places.sqlite (bookmarks and history database)".into(),
                }
            }
            HomeSliceKind::Preferences => {
                let prefs = source_dir.join("prefs.js");
                let user = source_dir.join("user.js");
                let mut names = Vec::new();
                let mut files = 0usize;
                let mut bytes = 0u64;
                if prefs.is_file() {
                    let (c, b) = measure_path(&prefs);
                    files += c;
                    bytes = bytes.saturating_add(b);
                    names.push("prefs.js");
                }
                if user.is_file() {
                    let (c, b) = measure_path(&user);
                    files += c;
                    bytes = bytes.saturating_add(b);
                    names.push("user.js");
                }
                let exists = !names.is_empty();
                let rel_path = if exists {
                    names.join(", ")
                } else {
                    "prefs.js".into()
                };
                HomeSliceReport {
                    kind,
                    exists,
                    rel_path,
                    file_count: files,
                    total_bytes: bytes,
                    portable: true,
                    note: "Gecko prefs.js / user.js preferences".into(),
                }
            }
            HomeSliceKind::Extensions => {
                let p = source_dir.join("extensions");
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.is_dir(),
                    rel_path: "extensions".into(),
                    file_count,
                    total_bytes,
                    portable: true,
                    note: "Gecko extensions directory".into(),
                }
            }
            HomeSliceKind::LocalStorage => {
                let webapps = source_dir.join("webappsstore.sqlite");
                let storage = source_dir.join("storage");
                let (p, rel) = if webapps.is_file() {
                    (webapps, "webappsstore.sqlite")
                } else {
                    (storage, "storage")
                };
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.exists(),
                    rel_path: rel.into(),
                    file_count,
                    total_bytes,
                    portable: true,
                    note: "Gecko site storage / LocalStorage".into(),
                }
            }
            HomeSliceKind::IndexedDb => {
                let storage_def = source_dir.join("storage").join("default");
                let storage = source_dir.join("storage");
                let (p, rel) = if storage_def.is_dir() {
                    (storage_def, "storage/default")
                } else {
                    (storage, "storage")
                };
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.is_dir(),
                    rel_path: rel.into(),
                    file_count,
                    total_bytes,
                    portable: true,
                    note: "Gecko IndexedDB / origin storage directory".into(),
                }
            }
            HomeSliceKind::Cache => {
                let p = source_dir.join("cache2");
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.is_dir(),
                    rel_path: "cache2".into(),
                    file_count,
                    total_bytes,
                    portable: false,
                    note: "Volatile Gecko HTTP cache (optional; regenerated automatically)".into(),
                }
            }
            HomeSliceKind::History => {
                let p = source_dir.join("places.sqlite");
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.is_file(),
                    rel_path: "places.sqlite".into(),
                    file_count,
                    total_bytes,
                    portable: true,
                    note: "Gecko places.sqlite (shared bookmarks and browsing history)".into(),
                }
            }
            HomeSliceKind::CookiesDb => {
                let p = source_dir.join("cookies.sqlite");
                let (file_count, total_bytes) = measure_path(&p);
                HomeSliceReport {
                    kind,
                    exists: p.is_file(),
                    rel_path: "cookies.sqlite".into(),
                    file_count,
                    total_bytes,
                    portable: true,
                    note: "Gecko cookies.sqlite (unlike Chrome 127+ ABE, Gecko cookies are unencrypted SQLite)".into(),
                }
            }
        },
        ProfileLayout::Unknown => {
            let (rel, portable, note) = match kind {
                HomeSliceKind::Bookmarks => ("Default/Bookmarks", true, "Not found"),
                HomeSliceKind::Preferences => ("Default/Preferences", true, "Not found"),
                HomeSliceKind::Extensions => ("Default/Extensions", true, "Not found"),
                HomeSliceKind::LocalStorage => ("Default/Local Storage", true, "Not found"),
                HomeSliceKind::IndexedDb => ("Default/IndexedDB", true, "Not found"),
                HomeSliceKind::Cache => ("Default/Cache", false, "Not found"),
                HomeSliceKind::History => ("Default/History", true, "Not found"),
                HomeSliceKind::CookiesDb => (
                    "Default/Network/Cookies",
                    false,
                    "WARNING: Chrome 127+ App-Bound Encryption (ABE) binds Chromium Cookies DB to original browser context.",
                ),
            };
            HomeSliceReport {
                kind,
                exists: false,
                rel_path: rel.into(),
                file_count: 0,
                total_bytes: 0,
                portable,
                note: note.into(),
            }
        }
    }
}

/// Copy a single file if not already copied (tracking destination path to prevent double-counting).
fn copy_single_file(
    src: &Path,
    dst: &Path,
    copied_dests: &mut HashSet<PathBuf>,
    files_copied: &mut usize,
    bytes_copied: &mut u64,
) -> Result<bool> {
    if !src.is_file() || is_transient_lock_file(src) {
        return Ok(false);
    }
    if copied_dests.contains(dst) {
        return Ok(true);
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let copied = std::fs::copy(src, dst)?;
    copied_dests.insert(dst.to_path_buf());
    *files_copied += 1;
    *bytes_copied = bytes_copied.saturating_add(copied);
    Ok(true)
}

/// Copy a SQLite file plus optional `-wal` / `-shm` companion files if present.
fn copy_sqlite_with_companions(
    src: &Path,
    dst: &Path,
    copied_dests: &mut HashSet<PathBuf>,
    files_copied: &mut usize,
    bytes_copied: &mut u64,
) -> Result<bool> {
    if !src.is_file() {
        return Ok(false);
    }
    copy_single_file(src, dst, copied_dests, files_copied, bytes_copied)?;
    for suffix in ["-wal", "-shm"] {
        let mut s_os = src.as_os_str().to_os_string();
        s_os.push(suffix);
        let companion_src = PathBuf::from(s_os);
        if companion_src.is_file() {
            let mut d_os = dst.as_os_str().to_os_string();
            d_os.push(suffix);
            let companion_dst = PathBuf::from(d_os);
            let _ = copy_single_file(
                &companion_src,
                &companion_dst,
                copied_dests,
                files_copied,
                bytes_copied,
            );
        }
    }
    Ok(true)
}

/// Recursively copy a directory while skipping transient lock files (`LOCK`, `*.lock`, `parent.lock`, etc.).
fn copy_dir_skipping_locks(
    src_dir: &Path,
    dst_dir: &Path,
    copied_dests: &mut HashSet<PathBuf>,
    files_copied: &mut usize,
    bytes_copied: &mut u64,
) -> Result<bool> {
    if !src_dir.is_dir() {
        return Ok(false);
    }
    std::fs::create_dir_all(dst_dir)?;
    for entry in WalkDir::new(src_dir).into_iter().flatten() {
        let path = entry.path();
        let rel = match path.strip_prefix(src_dir) {
            Ok(r) if !r.as_os_str().is_empty() => r,
            _ => continue,
        };
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(dst_dir.join(rel))?;
        } else if entry.file_type().is_file() {
            if is_transient_lock_file(path) {
                continue;
            }
            let target = dst_dir.join(rel);
            copy_single_file(path, &target, copied_dests, files_copied, bytes_copied)?;
        }
    }
    Ok(true)
}

/// Safely transplant ONLY the requested physical profile slices from `source_dir` into `target_dir`.
///
/// - Skips transient lock files (`LOCK`, `*.lock`, `parent.lock`, `SingletonLock`, etc.).
/// - NEVER modifies `source_dir`.
/// - For Chromium profiles (both `Default/` and direct profile roots), writes slices under
///   `target_dir/Default/` so the target avatar can launch directly with `--user-data-dir`.
/// - For Gecko profiles, writes slices directly under `target_dir/`.
pub fn transplant_home_slices(
    source_dir: &Path,
    target_dir: &Path,
    slices: &[HomeSliceKind],
) -> Result<TransplantReport> {
    if !source_dir.is_dir() {
        return Err(AvkError::NotFound(format!(
            "source profile directory not found: {}",
            source_dir.display()
        )));
    }
    if target_dir.exists() {
        if let (Ok(s_canon), Ok(t_canon)) = (source_dir.canonicalize(), target_dir.canonicalize()) {
            if s_canon == t_canon {
                return Err(AvkError::InvalidArg(
                    "source_dir and target_dir must not be the same directory".into(),
                ));
            }
        }
    }

    std::fs::create_dir_all(target_dir)?;

    let layout = detect_layout(source_dir);
    let mut seen_kinds = HashSet::new();
    let mut copied_slices = Vec::new();
    let mut skipped_slices = Vec::new();
    let mut copied_dests = HashSet::new();
    let mut files_copied = 0usize;
    let mut bytes_copied = 0u64;

    for &slice in slices {
        if !seen_kinds.insert(slice) {
            continue;
        }

        let did_copy = match layout {
            ProfileLayout::ChromiumDefault | ProfileLayout::ChromiumDirect => {
                let src_base = chromium_base_dir(source_dir, layout);
                let dst_base = target_dir.join("Default");
                match slice {
                    HomeSliceKind::Bookmarks => copy_single_file(
                        &src_base.join("Bookmarks"),
                        &dst_base.join("Bookmarks"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::Preferences => copy_single_file(
                        &src_base.join("Preferences"),
                        &dst_base.join("Preferences"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::Extensions => copy_dir_skipping_locks(
                        &src_base.join("Extensions"),
                        &dst_base.join("Extensions"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::LocalStorage => copy_dir_skipping_locks(
                        &src_base.join("Local Storage"),
                        &dst_base.join("Local Storage"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::IndexedDb => copy_dir_skipping_locks(
                        &src_base.join("IndexedDB"),
                        &dst_base.join("IndexedDB"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::Cache => copy_dir_skipping_locks(
                        &src_base.join("Cache"),
                        &dst_base.join("Cache"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::History => copy_sqlite_with_companions(
                        &src_base.join("History"),
                        &dst_base.join("History"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?,
                    HomeSliceKind::CookiesDb => {
                        let net_src = src_base.join("Network").join("Cookies");
                        let legacy_src = src_base.join("Cookies");
                        if net_src.is_file() {
                            copy_sqlite_with_companions(
                                &net_src,
                                &dst_base.join("Network").join("Cookies"),
                                &mut copied_dests,
                                &mut files_copied,
                                &mut bytes_copied,
                            )?
                        } else if legacy_src.is_file() {
                            copy_sqlite_with_companions(
                                &legacy_src,
                                &dst_base.join("Cookies"),
                                &mut copied_dests,
                                &mut files_copied,
                                &mut bytes_copied,
                            )?
                        } else {
                            false
                        }
                    }
                }
            }
            ProfileLayout::Gecko => match slice {
                HomeSliceKind::Bookmarks | HomeSliceKind::History => copy_sqlite_with_companions(
                    &source_dir.join("places.sqlite"),
                    &target_dir.join("places.sqlite"),
                    &mut copied_dests,
                    &mut files_copied,
                    &mut bytes_copied,
                )?,
                HomeSliceKind::Preferences => {
                    let a = copy_single_file(
                        &source_dir.join("prefs.js"),
                        &target_dir.join("prefs.js"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?;
                    let b = copy_single_file(
                        &source_dir.join("user.js"),
                        &target_dir.join("user.js"),
                        &mut copied_dests,
                        &mut files_copied,
                        &mut bytes_copied,
                    )?;
                    a || b
                }
                HomeSliceKind::Extensions => copy_dir_skipping_locks(
                    &source_dir.join("extensions"),
                    &target_dir.join("extensions"),
                    &mut copied_dests,
                    &mut files_copied,
                    &mut bytes_copied,
                )?,
                HomeSliceKind::LocalStorage => {
                    let webapps = source_dir.join("webappsstore.sqlite");
                    if webapps.is_file() {
                        copy_sqlite_with_companions(
                            &webapps,
                            &target_dir.join("webappsstore.sqlite"),
                            &mut copied_dests,
                            &mut files_copied,
                            &mut bytes_copied,
                        )?
                    } else {
                        copy_dir_skipping_locks(
                            &source_dir.join("storage"),
                            &target_dir.join("storage"),
                            &mut copied_dests,
                            &mut files_copied,
                            &mut bytes_copied,
                        )?
                    }
                }
                HomeSliceKind::IndexedDb => {
                    let storage_def = source_dir.join("storage").join("default");
                    if storage_def.is_dir() {
                        copy_dir_skipping_locks(
                            &storage_def,
                            &target_dir.join("storage").join("default"),
                            &mut copied_dests,
                            &mut files_copied,
                            &mut bytes_copied,
                        )?
                    } else {
                        copy_dir_skipping_locks(
                            &source_dir.join("storage"),
                            &target_dir.join("storage"),
                            &mut copied_dests,
                            &mut files_copied,
                            &mut bytes_copied,
                        )?
                    }
                }
                HomeSliceKind::Cache => copy_dir_skipping_locks(
                    &source_dir.join("cache2"),
                    &target_dir.join("cache2"),
                    &mut copied_dests,
                    &mut files_copied,
                    &mut bytes_copied,
                )?,
                HomeSliceKind::CookiesDb => copy_sqlite_with_companions(
                    &source_dir.join("cookies.sqlite"),
                    &target_dir.join("cookies.sqlite"),
                    &mut copied_dests,
                    &mut files_copied,
                    &mut bytes_copied,
                )?,
            },
            ProfileLayout::Unknown => false,
        };

        if did_copy {
            copied_slices.push(slice);
        } else {
            skipped_slices.push(format!("{}: not found in source", slice.as_str()));
        }
    }

    Ok(TransplantReport {
        source_dir: source_dir.to_string_lossy().to_string(),
        target_dir: target_dir.to_string_lossy().to_string(),
        copied_slices,
        skipped_slices,
        files_copied,
        bytes_copied,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn deconstruct_and_transplant_chromium_default_skips_locks_and_flags_abe() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("chrome_src");
        let dst = tmp.path().join("avatar_dst");

        std::fs::create_dir_all(src.join("Default").join("Network")).unwrap();
        std::fs::create_dir_all(src.join("Default").join("Local Storage").join("leveldb")).unwrap();
        std::fs::create_dir_all(src.join("Default").join("Extensions").join("ext1").join("1.0"))
            .unwrap();
        std::fs::create_dir_all(src.join("Default").join("Cache")).unwrap();

        std::fs::write(
            src.join("Local State"),
            r#"{"os_crypt":{"app_bound_encrypted_key":"QUJFX0tFWQ=="}}"#,
        )
        .unwrap();
        std::fs::write(src.join("Default").join("Bookmarks"), r#"{"version":1}"#).unwrap();
        std::fs::write(
            src.join("Default").join("Preferences"),
            r#"{"homepage":"https://example.com"}"#,
        )
        .unwrap();
        std::fs::write(
            src.join("Default").join("Network").join("Cookies"),
            b"sqlite-cookies-stub",
        )
        .unwrap();
        std::fs::write(
            src.join("Default")
                .join("Local Storage")
                .join("leveldb")
                .join("000003.log"),
            b"ls-data",
        )
        .unwrap();
        // Transient lock files that MUST be skipped on transplant
        std::fs::write(
            src.join("Default")
                .join("Local Storage")
                .join("leveldb")
                .join("LOCK"),
            b"locked",
        )
        .unwrap();
        std::fs::write(
            src.join("Default")
                .join("Local Storage")
                .join("leveldb")
                .join("session.lock"),
            b"locked2",
        )
        .unwrap();
        std::fs::write(
            src.join("Default")
                .join("Extensions")
                .join("ext1")
                .join("1.0")
                .join("manifest.json"),
            r#"{"name":"Demo"}"#,
        )
        .unwrap();
        std::fs::write(src.join("Default").join("Cache").join("f_0001"), b"cached").unwrap();

        let report = deconstruct_home_dir(&src).unwrap();
        assert_eq!(report.engine_guess, "chromium");
        assert!(report.total_bytes > 0);
        assert_eq!(report.slices.len(), 8);

        let cookies_slice = report
            .slices
            .iter()
            .find(|s| s.kind == HomeSliceKind::CookiesDb)
            .unwrap();
        assert!(cookies_slice.exists);
        assert!(!cookies_slice.portable);
        assert_eq!(cookies_slice.rel_path, "Default/Network/Cookies");
        assert!(cookies_slice.note.contains("ABE"));
        assert!(cookies_slice.note.contains("Chrome 127+"));

        let bm_slice = report
            .slices
            .iter()
            .find(|s| s.kind == HomeSliceKind::Bookmarks)
            .unwrap();
        assert!(bm_slice.exists);
        assert!(bm_slice.portable);

        // Snapshot source file count before transplant to verify source is NEVER mutated
        let src_files_before: Vec<PathBuf> = WalkDir::new(&src)
            .into_iter()
            .flatten()
            .map(|e| e.into_path())
            .collect();

        let tx = transplant_home_slices(
            &src,
            &dst,
            &[
                HomeSliceKind::Bookmarks,
                HomeSliceKind::LocalStorage,
                HomeSliceKind::IndexedDb, // missing -> skipped
            ],
        )
        .unwrap();

        assert_eq!(
            tx.copied_slices,
            vec![HomeSliceKind::Bookmarks, HomeSliceKind::LocalStorage]
        );
        assert_eq!(tx.skipped_slices.len(), 1);
        assert!(tx.skipped_slices[0].contains("indexed_db"));
        assert_eq!(tx.files_copied, 2); // Bookmarks + 000003.log (LOCK and session.lock skipped!)
        assert!(dst.join("Default").join("Bookmarks").is_file());
        assert!(dst
            .join("Default")
            .join("Local Storage")
            .join("leveldb")
            .join("000003.log")
            .is_file());
        assert!(!dst
            .join("Default")
            .join("Local Storage")
            .join("leveldb")
            .join("LOCK")
            .exists());
        assert!(!dst
            .join("Default")
            .join("Local Storage")
            .join("leveldb")
            .join("session.lock")
            .exists());
        // Unrequested slices must NOT be copied
        assert!(!dst.join("Default").join("Preferences").exists());
        assert!(!dst.join("Default").join("Cache").exists());

        // Verify source untouched
        let src_files_after: Vec<PathBuf> = WalkDir::new(&src)
            .into_iter()
            .flatten()
            .map(|e| e.into_path())
            .collect();
        assert_eq!(src_files_before, src_files_after);
    }

    #[test]
    fn deconstruct_and_transplant_direct_chromium_root_and_gecko() {
        let tmp = tempdir().unwrap();

        // Direct Chromium profile root (Bookmarks/Preferences sit directly in dir)
        let direct_src = tmp.path().join("chrome_profile_1");
        let direct_dst = tmp.path().join("direct_dst");
        std::fs::create_dir_all(&direct_src).unwrap();
        std::fs::write(direct_src.join("Bookmarks"), r#"{"roots":{}}"#).unwrap();
        std::fs::write(direct_src.join("Preferences"), r#"{"intl":{}}"#).unwrap();

        let direct_rep = deconstruct_home_dir(&direct_src).unwrap();
        assert_eq!(direct_rep.engine_guess, "chromium");
        let bm = direct_rep
            .slices
            .iter()
            .find(|s| s.kind == HomeSliceKind::Bookmarks)
            .unwrap();
        assert!(bm.exists);
        assert_eq!(bm.rel_path, "Bookmarks");

        let direct_tx =
            transplant_home_slices(&direct_src, &direct_dst, &[HomeSliceKind::Bookmarks]).unwrap();
        assert_eq!(direct_tx.copied_slices, vec![HomeSliceKind::Bookmarks]);
        assert!(direct_dst.join("Default").join("Bookmarks").is_file());

        // Gecko profile layout
        let gecko_src = tmp.path().join("gecko_src");
        let gecko_dst = tmp.path().join("gecko_dst");
        std::fs::create_dir_all(gecko_src.join("extensions")).unwrap();
        std::fs::create_dir_all(gecko_src.join("storage").join("default")).unwrap();
        std::fs::write(gecko_src.join("places.sqlite"), b"gecko-places").unwrap();
        std::fs::write(gecko_src.join("prefs.js"), b"user_pref(\"a\", 1);").unwrap();
        std::fs::write(gecko_src.join("user.js"), b"user_pref(\"b\", 2);").unwrap();
        std::fs::write(gecko_src.join("parent.lock"), b"lock").unwrap();
        std::fs::write(
            gecko_src.join("storage").join("default").join("parent.lock"),
            b"lock",
        )
        .unwrap();
        std::fs::write(
            gecko_src.join("storage").join("default").join("data.sqlite"),
            b"idb",
        )
        .unwrap();

        let gecko_rep = deconstruct_home_dir(&gecko_src).unwrap();
        assert_eq!(gecko_rep.engine_guess, "gecko");
        let g_prefs = gecko_rep
            .slices
            .iter()
            .find(|s| s.kind == HomeSliceKind::Preferences)
            .unwrap();
        assert!(g_prefs.exists);
        assert_eq!(g_prefs.file_count, 2);

        let g_tx = transplant_home_slices(
            &gecko_src,
            &gecko_dst,
            &[
                HomeSliceKind::Bookmarks,
                HomeSliceKind::History,
                HomeSliceKind::Preferences,
                HomeSliceKind::IndexedDb,
            ],
        )
        .unwrap();
        assert_eq!(g_tx.copied_slices.len(), 4);
        assert!(gecko_dst.join("places.sqlite").is_file());
        assert!(gecko_dst.join("prefs.js").is_file());
        assert!(gecko_dst.join("user.js").is_file());
        assert!(gecko_dst.join("storage").join("default").join("data.sqlite").is_file());
        assert!(!gecko_dst.join("storage").join("default").join("parent.lock").exists());
    }
}
