//! Chrome/Chromium unpacked, profile-installed, and CRX/ZIP extension installer & manifest inspector.

use crate::error::{AvkError, Result};
use crate::model::{AvatarProfile, ExtensionManifestInfo};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

/// Backwards-compatible alias for the struct returned by `install_extension_archive`.
pub type ExtensionArchiveInstallResult = ExtensionManifestInfo;

/// Parsed metadata extracted from a Chrome CRX2 or CRX3 binary header.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrxHeaderInfo {
    /// CRX container format version (`2` or `3`).
    pub crx_version: u32,
    /// Byte offset where the embedded ZIP payload (`PK\x03\x04`) begins.
    pub zip_offset: usize,
    /// DER-encoded SubjectPublicKeyInfo extracted from CRX2 header or CRX3 key proof.
    pub public_key_der: Option<Vec<u8>>,
    /// Lowercase hex encoding of `signed_header_data.crx_id` (CRX3 only, when present).
    pub crx_id_hex: Option<String>,
    /// Canonical 32-character Chrome Extension ID (`a`..`p` alphabet).
    pub canonical_extension_id: Option<String>,
    /// True iff CRX3 `signed_header_data.crx_id` (16 bytes) matches `SHA256(public_key_der)[..16]`.
    pub id_verified: bool,
}

const ZIP_MAGIC: &[u8; 4] = b"PK\x03\x04";
const CRX_MAGIC: &[u8; 4] = b"Cr24";

/// Map 16 raw CRX ID bytes to Chrome's canonical 32-character `'a'..='p'` extension ID.
pub fn crx_id_bytes_to_extension_id(crx_id_16: &[u8]) -> Option<String> {
    if crx_id_16.len() != 16 {
        return None;
    }
    let mut id = String::with_capacity(32);
    for &b in crx_id_16 {
        let hi = (b >> 4) & 0x0f;
        let lo = b & 0x0f;
        id.push((b'a' + hi) as char);
        id.push((b'a' + lo) as char);
    }
    Some(id)
}

/// Derive Chrome's canonical 32-character Extension ID from a DER-encoded public key:
/// `SHA256(public_key_der)[..16]` with each nibble mapped to `'a'..='p'`.
pub fn derive_chrome_extension_id(public_key_der: &[u8]) -> String {
    let digest = Sha256::digest(public_key_der);
    crx_id_bytes_to_extension_id(&digest[..16]).expect("SHA-256 slice is always 16 bytes")
}

fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Clean-room protobuf varint decoder (up to 64-bit unsigned).
fn pb_read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    while *pos < data.len() {
        let byte = data[*pos];
        *pos += 1;
        if shift >= 64 {
            return None;
        }
        result |= ((byte & 0x7f) as u64) << shift;
        if (byte & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

/// Iterate fields `(field_number, wire_type, payload_if_length_delimited)` in a protobuf message.
fn pb_iter_fields(data: &[u8]) -> Option<Vec<(u32, u8, Option<&[u8]>)>> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < data.len() {
        let tag = pb_read_varint(data, &mut pos)?;
        let field_number = (tag >> 3) as u32;
        let wire_type = (tag & 0x07) as u8;
        if field_number == 0 {
            return None;
        }
        match wire_type {
            0 => {
                let _ = pb_read_varint(data, &mut pos)?;
                out.push((field_number, wire_type, None));
            }
            1 => {
                pos = pos.checked_add(8)?;
                if pos > data.len() {
                    return None;
                }
                out.push((field_number, wire_type, None));
            }
            2 => {
                let len = pb_read_varint(data, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                if end > data.len() {
                    return None;
                }
                let slice = &data[pos..end];
                pos = end;
                out.push((field_number, wire_type, Some(slice)));
            }
            5 => {
                pos = pos.checked_add(4)?;
                if pos > data.len() {
                    return None;
                }
                out.push((field_number, wire_type, None));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Parse CRX3 `AsymmetricKeyProof` protobuf (field 1 = `public_key` DER bytes).
fn parse_crx3_key_proof(proof_bytes: &[u8]) -> Option<Vec<u8>> {
    let fields = pb_iter_fields(proof_bytes)?;
    for (field_no, wire_type, payload) in fields {
        if field_no == 1 && wire_type == 2 {
            if let Some(pk) = payload {
                if !pk.is_empty() {
                    return Some(pk.to_vec());
                }
            }
        }
    }
    None
}

/// Parse CRX3 `SignedData` protobuf (field 1 = `crx_id`, 16 bytes).
fn parse_crx3_signed_data_crx_id(signed_data_bytes: &[u8]) -> Option<Vec<u8>> {
    let fields = pb_iter_fields(signed_data_bytes)?;
    for (field_no, wire_type, payload) in fields {
        if field_no == 1 && wire_type == 2 {
            if let Some(id_bytes) = payload {
                if !id_bytes.is_empty() {
                    return Some(id_bytes.to_vec());
                }
            }
        }
    }
    None
}

/// Inspect a Chrome CRX2 or CRX3 binary archive header, extract public key DER and CRX3
/// `signed_header_data.crx_id`, derive the canonical 32-character Chrome Extension ID,
/// and verify `SHA256(public_key_der)[..16] == crx_id` when both are present.
pub fn inspect_crx_metadata(bytes: &[u8]) -> Result<CrxHeaderInfo> {
    if !bytes.starts_with(CRX_MAGIC) {
        return Err(AvkError::InvalidArg(
            "input does not start with CRX magic Cr24".into(),
        ));
    }
    if bytes.len() < 12 {
        return Err(AvkError::InvalidArg(
            "truncated CRX header (fewer than 12 bytes)".into(),
        ));
    }

    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    match version {
        2 => {
            if bytes.len() < 16 {
                return Err(AvkError::InvalidArg(
                    "truncated CRX2 header (fewer than 16 bytes)".into(),
                ));
            }
            let pubkey_len =
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            let sig_len =
                u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
            let offset = 16usize
                .checked_add(pubkey_len)
                .and_then(|v| v.checked_add(sig_len))
                .ok_or_else(|| AvkError::InvalidArg("CRX2 header lengths overflow".into()))?;

            if offset > bytes.len() || bytes.len() - offset < ZIP_MAGIC.len() {
                return Err(AvkError::InvalidArg(format!(
                    "CRX2 ZIP payload offset {offset} exceeds archive size {}",
                    bytes.len()
                )));
            }
            if !bytes[offset..].starts_with(ZIP_MAGIC) {
                return Err(AvkError::InvalidArg(format!(
                    "CRX2 payload at offset {offset} does not start with ZIP magic PK\\x03\\x04"
                )));
            }

            let public_key_der = if pubkey_len > 0 {
                Some(bytes[16..16 + pubkey_len].to_vec())
            } else {
                None
            };
            let canonical_extension_id = public_key_der
                .as_deref()
                .map(derive_chrome_extension_id);

            Ok(CrxHeaderInfo {
                crx_version: 2,
                zip_offset: offset,
                public_key_der,
                crx_id_hex: None,
                canonical_extension_id,
                id_verified: false,
            })
        }
        3 => {
            let header_len =
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            let offset = 12usize
                .checked_add(header_len)
                .ok_or_else(|| AvkError::InvalidArg("CRX3 header length overflow".into()))?;

            if offset > bytes.len() || bytes.len() - offset < ZIP_MAGIC.len() {
                return Err(AvkError::InvalidArg(format!(
                    "CRX3 ZIP payload offset {offset} exceeds archive size {}",
                    bytes.len()
                )));
            }
            if !bytes[offset..].starts_with(ZIP_MAGIC) {
                return Err(AvkError::InvalidArg(format!(
                    "CRX3 payload at offset {offset} does not start with ZIP magic PK\\x03\\x04"
                )));
            }

            let header_bytes = &bytes[12..offset];
            let mut candidate_keys: Vec<Vec<u8>> = Vec::new();
            let mut signed_crx_id: Option<Vec<u8>> = None;

            if let Some(fields) = pb_iter_fields(header_bytes) {
                for (field_no, wire_type, payload) in fields {
                    if wire_type != 2 {
                        continue;
                    }
                    let Some(data) = payload else {
                        continue;
                    };
                    match field_no {
                        // CrxFileHeader.sha256_with_rsa = 2, sha256_with_ecdsa = 3
                        2 | 3 => {
                            if let Some(pk) = parse_crx3_key_proof(data) {
                                candidate_keys.push(pk);
                            }
                        }
                        // CrxFileHeader.signed_header_data = 10000
                        10000 => {
                            if let Some(cid) = parse_crx3_signed_data_crx_id(data) {
                                signed_crx_id = Some(cid);
                            }
                        }
                        _ => {}
                    }
                }
            }

            let crx_id_hex = signed_crx_id.as_deref().map(bytes_to_lower_hex);

            let (public_key_der, id_verified) = if let Some(ref cid) = signed_crx_id {
                if cid.len() == 16 {
                    if let Some(matched_pk) = candidate_keys
                        .iter()
                        .find(|pk| Sha256::digest(pk)[..16] == cid[..])
                    {
                        (Some(matched_pk.clone()), true)
                    } else {
                        (candidate_keys.into_iter().next(), false)
                    }
                } else {
                    (candidate_keys.into_iter().next(), false)
                }
            } else {
                (candidate_keys.into_iter().next(), false)
            };

            let canonical_extension_id = if let Some(ref pk) = public_key_der {
                Some(derive_chrome_extension_id(pk))
            } else if let Some(ref cid) = signed_crx_id {
                crx_id_bytes_to_extension_id(cid)
            } else {
                None
            };

            Ok(CrxHeaderInfo {
                crx_version: 3,
                zip_offset: offset,
                public_key_der,
                crx_id_hex,
                canonical_extension_id,
                id_verified,
            })
        }
        other => Err(AvkError::InvalidArg(format!(
            "unsupported CRX version {other} (expected CRX2 or CRX3)"
        ))),
    }
}

/// Maximum accepted extension archive size (64 MiB) for `.crx` / `.zip` installs.
const MAX_EXTENSION_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum cumulative uncompressed extraction size (256 MiB) to guard against zip bombs.
const MAX_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum number of ZIP entries allowed inside a single extension archive.
const MAX_ARCHIVE_ENTRIES: usize = 8192;

/// Strip an optional Chrome CRX2 or CRX3 binary header and return the embedded ZIP payload slice.
///
/// - Plain ZIP (`PK\x03\x04`) is returned unchanged.
/// - CRX2 (`Cr24` + version `2` + `pubkey_len` + `sig_len`) strips `16 + pubkey_len + sig_len` bytes.
/// - CRX3 (`Cr24` + version `3` + `header_len`) strips `12 + header_len` bytes.
pub fn strip_crx_header(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.starts_with(ZIP_MAGIC) {
        return Ok(bytes);
    }

    if bytes.starts_with(CRX_MAGIC) {
        let info = inspect_crx_metadata(bytes)?;
        return Ok(&bytes[info.zip_offset..]);
    }

    Err(AvkError::InvalidArg(
        "unsupported extension archive format (expected ZIP PK\\x03\\x04 or CRX Cr24)".into(),
    ))
}

/// Install a `.crx` (CRX2/CRX3) or `.zip` Chrome/Chromium extension archive into a clean directory
/// under `dest_extensions_root` with strict Zip-Slip protection, automatic single-top-folder
/// flattening, and `manifest.json` verification.
///
/// Returns `ExtensionManifestInfo` with `dir` set to the exact extracted directory containing
/// `manifest.json` (ready for Chromium `--load-extension`).
pub fn install_extension_archive(
    archive_path: &Path,
    dest_extensions_root: &Path,
) -> Result<ExtensionManifestInfo> {
    if !archive_path.is_file() {
        return Err(AvkError::NotFound(format!(
            "extension archive not found: {}",
            archive_path.display()
        )));
    }

    let meta = std::fs::metadata(archive_path)?;
    if meta.len() > MAX_EXTENSION_ARCHIVE_BYTES {
        return Err(AvkError::InvalidArg(format!(
            "extension archive exceeds 64 MiB safety cap ({} bytes)",
            meta.len()
        )));
    }

    let mut raw = Vec::with_capacity(meta.len().min(MAX_EXTENSION_ARCHIVE_BYTES) as usize);
    {
        let file = std::fs::File::open(archive_path)?;
        file.take(MAX_EXTENSION_ARCHIVE_BYTES + 1)
            .read_to_end(&mut raw)?;
    }
    if raw.len() as u64 > MAX_EXTENSION_ARCHIVE_BYTES {
        return Err(AvkError::InvalidArg(
            "extension archive exceeds 64 MiB safety cap".into(),
        ));
    }

    let crx_meta = if raw.starts_with(CRX_MAGIC) {
        Some(inspect_crx_metadata(&raw)?)
    } else {
        None
    };
    let zip_bytes = match &crx_meta {
        Some(m) => &raw[m.zip_offset..],
        None => strip_crx_header(&raw)?,
    };
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| AvkError::Archive(format!("failed to open extension ZIP payload: {e}")))?;

    if archive.is_empty() {
        return Err(AvkError::InvalidArg("extension archive is empty".into()));
    }
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(AvkError::SecurityBlocked(format!(
            "extension archive has too many entries ({} > {MAX_ARCHIVE_ENTRIES})",
            archive.len()
        )));
    }

    // Pass 1: strictly validate every entry against Zip-Slip, symlinks, and zip bombs
    // before touching the filesystem, and detect whether all files live inside one wrapper folder.
    let mut entries_meta: Vec<(usize, Vec<String>, bool)> = Vec::with_capacity(archive.len());
    let mut declared_total: u64 = 0;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| AvkError::Archive(format!("failed to read zip entry #{idx}: {e}")))?;

        let is_symlink = entry
            .unix_mode()
            .map(|m| (m & 0o170000) == 0o120000)
            .unwrap_or(false);
        if is_symlink {
            return Err(AvkError::SecurityBlocked(format!(
                "symlink entry rejected in extension archive: {}",
                entry.name()
            )));
        }

        let parts = validate_zip_entry_path(entry.name(), entry.enclosed_name().as_deref())?;
        declared_total = declared_total.saturating_add(entry.size());
        if declared_total > MAX_EXTRACTED_BYTES {
            return Err(AvkError::SecurityBlocked(format!(
                "extension archive uncompressed size exceeds safety cap ({declared_total} bytes)"
            )));
        }

        if !parts.is_empty() {
            entries_meta.push((idx, parts, entry.is_dir()));
        }
    }

    let has_root_manifest = entries_meta.iter().any(|(_, parts, is_dir)| {
        !*is_dir && parts.len() == 1 && parts[0].eq_ignore_ascii_case("manifest.json")
    });

    let strip_top_dir: Option<String> = if has_root_manifest {
        None
    } else {
        let mut top_folders: HashSet<&str> = HashSet::new();
        for (_, parts, is_dir) in &entries_meta {
            if *is_dir {
                continue;
            }
            if parts[0] == "__MACOSX" {
                continue;
            }
            top_folders.insert(parts[0].as_str());
        }
        if top_folders.len() == 1 {
            let only_top = *top_folders.iter().next().unwrap();
            let has_nested_manifest = entries_meta.iter().any(|(_, parts, is_dir)| {
                !*is_dir
                    && parts.len() == 2
                    && parts[0] == only_top
                    && parts[1].eq_ignore_ascii_case("manifest.json")
            });
            if has_nested_manifest {
                Some(only_top.to_string())
            } else {
                None
            }
        } else {
            None
        }
    };

    if !has_root_manifest && strip_top_dir.is_none() {
        return Err(AvkError::InvalidArg(
            "extension archive does not contain manifest.json at root or inside a single top-level folder"
                .into(),
        ));
    }

    // Pass 2: extract cleanly into `<dest_extensions_root>/<sanitized_slug>`.
    let slug = sanitize_extension_slug(archive_path);
    let target_dir = allocate_clean_target_dir(dest_extensions_root, &slug)?;
    std::fs::create_dir_all(&target_dir)?;

    let extract_result: Result<()> = (|| {
        let mut written_total: u64 = 0;
        let mut copy_buf = [0u8; 8192];

        for (idx, parts, is_dir) in &entries_meta {
            if parts.first().map(|s| s.as_str()) == Some("__MACOSX") {
                continue;
            }

            let rel_parts: &[String] = match &strip_top_dir {
                Some(top) if parts.first().map(|s| s.as_str()) == Some(top.as_str()) => &parts[1..],
                _ => &parts[..],
            };
            if rel_parts.is_empty() {
                continue;
            }

            let mut out_path = target_dir.clone();
            for seg in rel_parts {
                out_path.push(seg);
            }

            if *is_dir {
                std::fs::create_dir_all(&out_path)?;
                continue;
            }

            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }

            let mut entry = archive
                .by_index(*idx)
                .map_err(|e| AvkError::Archive(format!("failed to extract entry #{idx}: {e}")))?;
            let mut out_file = std::fs::File::create(&out_path)?;
            loop {
                let n = entry.read(&mut copy_buf)?;
                if n == 0 {
                    break;
                }
                written_total = written_total.saturating_add(n as u64);
                if written_total > MAX_EXTRACTED_BYTES {
                    return Err(AvkError::SecurityBlocked(
                        "extension archive exceeded uncompressed extraction safety cap".into(),
                    ));
                }
                std::io::Write::write_all(&mut out_file, &copy_buf[..n])?;
            }
        }
        Ok(())
    })();

    if let Err(err) = extract_result {
        let _ = std::fs::remove_dir_all(&target_dir);
        return Err(err);
    }

    let mut info = inspect_extension_dir(&target_dir);
    if !info.valid {
        let _ = std::fs::remove_dir_all(&target_dir);
        return Err(AvkError::InvalidArg(
            info.error
                .unwrap_or_else(|| "extracted extension has invalid manifest.json".into()),
        ));
    }

    if let Some(crx) = crx_meta {
        info.crx_version = Some(crx.crx_version);
        if crx.canonical_extension_id.is_some() {
            info.canonical_extension_id = crx.canonical_extension_id;
        }
    }

    Ok(info)
}

fn validate_zip_entry_path(raw_name: &str, enclosed: Option<&Path>) -> Result<Vec<String>> {
    if raw_name.is_empty() || raw_name.contains('\0') {
        return Err(AvkError::SecurityBlocked(
            "empty or NUL-containing zip entry path rejected".into(),
        ));
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        return Err(AvkError::SecurityBlocked(format!(
            "absolute zip entry path rejected: {raw_name}"
        )));
    }

    let mut parts = Vec::new();
    for seg in raw_name.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(AvkError::SecurityBlocked(format!(
                "zip-slip parent traversal rejected: {raw_name}"
            )));
        }
        if seg.contains(':') {
            return Err(AvkError::SecurityBlocked(format!(
                "unsafe drive or colon path segment rejected: {raw_name}"
            )));
        }
        parts.push(seg.to_string());
    }

    let Some(enc) = enclosed else {
        return Err(AvkError::SecurityBlocked(format!(
            "zip-slip path rejected by enclosed_name: {raw_name}"
        )));
    };
    for comp in enc.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AvkError::SecurityBlocked(format!(
                    "unsafe zip path component rejected: {raw_name}"
                )));
            }
        }
    }

    Ok(parts)
}

fn sanitize_extension_slug(archive_path: &Path) -> String {
    let raw_stem = archive_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("extension");

    let mut slug = String::with_capacity(raw_stem.len());
    let mut prev_dash = false;
    for ch in raw_stem.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch == '_' {
            slug.push('_');
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }

    let mut trimmed = slug.trim_matches(|c| c == '-' || c == '_').to_string();
    if trimmed.len() > 64 {
        trimmed.truncate(64);
        trimmed = trimmed.trim_end_matches(|c| c == '-' || c == '_').to_string();
    }
    if trimmed.is_empty() {
        return "extension".into();
    }

    let reserved = matches!(
        trimmed.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    );
    if reserved {
        format!("ext-{trimmed}")
    } else {
        trimmed
    }
}

fn allocate_clean_target_dir(dest_root: &Path, slug: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dest_root)?;
    let first = dest_root.join(slug);
    if !first.exists() {
        return Ok(first);
    }
    for n in 2..=1000u32 {
        let candidate = dest_root.join(format!("{slug}-{n}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Ok(dest_root.join(format!("{slug}-{}", uuid::Uuid::new_v4().simple())))
}

/// Inspect a single unpacked or installed extension directory containing `manifest.json`.
pub fn inspect_extension_dir(dir: &Path) -> ExtensionManifestInfo {
    let dir_str = dir.to_string_lossy().to_string();
    if !dir.exists() || !dir.is_dir() {
        return ExtensionManifestInfo {
            dir: dir_str,
            valid: false,
            error: Some("extension directory does not exist".into()),
            ..Default::default()
        };
    }

    let manifest_path = dir.join("manifest.json");
    if !manifest_path.is_file() {
        return ExtensionManifestInfo {
            dir: dir_str,
            valid: false,
            error: Some("manifest.json not found".into()),
            ..Default::default()
        };
    }

    let raw = match std::fs::read_to_string(&manifest_path) {
        Ok(s) => s,
        Err(e) => {
            return ExtensionManifestInfo {
                dir: dir_str,
                valid: false,
                error: Some(format!("failed to read manifest.json: {e}")),
                ..Default::default()
            };
        }
    };

    // Strip optional UTF-8 BOM emitted by some Windows editors/extensions.
    let trimmed = raw.trim_start_matches('\u{feff}');
    let val: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return ExtensionManifestInfo {
                dir: dir_str,
                valid: false,
                error: Some(format!("invalid manifest.json: {e}")),
                ..Default::default()
            };
        }
    };

    let Some(obj) = val.as_object() else {
        return ExtensionManifestInfo {
            dir: dir_str,
            valid: false,
            error: Some("manifest.json root must be a JSON object".into()),
            ..Default::default()
        };
    };

    let raw_name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let name = resolve_i18n_msg(dir, obj, &raw_name);

    let version = obj
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let raw_desc = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let description = resolve_i18n_msg(dir, obj, &raw_desc);

    let manifest_version = obj
        .get("manifest_version")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    let mut permissions = Vec::new();
    let mut seen_perms = HashSet::new();
    for field in ["permissions", "host_permissions"] {
        if let Some(arr) = obj.get(field).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if seen_perms.insert(s.to_string()) {
                        permissions.push(s.to_string());
                    }
                }
            }
        }
    }

    let canonical_extension_id = obj
        .get("key")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
        .filter(|der| !der.is_empty())
        .map(|der| derive_chrome_extension_id(&der));

    let valid = !name.trim().is_empty() && !version.trim().is_empty() && manifest_version.is_some();
    let error = if valid {
        None
    } else {
        Some("manifest.json missing required name, version, or manifest_version".into())
    };

    ExtensionManifestInfo {
        dir: dir_str,
        name,
        version,
        description,
        manifest_version,
        permissions,
        valid,
        error,
        canonical_extension_id,
        crx_version: None,
    }
}

fn resolve_i18n_msg(dir: &Path, manifest: &serde_json::Map<String, Value>, raw: &str) -> String {
    if !(raw.starts_with("__MSG_") && raw.ends_with("__") && raw.len() > 8) {
        return raw.to_string();
    }
    let key = &raw[6..raw.len() - 2];
    let default_locale = manifest
        .get("default_locale")
        .and_then(|v| v.as_str())
        .unwrap_or("en");

    for loc in [default_locale, "zh_CN", "en", "en_US"] {
        let msg_path = dir.join("_locales").join(loc).join("messages.json");
        if !msg_path.is_file() {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(&msg_path) {
            let trimmed = content.trim_start_matches('\u{feff}');
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if let Some(map) = val.as_object() {
                    // Chrome message keys are matched case-insensitively.
                    for (k, v) in map {
                        if k.eq_ignore_ascii_case(key) {
                            if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
                                return msg.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    raw.to_string()
}

/// Inspect all unpacked extensions configured on `profile` plus installed extensions
/// under `<data_dir>/Default/Extensions/<ext_id>/<version>`.
pub fn inspect_avatar_extensions(profile: &AvatarProfile) -> Vec<ExtensionManifestInfo> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    for dir_str in &profile.extensions.extension_dirs {
        let p = PathBuf::from(dir_str);
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(inspect_extension_dir(&p));
        }
    }

    if !profile.home.data_dir.trim().is_empty() {
        let installed_root = Path::new(&profile.home.data_dir)
            .join("Default")
            .join("Extensions");
        if installed_root.is_dir() {
            if let Ok(ext_ids) = std::fs::read_dir(&installed_root) {
                let mut version_dirs = Vec::new();
                for ext_entry in ext_ids.flatten() {
                    if !ext_entry.path().is_dir() {
                        continue;
                    }
                    if let Ok(versions) = std::fs::read_dir(ext_entry.path()) {
                        for ver_entry in versions.flatten() {
                            if ver_entry.path().is_dir() {
                                version_dirs.push(ver_entry.path());
                            }
                        }
                    }
                }
                version_dirs.sort();
                for vdir in version_dirs {
                    let key = std::fs::canonicalize(&vdir).unwrap_or_else(|_| vdir.clone());
                    if seen.insert(key) {
                        out.push(inspect_extension_dir(&vdir));
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn inspect_unpacked_and_installed_extensions() {
        let tmp = tempdir().unwrap();

        // 1. Valid MV3 unpacked extension with i18n name
        let unpacked = tmp.path().join("my_ext");
        std::fs::create_dir_all(unpacked.join("_locales/en")).unwrap();
        std::fs::write(
            unpacked.join("_locales/en/messages.json"),
            r#"{"appName": {"message": "Avalokite Helper"}}"#,
        )
        .unwrap();
        std::fs::write(
            unpacked.join("manifest.json"),
            r#"{
                "manifest_version": 3,
                "default_locale": "en",
                "name": "__MSG_appName__",
                "version": "1.2.3",
                "description": "Test extension",
                "permissions": ["storage", "tabs"],
                "host_permissions": ["https://example.com/*"]
            }"#,
        )
        .unwrap();

        let info = inspect_extension_dir(&unpacked);
        assert!(info.valid);
        assert_eq!(info.name, "Avalokite Helper");
        assert_eq!(info.version, "1.2.3");
        assert_eq!(info.manifest_version, Some(3));
        assert_eq!(info.permissions.len(), 3);

        // 2. Installed extension inside profile Default/Extensions/<id>/<ver>
        let home = tmp.path().join("profile_home");
        let installed = home.join("Default/Extensions/abcdefg/2.0.0_0");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(
            installed.join("manifest.json"),
            r#"{"manifest_version": 2, "name": "Installed Ext", "version": "2.0.0"}"#,
        )
        .unwrap();

        // 3. Invalid/missing dir
        let missing = tmp.path().join("does_not_exist");

        let mut profile = AvatarProfile::default();
        profile.home.data_dir = home.to_string_lossy().to_string();
        profile.extensions.extension_dirs = vec![
            unpacked.to_string_lossy().to_string(),
            missing.to_string_lossy().to_string(),
        ];

        let all = inspect_avatar_extensions(&profile);
        assert_eq!(all.len(), 3);
        assert!(all.iter().any(|e| e.name == "Avalokite Helper" && e.valid));
        assert!(all.iter().any(|e| e.name == "Installed Ext" && e.valid));
        assert!(all.iter().any(|e| !e.valid && e.error.is_some()));
    }

    fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    fn wrap_as_crx2(zip_bytes: &[u8], pubkey: &[u8], sig: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + pubkey.len() + sig.len() + zip_bytes.len());
        out.extend_from_slice(b"Cr24");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(pubkey.len() as u32).to_le_bytes());
        out.extend_from_slice(&(sig.len() as u32).to_le_bytes());
        out.extend_from_slice(pubkey);
        out.extend_from_slice(sig);
        out.extend_from_slice(zip_bytes);
        out
    }

    fn wrap_as_crx3(zip_bytes: &[u8], protobuf_header: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + protobuf_header.len() + zip_bytes.len());
        out.extend_from_slice(b"Cr24");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&(protobuf_header.len() as u32).to_le_bytes());
        out.extend_from_slice(protobuf_header);
        out.extend_from_slice(zip_bytes);
        out
    }

    #[test]
    fn strip_crx_header_supports_plain_zip_crx2_crx3_and_rejects_corrupt() {
        let zip_bytes = build_zip_bytes(&[("manifest.json", b"{}")]);
        assert_eq!(strip_crx_header(&zip_bytes).unwrap(), zip_bytes.as_slice());

        let crx2 = wrap_as_crx2(&zip_bytes, &[0x30, 0x81, 0x9f, 0x01], &[0xaa, 0xbb, 0xcc]);
        assert_eq!(strip_crx_header(&crx2).unwrap(), zip_bytes.as_slice());

        // Minimal synthetic protobuf CrxFileHeader bytes (field 10000 signed_header_data)
        let crx3_proto = [0x82, 0xf1, 0x04, 0x04, 0xde, 0xad, 0xbe, 0xef];
        let crx3 = wrap_as_crx3(&zip_bytes, &crx3_proto);
        assert_eq!(strip_crx_header(&crx3).unwrap(), zip_bytes.as_slice());

        // Reject unknown magic
        assert!(strip_crx_header(b"NOTAZIP12345").is_err());

        // Reject unsupported CRX version (e.g. v4)
        let mut bad_ver = Vec::new();
        bad_ver.extend_from_slice(b"Cr24");
        bad_ver.extend_from_slice(&4u32.to_le_bytes());
        bad_ver.extend_from_slice(&0u32.to_le_bytes());
        bad_ver.extend_from_slice(&zip_bytes);
        assert!(strip_crx_header(&bad_ver).is_err());

        // Reject truncated header / out-of-bounds header length
        let mut bad_len = Vec::new();
        bad_len.extend_from_slice(b"Cr24");
        bad_len.extend_from_slice(&3u32.to_le_bytes());
        bad_len.extend_from_slice(&9999u32.to_le_bytes());
        bad_len.extend_from_slice(&zip_bytes);
        assert!(strip_crx_header(&bad_len).is_err());

        // Reject CRX payload whose inner bytes are not a ZIP
        let bad_payload = wrap_as_crx3(b"NOT_PK_MAGIC", &crx3_proto);
        assert!(strip_crx_header(&bad_payload).is_err());
    }

    #[test]
    fn install_extension_archive_zip_with_single_top_folder_and_locales() {
        let tmp = tempdir().unwrap();
        let dest_root = tmp.path().join("installed_exts");

        let zip_bytes = build_zip_bytes(&[
            (
                "cool-ext-1.0/manifest.json",
                br#"{
                    "manifest_version": 3,
                    "default_locale": "zh_CN",
                    "name": "__MSG_extTitle__",
                    "description": "__MSG_extDesc__",
                    "version": "1.0.5",
                    "permissions": ["storage", "activeTab"],
                    "host_permissions": ["https://example.com/*"]
                }"#,
            ),
            (
                "cool-ext-1.0/_locales/zh_CN/messages.json",
                r#"{"extTitle":{"message":"观世音扩展测试"},"extDesc":{"message":"本地化描述"}}"#
                    .as_bytes(),
            ),
            ("cool-ext-1.0/background.js", b"console.log('ready');"),
        ]);

        let zip_path = tmp.path().join("Cool Ext (v1.0).zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let info = install_extension_archive(&zip_path, &dest_root).unwrap();
        assert!(info.valid);
        assert_eq!(info.name, "观世音扩展测试");
        assert_eq!(info.description, "本地化描述");
        assert_eq!(info.version, "1.0.5");
        assert_eq!(info.manifest_version, Some(3));
        assert_eq!(info.permissions.len(), 3);

        // Single top-level wrapper folder must be flattened so manifest.json is directly at info.dir
        let installed_dir = PathBuf::from(&info.dir);
        assert!(installed_dir.starts_with(&dest_root));
        assert!(installed_dir.join("manifest.json").is_file());
        assert!(installed_dir.join("background.js").is_file());
        assert!(installed_dir.join("_locales/zh_CN/messages.json").is_file());
    }

    #[test]
    fn install_extension_archive_crx3_and_crx2_roundtrip() {
        let tmp = tempdir().unwrap();
        let dest_root = tmp.path().join("extensions");

        let mv3_zip = build_zip_bytes(&[
            (
                "manifest.json",
                br#"{
                    "manifest_version": 3,
                    "default_locale": "en",
                    "name": "__MSG_appName__",
                    "version": "3.2.1",
                    "permissions": ["tabs"]
                }"#,
            ),
            (
                "_locales/en/messages.json",
                br#"{"appName": {"message": "CRX3 Synthetic Ext"}}"#,
            ),
            ("content.js", b"window.__avkCrx3 = true;"),
        ]);
        let crx3_proto = [0x0a, 0x08, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let crx3_bytes = wrap_as_crx3(&mv3_zip, &crx3_proto);
        let crx3_path = tmp.path().join("crx3_sample.crx");
        std::fs::write(&crx3_path, &crx3_bytes).unwrap();

        let info3 = install_extension_archive(&crx3_path, &dest_root).unwrap();
        assert!(info3.valid);
        assert_eq!(info3.name, "CRX3 Synthetic Ext");
        assert_eq!(info3.version, "3.2.1");
        assert_eq!(info3.manifest_version, Some(3));
        assert!(Path::new(&info3.dir).join("manifest.json").is_file());
        assert!(Path::new(&info3.dir).join("content.js").is_file());

        let mv2_zip = build_zip_bytes(&[
            (
                "manifest.json",
                br#"{
                    "manifest_version": 2,
                    "name": "CRX2 Legacy Ext",
                    "version": "2.4.0",
                    "permissions": ["cookies", "<all_urls>"]
                }"#,
            ),
            ("bg.js", b"window.__avkCrx2 = true;"),
        ]);
        let fake_pubkey = vec![0x30u8; 64];
        let fake_sig = vec![0x55u8; 128];
        let crx2_bytes = wrap_as_crx2(&mv2_zip, &fake_pubkey, &fake_sig);
        let crx2_path = tmp.path().join("crx2_sample.crx");
        std::fs::write(&crx2_path, &crx2_bytes).unwrap();

        let info2 = install_extension_archive(&crx2_path, &dest_root).unwrap();
        assert!(info2.valid);
        assert_eq!(info2.name, "CRX2 Legacy Ext");
        assert_eq!(info2.version, "2.4.0");
        assert_eq!(info2.manifest_version, Some(2));
        assert_eq!(info2.permissions.len(), 2);
        assert!(Path::new(&info2.dir).join("manifest.json").is_file());
        assert!(Path::new(&info2.dir).join("bg.js").is_file());
        assert_ne!(info3.dir, info2.dir);
    }

    #[test]
    fn install_extension_archive_rejects_zip_slip_traversal() {
        let tmp = tempdir().unwrap();
        let dest_root = tmp.path().join("safe_exts");

        let evil_paths = [
            "../evil.txt",
            "nested/../../evil.txt",
            "..\\win_evil.txt",
            "/abs/evil.txt",
        ];

        for (i, evil_entry) in evil_paths.iter().enumerate() {
            let zip_bytes = build_zip_bytes(&[
                (
                    "manifest.json",
                    br#"{"manifest_version": 3, "name": "Sneaky", "version": "1.0.0"}"#,
                ),
                (evil_entry, b"pwned"),
            ]);
            let archive_path = tmp.path().join(format!("evil_{i}.zip"));
            std::fs::write(&archive_path, &zip_bytes).unwrap();

            let err = install_extension_archive(&archive_path, &dest_root).unwrap_err();
            assert!(
                matches!(err, AvkError::SecurityBlocked(_)),
                "expected SecurityBlocked for '{evil_entry}', got {err:?}"
            );
        }

        assert!(!tmp.path().join("evil.txt").exists());
        assert!(!tmp.path().join("win_evil.txt").exists());
        assert!(!dest_root.exists());
    }

    fn pb_encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_encode_len_field(field_no: u32, payload: &[u8], out: &mut Vec<u8>) {
        pb_encode_varint(((field_no as u64) << 3) | 2, out);
        pb_encode_varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn build_crx3_header(
        rsa_keys: &[&[u8]],
        ecdsa_keys: &[&[u8]],
        signed_crx_id: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut header = Vec::new();
        for pk in rsa_keys {
            let mut proof = Vec::new();
            pb_encode_len_field(1, pk, &mut proof);
            pb_encode_len_field(2, b"fake-rsa-sig", &mut proof);
            pb_encode_len_field(2, &proof, &mut header);
        }
        for pk in ecdsa_keys {
            let mut proof = Vec::new();
            pb_encode_len_field(1, pk, &mut proof);
            pb_encode_len_field(2, b"fake-ecdsa-sig", &mut proof);
            pb_encode_len_field(3, &proof, &mut header);
        }
        if let Some(cid) = signed_crx_id {
            let mut signed = Vec::new();
            pb_encode_len_field(1, cid, &mut signed);
            pb_encode_len_field(10000, &signed, &mut header);
        }
        header
    }

    #[test]
    fn inspect_crx_metadata_derives_canonical_id_and_verifies_crx3_and_crx2() {
        let zip_bytes = build_zip_bytes(&[(
            "manifest.json",
            br#"{"manifest_version": 3, "name": "Signed Ext", "version": "1.0.0"}"#,
        )]);

        // 1. CRX3 with matching RSA key proof + signed_header_data.crx_id
        let pubkey_rsa = b"DER-PUBLIC-KEY-AVALOKITE-TEST-001";
        let expected_hash = Sha256::digest(pubkey_rsa);
        let expected_crx_id = &expected_hash[..16];
        let expected_ext_id = derive_chrome_extension_id(pubkey_rsa);
        assert_eq!(expected_ext_id.len(), 32);
        assert!(expected_ext_id.bytes().all(|b| (b'a'..=b'p').contains(&b)));

        let header_ok = build_crx3_header(&[pubkey_rsa], &[], Some(expected_crx_id));
        let crx3_ok = wrap_as_crx3(&zip_bytes, &header_ok);

        let meta_ok = inspect_crx_metadata(&crx3_ok).unwrap();
        assert_eq!(meta_ok.crx_version, 3);
        assert_eq!(meta_ok.public_key_der.as_deref(), Some(pubkey_rsa.as_slice()));
        assert_eq!(meta_ok.crx_id_hex.as_deref(), Some(bytes_to_lower_hex(expected_crx_id).as_str()));
        assert_eq!(meta_ok.canonical_extension_id.as_deref(), Some(expected_ext_id.as_str()));
        assert!(meta_ok.id_verified);

        // 2. CRX3 with multiple proofs (Web Store key + publisher ECDSA key) picks matching proof
        let store_key = b"GOOGLE-WEB-STORE-KEY-OTHER";
        let pubkey_ecdsa = b"DER-ECDSA-PUBLISHER-KEY-AVK";
        let ecdsa_cid = &Sha256::digest(pubkey_ecdsa)[..16];
        let header_multi = build_crx3_header(&[store_key], &[pubkey_ecdsa], Some(ecdsa_cid));
        let crx3_multi = wrap_as_crx3(&zip_bytes, &header_multi);
        let meta_multi = inspect_crx_metadata(&crx3_multi).unwrap();
        assert!(meta_multi.id_verified);
        assert_eq!(meta_multi.public_key_der.as_deref(), Some(pubkey_ecdsa.as_slice()));
        assert_eq!(
            meta_multi.canonical_extension_id.as_deref(),
            Some(derive_chrome_extension_id(pubkey_ecdsa).as_str())
        );

        // 3. CRX3 with mismatched signed_header_data.crx_id -> id_verified == false
        let wrong_cid = [0xab_u8; 16];
        let header_bad = build_crx3_header(&[pubkey_rsa], &[], Some(&wrong_cid));
        let crx3_bad = wrap_as_crx3(&zip_bytes, &header_bad);
        let meta_bad = inspect_crx_metadata(&crx3_bad).unwrap();
        assert!(!meta_bad.id_verified);
        assert_eq!(meta_bad.crx_id_hex.as_deref(), Some("abababababababababababababababab"));
        assert_eq!(meta_bad.canonical_extension_id.as_deref(), Some(expected_ext_id.as_str()));

        // 4. CRX2 extracts pubkey and derives canonical ID
        let crx2 = wrap_as_crx2(&zip_bytes, pubkey_rsa, b"sig");
        let meta2 = inspect_crx_metadata(&crx2).unwrap();
        assert_eq!(meta2.crx_version, 2);
        assert_eq!(meta2.public_key_der.as_deref(), Some(pubkey_rsa.as_slice()));
        assert!(meta2.crx_id_hex.is_none());
        assert!(!meta2.id_verified);
        assert_eq!(meta2.canonical_extension_id.as_deref(), Some(expected_ext_id.as_str()));

        // 5. install_extension_archive populates canonical_extension_id & crx_version
        let tmp = tempdir().unwrap();
        let dest = tmp.path().join("ext_out");
        let crx3_path = tmp.path().join("verified.crx");
        std::fs::write(&crx3_path, &crx3_ok).unwrap();
        let installed = install_extension_archive(&crx3_path, &dest).unwrap();
        assert_eq!(installed.crx_version, Some(3));
        assert_eq!(
            installed.canonical_extension_id.as_deref(),
            Some(expected_ext_id.as_str())
        );

        // Plain ZIP has crx_version == None
        let zip_path = tmp.path().join("plain.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();
        let installed_zip = install_extension_archive(&zip_path, &dest).unwrap();
        assert!(installed_zip.crx_version.is_none());
        assert!(installed_zip.canonical_extension_id.is_none());

        // Plain ZIP passed to inspect_crx_metadata returns Err
        assert!(inspect_crx_metadata(&zip_bytes).is_err());
    }
}
