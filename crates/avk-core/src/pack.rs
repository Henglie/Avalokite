//! Fajuan (法卷) v3 — Portable Avatar & Component Export / Import.
//!
//! Pure Rust crypto (PBKDF2-HMAC-SHA256 150k + AES-256-GCM) avoids Windows CNG
//! environment interference (Pitfall #24) and guarantees cross-platform portability.
//! Supports full-avatar packs AND selective component transplants (解构与重组).

use crate::error::{AvkError, Result};
use crate::model::*;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::Engine;
use chrono::{DateTime, Utc};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FajuanManifest {
    pub format_version: u32,
    pub app_version: String,
    pub exported_at: DateTime<Utc>,
    pub encrypted: bool,
    pub salt_b64: Option<String>,
    pub nonce_b64: Option<String>,
    pub pbkdf2_iters: u32,
    pub avatar_name: String,
    pub components: Vec<ComponentKind>,
    pub payload_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FajuanBundle {
    pub profile: AvatarProfile,
    pub semantic_state: Option<SemanticState>,
    pub components: Vec<ComponentKind>,
}

/// Export an avatar (or a chosen subset of its components) to a `.avpack` archive.
pub fn export_fajuan(
    profile: &AvatarProfile,
    semantic_state: Option<SemanticState>,
    components: &[ComponentKind],
    include_home_files: bool,
    password: Option<&str>,
    out_path: &Path,
) -> Result<FajuanManifest> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let bundle = FajuanBundle {
        profile: profile.clone(),
        semantic_state,
        components: components.to_vec(),
    };
    let raw_bundle = serde_json::to_vec_pretty(&bundle)?;

    let mut encrypted = false;
    let mut salt_b64 = None;
    let mut nonce_b64 = None;
    let iters = 150_000u32;

    let payload_bytes = if let Some(pw) = password.filter(|p| !p.is_empty()) {
        encrypted = true;
        let mut salt = [0u8; 16];
        let mut nonce_raw = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut salt);
        rand::thread_rng().fill_bytes(&mut nonce_raw);
        let mut key = [0u8; 32];
        pbkdf2_hmac::<Sha256>(pw.as_bytes(), &salt, iters, &mut key);
        let cipher =
            Aes256Gcm::new_from_slice(&key).map_err(|e| AvkError::Crypto(e.to_string()))?;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce_raw), raw_bundle.as_ref())
            .map_err(|e| AvkError::Crypto(e.to_string()))?;
        salt_b64 = Some(base64::engine::general_purpose::STANDARD.encode(salt));
        nonce_b64 = Some(base64::engine::general_purpose::STANDARD.encode(nonce_raw));
        ct
    } else {
        raw_bundle
    };

    let payload_sha256 = hex_sha256(&payload_bytes);
    let manifest = FajuanManifest {
        format_version: 3,
        app_version: crate::APP_VERSION.to_string(),
        exported_at: Utc::now(),
        encrypted,
        salt_b64,
        nonce_b64,
        pbkdf2_iters: iters,
        avatar_name: profile.name.clone(),
        components: components.to_vec(),
        payload_sha256,
    };

    let file = std::fs::File::create(out_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("manifest.json", opts)
        .map_err(|e| AvkError::Archive(e.to_string()))?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;

    let payload_entry = if encrypted {
        "bundle.json.enc"
    } else {
        "bundle.json"
    };
    zip.start_file(payload_entry, opts)
        .map_err(|e| AvkError::Archive(e.to_string()))?;
    zip.write_all(&payload_bytes)?;

    if include_home_files && Path::new(&profile.home.data_dir).is_dir() {
        let base = Path::new(&profile.home.data_dir);
        for entry in WalkDir::new(base).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = match entry.path().strip_prefix(base) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            let low = rel_s.to_lowercase();
            if low.contains("lockfile")
                || low.contains("singletonlock")
                || low.ends_with(".lock")
                || low.contains("gpucache")
                || low.contains("code cache")
            {
                continue;
            }
            if let Ok(bytes) = std::fs::read(entry.path()) {
                let archive_path = format!("profile/{rel_s}");
                zip.start_file(archive_path, opts)
                    .map_err(|e| AvkError::Archive(e.to_string()))?;
                zip.write_all(&bytes)?;
            }
        }
    }

    zip.finish()
        .map_err(|e| AvkError::Archive(e.to_string()))?;
    Ok(manifest)
}

/// Import a `.avpack` file, decrypting if necessary and optionally extracting home files.
pub fn import_fajuan(
    pack_path: &Path,
    password: Option<&str>,
    extract_home_to: Option<&Path>,
) -> Result<(FajuanManifest, FajuanBundle, usize)> {
    let file = std::fs::File::open(pack_path)?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| AvkError::Archive(e.to_string()))?;

    let manifest: FajuanManifest = {
        let mut f = archive
            .by_name("manifest.json")
            .map_err(|e| AvkError::Archive(format!("missing manifest.json: {e}")))?;
        let mut buf = String::new();
        f.read_to_string(&mut buf)?;
        serde_json::from_str(&buf)?
    };

    let payload_name = if manifest.encrypted {
        "bundle.json.enc"
    } else {
        "bundle.json"
    };
    let mut payload_bytes = Vec::new();
    {
        let mut f = archive
            .by_name(payload_name)
            .map_err(|e| AvkError::Archive(format!("missing {payload_name}: {e}")))?;
        f.read_to_end(&mut payload_bytes)?;
    }

    if hex_sha256(&payload_bytes) != manifest.payload_sha256 {
        return Err(AvkError::Archive("payload SHA-256 mismatch".into()));
    }

    let plain = if manifest.encrypted {
        let pw = password
            .filter(|p| !p.is_empty())
            .ok_or_else(|| AvkError::Crypto("password required for encrypted pack".into()))?;
        let salt_b64 = manifest
            .salt_b64
            .as_deref()
            .ok_or_else(|| AvkError::Crypto("missing salt".into()))?;
        let nonce_b64 = manifest
            .nonce_b64
            .as_deref()
            .ok_or_else(|| AvkError::Crypto("missing nonce".into()))?;
        let salt = base64::engine::general_purpose::STANDARD
            .decode(salt_b64)
            .map_err(|e| AvkError::Crypto(e.to_string()))?;
        let nonce_raw = base64::engine::general_purpose::STANDARD
            .decode(nonce_b64)
            .map_err(|e| AvkError::Crypto(e.to_string()))?;
        let mut key = [0u8; 32];
        pbkdf2_hmac::<Sha256>(pw.as_bytes(), &salt, manifest.pbkdf2_iters, &mut key);
        let cipher =
            Aes256Gcm::new_from_slice(&key).map_err(|e| AvkError::Crypto(e.to_string()))?;
        cipher
            .decrypt(Nonce::from_slice(&nonce_raw), payload_bytes.as_ref())
            .map_err(|_| AvkError::Crypto("decryption failed (wrong password or tampered pack)".into()))?
    } else {
        payload_bytes
    };

    let bundle: FajuanBundle = serde_json::from_slice(&plain)?;
    let mut extracted_files = 0usize;

    if let Some(target_dir) = extract_home_to {
        std::fs::create_dir_all(target_dir)?;
        for i in 0..archive.len() {
            let mut f = archive
                .by_index(i)
                .map_err(|e| AvkError::Archive(e.to_string()))?;
            let name = f.name().to_string();
            if let Some(rel) = name.strip_prefix("profile/") {
                if rel.contains("..") || rel.starts_with('/') || rel.starts_with('\\') {
                    return Err(AvkError::SecurityBlocked(format!(
                        "unsafe zip entry path: {name}"
                    )));
                }
                let out = target_dir.join(rel);
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut bytes = Vec::new();
                f.read_to_end(&mut bytes)?;
                std::fs::write(&out, &bytes)?;
                extracted_files += 1;
            }
        }
    }

    Ok((manifest, bundle, extracted_files))
}

/// Apply selected components from `source` profile onto `target` profile (component swap/transplant).
pub fn transplant_components(
    target: &mut AvatarProfile,
    source: &AvatarProfile,
    components: &[ComponentKind],
) {
    for c in components {
        match c {
            ComponentKind::Kernel => target.kernel = source.kernel.clone(),
            ComponentKind::Network => target.network = source.network.clone(),
            ComponentKind::Identity => target.identity = source.identity.clone(),
            ComponentKind::Extensions => target.extensions = source.extensions.clone(),
            ComponentKind::Window => target.window = source.window.clone(),
            ComponentKind::Access => {
                let saved_port = target.access.cdp_port;
                target.access = source.access.clone();
                // Keep target's unique port if set to avoid collisions
                if saved_port != 0 {
                    target.access.cdp_port = saved_port;
                }
            }
            _ => {}
        }
    }
    target.updated_at = Utc::now();
}

pub fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
