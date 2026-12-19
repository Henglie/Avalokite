//! Safe, non-locking Chromium `Default/History` SQLite reader.
//!
//! Always copies the SQLite database (plus optional `-wal` / `-shm` files) into
//! a short-lived temp directory removed automatically on drop so a running
//! browser profile is NEVER locked or touched.

use crate::error::Result;
use crate::model::{DomainVisitStat, HistoryEntry};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Seconds between Windows/WebKit epoch (`1601-01-01T00:00:00Z`) and Unix epoch (`1970-01-01T00:00:00Z`).
const WEBKIT_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
const WEBKIT_EPOCH_OFFSET_MICROS: i64 = WEBKIT_EPOCH_OFFSET_SECS * 1_000_000;

/// Result of querying a browser profile's History database.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HistoryQueryResult {
    pub entries: Vec<HistoryEntry>,
    pub top_domains: Vec<DomainVisitStat>,
    pub total_urls_scanned: usize,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Convert a Chrome/WebKit microsecond timestamp (since `1601-01-01T00:00:00Z`) into RFC3339 UTC.
pub fn webkit_micros_to_rfc3339(webkit_us: i64) -> Option<String> {
    if webkit_us <= 0 {
        return None;
    }
    let unix_us = webkit_us.checked_sub(WEBKIT_EPOCH_OFFSET_MICROS)?;
    DateTime::<Utc>::from_timestamp_micros(unix_us).map(|dt| dt.to_rfc3339())
}

/// Current UTC timestamp encoded as Chrome/WebKit microseconds since `1601-01-01T00:00:00Z`.
pub fn utc_now_webkit_micros() -> i64 {
    let now_us = Utc::now().timestamp_micros();
    now_us.saturating_add(WEBKIT_EPOCH_OFFSET_MICROS)
}

/// Extract normalized hostname/domain from a URL string.
pub fn extract_domain(url: &str) -> String {
    let trimmed = url.trim();
    let after_scheme = match trimmed.split_once("://") {
        Some((_, rest)) => rest,
        None => trimmed,
    };
    let authority = after_scheme.split('/').next().unwrap_or(after_scheme);
    let authority = authority.split('?').next().unwrap_or(authority);
    let authority = authority.split('#').next().unwrap_or(authority);
    let host_port = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .map(|h| format!("{h}]"))
            .unwrap_or_else(|| host_port.to_string())
    } else {
        host_port.split(':').next().unwrap_or(host_port).to_string()
    };
    host.to_lowercase()
}

fn resolve_history_path(data_dir: &Path) -> Option<PathBuf> {
    let default_hist = data_dir.join("Default").join("History");
    if default_hist.is_file() {
        return Some(default_hist);
    }
    let direct_hist = data_dir.join("History");
    if direct_hist.is_file() {
        return Some(direct_hist);
    }
    None
}

/// Read browsing history from a Chromium profile directory safely via temporary file copy.
///
/// - Never locks a live Chromium `History` SQLite database.
/// - Supports optional case-insensitive substring `query` (matches URL or title).
/// - Aggregates `top_domains` across all matched URLs.
pub fn read_history(
    data_dir: &Path,
    query: Option<&str>,
    limit: usize,
) -> Result<HistoryQueryResult> {
    let Some(src_path) = resolve_history_path(data_dir) else {
        return Ok(HistoryQueryResult::default());
    };

    let temp_dir = std::env::temp_dir().join(format!("avk_hist_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir)?;
    let _guard = TempDirGuard(temp_dir.clone());

    let dst_db = temp_dir.join("History");
    std::fs::copy(&src_path, &dst_db)?;

    // Copy optional WAL/SHM sidecars if present so uncommitted writes are visible.
    if let Some(parent) = src_path.parent() {
        if let Some(fname) = src_path.file_name().and_then(|n| n.to_str()) {
            for suffix in ["-wal", "-shm"] {
                let sidecar = parent.join(format!("{fname}{suffix}"));
                if sidecar.is_file() {
                    let _ = std::fs::copy(&sidecar, temp_dir.join(format!("History{suffix}")));
                }
            }
        }
    }

    let conn = Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(
        "SELECT id, url, COALESCE(title, ''), COALESCE(visit_count, 0), COALESCE(last_visit_time, 0)
         FROM urls
         ORDER BY last_visit_time DESC, id DESC",
    )?;

    let q_norm = query
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let effective_limit = if limit == 0 { 200 } else { limit.min(10_000) };

    let mut entries = Vec::new();
    let mut domain_map: BTreeMap<String, (i64, usize)> = BTreeMap::new();
    let mut total_urls_scanned = 0usize;

    let rows = stmt.query_map([], |row| {
        let id: i64 = row.get(0)?;
        let url: String = row.get(1)?;
        let title: String = row.get(2)?;
        let visit_count: i64 = row.get(3)?;
        let last_visit_us: i64 = row.get(4)?;
        Ok((id, url, title, visit_count, last_visit_us))
    })?;

    for row in rows {
        let (id, url, title, visit_count, last_visit_us) = row?;
        total_urls_scanned += 1;

        if let Some(ref q) = q_norm {
            if !url.to_lowercase().contains(q) && !title.to_lowercase().contains(q) {
                continue;
            }
        }

        let domain = extract_domain(&url);
        if !domain.is_empty() {
            let entry = domain_map.entry(domain.clone()).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(visit_count.max(1));
            entry.1 += 1;
        }

        if entries.len() < effective_limit {
            entries.push(HistoryEntry {
                id,
                url,
                title,
                visit_count,
                last_visit_time: webkit_micros_to_rfc3339(last_visit_us),
                domain,
            });
        }
    }

    let mut top_domains: Vec<DomainVisitStat> = domain_map
        .into_iter()
        .map(|(domain, (total_visits, url_count))| DomainVisitStat {
            domain,
            total_visits,
            url_count,
        })
        .collect();
    top_domains.sort_by(|a, b| {
        b.total_visits
            .cmp(&a.total_visits)
            .then_with(|| b.url_count.cmp(&a.url_count))
            .then_with(|| a.domain.cmp(&b.domain))
    });
    top_domains.truncate(20);

    Ok(HistoryQueryResult {
        entries,
        top_domains,
        total_urls_scanned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn webkit_timestamp_conversion_and_history_temp_copy_read() {
        // 2024-01-01T00:00:00Z -> Unix 1704067200s
        let webkit_2024 = (1_704_067_200i64 + WEBKIT_EPOCH_OFFSET_SECS) * 1_000_000;
        let rfc = webkit_micros_to_rfc3339(webkit_2024).unwrap();
        assert!(rfc.starts_with("2024-01-01T00:00:00"));
        assert_eq!(webkit_micros_to_rfc3339(0), None);

        let dir = tempdir().unwrap();
        let def = dir.path().join("Default");
        std::fs::create_dir_all(&def).unwrap();
        let db_path = def.join("History");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE urls (
                id INTEGER PRIMARY KEY,
                url LONGVARCHAR,
                title LONGVARCHAR,
                visit_count INTEGER DEFAULT 0 NOT NULL,
                typed_count INTEGER DEFAULT 0 NOT NULL,
                last_visit_time INTEGER NOT NULL,
                hidden INTEGER DEFAULT 0 NOT NULL
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO urls (id, url, title, visit_count, last_visit_time) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![1, "https://docs.rs/tokio", "Tokio Docs", 12, webkit_2024],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO urls (id, url, title, visit_count, last_visit_time) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![2, "https://docs.rs/serde", "Serde Docs", 5, webkit_2024 + 5_000_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO urls (id, url, title, visit_count, last_visit_time) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![3, "https://example.com/list", "Example Drive", 8, webkit_2024 + 1_000_000],
        )
        .unwrap();

        // Keep `conn` open while reading to verify non-locking copy works even with live handle!
        let all = read_history(dir.path(), None, 100).unwrap();
        assert_eq!(all.entries.len(), 3);
        assert_eq!(all.total_urls_scanned, 3);
        assert_eq!(all.entries[0].title, "Serde Docs");
        assert_eq!(all.top_domains[0].domain, "docs.rs");
        assert_eq!(all.top_domains[0].total_visits, 17);
        assert_eq!(all.top_domains[0].url_count, 2);

        let filtered = read_history(dir.path(), Some("example"), 100).unwrap();
        assert_eq!(filtered.entries.len(), 1);
        assert_eq!(filtered.entries[0].domain, "example.com");
        assert!(filtered.entries[0]
            .last_visit_time
            .as_deref()
            .unwrap()
            .starts_with("2024-01-01T00:00:01"));
        drop(conn);
    }
}
