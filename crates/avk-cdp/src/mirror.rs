//! Forensic read-only offline site snapshot, screenshot large-frame hardening,
//! and quantitative visual pixel diff.
//!
//! Clean-room Rust implementation providing:
//! - Screenshot hardening with viewport/size awareness and automatic JPEG fallback (> 3.0 MB)
//! - Read-only offline site mirror (`index.html`, `snapshot.mhtml`, `assets/...`, `mirror-manifest.json`)
//!   with SHA-256 digests and Content-Type vs magic-byte authenticity verification
//! - 64x40 coarse RGB+luma grid visual pixel diff with uniform/blank-frame guard and top-12 hotspots.

use crate::CdpSession;
use avk_core::error::{AvkError, Result};
use base64::Engine;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

/// Threshold above which PNG captures automatically fall back to JPEG quality 92 (3.0 MiB).
pub const PNG_AUTO_FALLBACK_MAX_BYTES: usize = 3 * 1024 * 1024;

/// Default coarse visual diff grid dimensions (64x40 = 2,560 cells).
pub const VISUAL_DIFF_GRID_COLS: u32 = 64;
pub const VISUAL_DIFF_GRID_ROWS: u32 = 40;

/// Per-cell RGB difference percentage threshold to count as a changed cell.
pub const VISUAL_DIFF_CELL_THRESHOLD_PCT: f64 = 2.5;

/// Result returned by [`CdpSession::capture_screenshot_opts`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotResult {
    pub format: String,
    pub width_hint: Option<u32>,
    pub height_hint: Option<u32>,
    pub byte_len: usize,
    pub fallback_used: bool,
    pub base64: String,
}

/// Metadata and forensic authenticity audit for a single mirrored asset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirroredAssetRecord {
    pub url: String,
    pub local_path: String,
    pub mime_type: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub magic_ok: bool,
    pub magic_note: String,
}

/// Summary returned by [`CdpSession::capture_site_mirror`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteMirrorResult {
    pub url: String,
    pub title: String,
    pub out_dir: String,
    pub html_path: String,
    pub mhtml_path: Option<String>,
    pub manifest_path: String,
    pub asset_count: usize,
    pub suspicious_count: usize,
    pub total_bytes: usize,
    pub assets: Vec<MirroredAssetRecord>,
}

/// Single cell hotspot in a coarse visual diff grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualDiffCell {
    pub row: u32,
    pub col: u32,
    pub delta_luma: f64,
    pub delta_rgb: f64,
}

/// Quantitative visual pixel diff report returned by [`diff_rgba_grids`] and
/// [`CdpSession::compute_visual_diff`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualDiffReport {
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub width_a: u32,
    pub height_a: u32,
    pub width_b: u32,
    pub height_b: u32,
    pub mean_diff_pct: f64,
    pub max_cell_diff_pct: f64,
    pub changed_cells: usize,
    pub total_cells: usize,
    pub blank_frame_a: bool,
    pub blank_frame_b: bool,
    pub identical: bool,
    pub top_hotspots: Vec<VisualDiffCell>,
}

/// Compute lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn strip_bom_and_ws(mut bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        bytes = &bytes[3..];
    }
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn looks_like_html_doc(bytes: &[u8]) -> bool {
    let s = strip_bom_and_ws(bytes);
    starts_with_ignore_ascii_case(s, b"<!doctype html")
        || starts_with_ignore_ascii_case(s, b"<html")
        || starts_with_ignore_ascii_case(s, b"<head")
        || starts_with_ignore_ascii_case(s, b"<body")
        || starts_with_ignore_ascii_case(s, b"<title")
        || starts_with_ignore_ascii_case(s, b"<meta")
        || starts_with_ignore_ascii_case(s, b"<script")
        || starts_with_ignore_ascii_case(s, b"<div")
}

/// Audit HTTP/CDP `Content-Type` against actual file magic bytes.
///
/// Detects spoofed or challenge responses such as HTML error/bot-challenge pages served
/// under `image/png`, `image/jpeg`, `font/woff2`, `application/javascript`, `text/css`,
/// `application/json`, or `application/pdf`.
pub fn verify_mime_magic(mime: &str, bytes: &[u8]) -> (bool, String) {
    let base_mime = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    if base_mime.is_empty() {
        return (true, "no declared mime type".into());
    }

    let is_binary_mime = base_mime.starts_with("image/") && base_mime != "image/svg+xml"
        || base_mime.starts_with("font/")
        || matches!(
            base_mime.as_str(),
            "application/pdf"
                | "application/font-woff"
                | "application/font-woff2"
                | "application/x-font-ttf"
                | "application/vnd.ms-opentype"
        );

    if bytes.is_empty() {
        return if is_binary_mime {
            (false, format!("empty binary payload for {base_mime}"))
        } else {
            (true, "empty text payload".into())
        };
    }

    match base_mime.as_str() {
        "image/png" => {
            if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
                (true, "valid PNG signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as image/png".into())
            } else {
                (false, "magic bytes do not match PNG signature".into())
            }
        }
        "image/jpeg" | "image/jpg" => {
            if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                (true, "valid JPEG signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as image/jpeg".into())
            } else {
                (false, "magic bytes do not match JPEG signature".into())
            }
        }
        "image/gif" => {
            if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
                (true, "valid GIF signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as image/gif".into())
            } else {
                (false, "magic bytes do not match GIF signature".into())
            }
        }
        "image/webp" => {
            if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                (true, "valid WebP signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as image/webp".into())
            } else {
                (false, "magic bytes do not match RIFF..WEBP signature".into())
            }
        }
        "image/x-icon" | "image/vnd.microsoft.icon" => {
            let valid_ico = bytes.starts_with(&[0x00, 0x00, 0x01, 0x00])
                || bytes.starts_with(&[0x00, 0x00, 0x02, 0x00])
                || bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
            if valid_ico {
                (true, "valid ICO signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as image/x-icon".into())
            } else {
                (false, "magic bytes do not match ICO signature".into())
            }
        }
        "image/svg+xml" => {
            if looks_like_html_doc(bytes) {
                return (false, "HTML document disguised as image/svg+xml".into());
            }
            let prefix = &bytes[..bytes.len().min(4096)];
            let head = String::from_utf8_lossy(prefix).to_ascii_lowercase();
            if head.contains("<svg") || head.contains("<?xml") {
                (true, "valid SVG/XML header".into())
            } else {
                (false, "missing <svg> or <?xml> header for image/svg+xml".into())
            }
        }
        "font/woff" | "application/font-woff" => {
            if bytes.starts_with(b"wOFF") {
                (true, "valid WOFF signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as font/woff".into())
            } else {
                (false, "magic bytes do not match WOFF signature".into())
            }
        }
        "font/woff2" | "application/font-woff2" => {
            if bytes.starts_with(b"wOF2") {
                (true, "valid WOFF2 signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as font/woff2".into())
            } else {
                (false, "magic bytes do not match WOFF2 signature".into())
            }
        }
        "font/ttf" | "application/x-font-ttf" => {
            if bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]) || bytes.starts_with(b"true") {
                (true, "valid TTF signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as font/ttf".into())
            } else {
                (false, "magic bytes do not match TTF signature".into())
            }
        }
        "font/otf" | "application/vnd.ms-opentype" => {
            if bytes.starts_with(b"OTTO") {
                (true, "valid OTF signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as font/otf".into())
            } else {
                (false, "magic bytes do not match OTF signature".into())
            }
        }
        "application/pdf" => {
            if bytes.starts_with(b"%PDF-") {
                (true, "valid PDF signature".into())
            } else if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as application/pdf".into())
            } else {
                (false, "magic bytes do not match %PDF- signature".into())
            }
        }
        "application/javascript" | "text/javascript" | "application/x-javascript" => {
            if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as JavaScript".into())
            } else {
                (true, "ok".into())
            }
        }
        "text/css" => {
            if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as CSS".into())
            } else {
                (true, "ok".into())
            }
        }
        m if m == "application/json" || m == "text/json" || m.ends_with("+json") => {
            if looks_like_html_doc(bytes) {
                (false, "HTML payload disguised as JSON".into())
            } else if serde_json::from_slice::<Value>(strip_bom_and_ws(bytes)).is_ok() {
                (true, "valid JSON payload".into())
            } else {
                (false, "payload is not valid JSON".into())
            }
        }
        "text/html" | "application/xhtml+xml" => {
            let is_binary_sig = bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47])
                || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
                || bytes.starts_with(b"%PDF-");
            if is_binary_sig {
                (false, "binary media payload disguised as text/html".into())
            } else {
                (true, "ok".into())
            }
        }
        _ => (true, "unverified mime type".into()),
    }
}

/// Pure-Rust quantitative visual pixel diff over two equal-sized `cols x rows` RGBA byte grids.
///
/// - Computes per-cell RGB diff percentage and Rec. 709 luma diff percentage.
/// - Detects uniform/blank frames (`blank_frame_a`, `blank_frame_b`) via channel spread/variance
///   so two solid-black frames never produce a false-green `identical = true` result.
/// - Ranks up to the top 12 changed hotspot cells descending by `delta_rgb`.
pub fn diff_rgba_grids(a: &[u8], b: &[u8], cols: u32, rows: u32) -> Result<VisualDiffReport> {
    diff_rgba_grids_with_dims(a, b, cols, rows, cols, rows, cols, rows)
}

fn diff_rgba_grids_with_dims(
    a: &[u8],
    b: &[u8],
    cols: u32,
    rows: u32,
    width_a: u32,
    height_a: u32,
    width_b: u32,
    height_b: u32,
) -> Result<VisualDiffReport> {
    if cols == 0 || rows == 0 {
        return Err(AvkError::InvalidArg(
            "visual diff grid dimensions must be non-zero".into(),
        ));
    }
    let total_cells = (cols as usize)
        .checked_mul(rows as usize)
        .ok_or_else(|| AvkError::InvalidArg("visual diff grid dimensions overflow".into()))?;
    let expected_len = total_cells
        .checked_mul(4)
        .ok_or_else(|| AvkError::InvalidArg("visual diff buffer size overflow".into()))?;

    if a.len() != expected_len || b.len() != expected_len {
        return Err(AvkError::InvalidArg(format!(
            "RGBA grid length mismatch: expected {expected_len} bytes ({cols}x{rows}x4), got a={} b={}",
            a.len(),
            b.len()
        )));
    }

    let is_blank_frame = |buf: &[u8]| -> bool {
        let mut min_r = 255u8;
        let mut max_r = 0u8;
        let mut min_g = 255u8;
        let mut max_g = 0u8;
        let mut min_b = 255u8;
        let mut max_b = 0u8;
        let mut sum_luma = 0.0_f64;
        let mut sum_luma_sq = 0.0_f64;

        for px in buf.chunks_exact(4) {
            min_r = min_r.min(px[0]);
            max_r = max_r.max(px[0]);
            min_g = min_g.min(px[1]);
            max_g = max_g.max(px[1]);
            min_b = min_b.min(px[2]);
            max_b = max_b.max(px[2]);
            let luma = (0.2126 * (px[0] as f64)
                + 0.7152 * (px[1] as f64)
                + 0.0722 * (px[2] as f64))
                / 255.0;
            sum_luma += luma;
            sum_luma_sq += luma * luma;
        }

        let n = total_cells as f64;
        let mean = sum_luma / n;
        let variance = (sum_luma_sq / n - mean * mean).max(0.0);
        let spread_uniform =
            max_r.saturating_sub(min_r) <= 2
                && max_g.saturating_sub(min_g) <= 2
                && max_b.saturating_sub(min_b) <= 2;
        spread_uniform || variance < 1e-6
    };

    let blank_frame_a = is_blank_frame(a);
    let blank_frame_b = is_blank_frame(b);

    let mut sum_rgb_diff = 0.0_f64;
    let mut max_cell_diff_pct = 0.0_f64;
    let mut changed_cells = 0usize;
    let mut hotspots: Vec<VisualDiffCell> = Vec::new();

    for row in 0..rows {
        for col in 0..cols {
            let idx = ((row as usize) * (cols as usize) + (col as usize)) * 4;
            let ra = a[idx] as f64;
            let ga = a[idx + 1] as f64;
            let ba = a[idx + 2] as f64;

            let rb = b[idx] as f64;
            let gb = b[idx + 1] as f64;
            let bb = b[idx + 2] as f64;

            let delta_rgb = (((ra - rb).abs() + (ga - gb).abs() + (ba - bb).abs()) / (3.0 * 255.0))
                * 100.0;
            let luma_a = (0.2126 * ra + 0.7152 * ga + 0.0722 * ba) / 255.0;
            let luma_b = (0.2126 * rb + 0.7152 * gb + 0.0722 * bb) / 255.0;
            let delta_luma = (luma_a - luma_b).abs() * 100.0;

            sum_rgb_diff += delta_rgb;
            if delta_rgb > max_cell_diff_pct {
                max_cell_diff_pct = delta_rgb;
            }
            if delta_rgb > VISUAL_DIFF_CELL_THRESHOLD_PCT {
                changed_cells += 1;
            }
            if delta_rgb > 0.0 {
                hotspots.push(VisualDiffCell {
                    row,
                    col,
                    delta_luma: (delta_luma * 100.0).round() / 100.0,
                    delta_rgb: (delta_rgb * 100.0).round() / 100.0,
                });
            }
        }
    }

    hotspots.sort_by(|x, y| {
        y.delta_rgb
            .total_cmp(&x.delta_rgb)
            .then_with(|| y.delta_luma.total_cmp(&x.delta_luma))
            .then_with(|| x.row.cmp(&y.row))
            .then_with(|| x.col.cmp(&y.col))
    });
    hotspots.truncate(12);

    let mean_diff_pct = ((sum_rgb_diff / (total_cells as f64)) * 1000.0).round() / 1000.0;
    let max_cell_diff_pct = (max_cell_diff_pct * 1000.0).round() / 1000.0;
    let identical =
        changed_cells == 0 && max_cell_diff_pct < 0.01 && !blank_frame_a && !blank_frame_b;

    Ok(VisualDiffReport {
        grid_cols: cols,
        grid_rows: rows,
        width_a,
        height_a,
        width_b,
        height_b,
        mean_diff_pct,
        max_cell_diff_pct,
        changed_cells,
        total_cells,
        blank_frame_a,
        blank_frame_b,
        identical,
        top_hotspots: hotspots,
    })
}

fn decoded_base64_len(b64: &str) -> usize {
    let trimmed = b64.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let padding = trimmed.bytes().rev().take_while(|&b| b == b'=').count();
    (trimmed.len() / 4) * 3 - padding.min(2)
}

fn to_image_data_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("data:image/") {
        return trimmed.to_string();
    }
    let mime = if trimmed.starts_with("/9j/") {
        "image/jpeg"
    } else if trimmed.starts_with("R0lG") {
        "image/gif"
    } else if trimmed.starts_with("UklG") {
        "image/webp"
    } else {
        "image/png"
    };
    format!("data:{mime};base64,{trimmed}")
}

fn safe_asset_filename(index: usize, url: &str, mime_type: &str) -> String {
    let without_query = url.split('?').next().unwrap_or(url);
    let without_frag = without_query.split('#').next().unwrap_or(without_query);
    let raw_seg = without_frag
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("asset");

    let mut clean: String = raw_seg
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    while clean.contains("..") {
        clean = clean.replace("..", "_");
    }
    clean = clean.trim_matches('.').to_string();
    if clean.is_empty() {
        clean = "asset".into();
    }
    if clean.len() > 64 {
        clean.truncate(64);
    }

    let has_ext = clean.contains('.');
    if !has_ext {
        let base_mime = mime_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let ext = match base_mime.as_str() {
            "text/html" => "html",
            "text/css" => "css",
            "application/javascript" | "text/javascript" => "js",
            "application/json" => "json",
            "image/png" => "png",
            "image/jpeg" | "image/jpg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            "font/woff2" | "application/font-woff2" => "woff2",
            "font/woff" | "application/font-woff" => "woff",
            "application/pdf" => "pdf",
            _ => "bin",
        };
        clean.push('.');
        clean.push_str(ext);
    }

    format!("{index:04}_{clean}")
}

fn collect_frame_resources(
    frame_tree: &Value,
    out: &mut Vec<(String, String, String)>,
    seen: &mut HashSet<(String, String)>,
    limit: usize,
) {
    if out.len() >= limit {
        return;
    }
    let frame_id = frame_tree
        .pointer("/frame/id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if !frame_id.is_empty() {
        if let Some(resources) = frame_tree.get("resources").and_then(|v| v.as_array()) {
            for res in resources {
                if out.len() >= limit {
                    break;
                }
                let url = res
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if url.is_empty()
                    || url.starts_with("data:")
                    || url.starts_with("about:")
                    || url.starts_with("javascript:")
                {
                    continue;
                }
                let mime = res
                    .get("mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let key = (frame_id.clone(), url.to_string());
                if seen.insert(key) {
                    out.push((frame_id.clone(), url.to_string(), mime));
                }
            }
        }
    }

    if let Some(children) = frame_tree.get("childFrames").and_then(|v| v.as_array()) {
        for child in children {
            if out.len() >= limit {
                break;
            }
            collect_frame_resources(child, out, seen, limit);
        }
    }
}

impl CdpSession {
    /// Capture a screenshot with size metadata and large-frame hardening.
    ///
    /// When `format == "png"` and `auto_jpeg_fallback == true`, checks layout dimensions and
    /// automatically falls back to JPEG (`quality: 92`) if full-page pixel area is extreme,
    /// PNG capture fails, or the captured PNG exceeds 3.0 MiB.
    pub async fn capture_screenshot_opts(
        &self,
        format: &str,
        quality: Option<u8>,
        full_page: bool,
        auto_jpeg_fallback: bool,
    ) -> Result<ScreenshotResult> {
        let req_fmt = match format.trim().to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" => "jpeg",
            "webp" => "webp",
            _ => "png",
        };

        // Best-effort layout metrics lookup for width/height hints and proactive large-frame guard.
        let mut width_hint: Option<u32> = None;
        let mut height_hint: Option<u32> = None;
        if let Ok(metrics) = self.send("Page.getLayoutMetrics", json!({})).await {
            let dim_obj = if full_page {
                metrics
                    .get("cssContentSize")
                    .or_else(|| metrics.get("contentSize"))
            } else {
                metrics
                    .get("cssLayoutViewport")
                    .or_else(|| metrics.get("layoutViewport"))
            };
            if let Some(obj) = dim_obj {
                width_hint = obj
                    .get("width")
                    .and_then(|v| v.as_f64())
                    .or_else(|| obj.get("clientWidth").and_then(|v| v.as_f64()))
                    .map(|v| v.round().max(0.0) as u32);
                height_hint = obj
                    .get("height")
                    .and_then(|v| v.as_f64())
                    .or_else(|| obj.get("clientHeight").and_then(|v| v.as_f64()))
                    .map(|v| v.round().max(0.0) as u32);
            }
        }

        let proactive_jpeg = req_fmt == "png"
            && auto_jpeg_fallback
            && full_page
            && match (width_hint, height_hint) {
                (Some(w), Some(h)) => (w as u64) * (h as u64) > 16_000_000 || h > 12_000,
                _ => false,
            };

        if proactive_jpeg {
            let b64 = self.capture_raw_screenshot("jpeg", Some(92), full_page).await?;
            let byte_len = decoded_base64_len(&b64);
            return Ok(ScreenshotResult {
                format: "jpeg".into(),
                width_hint,
                height_hint,
                byte_len,
                fallback_used: true,
                base64: b64,
            });
        }

        let primary_quality = if req_fmt == "png" {
            None
        } else {
            Some(quality.unwrap_or(92).clamp(1, 100))
        };

        match self
            .capture_raw_screenshot(req_fmt, primary_quality, full_page)
            .await
        {
            Ok(b64) => {
                let byte_len = decoded_base64_len(&b64);
                if req_fmt == "png"
                    && auto_jpeg_fallback
                    && byte_len > PNG_AUTO_FALLBACK_MAX_BYTES
                {
                    if let Ok(jpeg_b64) = self
                        .capture_raw_screenshot("jpeg", Some(92), full_page)
                        .await
                    {
                        let jpeg_len = decoded_base64_len(&jpeg_b64);
                        return Ok(ScreenshotResult {
                            format: "jpeg".into(),
                            width_hint,
                            height_hint,
                            byte_len: jpeg_len,
                            fallback_used: true,
                            base64: jpeg_b64,
                        });
                    }
                }
                Ok(ScreenshotResult {
                    format: req_fmt.into(),
                    width_hint,
                    height_hint,
                    byte_len,
                    fallback_used: false,
                    base64: b64,
                })
            }
            Err(err) => {
                if req_fmt == "png" && auto_jpeg_fallback {
                    let jpeg_b64 = self
                        .capture_raw_screenshot("jpeg", Some(92), full_page)
                        .await?;
                    let jpeg_len = decoded_base64_len(&jpeg_b64);
                    Ok(ScreenshotResult {
                        format: "jpeg".into(),
                        width_hint,
                        height_hint,
                        byte_len: jpeg_len,
                        fallback_used: true,
                        base64: jpeg_b64,
                    })
                } else {
                    Err(err)
                }
            }
        }
    }

    async fn capture_raw_screenshot(
        &self,
        format: &str,
        quality: Option<u8>,
        full_page: bool,
    ) -> Result<String> {
        let mut params = json!({
            "format": format,
            "captureBeyondViewport": full_page
        });
        if let Some(q) = quality {
            params["quality"] = json!(q);
        }
        let res = self.send("Page.captureScreenshot", params).await?;
        res.get("data")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| AvkError::Runtime("screenshot response missing data".into()))
    }

    /// Capture a forensic read-only local offline archive of the active page.
    ///
    /// Saves `index.html`, `snapshot.mhtml` (via `Page.captureSnapshot`), up to `max_assets`
    /// sub-resources (default `80`, cap `300`) via `Page.getResourceTree` + `Page.getResourceContent`
    /// into `assets/`, and writes `mirror-manifest.json` with SHA-256 digests and magic-byte
    /// authenticity audit verdicts for every asset.
    pub async fn capture_site_mirror(
        &self,
        out_dir: impl AsRef<Path>,
        max_assets: usize,
    ) -> Result<SiteMirrorResult> {
        let out_dir = out_dir.as_ref();
        let assets_dir = out_dir.join("assets");
        tokio::fs::create_dir_all(&assets_dir).await?;

        let limit = if max_assets == 0 {
            80
        } else {
            max_assets.clamp(1, 300)
        };

        let _ = self.send("Page.enable", json!({})).await;

        // 1. Capture live rendered HTML, URL, and title.
        let page_info = self
            .eval_js(
                r#"(() => ({
  url: (typeof location !== 'undefined' && location.href) ? location.href : '',
  title: (typeof document !== 'undefined' && document.title) ? document.title : '',
  html: (typeof document !== 'undefined' && document.documentElement) ? document.documentElement.outerHTML : ''
}))()"#,
            )
            .await?;
        let url = page_info
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = page_info
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let html = page_info
            .get("html")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let html_path = out_dir.join("index.html");
        tokio::fs::write(&html_path, html.as_bytes()).await?;

        // 2. Capture MHTML snapshot (best-effort).
        let mut mhtml_path_str: Option<String> = None;
        if let Ok(snap) = self
            .send("Page.captureSnapshot", json!({ "format": "mhtml" }))
            .await
        {
            if let Some(mhtml_data) = snap.get("data").and_then(|v| v.as_str()) {
                if !mhtml_data.is_empty() {
                    let mhtml_path = out_dir.join("snapshot.mhtml");
                    tokio::fs::write(&mhtml_path, mhtml_data.as_bytes()).await?;
                    mhtml_path_str = Some(mhtml_path.to_string_lossy().to_string());
                }
            }
        }

        // 3. Enumerate resources via Page.getResourceTree and fetch contents via Page.getResourceContent.
        let mut planned: Vec<(String, String, String)> = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        if let Ok(tree) = self.send("Page.getResourceTree", json!({})).await {
            if let Some(ft) = tree.get("frameTree") {
                collect_frame_resources(ft, &mut planned, &mut seen, limit);
            }
        }

        let mut assets: Vec<MirroredAssetRecord> = Vec::with_capacity(planned.len());
        let mut total_bytes: usize = html.len();
        let mut suspicious_count: usize = 0;

        for (idx, (frame_id, res_url, mime_type)) in planned.into_iter().enumerate() {
            let Ok(content_res) = self
                .send(
                    "Page.getResourceContent",
                    json!({
                        "frameId": frame_id,
                        "url": res_url
                    }),
                )
                .await
            else {
                continue;
            };

            let raw_content = content_res
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let is_b64 = content_res
                .get("base64Encoded")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let bytes = if is_b64 {
                base64::engine::general_purpose::STANDARD
                    .decode(raw_content)
                    .unwrap_or_else(|_| raw_content.as_bytes().to_vec())
            } else {
                raw_content.as_bytes().to_vec()
            };

            let sha256 = sha256_hex(&bytes);
            let (magic_ok, magic_note) = verify_mime_magic(&mime_type, &bytes);
            if !magic_ok {
                suspicious_count += 1;
            }

            let file_name = safe_asset_filename(idx + 1, &res_url, &mime_type);
            let asset_abs = assets_dir.join(&file_name);
            tokio::fs::write(&asset_abs, &bytes).await?;

            let size_bytes = bytes.len();
            total_bytes += size_bytes;

            assets.push(MirroredAssetRecord {
                url: res_url,
                local_path: format!("assets/{file_name}"),
                mime_type,
                size_bytes,
                sha256,
                magic_ok,
                magic_note,
            });
        }

        let manifest_path = out_dir.join("mirror-manifest.json");
        let result = SiteMirrorResult {
            url,
            title,
            out_dir: out_dir.to_string_lossy().to_string(),
            html_path: html_path.to_string_lossy().to_string(),
            mhtml_path: mhtml_path_str,
            manifest_path: manifest_path.to_string_lossy().to_string(),
            asset_count: assets.len(),
            suspicious_count,
            total_bytes,
            assets,
        };

        let manifest_json = json!({
            "captured_at": Utc::now().to_rfc3339(),
            "url": result.url,
            "title": result.title,
            "html_path": result.html_path,
            "mhtml_path": result.mhtml_path,
            "asset_count": result.asset_count,
            "suspicious_count": result.suspicious_count,
            "total_bytes": result.total_bytes,
            "assets": result.assets
        });
        tokio::fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest_json)?,
        )
        .await?;

        Ok(result)
    }

    /// Quantitatively diff two base64 PNG/JPEG screenshots using an in-page offscreen `<canvas>`
    /// downsampled to a 64x40 coarse RGB+luma grid with uniform/blank-frame detection.
    pub async fn compute_visual_diff(
        &self,
        image_a_base64: &str,
        image_b_base64: &str,
    ) -> Result<VisualDiffReport> {
        if image_a_base64.trim().is_empty() || image_b_base64.trim().is_empty() {
            return Err(AvkError::InvalidArg(
                "compute_visual_diff requires two non-empty base64 images".into(),
            ));
        }

        let url_a = to_image_data_url(image_a_base64);
        let url_b = to_image_data_url(image_b_base64);
        let url_a_j = serde_json::to_string(&url_a)?;
        let url_b_j = serde_json::to_string(&url_b)?;
        let cols = VISUAL_DIFF_GRID_COLS;
        let rows = VISUAL_DIFF_GRID_ROWS;

        let js = format!(
            r#"(async () => {{
  const COLS = {cols};
  const ROWS = {rows};
  const loadImg = (src) => new Promise((resolve, reject) => {{
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('failed to decode base64 image'));
    img.src = src;
  }});
  const [imgA, imgB] = await Promise.all([loadImg({url_a_j}), loadImg({url_b_j})]);
  const canvas = document.createElement('canvas');
  canvas.width = COLS;
  canvas.height = ROWS;
  const ctx = canvas.getContext('2d', {{ willReadFrequently: true }});
  if (!ctx) throw new Error('2d canvas context unavailable');

  ctx.clearRect(0, 0, COLS, ROWS);
  ctx.drawImage(imgA, 0, 0, COLS, ROWS);
  const gridA = Array.from(ctx.getImageData(0, 0, COLS, ROWS).data);

  ctx.clearRect(0, 0, COLS, ROWS);
  ctx.drawImage(imgB, 0, 0, COLS, ROWS);
  const gridB = Array.from(ctx.getImageData(0, 0, COLS, ROWS).data);

  return {{
    widthA: imgA.naturalWidth || imgA.width || 0,
    heightA: imgA.naturalHeight || imgA.height || 0,
    widthB: imgB.naturalWidth || imgB.width || 0,
    heightB: imgB.naturalHeight || imgB.height || 0,
    gridA,
    gridB
  }};
}})()"#
        );

        let val = self.eval_js(&js).await?;
        let width_a = val.get("widthA").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let height_a = val.get("heightA").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let width_b = val.get("widthB").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let height_b = val.get("heightB").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

        let parse_grid = |key: &str| -> Result<Vec<u8>> {
            let arr = val
                .get(key)
                .and_then(|v| v.as_array())
                .ok_or_else(|| AvkError::Runtime(format!("visual diff missing {key}")))?;
            Ok(arr
                .iter()
                .map(|n| n.as_u64().unwrap_or(0).min(255) as u8)
                .collect())
        };

        let grid_a = parse_grid("gridA")?;
        let grid_b = parse_grid("gridB")?;

        diff_rgba_grids_with_dims(
            &grid_a, &grid_b, cols, rows, width_a, height_a, width_b, height_b,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn verify_mime_magic_validates_authentic_and_catches_disguised_html() {
        // Authentic signatures
        assert!(verify_mime_magic("image/png", b"\x89PNG\r\n\x1a\n\x00\x00").0);
        assert!(verify_mime_magic("image/jpeg; charset=binary", b"\xFF\xD8\xFF\xE0").0);
        assert!(verify_mime_magic("image/gif", b"GIF89a\x01\x00").0);
        assert!(verify_mime_magic("image/webp", b"RIFF\x24\x00\x00\x00WEBP").0);
        assert!(verify_mime_magic("font/woff2", b"wOF2\x00\x01\x00\x00").0);
        assert!(verify_mime_magic("application/pdf", b"%PDF-1.7\n").0);
        assert!(verify_mime_magic("application/json", br#"{"ok":true}"#).0);
        assert!(verify_mime_magic("image/svg+xml", b"<svg xmlns='http://www.w3.org/2000/svg'></svg>").0);

        // Disguised bot-challenge HTML served with non-HTML Content-Type
        let challenge_html = b"<!DOCTYPE html><html><head><title>Just a moment</title></head></html>";
        let (ok_png, note_png) = verify_mime_magic("image/png", challenge_html);
        assert!(!ok_png);
        assert!(note_png.contains("HTML"));

        let (ok_js, note_js) = verify_mime_magic("application/javascript", challenge_html);
        assert!(!ok_js);
        assert!(note_js.contains("HTML"));

        let (ok_woff2, _) = verify_mime_magic("font/woff2", challenge_html);
        assert!(!ok_woff2);

        let (ok_json, _) = verify_mime_magic("application/json", challenge_html);
        assert!(!ok_json);

        let (ok_svg, _) = verify_mime_magic("image/svg+xml", challenge_html);
        assert!(!ok_svg);
    }

    #[test]
    fn diff_rgba_grids_handles_identical_inverted_blank_and_hotspots() {
        // 1. Non-uniform identical gradient -> 0% diff, identical == true, blank == false
        let cols = 8u32;
        let rows = 5u32;
        let mut grad = Vec::with_capacity((cols * rows * 4) as usize);
        for r in 0..rows {
            for c in 0..cols {
                grad.extend_from_slice(&[(c * 30) as u8, (r * 50) as u8, 128, 255]);
            }
        }
        let same = diff_rgba_grids(&grad, &grad, cols, rows).unwrap();
        assert_eq!(same.mean_diff_pct, 0.0);
        assert_eq!(same.changed_cells, 0);
        assert!(!same.blank_frame_a);
        assert!(!same.blank_frame_b);
        assert!(same.identical);
        assert!(same.top_hotspots.is_empty());

        // 2. Completely opposite black vs white frames -> 100% diff, both blank detected
        let black = vec![0u8; (cols * rows * 4) as usize];
        let mut white = Vec::with_capacity((cols * rows * 4) as usize);
        for _ in 0..(cols * rows) {
            white.extend_from_slice(&[255, 255, 255, 255]);
        }
        let inv = diff_rgba_grids(&black, &white, cols, rows).unwrap();
        assert!((inv.mean_diff_pct - 100.0).abs() < 0.01);
        assert_eq!(inv.changed_cells, (cols * rows) as usize);
        assert!(inv.blank_frame_a);
        assert!(inv.blank_frame_b);
        assert!(!inv.identical);
        assert_eq!(inv.top_hotspots.len(), 12);

        // 3. Two solid black blank frames must NEVER report identical == true (false-green guard)
        let two_black = diff_rgba_grids(&black, &black, cols, rows).unwrap();
        assert_eq!(two_black.mean_diff_pct, 0.0);
        assert!(two_black.blank_frame_a);
        assert!(two_black.blank_frame_b);
        assert!(!two_black.identical);

        // 4. Hotspot ranking: largest localized change appears first
        let mut modified = grad.clone();
        // Small delta at (row=0, col=1)
        let idx_small = 1 * 4;
        modified[idx_small] = modified[idx_small].saturating_add(40);
        // Huge delta at (row=3, col=6)
        let idx_big = (3 * cols as usize + 6) * 4;
        modified[idx_big] = 255;
        modified[idx_big + 1] = 255;
        modified[idx_big + 2] = 255;
        let rep = diff_rgba_grids(&grad, &modified, cols, rows).unwrap();
        assert!(!rep.identical);
        assert_eq!(rep.changed_cells, 2);
        assert_eq!(rep.top_hotspots[0].row, 3);
        assert_eq!(rep.top_hotspots[0].col, 6);
        assert!(rep.top_hotspots[0].delta_rgb > rep.top_hotspots[1].delta_rgb);
    }

    #[tokio::test]
    async fn screenshot_fallback_site_mirror_and_visual_diff_over_mock_ws() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
        let challenge_b64 = base64::engine::general_purpose::STANDARD
            .encode(b"<!DOCTYPE html><html><body>Blocked</body></html>");
        let jpeg_b64 = base64::engine::general_purpose::STANDARD.encode(b"\xFF\xD8\xFF\xE0mock");

        let png_b64_srv = png_b64.clone();
        let challenge_b64_srv = challenge_b64.clone();
        let jpeg_b64_srv = jpeg_b64.clone();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("");
                let params = &req["params"];

                let resp = match method {
                    "Page.getLayoutMetrics" => json!({
                        "id": id,
                        "result": {
                            "cssLayoutViewport": { "width": 1280.0, "height": 800.0 },
                            "cssContentSize": { "width": 1280.0, "height": 18000.0 }
                        }
                    }),
                    "Page.captureScreenshot" => {
                        if params["format"] == "jpeg" {
                            json!({ "id": id, "result": { "data": jpeg_b64_srv } })
                        } else {
                            json!({ "id": id, "result": { "data": png_b64_srv } })
                        }
                    }
                    "Page.captureSnapshot" => json!({
                        "id": id,
                        "result": { "data": "From: <Saved by Avalokite>\r\n\r\n<html></html>" }
                    }),
                    "Page.getResourceTree" => json!({
                        "id": id,
                        "result": {
                            "frameTree": {
                                "frame": { "id": "F1", "url": "https://mirror.test/" },
                                "resources": [
                                    { "url": "https://mirror.test/logo.png", "mimeType": "image/png" },
                                    { "url": "https://mirror.test/fake.png", "mimeType": "image/png" }
                                ]
                            }
                        }
                    }),
                    "Page.getResourceContent" => {
                        let u = params["url"].as_str().unwrap_or("");
                        if u.ends_with("logo.png") {
                            json!({ "id": id, "result": { "content": png_b64_srv, "base64Encoded": true } })
                        } else {
                            json!({ "id": id, "result": { "content": challenge_b64_srv, "base64Encoded": true } })
                        }
                    }
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or("");
                        let value = if expr.contains("documentElement.outerHTML") {
                            json!({
                                "url": "https://mirror.test/",
                                "title": "Mirror Demo",
                                "html": "<html><body><h1>Mirror Demo</h1></body></html>"
                            })
                        } else if expr.contains("getImageData") {
                            let cells = (VISUAL_DIFF_GRID_COLS * VISUAL_DIFF_GRID_ROWS) as usize;
                            let mut grid_a = Vec::with_capacity(cells * 4);
                            for i in 0..cells {
                                grid_a.extend_from_slice(&[(i % 255) as u8, 100, 150, 255]);
                            }
                            let mut grid_b = grid_a.clone();
                            grid_b[0] = 255;
                            grid_b[1] = 255;
                            grid_b[2] = 255;
                            json!({
                                "widthA": 1280,
                                "heightA": 800,
                                "widthB": 1280,
                                "heightB": 800,
                                "gridA": grid_a,
                                "gridB": grid_b
                            })
                        } else {
                            json!({})
                        };
                        json!({ "id": id, "result": { "result": { "value": value } } })
                    }
                    _ => json!({ "id": id, "result": {} }),
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = CdpSession::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();

        // 1. Huge full_page PNG triggers automatic JPEG quality 92 fallback
        let shot = sess
            .capture_screenshot_opts("png", None, true, true)
            .await
            .unwrap();
        assert_eq!(shot.format, "jpeg");
        assert!(shot.fallback_used);
        assert_eq!(shot.height_hint, Some(18000));

        // 2. Site mirror captures index.html, snapshot.mhtml, 2 assets, flags 1 suspicious disguised PNG
        let tmp_dir = std::env::temp_dir().join(format!(
            "avk_cdp_mirror_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let mirror = sess.capture_site_mirror(&tmp_dir, 20).await.unwrap();
        assert_eq!(mirror.asset_count, 2);
        assert_eq!(mirror.suspicious_count, 1);
        assert!(mirror.mhtml_path.is_some());
        assert!(Path::new(&mirror.html_path).exists());
        assert!(Path::new(&mirror.manifest_path).exists());
        assert!(mirror.assets[0].magic_ok);
        assert!(!mirror.assets[1].magic_ok);
        assert_eq!(mirror.assets[0].sha256.len(), 64);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // 3. Visual pixel diff over mock WS
        let diff = sess.compute_visual_diff(&png_b64, &jpeg_b64).await.unwrap();
        assert_eq!(diff.grid_cols, 64);
        assert_eq!(diff.grid_rows, 40);
        assert_eq!(diff.changed_cells, 1);
        assert!(!diff.blank_frame_a);
        assert!(!diff.identical);
        assert_eq!(diff.top_hotspots[0].row, 0);
        assert_eq!(diff.top_hotspots[0].col, 0);
    }

    #[tokio::test]
    async fn screenshot_opts_falls_back_to_jpeg_on_oversized_png_or_png_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let jpeg_b64 = base64::engine::general_purpose::STANDARD.encode(b"\xFF\xD8\xFF\xE0small");
        // > 3.0 MiB synthetic PNG base64
        let huge_png_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x89u8; 3 * 1024 * 1024 + 64]);
        let jpeg_srv = jpeg_b64.clone();
        let huge_srv = huge_png_b64.clone();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut png_attempts = 0u32;
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("");
                let params = &req["params"];

                let resp = match method {
                    "Page.getLayoutMetrics" => json!({
                        "id": id,
                        "result": { "cssLayoutViewport": { "width": 1280.0, "height": 720.0 } }
                    }),
                    "Page.captureScreenshot" => {
                        if params["format"] == "jpeg" {
                            assert_eq!(params["quality"], 92);
                            json!({ "id": id, "result": { "data": jpeg_srv } })
                        } else {
                            png_attempts += 1;
                            if png_attempts == 1 {
                                json!({ "id": id, "result": { "data": huge_srv } })
                            } else {
                                json!({ "id": id, "error": { "code": -32000, "message": "PNG OOM" } })
                            }
                        }
                    }
                    _ => json!({ "id": id, "result": {} }),
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = CdpSession::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();

        // Attempt 1: PNG exceeds 3.0 MiB -> auto JPEG quality 92 fallback
        let s1 = sess.capture_screenshot_opts("png", None, false, true).await.unwrap();
        assert_eq!(s1.format, "jpeg");
        assert!(s1.fallback_used);
        assert_eq!(s1.base64, jpeg_b64);

        // Attempt 2: PNG returns CDP error -> auto JPEG quality 92 fallback
        let s2 = sess.capture_screenshot_opts("png", None, false, true).await.unwrap();
        assert_eq!(s2.format, "jpeg");
        assert!(s2.fallback_used);
        assert_eq!(s2.base64, jpeg_b64);
    }
}
