//! Clean-room pure-Rust zero-render Fast Fetch engine ("轻羽法相" / `fast_fetch`).
//!
//! Designed for ultra-low-memory AI fetch workflows without spawning any browser
//! process: direct HTTP/1.1 + TLS transport, optional upstream HTTP/SOCKS5 proxy,
//! post-DNS SSRF guard (enforced on initial URL and every redirect hop), optional
//! EasyList URL filtering, per-host rate limiting, named in-memory RFC 6265
//! CookieJars, RFC 8288 `Link:` header parsing, Markdown content negotiation /
//! alternate-link discovery, and zero-panic HTML-to-Markdown + structured-data
//! extraction.
//!
//! 100% Apache-2.0 clean-room Rust, zero Win32 APIs.

use crate::{ip_in_cidr, is_private_or_reserved_ip, parse_cidr, IpCidr};
use avk_core::error::{AvkError, Result};
use base64::Engine;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use url::Url;

const DEFAULT_MAX_BYTES: usize = 65_536;
const MIN_MAX_BYTES: usize = 512;
const MAX_MAX_BYTES: usize = 524_288;
const MAX_HEADER_BYTES: usize = 128 * 1024;
const MAX_WIRE_BODY_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MIN_TIMEOUT_MS: u64 = 500;
const MAX_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_MAX_REDIRECTS: u8 = 8;
const MAX_REDIRECTS_CAP: u8 = 15;
const MAX_COOKIES_PER_SESSION: usize = 512;
const CLUTTER_FALLBACK_MIN_CHARS: usize = 160;
const MAX_DOM_DEPTH: usize = 256;
const TRUNCATED_SUFFIX: &str = "\n\n[truncated]";
const DEFAULT_USER_AGENT: &str =
    "Avalokite-FastFetch/0.0.2 (+https://github.com/Henglie/Avalokite)";

/// Request configuration for [`FastFetchEngine::fetch`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FastFetchRequest {
    pub url: String,
    /// Output mode: `"markdown"` (default) | `"structured"` | `"html"` | `"raw"`.
    pub mode: String,
    /// Boilerplate stripping mode for HTML-to-Markdown: `"clutter"` (default) | `"shell"` | `"none"`.
    pub strip_mode: String,
    /// Maximum UTF-8 byte length of returned text payload (default `65_536`, clamped `512..=524_288`).
    pub max_bytes: usize,
    /// When `true` (default), sends `Accept: text/markdown, text/html;q=0.9, */*;q=0.8`
    /// and honors server Markdown content negotiation or `rel="alternate"` Markdown links.
    pub prefer_markdown: bool,
    pub user_agent: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Optional upstream proxy URL (`http://[user:pass@]host:port` or `socks5://[user:pass@]host:port`).
    pub proxy_url: Option<String>,
    /// Post-DNS SSRF guard blocking private/loopback/link-local/CGNAT/reserved IPs (default `true`).
    pub block_private_networks: bool,
    /// Additional IPv4/IPv6 CIDR blocks denied by the post-DNS SSRF guard.
    pub blocked_cidrs: Vec<String>,
    /// Optional EasyList-style URL filter rules checked on the initial URL and every redirect hop.
    pub easylist_rules: Vec<String>,
    /// Optional named in-memory CookieJar session identifier.
    pub session_id: Option<String>,
    /// Minimum spacing in milliseconds between requests to the same host (`0` disables).
    pub rate_limit_ms: u64,
    /// Allows invalid/self-signed TLS certificates ONLY when explicitly set to `true` (default `false`).
    pub insecure_tls: bool,
    /// End-to-end fetch timeout in milliseconds (default `15_000`, clamped `500..=60_000`).
    pub timeout_ms: u64,
    /// Maximum HTTP redirects to follow (default `8`, clamped `0..=15`).
    pub max_redirects: u8,
}

impl Default for FastFetchRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            mode: "markdown".to_string(),
            strip_mode: "clutter".to_string(),
            max_bytes: DEFAULT_MAX_BYTES,
            prefer_markdown: true,
            user_agent: None,
            headers: BTreeMap::new(),
            proxy_url: None,
            block_private_networks: true,
            blocked_cidrs: Vec::new(),
            easylist_rules: Vec::new(),
            session_id: None,
            rate_limit_ms: 0,
            insecure_tls: false,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_redirects: DEFAULT_MAX_REDIRECTS,
        }
    }
}

/// Output payload returned by [`FastFetchEngine::fetch`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FastFetchResult {
    pub url: String,
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    /// Extraction origin: `"content_negotiation"` | `"alternate_link"` | `"html_dom"` | `"raw"`.
    pub source: String,
    pub title: String,
    pub lang: Option<String>,
    pub byte_len: usize,
    pub truncated: bool,
    pub elapsed_ms: u64,
    pub link_headers: Vec<Value>,
    pub cookies_stored: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// Summary metadata for a named in-memory cookie session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FastSessionSummary {
    pub session_id: String,
    pub cookie_count: usize,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
struct StoredCookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    #[allow(dead_code)]
    http_only: bool,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct FastCookieJar {
    cookies: Vec<StoredCookie>,
    updated_at: DateTime<Utc>,
}

impl FastCookieJar {
    fn new() -> Self {
        Self {
            cookies: Vec::new(),
            updated_at: Utc::now(),
        }
    }

    fn prune_expired(&mut self, now: DateTime<Utc>) {
        self.cookies
            .retain(|c| c.expires_at.map(|exp| exp > now).unwrap_or(true));
    }

    fn store_set_cookie(&mut self, header_val: &str, request_url: &Url, now: DateTime<Utc>) -> bool {
        let Some(req_host_raw) = request_url.host_str() else {
            return false;
        };
        let req_host = strip_brackets(req_host_raw).to_ascii_lowercase();

        let mut parts = header_val.split(';');
        let Some(first) = parts.next() else {
            return false;
        };
        let Some((raw_name, raw_val)) = first.split_once('=') else {
            return false;
        };
        let name = raw_name.trim();
        if name.is_empty() {
            return false;
        }
        let value = raw_val.trim().to_string();

        let mut domain = req_host.clone();
        let mut host_only = true;
        let mut path = default_cookie_path(request_url.path());
        let mut secure = false;
        let mut http_only = false;
        let mut expires_at: Option<DateTime<Utc>> = None;
        let mut has_max_age = false;

        for attr in parts {
            let attr = attr.trim();
            if attr.is_empty() {
                continue;
            }
            if let Some((k, v)) = attr.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("domain") {
                    let dom = val.trim_start_matches('.').to_ascii_lowercase();
                    if dom.is_empty() {
                        continue;
                    }
                    // Reject cross-domain cookie injection per RFC 6265.
                    if req_host == dom || req_host.ends_with(&format!(".{dom}")) {
                        domain = dom;
                        host_only = false;
                    } else {
                        return false;
                    }
                } else if key.eq_ignore_ascii_case("path") {
                    if val.starts_with('/') {
                        path = val.to_string();
                    }
                } else if key.eq_ignore_ascii_case("max-age") {
                    if let Ok(secs) = val.parse::<i64>() {
                        has_max_age = true;
                        expires_at = if secs <= 0 {
                            Some(now - chrono::Duration::seconds(1))
                        } else {
                            Some(now + chrono::Duration::seconds(secs))
                        };
                    }
                } else if key.eq_ignore_ascii_case("expires") && !has_max_age {
                    if let Some(dt) = parse_http_date(val) {
                        expires_at = Some(dt);
                    }
                }
            } else if attr.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if attr.eq_ignore_ascii_case("httponly") {
                http_only = true;
            }
        }

        self.cookies
            .retain(|c| !(c.name == name && c.domain == domain && c.path == path));

        let is_expired = expires_at.map(|exp| exp <= now).unwrap_or(false);
        self.updated_at = now;
        if is_expired {
            return false;
        }

        if self.cookies.len() >= MAX_COOKIES_PER_SESSION {
            self.cookies.remove(0);
        }
        self.cookies.push(StoredCookie {
            name: name.to_string(),
            value,
            domain,
            host_only,
            path,
            secure,
            http_only,
            expires_at,
        });
        true
    }

    fn cookie_header_for(&mut self, request_url: &Url, now: DateTime<Utc>) -> Option<String> {
        self.prune_expired(now);
        let req_host = strip_brackets(request_url.host_str()?).to_ascii_lowercase();
        let req_path = if request_url.path().is_empty() {
            "/"
        } else {
            request_url.path()
        };
        let is_https = request_url.scheme().eq_ignore_ascii_case("https");

        let mut matched: Vec<&StoredCookie> = self
            .cookies
            .iter()
            .filter(|c| {
                if c.secure && !is_https {
                    return false;
                }
                let domain_ok = if c.host_only {
                    req_host == c.domain
                } else {
                    req_host == c.domain || req_host.ends_with(&format!(".{}", c.domain))
                };
                if !domain_ok {
                    return false;
                }
                cookie_path_matches(req_path, &c.path)
            })
            .collect();

        if matched.is_empty() {
            return None;
        }
        // RFC 6265 §5.4: longer paths come first.
        matched.sort_by(|a, b| b.path.len().cmp(&a.path.len()));
        let joined = matched
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        Some(joined)
    }
}

fn default_cookie_path(req_path: &str) -> String {
    if !req_path.starts_with('/') {
        return "/".to_string();
    }
    match req_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => req_path[..idx].to_string(),
    }
}

fn cookie_path_matches(req_path: &str, cookie_path: &str) -> bool {
    if req_path == cookie_path {
        return true;
    }
    if req_path.starts_with(cookie_path) {
        if cookie_path.ends_with('/') {
            return true;
        }
        return req_path.as_bytes().get(cookie_path.len()) == Some(&b'/');
    }
    false
}

fn parse_http_date(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    // Handle RFC 850 / legacy cookie date form: "Wed, 09-Jun-2026 10:18:14 GMT"
    let normalized = trimmed.replace('-', " ");
    let without_tz = normalized
        .strip_suffix(" GMT")
        .or_else(|| normalized.strip_suffix(" UTC"))
        .unwrap_or(&normalized);
    let after_comma = without_tz
        .split_once(',')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(without_tz.trim());
    let parts: Vec<&str> = after_comma.split_whitespace().collect();
    if parts.len() == 4 {
        let day: u32 = parts[0].parse().ok()?;
        let month: u32 = match parts[1].to_ascii_lowercase().as_str() {
            "jan" => 1,
            "feb" => 2,
            "mar" => 3,
            "apr" => 4,
            "may" => 5,
            "jun" => 6,
            "jul" => 7,
            "aug" => 8,
            "sep" => 9,
            "oct" => 10,
            "nov" => 11,
            "dec" => 12,
            _ => return None,
        };
        let mut year: i32 = parts[2].parse().ok()?;
        if year < 100 {
            year += if year >= 70 { 1900 } else { 2000 };
        }
        let time = NaiveTime::parse_from_str(parts[3], "%H:%M:%S").ok()?;
        let date = NaiveDate::from_ymd_opt(year, month, day)?;
        let ndt = NaiveDateTime::new(date, time);
        return Some(Utc.from_utc_datetime(&ndt));
    }
    None
}

/// Thread-safe, clonable zero-render Fast Fetch engine with named CookieJars
/// and per-host rate limiting.
#[derive(Debug, Clone, Default)]
pub struct FastFetchEngine {
    sessions: Arc<Mutex<HashMap<String, FastCookieJar>>>,
    rate_limits: Arc<Mutex<HashMap<String, Instant>>>,
}

impl FastFetchEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// List all active named cookie sessions (sorted by `session_id`).
    pub async fn list_sessions(&self) -> Vec<FastSessionSummary> {
        let now = Utc::now();
        let mut guard = self.sessions.lock().await;
        let mut out: Vec<FastSessionSummary> = guard
            .iter_mut()
            .map(|(id, jar)| {
                jar.prune_expired(now);
                FastSessionSummary {
                    session_id: id.clone(),
                    cookie_count: jar.cookies.len(),
                    updated_at: jar.updated_at.to_rfc3339(),
                }
            })
            .collect();
        out.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        out
    }

    /// Clear one named cookie session (when `Some`) or all sessions (when `None`).
    /// Returns the number of sessions removed.
    pub async fn clear_session(&self, session_id: Option<&str>) -> usize {
        let mut guard = self.sessions.lock().await;
        match session_id {
            Some(id) => usize::from(guard.remove(id).is_some()),
            None => {
                let count = guard.len();
                guard.clear();
                count
            }
        }
    }

    /// Execute a fast zero-render HTTP/HTTPS fetch and extract Markdown,
    /// structured metadata, HTML, or raw text.
    pub async fn fetch(&self, req: FastFetchRequest) -> Result<FastFetchResult> {
        let started = Instant::now();

        let mode = normalize_mode(&req.mode)?;
        let strip_mode = normalize_strip_mode(&req.strip_mode);
        let max_bytes = req.max_bytes.clamp(MIN_MAX_BYTES, MAX_MAX_BYTES);
        let timeout_ms = req.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        let max_redirects = req.max_redirects.min(MAX_REDIRECTS_CAP);

        let initial_url = parse_and_validate_http_url(&req.url)?;
        validate_custom_headers(&req.headers, req.user_agent.as_deref())?;

        let parsed_cidrs: Vec<IpCidr> = req
            .blocked_cidrs
            .iter()
            .filter_map(|s| parse_cidr(s))
            .collect();

        let upstream_proxy = match req.proxy_url.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => Some(UpstreamProxy::parse(s)?),
            _ => None,
        };

        let ctx = FetchContext {
            engine: self,
            req: &req,
            parsed_cidrs: &parsed_cidrs,
            upstream_proxy: upstream_proxy.as_ref(),
            max_redirects,
        };

        let fut = async {
            let primary = ctx.execute_with_redirects(initial_url.clone()).await?;
            let link_headers = parse_link_headers(&primary.headers, &primary.final_url);
            let content_type = find_header(&primary.headers, "content-type")
                .unwrap_or("")
                .to_string();
            let body_text = String::from_utf8_lossy(&primary.body).into_owned();
            let is_md = is_markdown_content_type(&content_type);
            let is_html = !is_md && is_html_content(&content_type, &body_text);

            let (html_title, html_lang) = if is_html {
                let doc = HtmlDoc::parse(&body_text);
                (doc.title(), doc.lang())
            } else {
                (String::new(), None)
            };

            let mut total_cookies_stored = primary.cookies_stored;

            match mode {
                FetchMode::Markdown => {
                    if req.prefer_markdown && is_md {
                        let (md, truncated) =
                            truncate_utf8_with_marker(&body_text, max_bytes, primary.body_capped);
                        let title = extract_markdown_title(&md);
                        let byte_len = md.len();
                        return Ok(FastFetchResult {
                            url: req.url.clone(),
                            final_url: primary.final_url.to_string(),
                            status: primary.status,
                            content_type,
                            source: "content_negotiation".to_string(),
                            title,
                            lang: None,
                            byte_len,
                            truncated,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            link_headers,
                            cookies_stored: total_cookies_stored,
                            markdown: Some(md),
                            structured_data: None,
                            body: None,
                        });
                    }

                    if is_html {
                        if req.prefer_markdown {
                            if let Some(alt_url) = find_alternate_markdown_url(
                                &link_headers,
                                &body_text,
                                &primary.final_url,
                            ) {
                                if alt_url != primary.final_url {
                                    if let Ok(alt_resp) =
                                        ctx.execute_with_redirects(alt_url).await
                                    {
                                        total_cookies_stored += alt_resp.cookies_stored;
                                        let alt_ct = find_header(&alt_resp.headers, "content-type")
                                            .unwrap_or("")
                                            .to_string();
                                        let alt_text =
                                            String::from_utf8_lossy(&alt_resp.body).into_owned();
                                        let alt_ok = (200..300).contains(&alt_resp.status)
                                            && (is_markdown_content_type(&alt_ct)
                                                || media_type(&alt_ct) == "text/plain"
                                                || !is_html_content(&alt_ct, &alt_text));
                                        if alt_ok && !alt_text.trim().is_empty() {
                                            let (md, truncated) = truncate_utf8_with_marker(
                                                &alt_text,
                                                max_bytes,
                                                alt_resp.body_capped,
                                            );
                                            let title = if !html_title.is_empty() {
                                                html_title
                                            } else {
                                                extract_markdown_title(&md)
                                            };
                                            let byte_len = md.len();
                                            return Ok(FastFetchResult {
                                                url: req.url.clone(),
                                                final_url: alt_resp.final_url.to_string(),
                                                status: alt_resp.status,
                                                content_type: alt_ct,
                                                source: "alternate_link".to_string(),
                                                title,
                                                lang: html_lang,
                                                byte_len,
                                                truncated,
                                                elapsed_ms: started.elapsed().as_millis() as u64,
                                                link_headers,
                                                cookies_stored: total_cookies_stored,
                                                markdown: Some(md),
                                                structured_data: None,
                                                body: None,
                                            });
                                        }
                                    }
                                }
                            }
                        }

                        let (title, md, mut truncated) = html_to_markdown(
                            &body_text,
                            Some(&primary.final_url),
                            strip_mode,
                            max_bytes,
                        );
                        if primary.body_capped {
                            truncated = true;
                        }
                        let byte_len = md.len();
                        Ok(FastFetchResult {
                            url: req.url.clone(),
                            final_url: primary.final_url.to_string(),
                            status: primary.status,
                            content_type,
                            source: "html_dom".to_string(),
                            title,
                            lang: html_lang,
                            byte_len,
                            truncated,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            link_headers,
                            cookies_stored: total_cookies_stored,
                            markdown: Some(md),
                            structured_data: None,
                            body: None,
                        })
                    } else {
                        let (text, truncated) =
                            truncate_utf8_with_marker(&body_text, max_bytes, primary.body_capped);
                        let title = if is_md {
                            extract_markdown_title(&text)
                        } else {
                            String::new()
                        };
                        let byte_len = text.len();
                        Ok(FastFetchResult {
                            url: req.url.clone(),
                            final_url: primary.final_url.to_string(),
                            status: primary.status,
                            content_type,
                            source: "raw".to_string(),
                            title,
                            lang: None,
                            byte_len,
                            truncated,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            link_headers,
                            cookies_stored: total_cookies_stored,
                            markdown: Some(text),
                            structured_data: None,
                            body: None,
                        })
                    }
                }
                FetchMode::Structured => {
                    let structured = extract_html_structured_data(
                        &body_text,
                        &primary.final_url,
                        link_headers.clone(),
                    );
                    let byte_len = serde_json::to_vec(&structured)
                        .map(|v| v.len())
                        .unwrap_or(primary.body.len());
                    Ok(FastFetchResult {
                        url: req.url.clone(),
                        final_url: primary.final_url.to_string(),
                        status: primary.status,
                        content_type,
                        source: if is_html {
                            "html_dom".to_string()
                        } else {
                            "raw".to_string()
                        },
                        title: html_title,
                        lang: html_lang,
                        byte_len,
                        truncated: primary.body_capped,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        link_headers,
                        cookies_stored: total_cookies_stored,
                        markdown: None,
                        structured_data: Some(structured),
                        body: None,
                    })
                }
                FetchMode::Html | FetchMode::Raw => {
                    let (body, truncated) =
                        truncate_utf8_with_marker(&body_text, max_bytes, primary.body_capped);
                    let byte_len = body.len();
                    let source = if matches!(mode, FetchMode::Html) && is_html {
                        "html_dom"
                    } else {
                        "raw"
                    };
                    Ok(FastFetchResult {
                        url: req.url.clone(),
                        final_url: primary.final_url.to_string(),
                        status: primary.status,
                        content_type,
                        source: source.to_string(),
                        title: html_title,
                        lang: html_lang,
                        byte_len,
                        truncated,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        link_headers,
                        cookies_stored: total_cookies_stored,
                        markdown: None,
                        structured_data: None,
                        body: Some(body),
                    })
                }
            }
        };

        tokio::time::timeout(Duration::from_millis(timeout_ms), fut)
            .await
            .map_err(|_| {
                AvkError::Runtime(format!("fast_fetch timed out after {timeout_ms} ms"))
            })?
    }

    async fn enforce_rate_limit(&self, host: &str, rate_limit_ms: u64) {
        if rate_limit_ms == 0 {
            return;
        }
        let key = strip_brackets(host).to_ascii_lowercase();
        let spacing = Duration::from_millis(rate_limit_ms);
        let target_time = {
            let mut guard = self.rate_limits.lock().await;
            let now = Instant::now();
            let next = match guard.get(&key).copied() {
                Some(last) if last + spacing > now => last + spacing,
                _ => now,
            };
            guard.insert(key, next);
            next
        };
        let now = Instant::now();
        if target_time > now {
            tokio::time::sleep(target_time - now).await;
        }
    }

    async fn cookie_header_for_session(&self, session_id: &str, url: &Url) -> Option<String> {
        let now = Utc::now();
        let mut guard = self.sessions.lock().await;
        guard.get_mut(session_id)?.cookie_header_for(url, now)
    }

    async fn store_cookies_for_session(
        &self,
        session_id: &str,
        headers: &[(String, String)],
        url: &Url,
    ) -> usize {
        let set_cookies: Vec<&str> = headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.as_str())
            .collect();
        if set_cookies.is_empty() {
            return 0;
        }
        let now = Utc::now();
        let mut guard = self.sessions.lock().await;
        let jar = guard
            .entry(session_id.to_string())
            .or_insert_with(FastCookieJar::new);
        let mut stored = 0usize;
        for sc in set_cookies {
            if jar.store_set_cookie(sc, url, now) {
                stored += 1;
            }
        }
        stored
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchMode {
    Markdown,
    Structured,
    Html,
    Raw,
}

fn normalize_mode(raw: &str) -> Result<FetchMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "markdown" => Ok(FetchMode::Markdown),
        "structured" => Ok(FetchMode::Structured),
        "html" => Ok(FetchMode::Html),
        "raw" => Ok(FetchMode::Raw),
        other => Err(AvkError::InvalidArg(format!(
            "invalid fast_fetch mode '{other}': expected markdown, structured, html, or raw"
        ))),
    }
}

fn normalize_strip_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "shell" => "shell",
        "none" => "none",
        _ => "clutter",
    }
}

struct FetchContext<'a> {
    engine: &'a FastFetchEngine,
    req: &'a FastFetchRequest,
    parsed_cidrs: &'a [IpCidr],
    upstream_proxy: Option<&'a UpstreamProxy>,
    max_redirects: u8,
}

struct CompletedHttpFetch {
    final_url: Url,
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    body_capped: bool,
    cookies_stored: usize,
}

impl<'a> FetchContext<'a> {
    async fn execute_with_redirects(&self, initial_url: Url) -> Result<CompletedHttpFetch> {
        let mut current_url = initial_url.clone();
        let mut cookies_stored_total = 0usize;
        let mut redirects_followed: u8 = 0;

        loop {
            let host = current_url
                .host_str()
                .ok_or_else(|| AvkError::InvalidArg("URL missing host".into()))?
                .to_string();
            let port = current_url
                .port_or_known_default()
                .ok_or_else(|| AvkError::InvalidArg("URL missing port".into()))?;

            // 1. Optional EasyList URL filter check (initial + every redirect hop).
            if !self.req.easylist_rules.is_empty() {
                if let Some(matched_rule) =
                    match_easylist_rules(current_url.as_str(), &host, &self.req.easylist_rules)
                {
                    return Err(AvkError::SecurityBlocked(format!(
                        "EasyList rule '{matched_rule}' blocked URL '{current_url}'"
                    )));
                }
            }

            // 2. Post-DNS SSRF guard (enforced BEFORE connecting on every hop).
            let resolved_addrs = if self.upstream_proxy.is_none() {
                resolve_and_validate_host(
                    &host,
                    port,
                    self.req.block_private_networks,
                    self.parsed_cidrs,
                )
                .await?
            } else {
                validate_host_for_proxy(
                    &host,
                    port,
                    self.req.block_private_networks,
                    self.parsed_cidrs,
                )
                .await?;
                Vec::new()
            };

            // 3. Per-host rate limit spacing.
            self.engine
                .enforce_rate_limit(&host, self.req.rate_limit_ms)
                .await;

            // 4. Session CookieJar lookup.
            let jar_cookie = match self.req.session_id.as_deref().filter(|s| !s.is_empty()) {
                Some(sid) => self.engine.cookie_header_for_session(sid, &current_url).await,
                None => None,
            };

            let same_origin = same_origin(&initial_url, &current_url);
            let raw_resp = send_single_http_request(
                &current_url,
                &resolved_addrs,
                self.req,
                self.upstream_proxy,
                jar_cookie.as_deref(),
                same_origin,
            )
            .await?;

            // 5. Persist Set-Cookie headers from this hop before evaluating redirect.
            if let Some(sid) = self.req.session_id.as_deref().filter(|s| !s.is_empty()) {
                cookies_stored_total += self
                    .engine
                    .store_cookies_for_session(sid, &raw_resp.headers, &current_url)
                    .await;
            }

            // 6. Follow HTTP redirects (301/302/303/307/308).
            let is_redirect = matches!(raw_resp.status, 301 | 302 | 303 | 307 | 308);
            if is_redirect {
                if let Some(location) = find_header(&raw_resp.headers, "location") {
                    if self.max_redirects == 0 {
                        return Ok(CompletedHttpFetch {
                            final_url: current_url,
                            status: raw_resp.status,
                            headers: raw_resp.headers,
                            body: raw_resp.body,
                            body_capped: raw_resp.body_capped,
                            cookies_stored: cookies_stored_total,
                        });
                    }
                    if redirects_followed >= self.max_redirects {
                        return Err(AvkError::Runtime(format!(
                            "too many redirects (exceeded max_redirects={})",
                            self.max_redirects
                        )));
                    }
                    let next_url = current_url.join(location.trim()).map_err(|e| {
                        AvkError::Runtime(format!("invalid redirect Location '{location}': {e}"))
                    })?;
                    validate_http_scheme(&next_url)?;
                    current_url = next_url;
                    redirects_followed += 1;
                    continue;
                }
            }

            return Ok(CompletedHttpFetch {
                final_url: current_url,
                status: raw_resp.status,
                headers: raw_resp.headers,
                body: raw_resp.body,
                body_capped: raw_resp.body_capped,
                cookies_stored: cookies_stored_total,
            });
        }
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str()
            .map(|s| s.to_ascii_lowercase())
            .eq(&b.host_str().map(|s| s.to_ascii_lowercase()))
        && a.port_or_known_default() == b.port_or_known_default()
}

fn strip_brackets(host: &str) -> &str {
    host.trim().trim_start_matches('[').trim_end_matches(']')
}

fn validate_http_scheme(url: &Url) -> Result<()> {
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(AvkError::InvalidArg(format!(
                "unsupported URL scheme '{other}': only http and https are allowed"
            )));
        }
    }
    if url.host_str().map(|h| h.trim().is_empty()).unwrap_or(true) {
        return Err(AvkError::InvalidArg("URL must include a host".into()));
    }
    Ok(())
}

fn parse_and_validate_http_url(raw: &str) -> Result<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AvkError::InvalidArg("URL must not be empty".into()));
    }
    if trimmed.contains('\r') || trimmed.contains('\n') {
        return Err(AvkError::InvalidArg(
            "URL must not contain CR or LF characters".into(),
        ));
    }
    let url = Url::parse(trimmed)
        .map_err(|e| AvkError::InvalidArg(format!("invalid URL '{trimmed}': {e}")))?;
    validate_http_scheme(&url)?;
    Ok(url)
}

fn validate_custom_headers(
    headers: &BTreeMap<String, String>,
    user_agent: Option<&str>,
) -> Result<()> {
    if let Some(ua) = user_agent {
        if ua.contains('\r') || ua.contains('\n') {
            return Err(AvkError::InvalidArg(
                "user_agent must not contain CR or LF".into(),
            ));
        }
    }
    for (k, v) in headers {
        let kt = k.trim();
        if kt.is_empty()
            || kt.contains('\r')
            || kt.contains('\n')
            || kt.contains(':')
            || v.contains('\r')
            || v.contains('\n')
        {
            return Err(AvkError::InvalidArg(format!(
                "invalid HTTP request header '{k}'"
            )));
        }
    }
    Ok(())
}

fn check_ip_ssrf(
    ip: IpAddr,
    host: &str,
    block_private_networks: bool,
    blocked_cidrs: &[IpCidr],
) -> Result<()> {
    if block_private_networks && is_private_or_reserved_ip(ip) {
        return Err(AvkError::PermissionDenied(format!(
            "SSRF guard blocked private/disallowed IP {ip} for host '{host}'"
        )));
    }
    if blocked_cidrs.iter().any(|c| ip_in_cidr(ip, c)) {
        return Err(AvkError::PermissionDenied(format!(
            "SSRF guard blocked private/disallowed IP {ip} (matched blocked CIDR) for host '{host}'"
        )));
    }
    Ok(())
}

async fn resolve_and_validate_host(
    host: &str,
    port: u16,
    block_private_networks: bool,
    blocked_cidrs: &[IpCidr],
) -> Result<Vec<SocketAddr>> {
    let bare = strip_brackets(host);
    let addrs: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((bare, port))
            .await
            .map_err(|e| AvkError::Runtime(format!("DNS lookup failed for '{bare}:{port}': {e}")))?
            .collect()
    };

    if addrs.is_empty() {
        return Err(AvkError::Runtime(format!(
            "DNS lookup returned no addresses for '{bare}:{port}'"
        )));
    }

    if block_private_networks || !blocked_cidrs.is_empty() {
        for addr in &addrs {
            check_ip_ssrf(addr.ip(), host, block_private_networks, blocked_cidrs)?;
        }
    }

    Ok(addrs)
}

async fn validate_host_for_proxy(
    host: &str,
    port: u16,
    block_private_networks: bool,
    blocked_cidrs: &[IpCidr],
) -> Result<()> {
    if !block_private_networks && blocked_cidrs.is_empty() {
        return Ok(());
    }
    let bare = strip_brackets(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return check_ip_ssrf(ip, host, block_private_networks, blocked_cidrs);
    }
    if block_private_networks
        && (bare.eq_ignore_ascii_case("localhost")
            || bare.to_ascii_lowercase().ends_with(".localhost"))
    {
        return Err(AvkError::PermissionDenied(format!(
            "SSRF guard blocked private/disallowed host '{host}'"
        )));
    }
    if let Ok(addrs) = tokio::net::lookup_host((bare, port)).await {
        for addr in addrs {
            check_ip_ssrf(addr.ip(), host, block_private_networks, blocked_cidrs)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Upstream Proxy (HTTP / SOCKS5)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProxyKind {
    Http,
    Socks5,
}

#[derive(Debug, Clone)]
struct UpstreamProxy {
    kind: ProxyKind,
    host: String,
    port: u16,
    auth: Option<(String, String)>,
}

impl UpstreamProxy {
    fn parse(raw: &str) -> Result<Self> {
        let u = Url::parse(raw)
            .map_err(|e| AvkError::InvalidArg(format!("invalid proxy_url '{raw}': {e}")))?;
        let (kind, default_port) = match u.scheme() {
            "http" => (ProxyKind::Http, 8080),
            "socks5" | "socks5h" => (ProxyKind::Socks5, 1080),
            other => {
                return Err(AvkError::InvalidArg(format!(
                    "unsupported proxy scheme '{other}': expected http:// or socks5://"
                )));
            }
        };
        let host = u
            .host_str()
            .ok_or_else(|| AvkError::InvalidArg("proxy_url missing host".into()))?;
        let port = u.port().unwrap_or(default_port);
        let auth = if !u.username().is_empty() || u.password().is_some() {
            let user = percent_decode(u.username());
            let pass = percent_decode(u.password().unwrap_or(""));
            Some((user, pass))
        } else {
            None
        };
        Ok(Self {
            kind,
            host: strip_brackets(host).to_string(),
            port,
            auth,
        })
    }

    fn basic_auth_header(&self) -> Option<String> {
        let (u, p) = self.auth.as_ref()?;
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}").as_bytes());
        Some(format!("Basic {token}"))
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

async fn connect_socks5_tunnel(
    proxy: &UpstreamProxy,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream> {
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(|e| {
            AvkError::Runtime(format!(
                "failed to connect to SOCKS5 proxy {}:{}: {e}",
                proxy.host, proxy.port
            ))
        })?;

    if proxy.auth.is_some() {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        stream.write_all(&[0x05, 0x01, 0x00]).await?;
    }

    let mut greeting = [0u8; 2];
    stream.read_exact(&mut greeting).await?;
    if greeting[0] != 0x05 {
        return Err(AvkError::Runtime("invalid SOCKS5 version in greeting".into()));
    }
    match greeting[1] {
        0x00 => {}
        0x02 => {
            let (u, p) = proxy
                .auth
                .as_ref()
                .ok_or_else(|| AvkError::Runtime("SOCKS5 proxy requires authentication".into()))?;
            let ub = u.as_bytes();
            let pb = p.as_bytes();
            if ub.len() > 255 || pb.len() > 255 {
                return Err(AvkError::InvalidArg(
                    "SOCKS5 username/password exceeds 255 bytes".into(),
                ));
            }
            let mut msg = Vec::with_capacity(3 + ub.len() + pb.len());
            msg.push(0x01);
            msg.push(ub.len() as u8);
            msg.extend_from_slice(ub);
            msg.push(pb.len() as u8);
            msg.extend_from_slice(pb);
            stream.write_all(&msg).await?;
            let mut auth_resp = [0u8; 2];
            stream.read_exact(&mut auth_resp).await?;
            if auth_resp[1] != 0x00 {
                return Err(AvkError::Runtime("SOCKS5 authentication failed".into()));
            }
        }
        other => {
            return Err(AvkError::Runtime(format!(
                "SOCKS5 proxy selected unsupported auth method 0x{other:02x}"
            )));
        }
    }

    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(AvkError::InvalidArg(
            "target hostname exceeds SOCKS5 255-byte limit".into(),
        ));
    }
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req).await?;

    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await?;
    if head[0] != 0x05 || head[1] != 0x00 {
        return Err(AvkError::Runtime(format!(
            "SOCKS5 CONNECT failed with reply code 0x{:02x}",
            head[1]
        )));
    }
    match head[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream.read_exact(&mut skip).await?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut skip).await?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream.read_exact(&mut skip).await?;
        }
        other => {
            return Err(AvkError::Runtime(format!(
                "SOCKS5 reply returned invalid ATYP 0x{other:02x}"
            )));
        }
    }
    Ok(stream)
}

async fn connect_http_proxy_tunnel(
    proxy: &UpstreamProxy,
    target_host_port: &str,
) -> Result<TcpStream> {
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(|e| {
            AvkError::Runtime(format!(
                "failed to connect to HTTP proxy {}:{}: {e}",
                proxy.host, proxy.port
            ))
        })?;

    let mut req = format!("CONNECT {target_host_port} HTTP/1.1\r\nHost: {target_host_port}\r\n");
    if let Some(auth) = proxy.basic_auth_header() {
        req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
    stream.write_all(req.as_bytes()).await?;

    // Read byte-by-byte until \r\n\r\n so we never over-read into TLS handshake bytes.
    let mut resp = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Err(AvkError::Runtime(
                "HTTP proxy closed connection during CONNECT".into(),
            ));
        }
        resp.push(byte[0]);
        if resp.ends_with(b"\r\n\r\n") {
            break;
        }
        if resp.len() > 16 * 1024 {
            return Err(AvkError::Runtime(
                "HTTP proxy CONNECT response header too large".into(),
            ));
        }
    }
    let head = String::from_utf8_lossy(&resp);
    let status_line = head.lines().next().unwrap_or("");
    let status_code = parse_status_code(status_line).unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(AvkError::Runtime(format!(
            "HTTP proxy rejected CONNECT: {status_line}"
        )));
    }
    Ok(stream)
}

// ---------------------------------------------------------------------------
// HTTP/1.1 Transport & Wire Reader
// ---------------------------------------------------------------------------

struct RawHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    body_capped: bool,
}

fn build_http_request_bytes(
    url: &Url,
    req: &FastFetchRequest,
    absolute_uri_proxy: Option<&UpstreamProxy>,
    jar_cookie: Option<&str>,
    same_origin: bool,
) -> Vec<u8> {
    let host_raw = url.host_str().unwrap_or("");
    let is_https = url.scheme() == "https";
    let default_port = if is_https { 443 } else { 80 };
    let host_header = match url.port() {
        Some(p) if p != default_port => format!("{host_raw}:{p}"),
        _ => host_raw.to_string(),
    };

    let target = if absolute_uri_proxy.is_some() {
        let mut t = format!("{}://{host_header}{}", url.scheme(), url.path());
        if let Some(q) = url.query() {
            t.push('?');
            t.push_str(q);
        }
        t
    } else {
        let mut t = if url.path().is_empty() {
            "/".to_string()
        } else {
            url.path().to_string()
        };
        if let Some(q) = url.query() {
            t.push('?');
            t.push_str(q);
        }
        t
    };

    let mut out_headers: Vec<(String, String)> = Vec::new();
    out_headers.push(("Host".into(), host_header));

    let has_custom = |name: &str| {
        req.headers
            .keys()
            .any(|k| k.trim().eq_ignore_ascii_case(name))
    };

    if !has_custom("User-Agent") {
        let ua = req
            .user_agent
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_USER_AGENT);
        out_headers.push(("User-Agent".into(), ua.to_string()));
    }
    if !has_custom("Accept") {
        let accept = if req.prefer_markdown {
            "text/markdown, text/html;q=0.9, */*;q=0.8"
        } else {
            "text/html, application/xhtml+xml, application/xml;q=0.9, */*;q=0.8"
        };
        out_headers.push(("Accept".into(), accept.to_string()));
    }
    if !has_custom("Accept-Encoding") {
        out_headers.push(("Accept-Encoding".into(), "gzip, deflate".into()));
    }
    if let Some(proxy) = absolute_uri_proxy {
        if let Some(auth) = proxy.basic_auth_header() {
            out_headers.push(("Proxy-Authorization".into(), auth));
        }
        out_headers.push(("Proxy-Connection".into(), "close".into()));
    }

    let mut custom_cookie: Option<String> = None;
    for (k, v) in &req.headers {
        let key = k.trim();
        if key.eq_ignore_ascii_case("Host") || key.eq_ignore_ascii_case("Connection") {
            continue;
        }
        if !same_origin
            && (key.eq_ignore_ascii_case("Authorization")
                || key.eq_ignore_ascii_case("Proxy-Authorization"))
        {
            continue;
        }
        if key.eq_ignore_ascii_case("Cookie") {
            custom_cookie = Some(v.trim().to_string());
            continue;
        }
        out_headers.push((key.to_string(), v.trim().to_string()));
    }

    match (jar_cookie, custom_cookie) {
        (Some(jc), Some(cc)) if !cc.is_empty() => {
            out_headers.push(("Cookie".into(), format!("{jc}; {cc}")));
        }
        (Some(jc), _) => {
            out_headers.push(("Cookie".into(), jc.to_string()));
        }
        (None, Some(cc)) if !cc.is_empty() => {
            out_headers.push(("Cookie".into(), cc));
        }
        _ => {}
    }

    out_headers.push(("Connection".into(), "close".into()));

    let mut buf = format!("GET {target} HTTP/1.1\r\n");
    for (k, v) in &out_headers {
        buf.push_str(k);
        buf.push_str(": ");
        buf.push_str(v);
        buf.push_str("\r\n");
    }
    buf.push_str("\r\n");
    buf.into_bytes()
}

async fn send_single_http_request(
    url: &Url,
    resolved_addrs: &[SocketAddr],
    req: &FastFetchRequest,
    proxy: Option<&UpstreamProxy>,
    jar_cookie: Option<&str>,
    same_origin: bool,
) -> Result<RawHttpResponse> {
    let is_https = url.scheme() == "https";
    let host_raw = url
        .host_str()
        .ok_or_else(|| AvkError::InvalidArg("URL missing host".into()))?;
    let bare_host = strip_brackets(host_raw);
    let port = url
        .port_or_known_default()
        .ok_or_else(|| AvkError::InvalidArg("URL missing port".into()))?;
    let target_host_port = if host_raw.starts_with('[') {
        format!("{host_raw}:{port}")
    } else if bare_host.contains(':') {
        format!("[{bare_host}]:{port}")
    } else {
        format!("{bare_host}:{port}")
    };

    match (proxy, is_https) {
        (None, false) => {
            let mut stream = TcpStream::connect(resolved_addrs).await.map_err(|e| {
                AvkError::Runtime(format!("TCP connect to {target_host_port} failed: {e}"))
            })?;
            let wire = build_http_request_bytes(url, req, None, jar_cookie, same_origin);
            execute_on_stream(&mut stream, &wire).await
        }
        (None, true) => {
            let tcp = TcpStream::connect(resolved_addrs).await.map_err(|e| {
                AvkError::Runtime(format!("TCP connect to {target_host_port} failed: {e}"))
            })?;
            let mut tls = wrap_tls(tcp, bare_host, req.insecure_tls).await?;
            let wire = build_http_request_bytes(url, req, None, jar_cookie, same_origin);
            execute_on_stream(&mut tls, &wire).await
        }
        (Some(p), false) if p.kind == ProxyKind::Http => {
            let mut stream = TcpStream::connect((p.host.as_str(), p.port))
                .await
                .map_err(|e| {
                    AvkError::Runtime(format!(
                        "failed to connect to HTTP proxy {}:{}: {e}",
                        p.host, p.port
                    ))
                })?;
            let wire = build_http_request_bytes(url, req, Some(p), jar_cookie, same_origin);
            execute_on_stream(&mut stream, &wire).await
        }
        (Some(p), true) if p.kind == ProxyKind::Http => {
            let tcp = connect_http_proxy_tunnel(p, &target_host_port).await?;
            let mut tls = wrap_tls(tcp, bare_host, req.insecure_tls).await?;
            let wire = build_http_request_bytes(url, req, None, jar_cookie, same_origin);
            execute_on_stream(&mut tls, &wire).await
        }
        (Some(p), false) => {
            let mut stream = connect_socks5_tunnel(p, bare_host, port).await?;
            let wire = build_http_request_bytes(url, req, None, jar_cookie, same_origin);
            execute_on_stream(&mut stream, &wire).await
        }
        (Some(p), true) => {
            let tcp = connect_socks5_tunnel(p, bare_host, port).await?;
            let mut tls = wrap_tls(tcp, bare_host, req.insecure_tls).await?;
            let wire = build_http_request_bytes(url, req, None, jar_cookie, same_origin);
            execute_on_stream(&mut tls, &wire).await
        }
    }
}

async fn wrap_tls(
    stream: TcpStream,
    sni_host: &str,
    insecure_tls: bool,
) -> Result<tokio_native_tls::TlsStream<TcpStream>> {
    let mut builder = native_tls::TlsConnector::builder();
    if insecure_tls {
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
    }
    let native = builder
        .build()
        .map_err(|e| AvkError::Runtime(format!("TLS connector init failed: {e}")))?;
    let connector = tokio_native_tls::TlsConnector::from(native);
    connector
        .connect(sni_host, stream)
        .await
        .map_err(|e| AvkError::Runtime(format!("TLS handshake with '{sni_host}' failed: {e}")))
}

async fn execute_on_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    request_wire: &[u8],
) -> Result<RawHttpResponse> {
    stream.write_all(request_wire).await?;
    stream.flush().await?;
    read_http_response(stream).await
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, 2));
    }
    None
}

fn parse_status_code(status_line: &str) -> Option<u16> {
    let mut parts = status_line.split_whitespace();
    let proto = parts.next()?;
    if !proto.to_ascii_uppercase().starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

async fn read_http_response<S: AsyncRead + Unpin>(stream: &mut S) -> Result<RawHttpResponse> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 8192];

    let (status, headers, leftover) = loop {
        let (head_end, sep_len) = loop {
            if let Some(found) = find_header_end(&buf) {
                break found;
            }
            if buf.len() > MAX_HEADER_BYTES {
                return Err(AvkError::Runtime(
                    "HTTP response headers exceeded 128 KiB limit".into(),
                ));
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(AvkError::Runtime(
                    "connection closed before HTTP response headers completed".into(),
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let head_str = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let tail = buf[head_end + sep_len..].to_vec();

        let mut lines = head_str.lines();
        let status_line = lines.next().unwrap_or("");
        let status = parse_status_code(status_line).ok_or_else(|| {
            AvkError::Runtime(format!("malformed HTTP status line: '{status_line}'"))
        })?;

        // Skip 1xx interim responses (e.g. 100 Continue, 103 Early Hints).
        if (100..200).contains(&status) && status != 101 {
            buf = tail;
            continue;
        }

        let mut headers: Vec<(String, String)> = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                if !key.is_empty() {
                    headers.push((key.to_string(), v.trim().to_string()));
                }
            }
        }
        break (status, headers, tail);
    };

    let (raw_body, mut body_capped) = if matches!(status, 204 | 304) || (100..200).contains(&status)
    {
        (Vec::new(), false)
    } else {
        let is_chunked = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        });
        if is_chunked {
            read_chunked_body(stream, leftover, MAX_WIRE_BODY_BYTES).await?
        } else if let Some(cl_str) = find_header(&headers, "content-length") {
            let expected: usize = cl_str
                .trim()
                .parse()
                .map_err(|_| AvkError::Runtime(format!("invalid Content-Length '{cl_str}'")))?;
            read_fixed_body(stream, leftover, expected, MAX_WIRE_BODY_BYTES).await?
        } else {
            read_eof_body(stream, leftover, MAX_WIRE_BODY_BYTES).await?
        }
    };

    let content_encoding = find_header(&headers, "content-encoding")
        .unwrap_or("")
        .to_string();
    let (body, dec_capped) = if content_encoding.trim().is_empty() {
        (raw_body, false)
    } else {
        decompress_body(&raw_body, &content_encoding, MAX_WIRE_BODY_BYTES)?
    };
    if dec_capped {
        body_capped = true;
    }

    Ok(RawHttpResponse {
        status,
        headers,
        body,
        body_capped,
    })
}

async fn read_fixed_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut leftover: Vec<u8>,
    expected: usize,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool)> {
    let capped = expected > max_bytes;
    let target = expected.min(max_bytes);
    if leftover.len() >= target {
        leftover.truncate(target);
        return Ok((leftover, capped));
    }
    let mut out = Vec::with_capacity(target.min(64 * 1024));
    out.extend_from_slice(&leftover);
    let mut tmp = [0u8; 8192];
    while out.len() < target {
        let need = (target - out.len()).min(tmp.len());
        let n = stream.read(&mut tmp[..need]).await?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&tmp[..n]);
    }
    Ok((out, capped))
}

async fn read_eof_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut leftover: Vec<u8>,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool)> {
    if leftover.len() > max_bytes {
        leftover.truncate(max_bytes);
        return Ok((leftover, true));
    }
    let mut out = leftover;
    let mut tmp = [0u8; 8192];
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok((out, false));
        }
        if out.len() + n > max_bytes {
            let take = max_bytes - out.len();
            out.extend_from_slice(&tmp[..take]);
            return Ok((out, true));
        }
        out.extend_from_slice(&tmp[..n]);
    }
}

async fn read_chunked_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut buf: Vec<u8>,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut capped = false;

    loop {
        // Ensure we have the chunk-size line ending in \r\n (or \n).
        let (line_end, nl_len) = loop {
            if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                break (pos, 2);
            }
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                break (pos, 1);
            }
            if buf.len() > 8192 {
                return Err(AvkError::Runtime("HTTP chunk-size line too long".into()));
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok((out, capped));
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let size_line = String::from_utf8_lossy(&buf[..line_end]).into_owned();
        buf.drain(..line_end + nl_len);

        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| {
            AvkError::Runtime(format!("invalid HTTP chunk size '{hex_part}'"))
        })?;

        if chunk_len == 0 {
            break;
        }

        // Read `chunk_len` payload bytes into `out` (up to `max_bytes`).
        let mut remaining = chunk_len;
        while remaining > 0 {
            if buf.is_empty() {
                let n = stream.read(&mut tmp).await?;
                if n == 0 {
                    return Ok((out, capped));
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let take = remaining.min(buf.len());
            if !capped {
                if out.len() + take <= max_bytes {
                    out.extend_from_slice(&buf[..take]);
                } else {
                    let allow = max_bytes - out.len();
                    out.extend_from_slice(&buf[..allow]);
                    capped = true;
                }
            }
            buf.drain(..take);
            remaining -= take;
        }

        if capped {
            return Ok((out, true));
        }

        // Consume trailing \r\n (or \n) after chunk payload.
        while buf.len() < 2 {
            if buf.first() == Some(&b'\n') {
                break;
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        if buf.starts_with(b"\r\n") {
            buf.drain(..2);
        } else if buf.starts_with(b"\n") {
            buf.drain(..1);
        }
    }

    Ok((out, capped))
}

fn decompress_body(raw: &[u8], content_encoding: &str, max_bytes: usize) -> Result<(Vec<u8>, bool)> {
    let encodings: Vec<String> = content_encoding
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "identity")
        .collect();
    if encodings.is_empty() {
        return Ok((raw.to_vec(), false));
    }

    let mut current = raw.to_vec();
    let mut capped = false;
    let limit = (max_bytes as u64) + 1;

    for enc in encodings.into_iter().rev() {
        match enc.as_str() {
            "gzip" | "x-gzip" => {
                let mut dec = GzDecoder::new(current.as_slice()).take(limit);
                let mut next = Vec::new();
                dec.read_to_end(&mut next)
                    .map_err(|e| AvkError::Runtime(format!("gzip decompression failed: {e}")))?;
                if next.len() > max_bytes {
                    next.truncate(max_bytes);
                    capped = true;
                }
                current = next;
            }
            "deflate" => {
                let mut zdec = ZlibDecoder::new(current.as_slice()).take(limit);
                let mut next = Vec::new();
                if zdec.read_to_end(&mut next).is_err() {
                    next.clear();
                    let mut rdec = DeflateDecoder::new(current.as_slice()).take(limit);
                    rdec.read_to_end(&mut next).map_err(|e| {
                        AvkError::Runtime(format!("deflate decompression failed: {e}"))
                    })?;
                }
                if next.len() > max_bytes {
                    next.truncate(max_bytes);
                    capped = true;
                }
                current = next;
            }
            _ => {
                // Unknown encoding (e.g. br/zstd if forced by caller): return raw bytes gracefully.
                break;
            }
        }
    }

    Ok((current, capped))
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn media_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn is_markdown_content_type(content_type: &str) -> bool {
    let mt = media_type(content_type);
    mt == "text/markdown" || mt == "text/x-markdown"
}

fn is_html_content(content_type: &str, body: &str) -> bool {
    let mt = media_type(content_type);
    if mt == "text/html" || mt == "application/xhtml+xml" {
        return true;
    }
    if !mt.is_empty() {
        return false;
    }
    let start = body.trim_start();
    let prefix: String = start.chars().take(32).collect();
    let low = prefix.to_ascii_lowercase();
    low.starts_with("<!doctype html")
        || low.starts_with("<html")
        || low.starts_with("<head")
        || low.starts_with("<body")
        || low.starts_with("<article")
        || low.starts_with("<main")
        || low.starts_with("<h1")
        || low.starts_with("<div")
        || low.starts_with("<p")
}

fn extract_markdown_title(md: &str) -> String {
    for line in md.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            return rest.trim().trim_end_matches('#').trim().to_string();
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Clean-Room EasyList URL Filter
// ---------------------------------------------------------------------------

fn match_easylist_rules<'a>(url: &str, host: &str, rules: &'a [String]) -> Option<&'a str> {
    let mut matched_block: Option<&'a str> = None;

    for raw in rules {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with('!')
            || line.starts_with('[')
            || line.contains("##")
            || line.contains("#@#")
            || line.contains("#?#")
        {
            continue;
        }
        let (is_exception, body) = match line.strip_prefix("@@") {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let (pattern, opts) = match body.split_once('$') {
            Some((p, o)) => (p, Some(o)),
            None => (body, None),
        };
        if pattern.is_empty() {
            continue;
        }

        let mut match_case = false;
        let mut domain_ok = true;
        if let Some(opt_str) = opts {
            for opt in opt_str.split(',') {
                let o = opt.trim();
                if o.eq_ignore_ascii_case("match-case") {
                    match_case = true;
                } else if let Some(dom_list) = o
                    .strip_prefix("domain=")
                    .or_else(|| o.strip_prefix("DOMAIN="))
                {
                    domain_ok = check_easylist_domain_option(host, dom_list);
                }
            }
        }
        if !domain_ok {
            continue;
        }

        if match_easylist_pattern(pattern, url, host, match_case) {
            if is_exception {
                return None;
            }
            if matched_block.is_none() {
                matched_block = Some(line);
            }
        }
    }

    matched_block
}

fn check_easylist_domain_option(host: &str, dom_list: &str) -> bool {
    let host_low = strip_brackets(host).to_ascii_lowercase();
    let mut has_positive = false;
    let mut matched_positive = false;
    for entry in dom_list.split('|') {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        if let Some(neg) = e.strip_prefix('~') {
            if host_low == neg || host_low.ends_with(&format!(".{neg}")) {
                return false;
            }
        } else {
            has_positive = true;
            if host_low == e || host_low.ends_with(&format!(".{e}")) {
                matched_positive = true;
            }
        }
    }
    !has_positive || matched_positive
}

fn is_easylist_separator(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'%'))
}

fn match_easylist_pattern(pattern: &str, url: &str, host: &str, match_case: bool) -> bool {
    let (p_str, u_str, h_str) = if match_case {
        (pattern.to_string(), url.to_string(), host.to_string())
    } else {
        (
            pattern.to_ascii_lowercase(),
            url.to_ascii_lowercase(),
            host.to_ascii_lowercase(),
        )
    };

    let (end_anchor, p_core) = match p_str.strip_suffix('|') {
        Some(rest) => (true, rest),
        None => (false, p_str.as_str()),
    };

    if let Some(dom_pat) = p_core.strip_prefix("||") {
        // Domain-anchored: must match at host start or any subdomain boundary.
        let after_scheme = u_str
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(u_str.as_str());
        let host_end = after_scheme
            .find(|c| matches!(c, '/' | '?' | '#' | ':'))
            .unwrap_or(after_scheme.len());
        let host_slice = &after_scheme[..host_end];
        // Try matching starting at the host or after any '.' within the host.
        let mut candidates = vec![0usize];
        for (idx, b) in host_slice.bytes().enumerate() {
            if b == b'.' && idx + 1 < host_slice.len() {
                candidates.push(idx + 1);
            }
        }
        let _ = h_str;
        return candidates
            .into_iter()
            .any(|start| match_at_exact(dom_pat.as_bytes(), &after_scheme.as_bytes()[start..], end_anchor));
    }

    if let Some(start_pat) = p_core.strip_prefix('|') {
        return match_at_exact(start_pat.as_bytes(), u_str.as_bytes(), end_anchor);
    }

    // Substring match anywhere in URL.
    let ub = u_str.as_bytes();
    let pb = p_core.as_bytes();
    for start in 0..=ub.len() {
        if match_at_exact(pb, &ub[start..], end_anchor) {
            return true;
        }
    }
    false
}

fn match_at_exact(pat: &[u8], text: &[u8], end_anchor: bool) -> bool {
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while pi < pat.len() {
        match pat[pi] {
            b'*' => {
                while pi < pat.len() && pat[pi] == b'*' {
                    pi += 1;
                }
                if pi == pat.len() {
                    return true;
                }
                star_pi = Some(pi);
                star_ti = ti;
            }
            b'^' => {
                if ti == text.len() {
                    // End-of-URL satisfies `^`.
                    pi += 1;
                } else if is_easylist_separator(text[ti]) {
                    pi += 1;
                    ti += 1;
                } else if let Some(sp) = star_pi {
                    star_ti += 1;
                    if star_ti > text.len() {
                        return false;
                    }
                    ti = star_ti;
                    pi = sp;
                } else {
                    return false;
                }
            }
            ch => {
                if ti < text.len() && text[ti] == ch {
                    pi += 1;
                    ti += 1;
                } else if let Some(sp) = star_pi {
                    star_ti += 1;
                    if star_ti > text.len() {
                        return false;
                    }
                    ti = star_ti;
                    pi = sp;
                } else {
                    return false;
                }
            }
        }
    }

    if end_anchor {
        if ti == text.len() {
            return true;
        }
        if let Some(sp) = star_pi {
            // Try advancing star match so suffix matches end of text.
            let mut try_ti = star_ti + 1;
            while try_ti <= text.len() {
                if match_at_exact(&pat[sp..], &text[try_ti..], true) {
                    return true;
                }
                try_ti += 1;
            }
        }
        false
    } else {
        true
    }
}

// ---------------------------------------------------------------------------
// RFC 8288 HTTP `Link:` Header Parser
// ---------------------------------------------------------------------------

/// Parse RFC 8288 HTTP `Link:` headers and resolve relative URIs against `base_url`.
pub fn parse_link_headers(headers: &[(String, String)], base_url: &Url) -> Vec<Value> {
    let mut results = Vec::new();
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("link") {
            continue;
        }
        parse_single_link_header_value(value, base_url, &mut results);
    }
    results
}

fn parse_single_link_header_value(value: &str, base_url: &Url, out: &mut Vec<Value>) {
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    while i < len {
        // Skip whitespace and stray commas.
        while i < len && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        if chars[i] != '<' {
            // Skip malformed segment up to next comma.
            while i < len && chars[i] != ',' {
                i += 1;
            }
            continue;
        }
        i += 1; // consume '<'
        let uri_start = i;
        while i < len && chars[i] != '>' {
            i += 1;
        }
        if i >= len {
            break;
        }
        let raw_uri: String = chars[uri_start..i].iter().collect();
        i += 1; // consume '>'

        let resolved = base_url
            .join(raw_uri.trim())
            .map(|u| u.to_string())
            .unwrap_or_else(|_| raw_uri.trim().to_string());

        let mut obj = Map::new();
        obj.insert("href".to_string(), Value::String(resolved));

        // Parse link-params until top-level ',' or end.
        loop {
            while i < len && chars[i].is_whitespace() {
                i += 1;
            }
            if i >= len {
                break;
            }
            if chars[i] == ',' {
                i += 1;
                break;
            }
            if chars[i] != ';' {
                while i < len && chars[i] != ';' && chars[i] != ',' {
                    i += 1;
                }
                continue;
            }
            i += 1; // consume ';'
            while i < len && chars[i].is_whitespace() {
                i += 1;
            }
            let key_start = i;
            while i < len && !matches!(chars[i], '=' | ';' | ',') {
                i += 1;
            }
            let param_name: String = chars[key_start..i]
                .iter()
                .collect::<String>()
                .trim()
                .to_ascii_lowercase();
            if param_name.is_empty() {
                continue;
            }

            let param_val = if i < len && chars[i] == '=' {
                i += 1; // consume '='
                while i < len && chars[i].is_whitespace() {
                    i += 1;
                }
                if i < len && chars[i] == '"' {
                    i += 1; // consume opening '"'
                    let mut val = String::new();
                    while i < len {
                        if chars[i] == '\\' && i + 1 < len {
                            val.push(chars[i + 1]);
                            i += 2;
                        } else if chars[i] == '"' {
                            i += 1;
                            break;
                        } else {
                            val.push(chars[i]);
                            i += 1;
                        }
                    }
                    val
                } else {
                    let val_start = i;
                    while i < len && !matches!(chars[i], ';' | ',') {
                        i += 1;
                    }
                    chars[val_start..i].iter().collect::<String>().trim().to_string()
                }
            } else {
                String::new()
            };

            insert_scalar_or_array(&mut obj, param_name, param_val);
        }

        out.push(Value::Object(obj));
    }
}

fn find_alternate_markdown_url(
    link_headers: &[Value],
    html: &str,
    base_url: &Url,
) -> Option<Url> {
    // 1. Prefer RFC 8288 HTTP Link headers.
    for entry in link_headers {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let rel_has_alt = value_has_rel_token(obj.get("rel"), "alternate");
        let type_is_md = obj
            .get("type")
            .and_then(|v| v.as_str())
            .map(is_markdown_content_type)
            .unwrap_or(false);
        if rel_has_alt && type_is_md {
            if let Some(href) = obj.get("href").and_then(|v| v.as_str()) {
                if let Ok(u) = base_url.join(href) {
                    if validate_http_scheme(&u).is_ok() {
                        return Some(u);
                    }
                }
            }
        }
    }

    // 2. Fallback to HTML `<link rel="alternate" type="text/markdown" href="...">`.
    let doc = HtmlDoc::parse(html);
    for node in &doc.nodes {
        if let NodeKind::Element { tag, attrs } = &node.kind {
            if tag == "link" {
                let rel_ok = attr_get(attrs, "rel")
                    .map(|r| r.split_whitespace().any(|t| t.eq_ignore_ascii_case("alternate")))
                    .unwrap_or(false);
                let type_ok = attr_get(attrs, "type")
                    .map(is_markdown_content_type)
                    .unwrap_or(false);
                if rel_ok && type_ok {
                    if let Some(href) = attr_get(attrs, "href") {
                        if let Ok(u) = base_url.join(href.trim()) {
                            if validate_http_scheme(&u).is_ok() {
                                return Some(u);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn value_has_rel_token(val: Option<&Value>, needle: &str) -> bool {
    match val {
        Some(Value::String(s)) => s
            .split_whitespace()
            .any(|tok| tok.eq_ignore_ascii_case(needle)),
        Some(Value::Array(arr)) => arr.iter().any(|item| value_has_rel_token(Some(item), needle)),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Clean-Room Crash-Proof HTML Tokenizer & Arena DOM
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum HtmlToken {
    StartTag {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Text(String),
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_raw_text_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "noscript" | "textarea" | "title")
}

fn tokenize_html(input: &str) -> Vec<HtmlToken> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    let mut raw_mode: Option<String> = None;

    while i < len {
        if let Some(ref end_tag) = raw_mode {
            let needle = format!("</{end_tag}");
            if let Some(pos) = find_ascii_case_insensitive(&input[i..], &needle) {
                let text_end = i + pos;
                if text_end > i {
                    let raw_slice = &input[i..text_end];
                    let text = if end_tag == "title" || end_tag == "textarea" {
                        decode_html_entities(raw_slice)
                    } else {
                        raw_slice.to_string()
                    };
                    tokens.push(HtmlToken::Text(text));
                }
                i = text_end + needle.len();
                while i < len && bytes[i] != b'>' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
                tokens.push(HtmlToken::EndTag {
                    name: end_tag.clone(),
                });
                raw_mode = None;
            } else {
                let raw_slice = &input[i..];
                let text = if end_tag == "title" || end_tag == "textarea" {
                    decode_html_entities(raw_slice)
                } else {
                    raw_slice.to_string()
                };
                if !text.is_empty() {
                    tokens.push(HtmlToken::Text(text));
                }
                break;
            }
            continue;
        }

        if bytes[i] != b'<' {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            let chunk = &input[start..i];
            if !chunk.is_empty() {
                tokens.push(HtmlToken::Text(decode_html_entities(chunk)));
            }
            continue;
        }

        // Starts with '<'
        if input[i..].starts_with("<!--") {
            if let Some(end) = input[i + 4..].find("-->") {
                i = i + 4 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if input[i..].starts_with("<![CDATA[") {
            if let Some(end) = input[i + 9..].find("]]>") {
                let data = &input[i + 9..i + 9 + end];
                if !data.is_empty() {
                    tokens.push(HtmlToken::Text(data.to_string()));
                }
                i = i + 9 + end + 3;
            } else {
                let data = &input[i + 9..];
                if !data.is_empty() {
                    tokens.push(HtmlToken::Text(data.to_string()));
                }
                break;
            }
            continue;
        }
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            while i < len && bytes[i] != b'>' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }

        // Closing tag: </name ...>
        if i + 1 < len && bytes[i + 1] == b'/' {
            let mut j = i + 2;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let name_start = j;
            while j < len
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_' | b':'))
            {
                j += 1;
            }
            let name = input[name_start..j].to_ascii_lowercase();
            while j < len && bytes[j] != b'>' {
                j += 1;
            }
            if j < len {
                j += 1;
            }
            if !name.is_empty() {
                tokens.push(HtmlToken::EndTag { name });
            }
            i = j;
            continue;
        }

        // Opening tag: <name attr="val" ...>
        let next_b = bytes.get(i + 1).copied().unwrap_or(0);
        if !next_b.is_ascii_alphabetic() {
            // Bare '<' in text (e.g. "a < b").
            tokens.push(HtmlToken::Text("<".to_string()));
            i += 1;
            continue;
        }

        let mut j = i + 1;
        let name_start = j;
        while j < len
            && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_' | b':'))
        {
            j += 1;
        }
        let name = input[name_start..j].to_ascii_lowercase();
        let mut attrs = Vec::new();
        let mut self_closing = false;

        while j < len {
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= len {
                break;
            }
            if bytes[j] == b'>' {
                j += 1;
                break;
            }
            if bytes[j] == b'/' {
                if bytes.get(j + 1) == Some(&b'>') {
                    self_closing = true;
                    j += 2;
                    break;
                }
                j += 1;
                continue;
            }

            let attr_start = j;
            while j < len
                && !bytes[j].is_ascii_whitespace()
                && !matches!(bytes[j], b'=' | b'>' | b'/')
            {
                j += 1;
            }
            if j == attr_start {
                j += 1;
                continue;
            }
            let attr_name = input[attr_start..j].to_ascii_lowercase();
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let attr_val = if j < len && bytes[j] == b'=' {
                j += 1;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    j += 1;
                    let val_start = j;
                    while j < len && bytes[j] != quote {
                        j += 1;
                    }
                    let val = decode_html_entities(&input[val_start..j]);
                    if j < len {
                        j += 1;
                    }
                    val
                } else {
                    let val_start = j;
                    while j < len && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                    decode_html_entities(&input[val_start..j])
                }
            } else {
                String::new()
            };
            attrs.push((attr_name, attr_val));
        }

        let enter_raw = !self_closing && !is_void_tag(&name) && is_raw_text_tag(&name);
        if enter_raw {
            raw_mode = Some(name.clone());
        }
        tokens.push(HtmlToken::StartTag {
            name,
            attrs,
            self_closing,
        });
        i = j;
    }

    tokens
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    hb.windows(nb.len())
        .position(|w| w.iter().zip(nb).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

#[derive(Debug)]
enum NodeKind {
    Document,
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
    },
    Text(String),
}

#[derive(Debug)]
struct HtmlNode {
    kind: NodeKind,
    children: Vec<usize>,
}

struct HtmlDoc {
    nodes: Vec<HtmlNode>,
}

impl HtmlDoc {
    fn parse(html: &str) -> Self {
        let mut nodes = vec![HtmlNode {
            kind: NodeKind::Document,
            children: Vec::new(),
        }];
        // (node_id, tag_name, dom_depth)
        let mut stack: Vec<(usize, String, usize)> = vec![(0, String::new(), 0)];

        for tok in tokenize_html(html) {
            match tok {
                HtmlToken::Text(t) => {
                    let parent = stack.last().map(|(id, _, _)| *id).unwrap_or(0);
                    let id = nodes.len();
                    nodes.push(HtmlNode {
                        kind: NodeKind::Text(t),
                        children: Vec::new(),
                    });
                    nodes[parent].children.push(id);
                }
                HtmlToken::StartTag {
                    name,
                    attrs,
                    self_closing,
                } => {
                    auto_close_before_start(&mut stack, &name);
                    let (parent, cur_depth) = stack
                        .last()
                        .map(|(id, _, d)| (*id, *d))
                        .unwrap_or((0, 0));

                    let is_generic_wrapper =
                        matches!(name.as_str(), "div" | "span" | "font" | "center");
                    let is_skip_tag = matches!(
                        name.as_str(),
                        "script" | "style" | "noscript" | "template" | "svg"
                    );

                    // Flatten deeply nested wrappers so DOM recursion depth stays strictly bounded
                    // while preserving semantic and skip-body tags even under 400+ nested divs.
                    let flatten = (cur_depth >= MAX_DOM_DEPTH && is_generic_wrapper)
                        || (cur_depth >= MAX_DOM_DEPTH + 16 && !is_skip_tag);

                    if flatten {
                        if !self_closing && !is_void_tag(&name) {
                            stack.push((parent, name, cur_depth));
                        }
                        continue;
                    }

                    let id = nodes.len();
                    nodes.push(HtmlNode {
                        kind: NodeKind::Element {
                            tag: name.clone(),
                            attrs,
                        },
                        children: Vec::new(),
                    });
                    nodes[parent].children.push(id);
                    if !self_closing && !is_void_tag(&name) {
                        stack.push((id, name, cur_depth + 1));
                    }
                }
                HtmlToken::EndTag { name } => {
                    if let Some(pos) = stack.iter().rposition(|(_, tag, _)| tag == &name) {
                        if pos > 0 {
                            stack.truncate(pos);
                        }
                    }
                }
            }
        }

        Self { nodes }
    }

    fn title(&self) -> String {
        for (idx, node) in self.nodes.iter().enumerate() {
            if let NodeKind::Element { tag, .. } = &node.kind {
                if tag == "title" {
                    let mut buf = String::new();
                    self.collect_plain_text(idx, &mut buf);
                    let cleaned = collapse_inline_ws(&buf);
                    if !cleaned.is_empty() {
                        return cleaned;
                    }
                }
            }
        }
        String::new()
    }

    fn lang(&self) -> Option<String> {
        for node in &self.nodes {
            if let NodeKind::Element { tag, attrs } = &node.kind {
                if tag == "html" {
                    if let Some(val) = attr_get(attrs, "lang") {
                        let trimmed = val.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
        None
    }

    fn collect_plain_text(&self, node_id: usize, out: &mut String) {
        self.collect_plain_text_depth(node_id, out, 0);
    }

    fn collect_plain_text_depth(&self, node_id: usize, out: &mut String, depth: usize) {
        if depth > MAX_DOM_DEPTH + 32 {
            return;
        }
        match &self.nodes[node_id].kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Document | NodeKind::Element { .. } => {
                for &child in &self.nodes[node_id].children {
                    self.collect_plain_text_depth(child, out, depth + 1);
                }
            }
        }
    }
}

fn auto_close_before_start(stack: &mut Vec<(usize, String, usize)>, next_tag: &str) {
    let closes_p = matches!(
        next_tag,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "table"
            | "blockquote"
            | "pre"
            | "hr"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "main"
            | "dl"
            | "form"
    );
    if closes_p && stack.last().map(|(_, t, _)| t.as_str()) == Some("p") {
        stack.pop();
    }
    if next_tag == "li" {
        if let Some(pos) = stack
            .iter()
            .rposition(|(_, t, _)| matches!(t.as_str(), "li" | "ul" | "ol"))
        {
            if stack[pos].1 == "li" {
                stack.truncate(pos);
            }
        }
    } else if matches!(next_tag, "td" | "th") {
        if let Some(pos) = stack
            .iter()
            .rposition(|(_, t, _)| matches!(t.as_str(), "td" | "th" | "tr" | "table"))
        {
            if matches!(stack[pos].1.as_str(), "td" | "th") {
                stack.truncate(pos);
            }
        }
    } else if next_tag == "tr" {
        if let Some(pos) = stack
            .iter()
            .rposition(|(_, t, _)| matches!(t.as_str(), "tr" | "table"))
        {
            if stack[pos].1 == "tr" {
                stack.truncate(pos);
            }
        }
    } else if matches!(next_tag, "dt" | "dd") {
        if let Some(pos) = stack
            .iter()
            .rposition(|(_, t, _)| matches!(t.as_str(), "dt" | "dd" | "dl"))
        {
            if matches!(stack[pos].1.as_str(), "dt" | "dd") {
                stack.truncate(pos);
            }
        }
    } else if next_tag == "body" {
        if let Some(pos) = stack.iter().rposition(|(_, t, _)| t == "head") {
            stack.truncate(pos);
        }
    }
}

fn attr_get<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = input[i + 1..].find(';').filter(|&p| p <= 16) {
                let entity = &input[i + 1..i + 1 + semi_rel];
                if let Some(decoded) = decode_single_entity(entity) {
                    out.push_str(&decoded);
                    i = i + 1 + semi_rel + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    if let Some(num_part) = entity.strip_prefix('#') {
        let code = if let Some(hex) = num_part
            .strip_prefix('x')
            .or_else(|| num_part.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num_part.parse::<u32>().ok()?
        };
        if code == 0 {
            return None;
        }
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }

    let mapped = match entity {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "hellip" => "\u{2026}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "bull" => "\u{2022}",
        "middot" => "\u{00B7}",
        "times" => "\u{00D7}",
        "divide" => "\u{00F7}",
        "plusmn" => "\u{00B1}",
        "larr" => "\u{2190}",
        "rarr" => "\u{2192}",
        "uarr" => "\u{2191}",
        "darr" => "\u{2193}",
        "euro" => "\u{20AC}",
        "pound" => "\u{00A3}",
        "yen" => "\u{00A5}",
        "cent" => "\u{00A2}",
        "sect" => "\u{00A7}",
        "deg" => "\u{00B0}",
        "shy" => "",
        _ => return None,
    };
    Some(mapped.to_string())
}

// ---------------------------------------------------------------------------
// HTML -> Markdown Clean-Room Converter
// ---------------------------------------------------------------------------

/// Convert HTML into clean Markdown without spawning any browser engine.
///
/// Returns `(title, markdown, truncated)`.
pub fn html_to_markdown(
    html: &str,
    base_url: Option<&Url>,
    strip_mode: &str,
    max_bytes: usize,
) -> (String, String, bool) {
    let doc = HtmlDoc::parse(html);
    let title = doc.title();
    let mode = normalize_strip_mode(strip_mode);

    let mut rendered = render_doc_to_markdown(&doc, base_url, mode);
    if mode != "none" && rendered.trim().chars().count() < CLUTTER_FALLBACK_MIN_CHARS {
        let fallback = render_doc_to_markdown(&doc, base_url, "none");
        if fallback.trim().chars().count() > rendered.trim().chars().count() {
            rendered = fallback;
        }
    }

    let (final_md, truncated) = truncate_utf8_with_marker(&rendered, max_bytes, false);
    (title, final_md, truncated)
}

fn render_doc_to_markdown(doc: &HtmlDoc, base_url: Option<&Url>, strip_mode: &str) -> String {
    let mut ctx = MdRenderCtx {
        doc,
        base_url,
        strip_mode,
        out: String::with_capacity(2048),
        list_stack: Vec::new(),
        depth: 0,
    };
    ctx.render_children(0);
    normalize_markdown_whitespace(&ctx.out)
}

#[derive(Debug, Clone, Copy)]
enum ListKind {
    Unordered,
    Ordered(usize),
}

struct MdRenderCtx<'a> {
    doc: &'a HtmlDoc,
    base_url: Option<&'a Url>,
    strip_mode: &'a str,
    out: String,
    list_stack: Vec<ListKind>,
    depth: usize,
}

impl<'a> MdRenderCtx<'a> {
    fn render_children(&mut self, node_id: usize) {
        if self.depth > MAX_DOM_DEPTH + 32 {
            return;
        }
        self.depth += 1;
        let children = &self.doc.nodes[node_id].children;
        for &child in children {
            self.render_node(child);
        }
        self.depth -= 1;
    }

    fn ensure_blank_line(&mut self) {
        if self.out.is_empty() {
            return;
        }
        if self.out.ends_with("\n\n") {
            return;
        }
        if self.out.ends_with('\n') {
            self.out.push('\n');
        } else {
            self.out.push_str("\n\n");
        }
    }

    fn ensure_newline(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn push_inline_text(&mut self, text: &str) {
        let mut prev_ws = self
            .out
            .chars()
            .last()
            .map(|c| c.is_whitespace())
            .unwrap_or(true);
        for ch in text.chars() {
            if ch.is_whitespace() {
                if !prev_ws {
                    self.out.push(' ');
                    prev_ws = true;
                }
            } else {
                self.out.push(ch);
                prev_ws = false;
            }
        }
    }

    fn render_inline_to_string(&self, node_id: usize) -> String {
        let mut sub = MdRenderCtx {
            doc: self.doc,
            base_url: self.base_url,
            strip_mode: self.strip_mode,
            out: String::new(),
            list_stack: Vec::new(),
            depth: self.depth,
        };
        sub.render_children(node_id);
        collapse_inline_ws(&sub.out)
    }

    fn render_block_to_string(&self, node_id: usize) -> String {
        let mut sub = MdRenderCtx {
            doc: self.doc,
            base_url: self.base_url,
            strip_mode: self.strip_mode,
            out: String::new(),
            list_stack: Vec::new(),
            depth: self.depth,
        };
        sub.render_children(node_id);
        normalize_markdown_whitespace(&sub.out)
    }

    fn should_skip_element(&self, tag: &str, attrs: &[(String, String)]) -> bool {
        if matches!(
            tag,
            "script"
                | "style"
                | "noscript"
                | "template"
                | "svg"
                | "head"
                | "title"
                | "iframe"
                | "canvas"
                | "object"
                | "embed"
        ) {
            return true;
        }

        if attr_get(attrs, "hidden").is_some() {
            return true;
        }
        if let Some(ah) = attr_get(attrs, "aria-hidden") {
            if ah.trim().eq_ignore_ascii_case("true") {
                return true;
            }
        }
        if let Some(style) = attr_get(attrs, "style") {
            let compact: String = style
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            if compact.contains("display:none") || compact.contains("visibility:hidden") {
                return true;
            }
        }

        if self.strip_mode == "none" {
            return false;
        }

        // Both "shell" and "clutter" strip page chrome containers.
        if matches!(tag, "nav" | "aside" | "footer" | "dialog") {
            return true;
        }
        if let Some(role) = attr_get(attrs, "role") {
            let r = role.trim().to_ascii_lowercase();
            if matches!(
                r.as_str(),
                "navigation" | "contentinfo" | "complementary" | "dialog" | "alertdialog"
            ) {
                return true;
            }
        }

        if self.strip_mode == "clutter"
            && !matches!(tag, "html" | "body" | "main" | "article")
        {
            for attr_name in ["class", "id"] {
                if let Some(val) = attr_get(attrs, attr_name) {
                    if looks_like_clutter_token(val) {
                        return true;
                    }
                }
            }
        }

        false
    }

    fn render_node(&mut self, node_id: usize) {
        match &self.doc.nodes[node_id].kind {
            NodeKind::Document => self.render_children(node_id),
            NodeKind::Text(t) => self.push_inline_text(t),
            NodeKind::Element { tag, attrs } => {
                if self.should_skip_element(tag, attrs) {
                    return;
                }
                match tag.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        let level = tag.as_bytes()[1].saturating_sub(b'0') as usize;
                        let text = self.render_inline_to_string(node_id);
                        if !text.is_empty() {
                            self.ensure_blank_line();
                            for _ in 0..level {
                                self.out.push('#');
                            }
                            self.out.push(' ');
                            self.out.push_str(&text);
                            self.ensure_blank_line();
                        }
                    }
                    "p" | "div" | "section" | "article" | "main" | "header" | "figure"
                    | "figcaption" | "address" | "dl" | "dt" | "dd" => {
                        self.ensure_blank_line();
                        self.render_children(node_id);
                        self.ensure_blank_line();
                    }
                    "br" => {
                        self.out.push('\n');
                    }
                    "hr" => {
                        self.ensure_blank_line();
                        self.out.push_str("---");
                        self.ensure_blank_line();
                    }
                    "a" => {
                        let text = self.render_inline_to_string(node_id);
                        let href_opt = attr_get(attrs, "href").map(str::trim).filter(|s| !s.is_empty());
                        if let Some(href) = href_opt {
                            if href.to_ascii_lowercase().starts_with("javascript:") {
                                if !text.is_empty() {
                                    self.push_inline_text(&text);
                                }
                            } else {
                                let resolved = resolve_href(href, self.base_url);
                                let label = if !text.is_empty() {
                                    text
                                } else if let Some(t) = attr_get(attrs, "title").filter(|s| !s.trim().is_empty()) {
                                    t.trim().to_string()
                                } else {
                                    resolved.clone()
                                };
                                self.push_space_if_needed();
                                self.out.push('[');
                                self.out.push_str(&label);
                                self.out.push_str("](");
                                self.out.push_str(&resolved);
                                self.out.push(')');
                            }
                        } else if !text.is_empty() {
                            self.push_inline_text(&text);
                        }
                    }
                    "img" => {
                        if let Some(src) = attr_get(attrs, "src").map(str::trim).filter(|s| !s.is_empty()) {
                            let alt = attr_get(attrs, "alt").unwrap_or("").trim();
                            let resolved = resolve_href(src, self.base_url);
                            self.push_space_if_needed();
                            self.out.push_str("![");
                            self.out.push_str(alt);
                            self.out.push_str("](");
                            self.out.push_str(&resolved);
                            self.out.push(')');
                        }
                    }
                    "pre" => {
                        let (lang, code) = self.extract_pre_code(node_id, attrs);
                        if !code.is_empty() {
                            self.ensure_blank_line();
                            let fence = if code.contains("```") { "````" } else { "```" };
                            self.out.push_str(fence);
                            if let Some(l) = lang {
                                self.out.push_str(&l);
                            }
                            self.out.push('\n');
                            self.out.push_str(code.trim_matches('\n'));
                            self.out.push('\n');
                            self.out.push_str(fence);
                            self.ensure_blank_line();
                        }
                    }
                    "code" => {
                        let mut raw = String::new();
                        self.doc.collect_plain_text(node_id, &mut raw);
                        let code = collapse_inline_ws(&raw);
                        if !code.is_empty() {
                            self.push_space_if_needed();
                            if code.contains('`') {
                                self.out.push_str("`` ");
                                self.out.push_str(&code);
                                self.out.push_str(" ``");
                            } else {
                                self.out.push('`');
                                self.out.push_str(&code);
                                self.out.push('`');
                            }
                        }
                    }
                    "strong" | "b" => {
                        let text = self.render_inline_to_string(node_id);
                        if !text.is_empty() {
                            self.push_space_if_needed();
                            self.out.push_str("**");
                            self.out.push_str(&text);
                            self.out.push_str("**");
                        }
                    }
                    "em" | "i" => {
                        let text = self.render_inline_to_string(node_id);
                        if !text.is_empty() {
                            self.push_space_if_needed();
                            self.out.push('*');
                            self.out.push_str(&text);
                            self.out.push('*');
                        }
                    }
                    "del" | "s" => {
                        let text = self.render_inline_to_string(node_id);
                        if !text.is_empty() {
                            self.push_space_if_needed();
                            self.out.push_str("~~");
                            self.out.push_str(&text);
                            self.out.push_str("~~");
                        }
                    }
                    "ul" => {
                        if self.list_stack.is_empty() {
                            self.ensure_blank_line();
                        } else {
                            self.ensure_newline();
                        }
                        self.list_stack.push(ListKind::Unordered);
                        self.render_children(node_id);
                        self.list_stack.pop();
                        if self.list_stack.is_empty() {
                            self.ensure_blank_line();
                        }
                    }
                    "ol" => {
                        if self.list_stack.is_empty() {
                            self.ensure_blank_line();
                        } else {
                            self.ensure_newline();
                        }
                        let start = attr_get(attrs, "start")
                            .and_then(|s| s.trim().parse::<usize>().ok())
                            .unwrap_or(1);
                        self.list_stack.push(ListKind::Ordered(start));
                        self.render_children(node_id);
                        self.list_stack.pop();
                        if self.list_stack.is_empty() {
                            self.ensure_blank_line();
                        }
                    }
                    "li" => {
                        self.ensure_newline();
                        let depth = self.list_stack.len().saturating_sub(1);
                        for _ in 0..depth {
                            self.out.push_str("  ");
                        }
                        match self.list_stack.last_mut() {
                            Some(ListKind::Ordered(n)) => {
                                self.out.push_str(&format!("{n}. "));
                                *n += 1;
                            }
                            _ => {
                                self.out.push_str("- ");
                            }
                        }
                        let mut inline_sub = MdRenderCtx {
                            doc: self.doc,
                            base_url: self.base_url,
                            strip_mode: self.strip_mode,
                            out: String::new(),
                            list_stack: Vec::new(),
                            depth: self.depth,
                        };
                        let mut nested_lists = Vec::new();
                        for &child in &self.doc.nodes[node_id].children {
                            let is_nested_list = matches!(
                                &self.doc.nodes[child].kind,
                                NodeKind::Element { tag, .. } if tag == "ul" || tag == "ol"
                            );
                            if is_nested_list {
                                nested_lists.push(child);
                            } else {
                                inline_sub.render_node(child);
                            }
                        }
                        let inline_text = collapse_inline_ws(&inline_sub.out);
                        if !inline_text.is_empty() {
                            self.out.push_str(&inline_text);
                        }
                        for nested in nested_lists {
                            self.render_node(nested);
                        }
                        self.ensure_newline();
                    }
                    "blockquote" => {
                        let inner = self.render_block_to_string(node_id);
                        if !inner.is_empty() {
                            self.ensure_blank_line();
                            for line in inner.lines() {
                                if line.trim().is_empty() {
                                    self.out.push_str(">\n");
                                } else {
                                    self.out.push_str("> ");
                                    self.out.push_str(line);
                                    self.out.push('\n');
                                }
                            }
                            self.ensure_blank_line();
                        }
                    }
                    "table" => {
                        self.render_table(node_id);
                    }
                    _ => {
                        self.render_children(node_id);
                    }
                }
            }
        }
    }

    fn push_space_if_needed(&mut self) {
        if let Some(last) = self.out.chars().last() {
            if !last.is_whitespace() && !matches!(last, '(' | '[' | '"' | '\'') {
                self.out.push(' ');
            }
        }
    }

    fn extract_pre_code(
        &self,
        pre_id: usize,
        pre_attrs: &[(String, String)],
    ) -> (Option<String>, String) {
        let mut lang = extract_code_language(pre_attrs);
        let mut code = String::new();
        for &child in &self.doc.nodes[pre_id].children {
            if let NodeKind::Element { tag, attrs } = &self.doc.nodes[child].kind {
                if tag == "code" && lang.is_none() {
                    lang = extract_code_language(attrs);
                }
            }
            self.doc.collect_plain_text(child, &mut code);
        }
        (lang, code)
    }

    fn render_table(&mut self, table_id: usize) {
        let mut rows: Vec<Vec<String>> = Vec::new();
        self.collect_table_rows(table_id, &mut rows);
        rows.retain(|r| !r.is_empty());
        if rows.is_empty() {
            return;
        }
        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if max_cols == 0 {
            return;
        }

        self.ensure_blank_line();
        for (idx, row) in rows.iter().enumerate() {
            self.out.push('|');
            for col in 0..max_cols {
                let cell = row.get(col).map(String::as_str).unwrap_or("");
                self.out.push(' ');
                self.out.push_str(&cell.replace('|', "\\|"));
                self.out.push_str(" |");
            }
            self.out.push('\n');
            if idx == 0 {
                self.out.push('|');
                for _ in 0..max_cols {
                    self.out.push_str(" --- |");
                }
                self.out.push('\n');
            }
        }
        self.ensure_blank_line();
    }

    fn collect_table_rows(&self, node_id: usize, rows: &mut Vec<Vec<String>>) {
        for &child in &self.doc.nodes[node_id].children {
            if let NodeKind::Element { tag, .. } = &self.doc.nodes[child].kind {
                match tag.as_str() {
                    "tr" => {
                        let mut cells = Vec::new();
                        for &cell_id in &self.doc.nodes[child].children {
                            if let NodeKind::Element { tag: ctag, .. } = &self.doc.nodes[cell_id].kind
                            {
                                if ctag == "th" || ctag == "td" {
                                    cells.push(self.render_inline_to_string(cell_id));
                                }
                            }
                        }
                        if !cells.is_empty() {
                            rows.push(cells);
                        }
                    }
                    "thead" | "tbody" | "tfoot" => {
                        self.collect_table_rows(child, rows);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn extract_code_language(attrs: &[(String, String)]) -> Option<String> {
    let class_str = attr_get(attrs, "class")?;
    for tok in class_str.split_whitespace() {
        let low = tok.to_ascii_lowercase();
        if let Some(lang) = low
            .strip_prefix("language-")
            .or_else(|| low.strip_prefix("lang-"))
        {
            let clean: String = lang
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '#' | '-' | '_'))
                .collect();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn resolve_href(href: &str, base_url: Option<&Url>) -> String {
    let trimmed = href.trim();
    if trimmed.starts_with('#')
        || trimmed.starts_with("mailto:")
        || trimmed.starts_with("tel:")
    {
        return trimmed.to_string();
    }
    if let Some(base) = base_url {
        if let Ok(joined) = base.join(trimmed) {
            return joined.to_string();
        }
    }
    trimmed.to_string()
}

fn looks_like_clutter_token(attr_val: &str) -> bool {
    let low = attr_val.to_ascii_lowercase();
    for part in low.split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.')) {
        if matches!(
            part,
            "cookie"
                | "cookies"
                | "consent"
                | "gdpr"
                | "banner"
                | "sidebar"
                | "sidenav"
                | "breadcrumb"
                | "breadcrumbs"
                | "newsletter"
                | "popup"
                | "advert"
                | "advertisement"
                | "adsense"
                | "adslot"
                | "sponsored"
                | "promo"
                | "sharebar"
                | "socialbar"
                | "toc"
        ) {
            return true;
        }
    }
    false
}

fn collapse_inline_ws(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out.trim_end().to_string()
}

fn normalize_markdown_whitespace(input: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;
    let mut in_fence = false;

    for raw_line in input.lines() {
        let trimmed_start = raw_line.trim_start();
        if trimmed_start.starts_with("```") {
            in_fence = !in_fence;
            blank_run = 0;
            lines.push(raw_line.trim_end());
            continue;
        }
        if in_fence {
            lines.push(raw_line);
            continue;
        }
        let line = raw_line.trim_end();
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run == 1 && !lines.is_empty() {
                lines.push("");
            }
        } else {
            blank_run = 0;
            lines.push(line);
        }
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n")
}

fn truncate_utf8_with_marker(
    text: &str,
    max_bytes: usize,
    already_capped: bool,
) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), already_capped);
    }
    if max_bytes <= TRUNCATED_SUFFIX.len() {
        let mut cut = max_bytes;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        return (text[..cut].to_string(), true);
    }
    let mut cut = max_bytes - TRUNCATED_SUFFIX.len();
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let prefix = text[..cut].trim_end();
    let mut out = String::with_capacity(prefix.len() + TRUNCATED_SUFFIX.len());
    out.push_str(prefix);
    out.push_str(TRUNCATED_SUFFIX);
    (out, true)
}

// ---------------------------------------------------------------------------
// Clean-Room Structured Data Extractor
// ---------------------------------------------------------------------------

/// Extract structured metadata from HTML: JSON-LD (`<script type="application/ld+json">`),
/// OpenGraph (`og:*`), Twitter cards (`twitter:*`), standard `<meta name="...">`,
/// `<title>`, `<html lang>`, `<link rel="...">`, `<link rel="alternate" ...>`,
/// and parsed RFC 8288 `link_headers`.
///
/// Single occurrences are serialized as scalar strings; duplicate keys automatically
/// promote to JSON arrays.
pub fn extract_html_structured_data(
    html: &str,
    final_url: &Url,
    link_headers: Vec<Value>,
) -> Value {
    let doc = HtmlDoc::parse(html);
    let title = doc.title();
    let lang = doc.lang();

    let mut json_ld: Vec<Value> = Vec::new();
    let mut open_graph = Map::new();
    let mut twitter = Map::new();
    let mut meta = Map::new();
    let mut links = Map::new();
    let mut alternates: Vec<Value> = Vec::new();

    for (idx, node) in doc.nodes.iter().enumerate() {
        let NodeKind::Element { tag, attrs } = &node.kind else {
            continue;
        };
        match tag.as_str() {
            "script" => {
                let is_ld = attr_get(attrs, "type")
                    .map(|t| media_type(t) == "application/ld+json")
                    .unwrap_or(false);
                if is_ld {
                    let mut raw = String::new();
                    doc.collect_plain_text(idx, &mut raw);
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                            json_ld.push(parsed);
                        }
                    }
                }
            }
            "meta" => {
                let Some(content) = attr_get(attrs, "content").map(str::trim) else {
                    continue;
                };
                if content.is_empty() {
                    continue;
                }
                if let Some(prop) = attr_get(attrs, "property").map(str::trim).filter(|s| !s.is_empty())
                {
                    let key = prop.to_ascii_lowercase();
                    if key.starts_with("og:") {
                        insert_scalar_or_array(&mut open_graph, key, content.to_string());
                    } else if key.starts_with("twitter:") {
                        insert_scalar_or_array(&mut twitter, key, content.to_string());
                    } else {
                        insert_scalar_or_array(&mut meta, key, content.to_string());
                    }
                } else if let Some(name) = attr_get(attrs, "name").map(str::trim).filter(|s| !s.is_empty())
                {
                    let key = name.to_ascii_lowercase();
                    if key.starts_with("twitter:") {
                        insert_scalar_or_array(&mut twitter, key, content.to_string());
                    } else if key.starts_with("og:") {
                        insert_scalar_or_array(&mut open_graph, key, content.to_string());
                    } else {
                        insert_scalar_or_array(&mut meta, key, content.to_string());
                    }
                }
            }
            "link" => {
                let Some(rel_raw) = attr_get(attrs, "rel").map(str::trim).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(href_raw) =
                    attr_get(attrs, "href").map(str::trim).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let resolved = resolve_href(href_raw, Some(final_url));
                let mut is_alternate = false;
                for rel_tok in rel_raw.split_whitespace() {
                    let key = rel_tok.to_ascii_lowercase();
                    if key == "alternate" {
                        is_alternate = true;
                    }
                    insert_scalar_or_array(&mut links, key, resolved.clone());
                }
                if is_alternate {
                    let mut alt = Map::new();
                    alt.insert("href".to_string(), Value::String(resolved));
                    alt.insert("rel".to_string(), Value::String(rel_raw.to_string()));
                    for opt in ["type", "title", "hreflang", "media"] {
                        if let Some(v) = attr_get(attrs, opt).map(str::trim).filter(|s| !s.is_empty())
                        {
                            alt.insert(opt.to_string(), Value::String(v.to_string()));
                        }
                    }
                    alternates.push(Value::Object(alt));
                }
            }
            _ => {}
        }
    }

    let mut root = Map::new();
    root.insert("url".to_string(), Value::String(final_url.to_string()));
    root.insert("title".to_string(), Value::String(title));
    root.insert(
        "lang".to_string(),
        lang.map(Value::String).unwrap_or(Value::Null),
    );
    root.insert("json_ld".to_string(), Value::Array(json_ld));
    root.insert("open_graph".to_string(), Value::Object(open_graph));
    root.insert("twitter".to_string(), Value::Object(twitter));
    root.insert("meta".to_string(), Value::Object(meta));
    root.insert("links".to_string(), Value::Object(links));
    root.insert("alternates".to_string(), Value::Array(alternates));
    root.insert("link_headers".to_string(), Value::Array(link_headers));
    Value::Object(root)
}

fn insert_scalar_or_array(map: &mut Map<String, Value>, key: String, val: String) {
    match map.get_mut(&key) {
        None => {
            map.insert(key, Value::String(val));
        }
        Some(Value::String(existing)) => {
            let prev = std::mem::take(existing);
            map.insert(
                key,
                Value::Array(vec![Value::String(prev), Value::String(val)]),
            );
        }
        Some(Value::Array(arr)) => {
            arr.push(Value::String(val));
        }
        Some(other) => {
            let prev = std::mem::replace(other, Value::Null);
            map.insert(key, Value::Array(vec![prev, Value::String(val)]));
        }
    }
}

// ---------------------------------------------------------------------------
// Comprehensive Unit & Real Local TCP/HTTP Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;
    use std::io::Write;
    use tokio::net::TcpListener;

    #[test]
    fn request_defaults_and_serde_roundtrip() {
        let req: FastFetchRequest =
            serde_json::from_str(r#"{"url":"https://example.com/docs"}"#).unwrap();
        assert_eq!(req.url, "https://example.com/docs");
        assert_eq!(req.mode, "markdown");
        assert_eq!(req.strip_mode, "clutter");
        assert_eq!(req.max_bytes, 65_536);
        assert!(req.prefer_markdown);
        assert!(req.block_private_networks);
        assert!(!req.insecure_tls);
        assert_eq!(req.timeout_ms, 15_000);
        assert_eq!(req.max_redirects, 8);
    }

    #[tokio::test]
    async fn rejects_disallowed_url_schemes_and_crlf_headers() {
        let engine = FastFetchEngine::new();

        for bad in [
            "file:///etc/passwd",
            "ftp://example.com/file",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "http://example.com/a\r\nX-Injected: 1",
        ] {
            let err = engine
                .fetch(FastFetchRequest {
                    url: bad.to_string(),
                    ..Default::default()
                })
                .await
                .unwrap_err();
            assert!(
                matches!(err, AvkError::InvalidArg(_)),
                "expected InvalidArg for {bad}, got {err:?}"
            );
        }

        let mut bad_headers = BTreeMap::new();
        bad_headers.insert("X-Test".into(), "ok\r\nEvil: 1".into());
        let err = engine
            .fetch(FastFetchRequest {
                url: "http://example.com/".into(),
                headers: bad_headers,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(err, AvkError::InvalidArg(_)));
    }

    #[tokio::test]
    async fn ssrf_guard_blocks_loopback_private_ip_and_custom_cidr() {
        let engine = FastFetchEngine::new();

        for blocked_url in [
            "http://127.0.0.1:8080/secret",
            "http://localhost:8080/secret",
            "http://[::1]:8080/secret",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.5/internal",
        ] {
            let err = engine
                .fetch(FastFetchRequest {
                    url: blocked_url.to_string(),
                    block_private_networks: true,
                    ..Default::default()
                })
                .await
                .unwrap_err();
            assert!(
                matches!(err, AvkError::PermissionDenied(_)),
                "expected PermissionDenied for {blocked_url}, got {err:?}"
            );
        }

        // Custom CIDR block even when block_private_networks is false.
        let err = engine
            .fetch(FastFetchRequest {
                url: "http://203.0.113.42/api".into(),
                block_private_networks: false,
                blocked_cidrs: vec!["203.0.113.0/24".into()],
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(err, AvkError::PermissionDenied(_)));
    }

    #[tokio::test]
    async fn ssrf_guard_blocks_redirect_hop_to_disallowed_ip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let engine = FastFetchEngine::new();
        let err = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/start"),
                block_private_networks: false,
                blocked_cidrs: vec!["169.254.169.254/32".into()],
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, AvkError::PermissionDenied(_)),
            "expected SSRF block on redirect hop, got {err:?}"
        );
    }

    #[tokio::test]
    async fn local_http_fetch_supports_markdown_structured_html_and_raw_modes() {
        let html = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <title>Avalokite FastFetch &amp; Guide</title>
  <meta name="description" content="Pure Rust zero-render engine">
  <meta property="og:title" content="Avalokite Guide">
  <meta property="og:image" content="https://example.com/a.png">
  <meta property="og:image" content="https://example.com/b.png">
  <meta name="twitter:card" content="summary">
  <link rel="canonical" href="/guide">
  <script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","name":"Avalokite"}</script>
  <style>body { color: red; }</style>
</head>
<body>
  <nav><a href="/home">Home</a> | <a href="/pricing">Pricing</a></nav>
  <div class="cookie-banner">We use cookies to track you.</div>
  <main>
    <h1>Welcome to Avalokite</h1>
    <p>This clean-room <strong>pure Rust</strong> fetch engine converts <em>HTML</em> into crisp Markdown in milliseconds without spawning any browser process at all, saving massive memory for AI agents.</p>
    <p>Visit <a href="/docs/intro">the docs</a> and inspect <img alt="arch" src="/img/arch.png">.</p>
    <pre><code class="language-rust">fn hello() {
    println!("hi");
}</code></pre>
    <ul>
      <li>Zero browser RAM</li>
      <li>Post-DNS SSRF guard</li>
    </ul>
    <blockquote><p>Fast and safe by default.</p></blockquote>
    <table>
      <thead><tr><th>Feature</th><th>Status</th></tr></thead>
      <tbody><tr><td>Gzip</td><td>Ready</td></tr></tbody>
    </table>
  </main>
  <footer>Copyright 2026 Avalokite</footer>
</body>
</html>"#;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let html_owned = html.to_string();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nLink: </next>; rel=\"next\"; title=\"Next Page\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html_owned.len(),
                    html_owned
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let engine = FastFetchEngine::new();
        let url = format!("http://127.0.0.1:{port}/guide");

        // 1. Markdown mode
        let md_res = engine
            .fetch(FastFetchRequest {
                url: url.clone(),
                mode: "markdown".into(),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(md_res.status, 200);
        assert_eq!(md_res.source, "html_dom");
        assert_eq!(md_res.title, "Avalokite FastFetch & Guide");
        assert_eq!(md_res.lang.as_deref(), Some("zh-CN"));
        assert_eq!(md_res.link_headers.len(), 1);
        assert_eq!(
            md_res.link_headers[0]["href"],
            format!("http://127.0.0.1:{port}/next")
        );
        let md = md_res.markdown.as_deref().unwrap();
        assert!(md.contains("# Welcome to Avalokite"), "md={md}");
        assert!(md.contains("**pure Rust**"), "md={md}");
        assert!(md.contains("*HTML*"), "md={md}");
        assert!(
            md.contains(&format!("[the docs](http://127.0.0.1:{port}/docs/intro)")),
            "md={md}"
        );
        assert!(
            md.contains(&format!("![arch](http://127.0.0.1:{port}/img/arch.png)")),
            "md={md}"
        );
        assert!(md.contains("```rust\nfn hello()"), "md={md}");
        assert!(md.contains("- Zero browser RAM"), "md={md}");
        assert!(md.contains("> Fast and safe by default."), "md={md}");
        assert!(md.contains("| Feature | Status |"), "md={md}");
        assert!(md.contains("| Gzip | Ready |"), "md={md}");
        // Clutter stripped:
        assert!(!md.contains("We use cookies"), "cookie banner should be stripped: {md}");
        assert!(!md.contains("Copyright 2026"), "footer should be stripped: {md}");
        assert!(!md.contains("Pricing"), "nav should be stripped: {md}");

        // 2. Structured mode
        let st_res = engine
            .fetch(FastFetchRequest {
                url: url.clone(),
                mode: "structured".into(),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        let sd = st_res.structured_data.unwrap();
        assert_eq!(sd["title"], "Avalokite FastFetch & Guide");
        assert_eq!(sd["lang"], "zh-CN");
        assert_eq!(sd["json_ld"][0]["@type"], "Article");
        assert_eq!(sd["open_graph"]["og:title"], "Avalokite Guide");
        assert!(sd["open_graph"]["og:image"].is_array());
        assert_eq!(sd["open_graph"]["og:image"].as_array().unwrap().len(), 2);
        assert_eq!(sd["twitter"]["twitter:card"], "summary");
        assert_eq!(sd["meta"]["description"], "Pure Rust zero-render engine");
        assert_eq!(
            sd["links"]["canonical"],
            format!("http://127.0.0.1:{port}/guide")
        );

        // 3. HTML & raw modes
        let html_res = engine
            .fetch(FastFetchRequest {
                url: url.clone(),
                mode: "html".into(),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(html_res.source, "html_dom");
        assert!(html_res.body.as_deref().unwrap().contains("<h1>Welcome to Avalokite</h1>"));

        let raw_res = engine
            .fetch(FastFetchRequest {
                url,
                mode: "raw".into(),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(raw_res.source, "raw");
        assert!(raw_res.body.as_deref().unwrap().contains("<!DOCTYPE html>"));
    }

    #[tokio::test]
    async fn gzip_deflate_and_chunked_transfer_decoding() {
        let html = "<html><head><title>Compressed</title></head><body><h1>Chunked Gzip OK</h1><p>Payload verified.</p></body></html>";

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(html.as_bytes()).unwrap();
        let gz_bytes = gz.finish().unwrap();

        let mut zl = ZlibEncoder::new(Vec::new(), Compression::default());
        zl.write_all(html.as_bytes()).unwrap();
        let zl_bytes = zl.finish().unwrap();

        let mut raw_def = DeflateEncoder::new(Vec::new(), Compression::default());
        raw_def.write_all(html.as_bytes()).unwrap();
        let raw_def_bytes = raw_def.finish().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                match path {
                    "/gzip-chunked" => {
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(head.as_bytes()).await;
                        // Split gzip payload into 3 small chunks with a chunk extension.
                        let split1 = gz_bytes.len() / 3;
                        let split2 = (gz_bytes.len() * 2) / 3;
                        for (i, part) in [
                            &gz_bytes[..split1],
                            &gz_bytes[split1..split2],
                            &gz_bytes[split2..],
                        ]
                        .iter()
                        .enumerate()
                        {
                            let hdr = if i == 0 {
                                format!("{:x};ext=avk\r\n", part.len())
                            } else {
                                format!("{:x}\r\n", part.len())
                            };
                            let _ = s.write_all(hdr.as_bytes()).await;
                            let _ = s.write_all(part).await;
                            let _ = s.write_all(b"\r\n").await;
                        }
                        let _ = s.write_all(b"0\r\n\r\n").await;
                    }
                    "/zlib" => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            zl_bytes.len()
                        );
                        let _ = s.write_all(head.as_bytes()).await;
                        let _ = s.write_all(&zl_bytes).await;
                    }
                    _ => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            raw_def_bytes.len()
                        );
                        let _ = s.write_all(head.as_bytes()).await;
                        let _ = s.write_all(&raw_def_bytes).await;
                    }
                }
            }
        });

        let engine = FastFetchEngine::new();
        for path in ["/gzip-chunked", "/zlib", "/raw-deflate"] {
            let res = engine
                .fetch(FastFetchRequest {
                    url: format!("http://127.0.0.1:{port}{path}"),
                    block_private_networks: false,
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(res.title, "Compressed", "path={path}");
            let md = res.markdown.unwrap();
            assert!(md.contains("# Chunked Gzip OK"), "path={path} md={md}");
            assert!(md.contains("Payload verified."), "path={path} md={md}");
        }
    }

    #[tokio::test]
    async fn content_negotiation_and_alternate_link_discovery() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let wants_md = req
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("accept:") && l.contains("text/markdown"));

                let resp = match path {
                    "/negotiated" if wants_md => {
                        let body = "# Server Native Markdown\n\nServed directly via Accept header.";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/markdown; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                    "/with-link-header" => {
                        let body = "<html><head><title>HTML Shell</title></head><body><p>Fallback HTML</p></body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nLink: </doc.md>; rel=\"alternate\"; type=\"text/markdown\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                    "/with-html-alt" => {
                        let body = "<html><head><title>Alt HTML</title><link rel=\"alternate\" type=\"text/markdown\" href=\"/doc.md\"></head><body><p>HTML body</p></body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                    "/doc.md" => {
                        let body = "# Alternate Markdown Doc\n\nClean server markdown.";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/markdown\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                    _ => {
                        let body = "<html><body><h1>HTML Only</h1></body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                };
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let engine = FastFetchEngine::new();

        // 1. Direct Content Negotiation
        let neg = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/negotiated"),
                prefer_markdown: true,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(neg.source, "content_negotiation");
        assert_eq!(neg.title, "Server Native Markdown");
        assert!(neg.markdown.unwrap().contains("Served directly via Accept header."));

        // 2. HTTP Link header alternate markdown
        let alt1 = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/with-link-header"),
                prefer_markdown: true,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(alt1.source, "alternate_link");
        assert_eq!(alt1.title, "HTML Shell");
        assert!(alt1.markdown.unwrap().contains("# Alternate Markdown Doc"));

        // 3. HTML <link rel="alternate" type="text/markdown">
        let alt2 = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/with-html-alt"),
                prefer_markdown: true,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(alt2.source, "alternate_link");
        assert!(alt2.markdown.unwrap().contains("Clean server markdown."));

        // 4. prefer_markdown = false -> stays on HTML DOM
        let no_pref = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/with-link-header"),
                prefer_markdown: false,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(no_pref.source, "html_dom");
        assert!(no_pref.markdown.unwrap().contains("Fallback HTML"));
    }

    #[tokio::test]
    async fn redirects_cookie_jar_and_session_lifecycle() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let cookie_line = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                    .unwrap_or("")
                    .to_string();

                let resp = match path {
                    "/login" => "HTTP/1.1 302 Found\r\nSet-Cookie: sid=alpha99; Path=/; HttpOnly\r\nLocation: /dashboard\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    "/dashboard" => {
                        let body = if cookie_line.contains("sid=alpha99") {
                            "<html><body><h1>Authenticated Dashboard</h1></body></html>"
                        } else {
                            "<html><body><h1>Guest</h1></body></html>"
                        };
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: theme=zen; Path=/; Max-Age=3600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                    "/logout" => {
                        let body = "<html><body><h1>Logged Out</h1></body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: sid=deleted; Path=/; Max-Age=0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    }
                    "/loop" => "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let engine = FastFetchEngine::new();

        // 1. Login redirect stores sid cookie and immediately carries it to /dashboard
        let r1 = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/login"),
                session_id: Some("sess-1".into()),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(r1.final_url, format!("http://127.0.0.1:{port}/dashboard"));
        assert_eq!(r1.cookies_stored, 2);
        assert!(r1.markdown.unwrap().contains("Authenticated Dashboard"));

        let sessions = engine.list_sessions().await;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "sess-1");
        assert_eq!(sessions[0].cookie_count, 2);

        // 2. Subsequent call reuses session cookie automatically
        let r2 = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/dashboard"),
                session_id: Some("sess-1".into()),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(r2.markdown.unwrap().contains("Authenticated Dashboard"));

        // 3. Max-Age=0 deletes sid cookie
        let _ = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/logout"),
                session_id: Some("sess-1".into()),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        let sessions_after_logout = engine.list_sessions().await;
        assert_eq!(sessions_after_logout[0].cookie_count, 1);

        // 4. clear_session removes session cleanly
        assert_eq!(engine.clear_session(Some("sess-1")).await, 1);
        assert_eq!(engine.clear_session(Some("sess-1")).await, 0);
        assert!(engine.list_sessions().await.is_empty());

        // 5. Redirect loop caught by max_redirects
        let loop_err = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/loop"),
                max_redirects: 3,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(loop_err, AvkError::Runtime(_)));

        // 6. max_redirects = 0 returns 302 directly without following
        let no_follow = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/login"),
                max_redirects: 0,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(no_follow.status, 302);
    }

    #[tokio::test]
    async fn per_host_rate_limit_enforces_spacing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let engine = FastFetchEngine::new();
        let t0 = Instant::now();
        for _ in 0..2 {
            let res = engine
                .fetch(FastFetchRequest {
                    url: format!("http://127.0.0.1:{port}/ping"),
                    mode: "raw".into(),
                    rate_limit_ms: 120,
                    block_private_networks: false,
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(res.body.as_deref(), Some("OK"));
        }
        assert!(
            t0.elapsed() >= Duration::from_millis(100),
            "expected >= 100ms spacing, got {:?}",
            t0.elapsed()
        );
    }

    #[tokio::test]
    async fn easylist_rules_block_trackers_and_respect_exceptions() {
        let engine = FastFetchEngine::new();
        let rules = vec![
            "! comment line".to_string(),
            "||tracker.example.com^".to_string(),
            "/ads/banner*".to_string(),
            "@@||tracker.example.com/allow^".to_string(),
        ];

        // Blocked by domain anchor
        let err1 = engine
            .fetch(FastFetchRequest {
                url: "https://sub.tracker.example.com/pixel.gif".into(),
                easylist_rules: rules.clone(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(err1, AvkError::SecurityBlocked(_)));

        // Blocked by wildcard path rule
        let err2 = engine
            .fetch(FastFetchRequest {
                url: "https://site.example.com/ads/banner_top.js".into(),
                easylist_rules: rules.clone(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(err2, AvkError::SecurityBlocked(_)));

        // Exception rule allows matching URL
        assert!(match_easylist_rules(
            "https://tracker.example.com/allow/ok",
            "tracker.example.com",
            &rules
        )
        .is_none());
    }

    #[tokio::test]
    async fn upstream_http_proxy_and_socks5_proxy_forwarding() {
        // 1. Target local HTTP server
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_port = target_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = target_listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let body = "<html><body><h1>Proxied Target OK</h1></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        // 2. Mock HTTP proxy verifying absolute-URI and Proxy-Authorization Basic auth
        let http_proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_proxy_port = http_proxy_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut client, _)) = http_proxy_listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = client.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let expected_b64 =
                    base64::engine::general_purpose::STANDARD.encode(b"alice:secret");
                let ok = req.starts_with(&format!("GET http://127.0.0.1:{target_port}/via-http "))
                    && req.contains(&format!("Proxy-Authorization: Basic {expected_b64}"));
                let body = if ok {
                    "<html><body><h1>HTTP Proxy Auth OK</h1></body></html>"
                } else {
                    "<html><body><h1>HTTP Proxy Auth FAIL</h1></body></html>"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = client.write_all(resp.as_bytes()).await;
            }
        });

        // 3. Mock SOCKS5 proxy supporting RFC 1928 + RFC 1929 user/pass auth + DOMAINNAME 0x03
        let socks_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socks_port = socks_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut client, _)) = socks_listener.accept().await {
                // Read greeting
                let mut g = [0u8; 2];
                if client.read_exact(&mut g).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; g[1] as usize];
                let _ = client.read_exact(&mut methods).await;
                // Select username/password auth (0x02)
                let _ = client.write_all(&[0x05, 0x02]).await;

                // Read RFC 1929 auth
                let mut ah = [0u8; 2];
                let _ = client.read_exact(&mut ah).await;
                let mut user = vec![0u8; ah[1] as usize];
                let _ = client.read_exact(&mut user).await;
                let mut plen = [0u8; 1];
                let _ = client.read_exact(&mut plen).await;
                let mut pass = vec![0u8; plen[0] as usize];
                let _ = client.read_exact(&mut pass).await;
                if user != b"bob" || pass != b"pw123" {
                    let _ = client.write_all(&[0x01, 0x01]).await;
                    return;
                }
                let _ = client.write_all(&[0x01, 0x00]).await;

                // Read CONNECT request (ATYP 0x03)
                let mut rh = [0u8; 4];
                let _ = client.read_exact(&mut rh).await;
                let mut dlen = [0u8; 1];
                let _ = client.read_exact(&mut dlen).await;
                let mut host_b = vec![0u8; dlen[0] as usize];
                let _ = client.read_exact(&mut host_b).await;
                let mut pbytes = [0u8; 2];
                let _ = client.read_exact(&mut pbytes).await;
                let dest_host = String::from_utf8_lossy(&host_b).into_owned();
                let dest_port = u16::from_be_bytes(pbytes);

                let Ok(mut upstream) = TcpStream::connect((dest_host.as_str(), dest_port)).await
                else {
                    let _ = client
                        .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                };
                let _ = client
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            }
        });

        let engine = FastFetchEngine::new();

        let r_http = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{target_port}/via-http"),
                proxy_url: Some(format!("http://alice:secret@127.0.0.1:{http_proxy_port}")),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(r_http.markdown.unwrap().contains("HTTP Proxy Auth OK"));

        let r_socks = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{target_port}/via-socks"),
                proxy_url: Some(format!("socks5://bob:pw123@127.0.0.1:{socks_port}")),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(r_socks.markdown.unwrap().contains("Proxied Target OK"));
    }

    #[test]
    fn parse_link_headers_rfc8288_complex_cases() {
        let base = Url::parse("https://example.com/blog/post").unwrap();
        let headers = vec![
            (
                "Link".to_string(),
                r#"</blog/post.md>; rel="alternate"; type="text/markdown"; title="A, \"Quoted\" Title", <https://cdn.example.com/app.css>; rel=preload; as="style""#.to_string(),
            ),
            (
                "link".to_string(),
                r#"</blog/post-zh>; rel="alternate"; hreflang="zh-CN""#.to_string(),
            ),
            ("Content-Type".to_string(), "text/html".to_string()),
        ];

        let parsed = parse_link_headers(&headers, &base);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0]["href"], "https://example.com/blog/post.md");
        assert_eq!(parsed[0]["rel"], "alternate");
        assert_eq!(parsed[0]["type"], "text/markdown");
        assert_eq!(parsed[0]["title"], r#"A, "Quoted" Title"#);
        assert_eq!(parsed[1]["href"], "https://cdn.example.com/app.css");
        assert_eq!(parsed[1]["rel"], "preload");
        assert_eq!(parsed[1]["as"], "style");
        assert_eq!(parsed[2]["href"], "https://example.com/blog/post-zh");
        assert_eq!(parsed[2]["hreflang"], "zh-CN");
    }

    #[test]
    fn html_to_markdown_clutter_fallback_entities_and_utf8_truncation() {
        let base = Url::parse("https://example.com/base/").unwrap();

        // 1. Short page where main content is inside <aside> -> clutter mode falls back to "none" (< 160 chars)
        let short_html = "<html><head><title>Short</title></head><body><aside><p>Important notice inside aside only.</p></aside></body></html>";
        let (title, md, truncated) = html_to_markdown(short_html, Some(&base), "clutter", 4096);
        assert_eq!(title, "Short");
        assert!(!truncated);
        assert!(
            md.contains("Important notice inside aside only."),
            "fallback to none should preserve short content: {md}"
        );

        // 2. Entities & malformed HTML & deeply nested tags never panic
        let nested = format!(
            "{}<h1>Title &amp; &#39;Quote&#39; &#x4E2D;&#25991;&nbsp;OK</h1><script>var x = '<div>ignored</div>';</script>{}",
            "<div>".repeat(400),
            "</div>".repeat(400)
        );
        let (_, md2, _) = html_to_markdown(&nested, Some(&base), "none", 4096);
        assert!(md2.contains("# Title & 'Quote' 中文 OK"), "md2={md2}");
        assert!(!md2.contains("ignored"));

        // 3. UTF-8 char-boundary truncation with CJK multi-byte characters
        let cjk = format!("<p>{}</p>", "观世音轻羽法相".repeat(40));
        let (_, md3, trunc3) = html_to_markdown(&cjk, None, "none", 64);
        assert!(trunc3);
        assert!(md3.ends_with("\n\n[truncated]"));
        assert!(md3.len() <= 64, "len={} md3={md3:?}", md3.len());
    }

    #[test]
    fn extract_html_structured_data_handles_json_ld_og_twitter_meta_and_links() {
        let html = r#"<html lang="en-US">
<head>
  <title>Structured Test</title>
  <script type="application/ld+json">{"@type":"WebPage","name":"Test"}</script>
  <script type="application/ld+json">{broken json ignored}</script>
  <meta property="og:title" content="OG Title">
  <meta property="og:tag" content="rust">
  <meta property="og:tag" content="proxy">
  <meta name="twitter:site" content="@avalokite">
  <meta name="author" content="Henglie">
  <meta name="author" content="Avalokite Team">
  <link rel="canonical" href="https://example.com/page">
  <link rel="alternate" type="text/markdown" href="/page.md" title="Markdown">
  <link rel="alternate" type="application/rss+xml" href="/feed.xml" hreflang="en">
</head>
<body><p>Hello</p></body>
</html>"#;

        let url = Url::parse("https://example.com/page").unwrap();
        let link_headers = parse_link_headers(
            &[(
                "Link".into(),
                "</page.md>; rel=\"alternate\"; type=\"text/markdown\"".into(),
            )],
            &url,
        );
        let data = extract_html_structured_data(html, &url, link_headers);

        assert_eq!(data["title"], "Structured Test");
        assert_eq!(data["lang"], "en-US");
        assert_eq!(data["json_ld"].as_array().unwrap().len(), 1);
        assert_eq!(data["json_ld"][0]["@type"], "WebPage");
        assert_eq!(data["open_graph"]["og:title"], "OG Title");
        assert_eq!(data["open_graph"]["og:tag"], serde_json::json!(["rust", "proxy"]));
        assert_eq!(data["twitter"]["twitter:site"], "@avalokite");
        assert_eq!(data["meta"]["author"], serde_json::json!(["Henglie", "Avalokite Team"]));
        assert_eq!(data["links"]["canonical"], "https://example.com/page");
        assert_eq!(
            data["links"]["alternate"],
            serde_json::json!(["https://example.com/page.md", "https://example.com/feed.xml"])
        );
        assert_eq!(data["alternates"].as_array().unwrap().len(), 2);
        assert_eq!(data["alternates"][0]["type"], "text/markdown");
        assert_eq!(data["alternates"][1]["hreflang"], "en");
        assert_eq!(data["link_headers"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn ordered_lists_nested_lists_and_inline_code_render_cleanly() {
        let html = r#"<ol start="3">
  <li>First item with <code>a`b</code>
    <ul>
      <li>Nested bullet</li>
    </ul>
  </li>
  <li>Second item</li>
</ol>"#;
        let (_, md, _) = html_to_markdown(html, None, "none", 4096);
        assert!(md.contains("3. First item with `` a`b ``"), "md={md}");
        assert!(md.contains("  - Nested bullet"), "md={md}");
        assert!(md.contains("4. Second item"), "md={md}");
    }

    #[test]
    fn strip_modes_clutter_shell_and_none_behave_distinctly() {
        let html = r#"<html><body>
          <nav>Top Nav Link</nav>
          <div class="cookie-banner">Accept cookies banner</div>
          <main>
            <h1>Main Article Heading</h1>
            <p>This article body is intentionally long enough to exceed one hundred and sixty characters so that the clutter and shell stripping modes do not trigger the short-document fallback to none.</p>
          </main>
          <footer>Site Footer Text</footer>
        </body></html>"#;

        let (_, md_clutter, _) = html_to_markdown(html, None, "clutter", 4096);
        assert!(md_clutter.contains("# Main Article Heading"));
        assert!(!md_clutter.contains("Top Nav Link"));
        assert!(!md_clutter.contains("Accept cookies banner"));
        assert!(!md_clutter.contains("Site Footer Text"));

        let (_, md_shell, _) = html_to_markdown(html, None, "shell", 4096);
        assert!(md_shell.contains("# Main Article Heading"));
        assert!(!md_shell.contains("Top Nav Link"));
        assert!(!md_shell.contains("Site Footer Text"));
        assert!(md_shell.contains("Accept cookies banner"));

        let (_, md_none, _) = html_to_markdown(html, None, "none", 4096);
        assert!(md_none.contains("Top Nav Link"));
        assert!(md_none.contains("Accept cookies banner"));
        assert!(md_none.contains("Site Footer Text"));
    }

    #[test]
    fn cookie_jar_enforces_domain_path_secure_and_expiry_rules() {
        let mut jar = FastCookieJar::new();
        let now = Utc::now();
        let origin_https = Url::parse("https://app.example.com/portal/home").unwrap();

        // Cross-domain cookie injection must be rejected
        assert!(!jar.store_set_cookie("evil=1; Domain=other.com; Path=/", &origin_https, now));

        // Valid parent-domain Secure cookie + path-scoped cookie + legacy hyphenated future date
        assert!(jar.store_set_cookie(
            "sess=top; Domain=.example.com; Path=/; Secure",
            &origin_https,
            now
        ));
        assert!(jar.store_set_cookie(
            "portal_tok=xyz; Path=/portal; Expires=Wed, 09-Dec-2035 10:18:14 GMT",
            &origin_https,
            now
        ));
        // Already-expired cookie must not be stored
        assert!(!jar.store_set_cookie(
            "old=0; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            &origin_https,
            now
        ));

        // HTTPS matching subdomain + path gets both cookies, longest path first
        let hdr_https = jar
            .cookie_header_for(&Url::parse("https://app.example.com/portal/settings").unwrap(), now)
            .unwrap();
        assert_eq!(hdr_https, "portal_tok=xyz; sess=top");

        // HTTP (non-secure) must omit `Secure` cookie
        let hdr_http = jar
            .cookie_header_for(&Url::parse("http://app.example.com/portal/settings").unwrap(), now)
            .unwrap();
        assert_eq!(hdr_http, "portal_tok=xyz");

        // Path boundary check: /portal2 must NOT match /portal
        let hdr_other_path = jar
            .cookie_header_for(&Url::parse("https://app.example.com/portal2").unwrap(), now)
            .unwrap();
        assert_eq!(hdr_other_path, "sess=top");

        // Unrelated suffix domain must NOT match .example.com
        assert!(jar
            .cookie_header_for(&Url::parse("https://badexample.com/").unwrap(), now)
            .is_none());
    }

    #[tokio::test]
    async fn eof_delimited_response_100_continue_clear_all_sessions_and_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                match path {
                    "/eof" => {
                        let resp = "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: c=1; Path=/\r\nConnection: close\r\n\r\nEOF_BODY_OK";
                        let _ = s.write_all(resp.as_bytes()).await;
                        let _ = s.shutdown().await;
                    }
                    "/alt-ssrf" => {
                        let body = "<html><head><link rel=\"alternate\" type=\"text/markdown\" href=\"http://169.254.169.254/secret.md\"></head><body><h1>Safe Fallback HTML</h1></body></html>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    }
                    "/hang" => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    _ => {}
                }
            }
        });

        let engine = FastFetchEngine::new();

        // 1. Interim 100 Continue + EOF-delimited body + clear_session(None)
        let r_eof = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/eof"),
                mode: "raw".into(),
                session_id: Some("a".into()),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(r_eof.body.as_deref(), Some("EOF_BODY_OK"));
        let _ = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/eof"),
                mode: "raw".into(),
                session_id: Some("b".into()),
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(engine.list_sessions().await.len(), 2);
        assert_eq!(engine.clear_session(None).await, 2);
        assert!(engine.list_sessions().await.is_empty());

        // 2. Alternate link pointing to blocked CIDR is rejected by SSRF guard and safely falls back to html_dom
        let r_alt_ssrf = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/alt-ssrf"),
                prefer_markdown: true,
                block_private_networks: false,
                blocked_cidrs: vec!["169.254.169.254/32".into()],
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(r_alt_ssrf.source, "html_dom");
        assert!(r_alt_ssrf.markdown.unwrap().contains("# Safe Fallback HTML"));

        // 3. Timeout enforcement on hung server
        let err_timeout = engine
            .fetch(FastFetchRequest {
                url: format!("http://127.0.0.1:{port}/hang"),
                timeout_ms: 500,
                block_private_networks: false,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err_timeout, AvkError::Runtime(ref m) if m.contains("timed out")),
            "expected timeout Runtime error, got {err_timeout:?}"
        );
    }
}
