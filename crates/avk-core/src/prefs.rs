//! Offline Browser Preferences Surgery for Chromium / Edge `Default/Preferences`.
//!
//! Provides structured read/write access to common Chromium preferences plus arbitrary
//! dot-separated JSON paths while preserving all unrelated keys and writing atomically
//! via temp-file + rename so `Preferences` can never be partially written or corrupted.

use crate::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Structured summary of key Chromium `Default/Preferences` fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChromiumPrefsSummary {
    pub exists: bool,
    pub prefs_path: String,
    pub homepage: Option<String>,
    pub download_dir: Option<String>,
    pub spellcheck_enabled: Option<bool>,
    pub do_not_track: Option<bool>,
    pub accept_languages: Option<String>,
    pub autofill_enabled: Option<bool>,
    pub password_manager_enabled: Option<bool>,
    pub translate_enabled: Option<bool>,
    /// Read-back values for custom dot-separated paths (populated on `patch_chromium_prefs`).
    pub custom_paths: BTreeMap<String, Value>,
}

/// Patch specification applied onto Chromium `Default/Preferences`.
/// Only fields set to `Some(...)` and entries in `custom_paths` are modified; all other keys are preserved.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChromiumPrefsPatch {
    pub homepage: Option<String>,
    pub download_dir: Option<String>,
    pub spellcheck_enabled: Option<bool>,
    pub do_not_track: Option<bool>,
    pub accept_languages: Option<String>,
    pub autofill_enabled: Option<bool>,
    pub password_manager_enabled: Option<bool>,
    pub translate_enabled: Option<bool>,
    /// Arbitrary dot-separated JSON paths, e.g. `"browser.show_home_button" => json!(true)`.
    pub custom_paths: BTreeMap<String, Value>,
}

fn resolve_read_prefs_path(data_dir: &Path) -> Option<PathBuf> {
    let def = data_dir.join("Default").join("Preferences");
    if def.is_file() {
        return Some(def);
    }
    let direct = data_dir.join("Preferences");
    if direct.is_file() {
        return Some(direct);
    }
    None
}

fn resolve_write_prefs_path(data_dir: &Path) -> PathBuf {
    let def_dir = data_dir.join("Default");
    let direct = data_dir.join("Preferences");
    if direct.is_file() && !def_dir.is_dir() {
        direct
    } else {
        def_dir.join("Preferences")
    }
}

fn validate_dot_path(path: &str) -> Result<Vec<&str>> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(AvkError::InvalidArg(
            "preference dot-path must not be empty".into(),
        ));
    }
    let segments: Vec<&str> = trimmed.split('.').collect();
    if segments.iter().any(|s| s.is_empty()) {
        return Err(AvkError::InvalidArg(format!(
            "invalid preference dot-path (empty segment): {path}"
        )));
    }
    Ok(segments)
}

fn get_dot_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for seg in path.split('.') {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn set_dot_path(root: &mut Value, path: &str, value: Value) -> Result<()> {
    let segments = validate_dot_path(path)?;
    if !root.is_object() {
        *root = Value::Object(Map::new());
    }
    let mut cur = root;
    for seg in &segments[..segments.len() - 1] {
        let obj = cur.as_object_mut().ok_or_else(|| {
            AvkError::InvalidArg(format!("preferences root is not a JSON object for {path}"))
        })?;
        let entry = obj
            .entry((*seg).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        cur = entry;
    }
    let leaf = segments[segments.len() - 1];
    cur.as_object_mut()
        .ok_or_else(|| AvkError::InvalidArg(format!("failed to traverse object path {path}")))?
        .insert(leaf.to_string(), value);
    Ok(())
}

fn summary_from_doc(
    prefs_path: &Path,
    exists: bool,
    doc: &Value,
    custom_keys: &[String],
) -> ChromiumPrefsSummary {
    let homepage = get_dot_path(doc, "homepage")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let download_dir = get_dot_path(doc, "download.default_directory")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let spellcheck_enabled =
        get_dot_path(doc, "browser.enable_spellchecking").and_then(|v| v.as_bool());
    let do_not_track = get_dot_path(doc, "enable_do_not_track").and_then(|v| v.as_bool());
    let accept_languages = get_dot_path(doc, "intl.accept_languages")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let autofill_enabled = get_dot_path(doc, "autofill.profile_enabled")
        .and_then(|v| v.as_bool())
        .or_else(|| get_dot_path(doc, "autofill.enabled").and_then(|v| v.as_bool()));
    let password_manager_enabled = get_dot_path(doc, "credentials_enable_service")
        .and_then(|v| v.as_bool())
        .or_else(|| {
            get_dot_path(doc, "profile.password_manager_enabled").and_then(|v| v.as_bool())
        });
    let translate_enabled = get_dot_path(doc, "translate.enabled").and_then(|v| v.as_bool());

    let mut custom_paths = BTreeMap::new();
    for k in custom_keys {
        if let Some(v) = get_dot_path(doc, k) {
            custom_paths.insert(k.clone(), v.clone());
        }
    }

    ChromiumPrefsSummary {
        exists,
        prefs_path: prefs_path.to_string_lossy().to_string(),
        homepage,
        download_dir,
        spellcheck_enabled,
        do_not_track,
        accept_languages,
        autofill_enabled,
        password_manager_enabled,
        translate_enabled,
        custom_paths,
    }
}

/// Read Chromium `Default/Preferences` (or direct `Preferences`) into a structured summary.
/// Never fails when the file or `data_dir` does not exist yet — returns defaults with `exists = false`.
pub fn read_chromium_prefs(data_dir: &Path) -> Result<ChromiumPrefsSummary> {
    let Some(prefs_path) = resolve_read_prefs_path(data_dir) else {
        return Ok(ChromiumPrefsSummary {
            exists: false,
            prefs_path: resolve_write_prefs_path(data_dir)
                .to_string_lossy()
                .to_string(),
            ..ChromiumPrefsSummary::default()
        });
    };

    let raw = std::fs::read_to_string(&prefs_path)?;
    if raw.trim().is_empty() {
        return Ok(ChromiumPrefsSummary {
            exists: true,
            prefs_path: prefs_path.to_string_lossy().to_string(),
            ..ChromiumPrefsSummary::default()
        });
    }
    let doc: Value = serde_json::from_str(&raw)?;
    Ok(summary_from_doc(&prefs_path, true, &doc, &[]))
}

/// Read an arbitrary dot-separated key path from Chromium `Default/Preferences`.
/// Returns `Ok(None)` if the Preferences file or key path does not exist.
pub fn read_chromium_pref_path(data_dir: &Path, dot_path: &str) -> Result<Option<Value>> {
    validate_dot_path(dot_path)?;
    let Some(prefs_path) = resolve_read_prefs_path(data_dir) else {
        return Ok(None);
    };
    let raw = std::fs::read_to_string(&prefs_path)?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let doc: Value = serde_json::from_str(&raw)?;
    Ok(get_dot_path(&doc, dot_path).cloned())
}

/// Atomically patch Chromium `Default/Preferences`, creating `Default/` if needed and
/// preserving ALL unrelated existing keys. Writes via temp file in the same directory + rename.
pub fn patch_chromium_prefs(
    data_dir: &Path,
    patch: &ChromiumPrefsPatch,
) -> Result<ChromiumPrefsSummary> {
    // Pre-validate all custom paths before touching disk
    for path in patch.custom_paths.keys() {
        validate_dot_path(path)?;
    }

    let target_path = resolve_write_prefs_path(data_dir);
    let mut doc = if target_path.is_file() {
        let raw = std::fs::read_to_string(&target_path)?;
        if raw.trim().is_empty() {
            Value::Object(Map::new())
        } else {
            let parsed: Value = serde_json::from_str(&raw)?;
            if !parsed.is_object() {
                return Err(AvkError::InvalidArg(format!(
                    "existing Preferences file is not a JSON object: {}",
                    target_path.display()
                )));
            }
            parsed
        }
    } else {
        Value::Object(Map::new())
    };

    if let Some(ref hp) = patch.homepage {
        set_dot_path(&mut doc, "homepage", Value::String(hp.clone()))?;
        set_dot_path(
            &mut doc,
            "homepage_is_newtabpage",
            Value::Bool(hp.trim().is_empty()),
        )?;
    }
    if let Some(ref dl) = patch.download_dir {
        set_dot_path(
            &mut doc,
            "download.default_directory",
            Value::String(dl.clone()),
        )?;
    }
    if let Some(spell) = patch.spellcheck_enabled {
        set_dot_path(&mut doc, "browser.enable_spellchecking", Value::Bool(spell))?;
    }
    if let Some(dnt) = patch.do_not_track {
        set_dot_path(&mut doc, "enable_do_not_track", Value::Bool(dnt))?;
    }
    if let Some(ref lang) = patch.accept_languages {
        set_dot_path(
            &mut doc,
            "intl.accept_languages",
            Value::String(lang.clone()),
        )?;
    }
    if let Some(autofill) = patch.autofill_enabled {
        set_dot_path(
            &mut doc,
            "autofill.profile_enabled",
            Value::Bool(autofill),
        )?;
    }
    if let Some(pw) = patch.password_manager_enabled {
        set_dot_path(&mut doc, "credentials_enable_service", Value::Bool(pw))?;
        set_dot_path(
            &mut doc,
            "profile.password_manager_enabled",
            Value::Bool(pw),
        )?;
    }
    if let Some(tr) = patch.translate_enabled {
        set_dot_path(&mut doc, "translate.enabled", Value::Bool(tr))?;
    }

    let mut custom_keys = Vec::with_capacity(patch.custom_paths.len());
    for (dot_path, val) in &patch.custom_paths {
        set_dot_path(&mut doc, dot_path, val.clone())?;
        custom_keys.push(dot_path.clone());
    }

    write_json_atomic(&target_path, &doc)?;

    Ok(summary_from_doc(&target_path, true, &doc, &custom_keys))
}

fn write_json_atomic(target_path: &Path, doc: &Value) -> Result<()> {
    let parent = target_path
        .parent()
        .ok_or_else(|| AvkError::InvalidArg("Preferences target has no parent dir".into()))?;
    std::fs::create_dir_all(parent)?;

    let bytes = serde_json::to_vec_pretty(doc)?;
    let tmp_name = format!("Preferences.avk_tmp_{}", uuid::Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    {
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }

    if let Err(err) = std::fs::rename(&tmp_path, target_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AvkError::Io(err));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn read_missing_prefs_returns_defaults_without_error() {
        let tmp = tempdir().unwrap();
        let nonexistent = tmp.path().join("does_not_exist");
        let summary = read_chromium_prefs(&nonexistent).unwrap();
        assert!(!summary.exists);
        assert!(summary.homepage.is_none());
        assert!(summary.download_dir.is_none());
        assert!(summary.spellcheck_enabled.is_none());
        assert!(summary.do_not_track.is_none());
        assert!(summary.accept_languages.is_none());
        assert!(summary.autofill_enabled.is_none());
        assert!(summary.password_manager_enabled.is_none());
        assert!(summary.translate_enabled.is_none());
        assert!(summary.custom_paths.is_empty());
    }

    #[test]
    fn patch_preserves_existing_keys_applies_structured_and_dot_paths_atomically() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("avatar_home");
        let def_dir = data_dir.join("Default");
        std::fs::create_dir_all(&def_dir).unwrap();

        let existing = json!({
            "browser": {
                "check_default_browser": false,
                "custom_chrome_frame": true
            },
            "download": {
                "prompt_for_download": true
            },
            "unrelated_extension_state": {
                "ext_a": { "enabled": true, "count": 42 }
            }
        });
        std::fs::write(
            def_dir.join("Preferences"),
            serde_json::to_vec_pretty(&existing).unwrap(),
        )
        .unwrap();

        let mut custom = BTreeMap::new();
        custom.insert("browser.show_home_button".to_string(), json!(true));
        custom.insert(
            "custom.nested.deep_flag".to_string(),
            json!({"level": 3, "tag": "avalokite"}),
        );

        let patch = ChromiumPrefsPatch {
            homepage: Some("https://avalokite.local/".into()),
            download_dir: Some(r"C:\AvkDownloads\avatar1".into()),
            spellcheck_enabled: Some(false),
            do_not_track: Some(true),
            accept_languages: Some("zh-CN,zh,en-US,en".into()),
            autofill_enabled: Some(false),
            password_manager_enabled: Some(false),
            translate_enabled: Some(false),
            custom_paths: custom,
        };

        let patched = patch_chromium_prefs(&data_dir, &patch).unwrap();
        assert!(patched.exists);
        assert_eq!(patched.homepage.as_deref(), Some("https://avalokite.local/"));
        assert_eq!(
            patched.download_dir.as_deref(),
            Some(r"C:\AvkDownloads\avatar1")
        );
        assert_eq!(patched.spellcheck_enabled, Some(false));
        assert_eq!(patched.do_not_track, Some(true));
        assert_eq!(patched.accept_languages.as_deref(), Some("zh-CN,zh,en-US,en"));
        assert_eq!(patched.autofill_enabled, Some(false));
        assert_eq!(patched.password_manager_enabled, Some(false));
        assert_eq!(patched.translate_enabled, Some(false));
        assert_eq!(
            patched.custom_paths.get("browser.show_home_button"),
            Some(&json!(true))
        );

        // Verify no leftover temp files exist in Default/
        let leftovers: Vec<_> = std::fs::read_dir(&def_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("avk_tmp"))
            .collect();
        assert!(leftovers.is_empty());

        // Roundtrip read from disk
        let reread = read_chromium_prefs(&data_dir).unwrap();
        assert!(reread.exists);
        assert_eq!(reread.homepage, patched.homepage);
        assert_eq!(reread.download_dir, patched.download_dir);
        assert_eq!(reread.spellcheck_enabled, Some(false));
        assert_eq!(reread.do_not_track, Some(true));
        assert_eq!(reread.accept_languages, patched.accept_languages);
        assert_eq!(reread.autofill_enabled, Some(false));
        assert_eq!(reread.password_manager_enabled, Some(false));
        assert_eq!(reread.translate_enabled, Some(false));

        // Verify ALL unrelated existing keys and sibling keys are intact!
        let raw_doc: Value =
            serde_json::from_str(&std::fs::read_to_string(def_dir.join("Preferences")).unwrap())
                .unwrap();
        assert_eq!(raw_doc["browser"]["check_default_browser"], json!(false));
        assert_eq!(raw_doc["browser"]["custom_chrome_frame"], json!(true));
        assert_eq!(raw_doc["browser"]["show_home_button"], json!(true));
        assert_eq!(raw_doc["download"]["prompt_for_download"], json!(true));
        assert_eq!(
            raw_doc["unrelated_extension_state"]["ext_a"]["count"],
            json!(42)
        );
        assert_eq!(
            read_chromium_pref_path(&data_dir, "custom.nested.deep_flag.tag").unwrap(),
            Some(json!("avalokite"))
        );
    }

    #[test]
    fn patch_creates_default_dir_from_scratch_and_rejects_bad_dot_path() {
        let tmp = tempdir().unwrap();
        let fresh = tmp.path().join("fresh_avatar");

        let mut bad_patch = ChromiumPrefsPatch::default();
        bad_patch.custom_paths.insert("a..b".into(), json!(1));
        assert!(patch_chromium_prefs(&fresh, &bad_patch).is_err());
        assert!(!fresh.exists());

        let mut ok_patch = ChromiumPrefsPatch::default();
        ok_patch.do_not_track = Some(true);
        let res = patch_chromium_prefs(&fresh, &ok_patch).unwrap();
        assert!(res.exists);
        assert_eq!(res.do_not_track, Some(true));
        assert!(fresh.join("Default").join("Preferences").is_file());
    }
}
