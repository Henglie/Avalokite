//! Semantic Snapshot Freeze & Thaw Engine.
//!
//! Captures tabs, CDP cookies (immune to Chrome 127+ ABE), per-origin storage,
//! profile config, and optional profile directory backup into a verifiable snapshot.

use crate::error::Result;
use crate::model::*;
use crate::pack::hex_sha256;
use crate::recipes::copy_dir_recursive;
use chrono::Utc;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub fn write_snapshot(
    snapshots_root: &Path,
    profile: &AvatarProfile,
    name: impl Into<String>,
    semantic: &SemanticState,
    include_profile_files: bool,
    notes: impl Into<String>,
) -> Result<SnapshotMeta> {
    let snap_id = uuid::Uuid::new_v4().to_string();
    let snap_dir = snapshots_root.join(&profile.id).join(&snap_id);
    std::fs::create_dir_all(&snap_dir)?;

    let profile_bytes = serde_json::to_vec_pretty(profile)?;
    let semantic_bytes = serde_json::to_vec_pretty(semantic)?;
    std::fs::write(snap_dir.join("profile.json"), &profile_bytes)?;
    std::fs::write(snap_dir.join("semantic_state.json"), &semantic_bytes)?;

    if include_profile_files && Path::new(&profile.home.data_dir).is_dir() {
        let src = Path::new(&profile.home.data_dir);
        let dst = snap_dir.join("home_backup");
        std::fs::create_dir_all(&dst)?;
        // Copy critical persistent files without lockfiles or transient GPU caches
        for sub in ["Local State", "Default/Bookmarks", "Default/Preferences", "user.js"] {
            let s = src.join(sub);
            if s.is_file() {
                let d = dst.join(sub);
                if let Some(p) = d.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let _ = std::fs::copy(&s, &d);
            }
        }
        let ext_src = src.join("Default").join("Extensions");
        if ext_src.is_dir() {
            let _ = copy_dir_recursive(&ext_src, &dst.join("Default").join("Extensions"));
        }
    }

    let mut combined = Vec::with_capacity(profile_bytes.len() + semantic_bytes.len());
    combined.extend_from_slice(&profile_bytes);
    combined.extend_from_slice(&semantic_bytes);
    let manifest_sha256 = hex_sha256(&combined);

    let meta = SnapshotMeta {
        id: snap_id,
        avatar_id: profile.id.clone(),
        name: name.into(),
        created_at: Utc::now(),
        snapshot_dir: snap_dir.to_string_lossy().to_string(),
        tab_count: semantic.tabs.len(),
        cookie_count: semantic.cookies.len(),
        storage_origins: semantic.storage.len(),
        includes_profile_files: include_profile_files,
        manifest_sha256,
        notes: notes.into(),
    };
    std::fs::write(snap_dir.join("meta.json"), serde_json::to_vec_pretty(&meta)?)?;
    Ok(meta)
}

pub fn load_snapshot_state(meta: &SnapshotMeta) -> Result<(AvatarProfile, SemanticState)> {
    let dir = Path::new(&meta.snapshot_dir);
    let profile: AvatarProfile =
        serde_json::from_slice(&std::fs::read(dir.join("profile.json"))?)?;
    let state: SemanticState =
        serde_json::from_slice(&std::fs::read(dir.join("semantic_state.json"))?)?;
    Ok((profile, state))
}

pub fn restore_snapshot_home_files(meta: &SnapshotMeta, target_home_dir: &Path) -> Result<usize> {
    let backup = Path::new(&meta.snapshot_dir).join("home_backup");
    if !backup.is_dir() {
        return Ok(0);
    }
    copy_dir_recursive(&backup, target_home_dir)?;
    let count = walkdir::WalkDir::new(&backup)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .count();
    Ok(count)
}

/// Compare two persisted semantic snapshots (`meta_a` -> `meta_b`) and report
/// tabs added/removed, cookies added/removed/modified, and storage origin diffs.
pub fn diff_snapshots(meta_a: &SnapshotMeta, meta_b: &SnapshotMeta) -> Result<SnapshotDiff> {
    let (_, state_a) = load_snapshot_state(meta_a)?;
    let (_, state_b) = load_snapshot_state(meta_b)?;
    Ok(diff_semantic_states(&meta_a.id, &state_a, &meta_b.id, &state_b))
}

/// Pure in-memory comparison of two `SemanticState` captures (`a` -> `b`).
pub fn diff_semantic_states(
    snapshot_a_id: &str,
    a: &SemanticState,
    snapshot_b_id: &str,
    b: &SemanticState,
) -> SnapshotDiff {
    let urls_a: HashSet<&str> = a.tabs.iter().map(|t| t.url.as_str()).collect();
    let urls_b: HashSet<&str> = b.tabs.iter().map(|t| t.url.as_str()).collect();

    let tabs_added = b
        .tabs
        .iter()
        .filter(|t| !urls_a.contains(t.url.as_str()))
        .cloned()
        .collect();
    let tabs_removed = a
        .tabs
        .iter()
        .filter(|t| !urls_b.contains(t.url.as_str()))
        .cloned()
        .collect();

    let cookies_a = index_cookies(&a.cookies);
    let cookies_b = index_cookies(&b.cookies);

    let mut cookies_added = Vec::new();
    let mut cookies_removed = Vec::new();
    let mut cookies_modified = Vec::new();

    for ((domain, path, name), val_b) in &cookies_b {
        match cookies_a.get(&(domain.clone(), path.clone(), name.clone())) {
            None => cookies_added.push(CookieDiffItem {
                name: name.clone(),
                domain: domain.clone(),
                path: path.clone(),
                old_value: None,
                new_value: Some(val_b.clone()),
            }),
            Some(val_a) if val_a != val_b => cookies_modified.push(CookieDiffItem {
                name: name.clone(),
                domain: domain.clone(),
                path: path.clone(),
                old_value: Some(val_a.clone()),
                new_value: Some(val_b.clone()),
            }),
            Some(_) => {}
        }
    }

    for ((domain, path, name), val_a) in &cookies_a {
        if !cookies_b.contains_key(&(domain.clone(), path.clone(), name.clone())) {
            cookies_removed.push(CookieDiffItem {
                name: name.clone(),
                domain: domain.clone(),
                path: path.clone(),
                old_value: Some(val_a.clone()),
                new_value: None,
            });
        }
    }

    let origins_a: HashSet<&str> = a.storage.iter().map(|s| s.origin.as_str()).collect();
    let origins_b: HashSet<&str> = b.storage.iter().map(|s| s.origin.as_str()).collect();
    let mut storage_origins_added: Vec<String> = origins_b
        .difference(&origins_a)
        .map(|s| (*s).to_string())
        .collect();
    let mut storage_origins_removed: Vec<String> = origins_a
        .difference(&origins_b)
        .map(|s| (*s).to_string())
        .collect();
    storage_origins_added.sort();
    storage_origins_removed.sort();

    SnapshotDiff {
        snapshot_a_id: snapshot_a_id.to_string(),
        snapshot_b_id: snapshot_b_id.to_string(),
        tabs_added,
        tabs_removed,
        cookies_added,
        cookies_removed,
        cookies_modified,
        storage_origins_added,
        storage_origins_removed,
    }
}

fn index_cookies(cookies: &[serde_json::Value]) -> BTreeMap<(String, String, String), String> {
    let mut map = BTreeMap::new();
    for c in cookies {
        let domain = c
            .get("domain")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let path = c
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("/")
            .to_string();
        let name = c
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let value = c
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !name.is_empty() {
            map.insert((domain, path, name), value);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    #[test]
    fn snapshot_diff_detects_tab_and_cookie_changes() {
        let tmp = tempdir().unwrap();
        let profile = AvatarProfile::default();

        let sem_a = SemanticState {
            captured_at: Some(Utc::now()),
            tabs: vec![
                CapturedTab {
                    url: "https://a.example/".into(),
                    title: "A".into(),
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                },
                CapturedTab {
                    url: "https://removed.example/".into(),
                    title: "Old".into(),
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                },
            ],
            cookies: vec![
                json!({"name": "sid", "domain": ".example.com", "path": "/", "value": "v1"}),
                json!({"name": "old_tok", "domain": ".example.com", "path": "/", "value": "bye"}),
                json!({"name": "same", "domain": ".example.com", "path": "/", "value": "stay"}),
            ],
            storage: vec![OriginStorage {
                origin: "https://a.example".into(),
                local_storage: BTreeMap::new(),
                session_storage: BTreeMap::new(),
            }],
        };

        let sem_b = SemanticState {
            captured_at: Some(Utc::now()),
            tabs: vec![
                CapturedTab {
                    url: "https://a.example/".into(),
                    title: "A".into(),
                    scroll_x: 0.0,
                    scroll_y: 120.0,
                },
                CapturedTab {
                    url: "https://added.example/".into(),
                    title: "New".into(),
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                },
            ],
            cookies: vec![
                json!({"name": "sid", "domain": ".example.com", "path": "/", "value": "v2"}),
                json!({"name": "new_tok", "domain": ".example.com", "path": "/", "value": "hi"}),
                json!({"name": "same", "domain": ".example.com", "path": "/", "value": "stay"}),
            ],
            storage: vec![
                OriginStorage {
                    origin: "https://a.example".into(),
                    local_storage: BTreeMap::new(),
                    session_storage: BTreeMap::new(),
                },
                OriginStorage {
                    origin: "https://added.example".into(),
                    local_storage: BTreeMap::new(),
                    session_storage: BTreeMap::new(),
                },
            ],
        };

        let meta_a = write_snapshot(tmp.path(), &profile, "snap-a", &sem_a, false, "").unwrap();
        let meta_b = write_snapshot(tmp.path(), &profile, "snap-b", &sem_b, false, "").unwrap();

        let diff = diff_snapshots(&meta_a, &meta_b).unwrap();
        assert_eq!(diff.tabs_added.len(), 1);
        assert_eq!(diff.tabs_added[0].url, "https://added.example/");
        assert_eq!(diff.tabs_removed.len(), 1);
        assert_eq!(diff.tabs_removed[0].url, "https://removed.example/");

        assert_eq!(diff.cookies_added.len(), 1);
        assert_eq!(diff.cookies_added[0].name, "new_tok");
        assert_eq!(diff.cookies_removed.len(), 1);
        assert_eq!(diff.cookies_removed[0].name, "old_tok");
        assert_eq!(diff.cookies_modified.len(), 1);
        assert_eq!(diff.cookies_modified[0].name, "sid");
        assert_eq!(diff.cookies_modified[0].old_value.as_deref(), Some("v1"));
        assert_eq!(diff.cookies_modified[0].new_value.as_deref(), Some("v2"));

        assert_eq!(diff.storage_origins_added, vec!["https://added.example".to_string()]);
        assert!(diff.storage_origins_removed.is_empty());
    }
}
