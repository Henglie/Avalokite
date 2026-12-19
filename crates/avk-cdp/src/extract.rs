//! Clean-room AI page extraction, content negotiation, RFC 8288 Link header parsing,
//! smart waits, WebMCP bridge, and JS dialog control.
//!
//! 100% Apache-2.0 clean-room implementation providing:
//! - Optional HTTP Markdown Content Negotiation (`Accept: text/markdown`) and same-origin
//!   `<link rel="alternate" type="text/markdown">` fetching via [`CdpSession::dump_markdown_ex`]
//! - Non-mutating DOM-to-Markdown walker with Shadow DOM, `<slot>`, and same-origin `<iframe>` support
//! - UTF-8 char-boundary safe Markdown truncation
//! - Single-pass Structured Data extractor (JSON-LD, HTML5 Microdata, OpenGraph, Twitter Card, meta, links)
//!   plus RFC 8288 `Link:` HTTP header parsing and structured-report integration
//! - Smart Wait Engine (`domcontentloaded`, `load`, `networkidle`, `networkalmostidle`, `settled`,
//!   plus `selector`, `text`, `url_contains`, `wait_script`)
//! - WebMCP `navigator.modelContext` discovery & invocation bridge
//! - CDP JavaScript dialog handler & upcoming dialog arming.

use crate::CdpSession;
use avk_core::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// Truncation suffix appended when Markdown output exceeds `max_bytes`.
pub const MARKDOWN_TRUNCATED_SUFFIX: &str = "\n\n[truncated]";

fn default_markdown_source() -> String {
    "dom".to_string()
}

/// Result returned by [`CdpSession::dump_markdown`] and [`CdpSession::dump_markdown_ex`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkdownDumpResult {
    pub url: String,
    pub title: String,
    pub strip_mode: String,
    /// Origin of the returned Markdown: `"content_negotiation"`, `"alternate_link"`, or `"dom"`.
    #[serde(default = "default_markdown_source")]
    pub source: String,
    pub truncated: bool,
    pub byte_len: usize,
    pub alternate_markdown_url: Option<String>,
    pub markdown: String,
}

/// Result returned by [`CdpSession::extract_structured_data`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredDataReport {
    pub url: String,
    pub title: String,
    pub lang: Option<String>,
    pub json_ld: Vec<Value>,
    pub microdata: Vec<Value>,
    pub open_graph: BTreeMap<String, Value>,
    pub twitter_card: BTreeMap<String, Value>,
    pub meta: BTreeMap<String, Value>,
    pub links: BTreeMap<String, Value>,
    pub alternates: Vec<Value>,
    #[serde(default)]
    pub link_headers: Vec<Value>,
}

/// Truncate a UTF-8 Markdown string cleanly at a valid char boundary so the returned
/// string fits within `max_bytes` bytes (including the `\n\n[truncated]` suffix when truncated).
pub fn truncate_markdown_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_string(), false);
    }

    let suffix = MARKDOWN_TRUNCATED_SUFFIX;
    if max_bytes <= suffix.len() {
        let mut cut = max_bytes;
        while cut > 0 && !input.is_char_boundary(cut) {
            cut -= 1;
        }
        return (input[..cut].to_string(), true);
    }

    let budget = max_bytes - suffix.len();
    let mut cut = budget.min(input.len());
    while cut > 0 && !input.is_char_boundary(cut) {
        cut -= 1;
    }

    let trimmed = input[..cut].trim_end();
    let mut out = String::with_capacity(trimmed.len() + suffix.len());
    out.push_str(trimmed);
    out.push_str(suffix);
    (out, true)
}

/// Normalize a requested markdown strip mode to one of `"clutter"`, `"shell"`, or `"none"`.
pub fn normalize_strip_mode(mode: &str) -> &'static str {
    match mode.trim().to_ascii_lowercase().as_str() {
        "none" | "raw" | "full" => "none",
        "shell" | "chrome" => "shell",
        _ => "clutter",
    }
}

fn has_uri_scheme(href: &str) -> bool {
    let mut chars = href.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    for ch in chars {
        if ch == ':' {
            return true;
        }
        if !(ch.is_ascii_alphanumeric() || ch == '+' || ch == '-' || ch == '.') {
            return false;
        }
    }
    false
}

/// RFC 3986 Section 5.2.4 dot-segment normalization for URL paths.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut output: Vec<&str> = Vec::new();

    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest;
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") {
            input = &input[3..];
            output.pop();
        } else if input == "/.." {
            input = "/";
            output.pop();
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let search_start = if input.starts_with('/') { 1 } else { 0 };
            if let Some(rel_slash) = input[search_start..].find('/') {
                let split_at = search_start + rel_slash;
                output.push(&input[..split_at]);
                input = &input[split_at..];
            } else {
                output.push(input);
                input = "";
            }
        }
    }

    output.concat()
}

/// Pure-Rust RFC 3986 relative URL resolver against an optional `base_url`.
fn resolve_relative_url(href: &str, base_url: Option<&str>) -> String {
    let trimmed = href.trim();
    if has_uri_scheme(trimmed) {
        return trimmed.to_string();
    }
    let Some(base) = base_url.map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return trimmed.to_string();
    };
    let Some(scheme_end) = base.find("://") else {
        return trimmed.to_string();
    };
    let scheme = &base[..scheme_end];
    let after_scheme = &base[scheme_end + 3..];
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let origin = &base[..scheme_end + 3 + auth_end];
    let base_no_frag = base.split('#').next().unwrap_or(base);
    let base_no_query = base_no_frag.split('?').next().unwrap_or(base_no_frag);
    let base_path = &base_no_query[origin.len()..];

    if trimmed.is_empty() {
        return base_no_frag.to_string();
    }
    if trimmed.starts_with("//") {
        return format!("{scheme}:{trimmed}");
    }
    if trimmed.starts_with('#') {
        return format!("{base_no_frag}{trimmed}");
    }
    if trimmed.starts_with('?') {
        return format!("{base_no_query}{trimmed}");
    }

    let suffix_idx = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let rel_path = &trimmed[..suffix_idx];
    let suffix = &trimmed[suffix_idx..];

    if rel_path.starts_with('/') {
        let norm = remove_dot_segments(rel_path);
        format!("{origin}{norm}{suffix}")
    } else {
        let merged = if base_path.is_empty() {
            format!("/{rel_path}")
        } else if let Some(last_slash) = base_path.rfind('/') {
            format!("{}{rel_path}", &base_path[..=last_slash])
        } else {
            format!("/{rel_path}")
        };
        let norm = remove_dot_segments(&merged);
        format!("{origin}{norm}{suffix}")
    }
}

fn strip_optional_link_header_name(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed
        .as_bytes()
        .get(..5)
        .map(|b| b.eq_ignore_ascii_case(b"link:"))
        .unwrap_or(false)
    {
        trimmed[5..].trim_start()
    } else {
        trimmed
    }
}

fn skip_ws_and_commas(s: &str, mut pos: usize) -> usize {
    while let Some(ch) = s[pos..].chars().next() {
        if ch.is_ascii_whitespace() || ch == ',' {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn skip_ws(s: &str, mut pos: usize) -> usize {
    while let Some(ch) = s[pos..].chars().next() {
        if ch.is_ascii_whitespace() {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn skip_until_delim(s: &str, mut pos: usize, stop_on_semicolon: bool) -> usize {
    let mut in_quotes = false;
    let mut escaped = false;
    while let Some(ch) = s[pos..].chars().next() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            pos += ch.len_utf8();
        } else if ch == '"' {
            in_quotes = true;
            pos += ch.len_utf8();
        } else if ch == ',' || (stop_on_semicolon && ch == ';') {
            break;
        } else {
            pos += ch.len_utf8();
        }
    }
    pos
}

fn normalize_rel_value(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            if tok.contains(':') {
                tok.to_string()
            } else {
                tok.to_ascii_lowercase()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse an RFC 8288 HTTP `Link` header value (e.g. `<url>; rel="..."; type="..."; title="..."; hreflang="..."`)
/// into a vector of structured JSON objects, resolving relative URI references against `base_url`
/// when provided.
///
/// Handles multiple comma-separated link values, commas and semicolons inside `<...>` and quoted
/// parameter strings, backslash escapes inside quoted strings, and unquoted token values.
pub fn parse_rfc8288_link_header(header_val: &str, base_url: Option<&str>) -> Vec<Value> {
    let input = strip_optional_link_header_name(header_val);
    let mut out = Vec::new();
    let mut pos = 0usize;
    let len = input.len();

    while pos < len {
        pos = skip_ws_and_commas(input, pos);
        if pos >= len {
            break;
        }

        if !input[pos..].starts_with('<') {
            pos = skip_until_delim(input, pos, false);
            continue;
        }
        pos += 1; // consume '<'

        let Some(rel_close) = input[pos..].find('>') else {
            break;
        };
        let raw_href = input[pos..pos + rel_close].trim();
        pos += rel_close + 1; // consume '>'

        let mut params: Vec<(String, Option<String>)> = Vec::new();

        loop {
            pos = skip_ws(input, pos);
            if pos >= len {
                break;
            }
            let Some(ch) = input[pos..].chars().next() else {
                break;
            };
            if ch == ',' {
                pos += 1;
                break;
            }
            if ch != ';' {
                pos = skip_until_delim(input, pos, true);
                continue;
            }
            pos += 1; // consume ';'
            pos = skip_ws(input, pos);

            let name_start = pos;
            while let Some(c) = input[pos..].chars().next() {
                if c == '=' || c == ';' || c == ',' || c.is_ascii_whitespace() {
                    break;
                }
                pos += c.len_utf8();
            }
            let param_name = input[name_start..pos].trim().to_ascii_lowercase();
            pos = skip_ws(input, pos);

            if input[pos..].starts_with('=') {
                pos += 1; // consume '='
                pos = skip_ws(input, pos);

                let param_val = if input[pos..].starts_with('"') {
                    pos += 1; // consume opening '"'
                    let mut buf = String::new();
                    let mut escaped = false;
                    while let Some(c) = input[pos..].chars().next() {
                        pos += c.len_utf8();
                        if escaped {
                            buf.push(c);
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c == '"' {
                            break;
                        } else {
                            buf.push(c);
                        }
                    }
                    // Consume any trailing whitespace/noise up to next ';' or ','.
                    pos = skip_until_delim(input, pos, true);
                    buf
                } else {
                    let val_start = pos;
                    while let Some(c) = input[pos..].chars().next() {
                        if c == ';' || c == ',' {
                            break;
                        }
                        pos += c.len_utf8();
                    }
                    input[val_start..pos].trim().to_string()
                };

                if !param_name.is_empty() {
                    params.push((param_name, Some(param_val)));
                }
            } else {
                if !param_name.is_empty() {
                    params.push((param_name, None));
                }
                pos = skip_until_delim(input, pos, true);
            }
        }

        let resolved_href = resolve_relative_url(raw_href, base_url);
        if resolved_href.is_empty() && raw_href.is_empty() {
            continue;
        }

        let mut obj = serde_json::Map::new();
        obj.insert("href".to_string(), Value::String(resolved_href));

        for (k, v_opt) in params {
            match k.as_str() {
                "rel" => {
                    if !obj.contains_key("rel") {
                        if let Some(v) = v_opt {
                            let norm = normalize_rel_value(&v);
                            if !norm.is_empty() {
                                obj.insert("rel".to_string(), Value::String(norm));
                            }
                        }
                    }
                }
                "type" | "title" | "media" | "anchor" => {
                    if !obj.contains_key(&k) {
                        if let Some(v) = v_opt {
                            obj.insert(k, Value::String(v));
                        }
                    }
                }
                "hreflang" => {
                    if let Some(v) = v_opt {
                        match obj.get_mut("hreflang") {
                            Some(Value::Array(arr)) => arr.push(Value::String(v)),
                            Some(existing) => {
                                let prev = existing.take();
                                *existing = Value::Array(vec![prev, Value::String(v)]);
                            }
                            None => {
                                obj.insert("hreflang".to_string(), Value::String(v));
                            }
                        }
                    }
                }
                _ => {
                    let val = match v_opt {
                        Some(v) => Value::String(v),
                        None => Value::Bool(true),
                    };
                    match obj.get_mut(&k) {
                        Some(Value::Array(arr)) => arr.push(val),
                        Some(existing) => {
                            let prev = existing.take();
                            *existing = Value::Array(vec![prev, val]);
                        }
                        None => {
                            obj.insert(k, val);
                        }
                    }
                }
            }
        }

        out.push(Value::Object(obj));
    }

    out
}

fn insert_unique_link(links: &mut BTreeMap<String, Value>, rel: &str, href: &str) {
    match links.get_mut(rel) {
        None => {
            links.insert(rel.to_string(), Value::String(href.to_string()));
        }
        Some(Value::String(existing)) => {
            if existing != href {
                let prev = existing.clone();
                links.insert(
                    rel.to_string(),
                    Value::Array(vec![Value::String(prev), Value::String(href.to_string())]),
                );
            }
        }
        Some(Value::Array(arr)) => {
            if !arr.iter().any(|v| v.as_str() == Some(href)) {
                arr.push(Value::String(href.to_string()));
            }
        }
        Some(other) => {
            let prev = other.take();
            *other = Value::Array(vec![prev, Value::String(href.to_string())]);
        }
    }
}

/// Parse raw HTTP `Link` response headers, attach them to `report.link_headers`, and merge
/// their resolved relations into `report.links` and `report.alternates` without duplicates.
pub fn resolve_link_headers_in_structured_report(
    report: &mut StructuredDataReport,
    raw_headers: &[String],
) {
    let base_url = (!report.url.trim().is_empty()).then_some(report.url.as_str());

    for raw in raw_headers {
        for item in parse_rfc8288_link_header(raw, base_url) {
            let href = item
                .get("href")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let rel_str = item
                .get("rel")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            if !href.is_empty() && !rel_str.is_empty() {
                for rel_tok in rel_str.split_whitespace() {
                    let rel_key = if rel_tok.contains(':') {
                        rel_tok.to_string()
                    } else {
                        rel_tok.to_ascii_lowercase()
                    };
                    insert_unique_link(&mut report.links, &rel_key, &href);

                    if rel_key == "alternate" {
                        let mut alt = serde_json::Map::new();
                        alt.insert("href".to_string(), Value::String(href.clone()));
                        for attr in ["hreflang", "type", "title", "media"] {
                            if let Some(v) = item.get(attr) {
                                alt.insert(attr.to_string(), v.clone());
                            }
                        }
                        let alt_val = Value::Object(alt);
                        let dup = report.alternates.iter().any(|existing| {
                            existing.get("href") == alt_val.get("href")
                                && existing.get("type") == alt_val.get("type")
                                && existing.get("hreflang") == alt_val.get("hreflang")
                        });
                        if !dup {
                            report.alternates.push(alt_val);
                        }
                    }
                }
            }

            report.link_headers.push(item);
        }
    }
}

impl CdpSession {
    /// Non-mutating DOM-to-Markdown dump with Shadow DOM, `<slot>`, and optional same-origin
    /// `<iframe>` traversal, clutter pruning with short-page fallback, and UTF-8 safe truncation.
    ///
    /// - `strip_mode`: `"clutter"` (default) | `"shell"` | `"none"`
    /// - `selector`: optional CSS selector or `data-avk-ref` root
    /// - `max_bytes`: byte budget (`0` defaults to `65536`, clamped to `512..=524288`)
    /// - `include_frames`: when true, recursively includes accessible same-origin `<iframe>` bodies
    pub async fn dump_markdown(
        &self,
        strip_mode: &str,
        selector: Option<&str>,
        max_bytes: usize,
        include_frames: bool,
    ) -> Result<MarkdownDumpResult> {
        self.dump_markdown_ex(strip_mode, selector, max_bytes, include_frames, false)
            .await
    }

    /// Extended Markdown extraction with optional HTTP Content Negotiation (`Accept: text/markdown`)
    /// and same-origin `<link rel="alternate" type="text/markdown">` fetching.
    ///
    /// When `prefer_content_negotiation` is `true`, `selector` is `None`, and the page URL uses
    /// `http://` or `https://`:
    /// 1. Attempts in-page `fetch(location.href, { headers: { Accept: 'text/markdown, text/x-markdown;q=0.9' }, credentials: 'same-origin' })`
    ///    with a 2.5s timeout; if `res.ok` and `Content-Type` contains `markdown`, returns the
    ///    server-negotiated Markdown directly (`source: "content_negotiation"`).
    /// 2. Otherwise, if a same-origin `<link rel="alternate" type="text/markdown" href="...">`
    ///    exists on the page, fetches it (`source: "alternate_link"`).
    /// 3. Otherwise falls back seamlessly to the DOM-to-Markdown walker (`source: "dom"`).
    pub async fn dump_markdown_ex(
        &self,
        strip_mode: &str,
        selector: Option<&str>,
        max_bytes: usize,
        include_frames: bool,
        prefer_content_negotiation: bool,
    ) -> Result<MarkdownDumpResult> {
        let mode = normalize_strip_mode(strip_mode);
        let budget = if max_bytes == 0 {
            65_536
        } else {
            max_bytes.clamp(512, 524_288)
        };
        let sel = selector.filter(|s| !s.trim().is_empty());

        if prefer_content_negotiation && sel.is_none() {
            let negotiate_js = r#"(async () => {
  const pageUrl = (typeof location !== 'undefined' && location.href) ? String(location.href) : '';
  const pageTitle = (typeof document !== 'undefined' && document.title) ? String(document.title) : '';
  if (!/^https?:\/\//i.test(pageUrl) || typeof fetch !== 'function') {
    return { ok: false };
  }

  const absUrl = (href, base) => {
    if (!href) return '';
    const trimmed = String(href).trim();
    if (!trimmed || /^javascript:/i.test(trimmed)) return '';
    try { return new URL(trimmed, base || pageUrl || undefined).href; } catch (_) { return ''; }
  };

  let alternateMd = null;
  try {
    const links = Array.from(document.querySelectorAll('link[rel]'));
    for (const ln of links) {
      const rel = (ln.getAttribute('rel') || '').toLowerCase().split(/\s+/);
      const typ = (ln.getAttribute('type') || '').toLowerCase();
      if (rel.includes('alternate') && (typ.includes('text/markdown') || typ.includes('text/x-markdown'))) {
        const href = absUrl(ln.getAttribute('href'), document.baseURI || pageUrl);
        if (href) { alternateMd = href; break; }
      }
    }
  } catch (_) {}

  const fetchWithTimeout = async (targetUrl, acceptHeader) => {
    const hasAc = typeof AbortController === 'function';
    const ac = hasAc ? new AbortController() : null;
    const timer = ac ? setTimeout(() => { try { ac.abort(); } catch (_) {} }, 2500) : null;
    try {
      const opts = {
        headers: { Accept: acceptHeader },
        credentials: 'same-origin'
      };
      if (ac) opts.signal = ac.signal;
      return await fetch(targetUrl, opts);
    } finally {
      if (timer !== null) clearTimeout(timer);
    }
  };

  // 1. Direct HTTP Content Negotiation via Accept: text/markdown
  try {
    const res = await fetchWithTimeout(pageUrl, 'text/markdown, text/x-markdown;q=0.9');
    if (res && res.ok) {
      const ct = (res.headers && typeof res.headers.get === 'function' ? (res.headers.get('content-type') || '') : '').toLowerCase();
      if (ct.includes('markdown')) {
        const text = await res.text();
        if (text && text.trim().length > 0) {
          return {
            ok: true,
            source: 'content_negotiation',
            url: pageUrl,
            title: pageTitle,
            alternate_markdown_url: alternateMd,
            markdown: text
          };
        }
      }
    }
  } catch (_) {}

  // 2. Same-origin <link rel="alternate" type="text/markdown" href="...">
  if (alternateMd) {
    try {
      const pageOrigin = new URL(pageUrl).origin;
      const altOrigin = new URL(alternateMd).origin;
      if (pageOrigin === altOrigin) {
        const res = await fetchWithTimeout(alternateMd, 'text/markdown, text/x-markdown;q=0.9');
        if (res && res.ok) {
          const ct = (res.headers && typeof res.headers.get === 'function' ? (res.headers.get('content-type') || '') : '').toLowerCase();
          if (!ct.includes('text/html')) {
            const text = await res.text();
            if (text && text.trim().length > 0) {
              return {
                ok: true,
                source: 'alternate_link',
                url: pageUrl,
                title: pageTitle,
                alternate_markdown_url: alternateMd,
                markdown: text
              };
            }
          }
        }
      }
    } catch (_) {}
  }

  return { ok: false };
})()"#;

            if let Ok(val) = self.eval_js(negotiate_js).await {
                if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    let url = val
                        .get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let title = val
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let source = match val.get("source").and_then(|v| v.as_str()) {
                        Some("alternate_link") => "alternate_link".to_string(),
                        _ => "content_negotiation".to_string(),
                    };
                    let alternate_markdown_url = val
                        .get("alternate_markdown_url")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                    let raw_md = val
                        .get("markdown")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");

                    let (markdown, truncated) = truncate_markdown_utf8(raw_md, budget);
                    let byte_len = markdown.len();

                    return Ok(MarkdownDumpResult {
                        url,
                        title,
                        strip_mode: mode.to_string(),
                        source,
                        truncated,
                        byte_len,
                        alternate_markdown_url,
                        markdown,
                    });
                }
            }
        }

        let mode_j = serde_json::to_string(mode)?;
        let sel_j = serde_json::to_string(&sel)?;
        let frames_js = if include_frames { "true" } else { "false" };

        let js = format!(
            r#"(() => {{
  const reqMode = {mode_j};
  const sel = {sel_j};
  const includeFrames = {frames_js};

  const pageUrl = (typeof location !== 'undefined' && location.href) ? location.href : '';
  const pageTitle = (typeof document !== 'undefined' && document.title) ? document.title : '';

  const absUrl = (href, base) => {{
    if (!href) return '';
    const trimmed = String(href).trim();
    if (!trimmed || /^javascript:/i.test(trimmed)) return '';
    try {{ return new URL(trimmed, base || pageUrl || undefined).href; }} catch (_) {{ return trimmed; }}
  }};

  let alternateMd = null;
  try {{
    const links = Array.from(document.querySelectorAll('link[rel]'));
    for (const ln of links) {{
      const rel = (ln.getAttribute('rel') || '').toLowerCase().split(/\s+/);
      const typ = (ln.getAttribute('type') || '').toLowerCase();
      if (rel.includes('alternate') && (typ.includes('text/markdown') || typ.includes('text/x-markdown'))) {{
        const href = absUrl(ln.getAttribute('href'), document.baseURI || pageUrl);
        if (href) {{ alternateMd = href; break; }}
      }}
    }}
  }} catch (_) {{}}

  let rootEl = null;
  if (sel) {{
    const esc = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
    try {{ rootEl = document.querySelector('[data-avk-ref="' + esc(sel) + '"]'); }} catch (_) {{}}
    if (!rootEl) {{
      try {{ rootEl = document.querySelector(sel); }} catch (_) {{}}
    }}
  }}
  if (!rootEl) {{
    rootEl = document.body || document.documentElement;
  }}
  if (!rootEl) {{
    return {{
      url: pageUrl,
      title: pageTitle,
      strip_mode: reqMode,
      alternate_markdown_url: alternateMd,
      markdown: ''
    }};
  }}

  const ALWAYS_SKIP = new Set(['script', 'style', 'noscript', 'template', 'head', 'meta', 'link', 'title', 'iframe']);
  const SHELL_TAGS = new Set(['nav', 'aside', 'dialog', 'footer', 'header']);
  const SHELL_ROLES = new Set(['navigation', 'banner', 'complementary', 'contentinfo', 'dialog', 'alertdialog']);
  const CLUTTER_RE = /(?:^|[\s_-])(cookie|consent|gdpr|onetrust|cmp-banner|newsletter|subscribe-banner|promo-banner|social-share|share-bar|breadcrumb|skip-link|ad-slot|advert|popup|toast)(?:$|[\s_-])/i;
  const PROTECT_RE = /(?:^|[\s_-])(main|article|content|post|entry|readme|markdown|prose)(?:$|[\s_-])/i;

  const isHidden = (el, win) => {{
    if (!el || el === rootEl) return false;
    if (el.hidden) return true;
    if (el.getAttribute && el.getAttribute('aria-hidden') === 'true') return true;
    try {{
      const st = (win || window).getComputedStyle(el);
      if (st && (st.display === 'none' || st.visibility === 'hidden')) return true;
    }} catch (_) {{}}
    return false;
  }};

  const shouldPrune = (el, tag, mode) => {{
    if (el === rootEl || mode === 'none') return false;
    if (SHELL_TAGS.has(tag)) return true;
    const role = (el.getAttribute && (el.getAttribute('role') || '').toLowerCase()) || '';
    if (SHELL_ROLES.has(role)) return true;
    if (mode === 'clutter') {{
      if (tag === 'main' || tag === 'article' || tag === 'body') return false;
      const ident = ((el.id || '') + ' ' + (typeof el.className === 'string' ? el.className : '')).trim();
      if (ident && CLUTTER_RE.test(ident) && !PROTECT_RE.test(ident)) {{
        return true;
      }}
    }}
    return false;
  }};

  const collapseInline = (s) => s.replace(/[ \t\r\n]+/g, ' ');

  const renderTable = (tableEl, base, win, mode, depth) => {{
    const rows = Array.from(tableEl.querySelectorAll('tr')).filter((tr) => tr.closest('table') === tableEl);
    if (!rows.length) return '';
    const grid = [];
    for (const tr of rows) {{
      if (isHidden(tr, win)) continue;
      const cells = Array.from(tr.children).filter((c) => c.tagName === 'TH' || c.tagName === 'TD');
      if (!cells.length) continue;
      grid.push(cells.map((c) => renderChildren(c, base, win, mode, depth + 1, true).replace(/\s+/g, ' ').trim().replace(/\|/g, '\\|')));
    }}
    if (!grid.length) return '';
    const colCount = Math.max(...grid.map((r) => r.length));
    const padRow = (r) => {{
      const copy = r.slice();
      while (copy.length < colCount) copy.push('');
      return '| ' + copy.join(' | ') + ' |';
    }};
    const lines = [padRow(grid[0]), '| ' + Array(colCount).fill('---').join(' | ') + ' |'];
    for (let i = 1; i < grid.length; i++) {{
      lines.push(padRow(grid[i]));
    }}
    return '\n\n' + lines.join('\n') + '\n\n';
  }};

  const getChildList = (el) => {{
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'slot' && typeof el.assignedNodes === 'function') {{
      const assigned = el.assignedNodes({{ flatten: true }});
      if (assigned && assigned.length > 0) return assigned;
    }}
    if (el.shadowRoot && el.shadowRoot.childNodes && el.shadowRoot.childNodes.length > 0) {{
      return Array.from(el.shadowRoot.childNodes);
    }}
    return Array.from(el.childNodes || []);
  }};

  const renderChildren = (el, base, win, mode, depth, inlineCtx) => {{
    const children = getChildList(el);
    let out = '';
    for (const ch of children) {{
      out += renderNode(ch, base, win, mode, depth, inlineCtx);
    }}
    return out;
  }};

  const renderNode = (node, base, win, mode, depth, inlineCtx) => {{
    if (!node || depth > 48) return '';
    if (node.nodeType === 3) {{
      const raw = node.nodeValue || '';
      return inlineCtx ? collapseInline(raw) : collapseInline(raw);
    }}
    if (node.nodeType !== 1) return '';

    const el = node;
    const tag = (el.tagName || '').toLowerCase();

    if (tag === 'iframe') {{
      if (!includeFrames) return '';
      try {{
        const fdoc = el.contentDocument;
        if (fdoc && fdoc.body) {{
          const fbase = fdoc.baseURI || (fdoc.location && fdoc.location.href) || base;
          const fmd = renderNode(fdoc.body, fbase, fdoc.defaultView || win, mode, depth + 1, false).trim();
          return fmd ? '\n\n' + fmd + '\n\n' : '';
        }}
      }} catch (_) {{}}
      return '';
    }}

    if (ALWAYS_SKIP.has(tag)) return '';
    if (isHidden(el, win)) return '';
    if (shouldPrune(el, tag, mode)) return '';

    if (tag === 'br') return '\n';
    if (tag === 'hr') return '\n\n---\n\n';

    if (tag === 'img') {{
      const src = absUrl(el.getAttribute('src') || el.getAttribute('data-src'), base);
      const alt = (el.getAttribute('alt') || '').replace(/\s+/g, ' ').trim();
      const w = parseInt(el.getAttribute('width') || '0', 10);
      const h = parseInt(el.getAttribute('height') || '0', 10);
      if (!src || (!alt && w === 1 && h === 1)) return '';
      return '![' + alt.replace(/\]/g, '\\]') + '](' + src + ')';
    }}

    if (tag === 'pre') {{
      const codeEl = el.querySelector('code');
      const cls = ((codeEl && codeEl.className) || el.className || '').toString();
      const langMatch = cls.match(/(?:language|lang)-([a-zA-Z0-9_+#.-]+)/);
      const lang = langMatch ? langMatch[1] : '';
      const rawCode = (codeEl ? codeEl.textContent : el.textContent) || '';
      const cleanCode = rawCode.replace(/^\n+|\n+$/g, '');
      return '\n\n```' + lang + '\n' + cleanCode + '\n```\n\n';
    }}

    if (tag === 'code') {{
      const txt = (el.textContent || '').replace(/\s+/g, ' ').trim();
      return txt ? '`' + txt.replace(/`/g, '\\`') + '`' : '';
    }}

    if (/^h[1-6]$/.test(tag)) {{
      const level = parseInt(tag[1], 10);
      const inner = renderChildren(el, base, win, mode, depth + 1, true).trim();
      return inner ? '\n\n' + '#'.repeat(level) + ' ' + inner + '\n\n' : '';
    }}

    if (tag === 'a') {{
      const href = absUrl(el.getAttribute('href'), base);
      const inner = renderChildren(el, base, win, mode, depth + 1, true).trim();
      if (!inner) return '';
      if (!href) return inner;
      return '[' + inner.replace(/\]/g, '\\]') + '](' + href + ')';
    }}

    if (tag === 'strong' || tag === 'b') {{
      const inner = renderChildren(el, base, win, mode, depth + 1, true).trim();
      return inner ? '**' + inner + '**' : '';
    }}

    if (tag === 'em' || tag === 'i') {{
      const inner = renderChildren(el, base, win, mode, depth + 1, true).trim();
      return inner ? '*' + inner + '*' : '';
    }}

    if (tag === 'blockquote') {{
      const inner = renderChildren(el, base, win, mode, depth + 1, false).trim();
      if (!inner) return '';
      return '\n\n' + inner.split('\n').map((l) => '> ' + l).join('\n') + '\n\n';
    }}

    if (tag === 'ul' || tag === 'ol') {{
      const isOl = tag === 'ol';
      let start = isOl ? parseInt(el.getAttribute('start') || '1', 10) : 1;
      if (Number.isNaN(start)) start = 1;
      const items = Array.from(el.children).filter((c) => (c.tagName || '').toLowerCase() === 'li');
      const lines = [];
      let idx = 0;
      for (const li of items) {{
        if (isHidden(li, win)) continue;
        const inner = renderChildren(li, base, win, mode, depth + 1, false).trim();
        if (!inner) continue;
        const prefix = isOl ? (start + idx) + '. ' : '- ';
        const indented = inner.split('\n').map((l, i) => (i === 0 ? prefix + l : '  ' + l)).join('\n');
        lines.push(indented);
        idx++;
      }}
      return lines.length ? '\n\n' + lines.join('\n') + '\n\n' : '';
    }}

    if (tag === 'table') {{
      return renderTable(el, base, win, mode, depth);
    }}

    if (tag === 'p' || tag === 'section' || tag === 'article' || tag === 'div' || tag === 'main' || tag === 'figure' || tag === 'figcaption') {{
      const inner = renderChildren(el, base, win, mode, depth + 1, false);
      const trimmed = inner.trim();
      if (!trimmed) return '';
      return inlineCtx ? trimmed + ' ' : '\n\n' + trimmed + '\n\n';
    }}

    return renderChildren(el, base, win, mode, depth + 1, inlineCtx);
  }};

  const cleanMarkdown = (raw) => raw
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n[ \t]+/g, '\n')
    .replace(/\n{{3,}}/g, '\n\n')
    .trim();

  const base = document.baseURI || pageUrl;
  let effectiveMode = reqMode;
  let md = cleanMarkdown(renderNode(rootEl, base, window, reqMode, 0, false));

  // Graceful fallback: if clutter/shell stripping left < 200 chars, re-walk in 'none' mode.
  if (reqMode !== 'none' && md.length < 200) {{
    const fullMd = cleanMarkdown(renderNode(rootEl, base, window, 'none', 0, false));
    if (fullMd.length > md.length) {{
      md = fullMd;
      effectiveMode = reqMode + '+fallback';
    }}
  }}

  return {{
    url: pageUrl,
    title: pageTitle,
    strip_mode: effectiveMode,
    alternate_markdown_url: alternateMd,
    markdown: md
  }};
}})()"#
        );

        let val = self.eval_js(&js).await?;
        let url = val
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = val
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let effective_mode = val
            .get("strip_mode")
            .and_then(|v| v.as_str())
            .unwrap_or(mode)
            .to_string();
        let alternate_markdown_url = val
            .get("alternate_markdown_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let raw_md = val
            .get("markdown")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let (markdown, truncated) = truncate_markdown_utf8(raw_md, budget);
        let byte_len = markdown.len();

        Ok(MarkdownDumpResult {
            url,
            title,
            strip_mode: effective_mode,
            source: "dom".to_string(),
            truncated,
            byte_len,
            alternate_markdown_url,
            markdown,
        })
    }

    /// Single-pass extractor for JSON-LD, HTML5 Microdata, OpenGraph (`og:*`),
    /// Twitter Cards (`twitter:*`), `<meta name=...>`, `<link rel=...>`, and `<link rel="alternate">`.
    pub async fn extract_structured_data(&self) -> Result<StructuredDataReport> {
        let js = r#"(() => {
  const pageUrl = (typeof location !== 'undefined' && location.href) ? location.href : '';
  const pageTitle = (typeof document !== 'undefined' && document.title) ? document.title : '';
  const lang = (document.documentElement && document.documentElement.getAttribute('lang')) || null;

  const absUrl = (href) => {
    if (!href) return '';
    try { return new URL(href, document.baseURI || pageUrl || undefined).href; } catch (_) { return href; }
  };

  const putMulti = (map, key, val) => {
    if (!key) return;
    if (Object.prototype.hasOwnProperty.call(map, key)) {
      if (Array.isArray(map[key])) {
        map[key].push(val);
      } else {
        map[key] = [map[key], val];
      }
    } else {
      map[key] = val;
    }
  };

  // 1. JSON-LD
  const jsonLd = [];
  for (const script of Array.from(document.querySelectorAll('script[type]'))) {
    const t = (script.getAttribute('type') || '').toLowerCase();
    if (!t.includes('ld+json')) continue;
    const raw = (script.textContent || '').trim();
    if (!raw) continue;
    try {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) {
        for (const item of parsed) jsonLd.push(item);
      } else {
        jsonLd.push(parsed);
      }
    } catch (_) {}
  }

  // 2. HTML5 Microdata ([itemscope] + [itemprop] recursive tree)
  const visitedScopes = new WeakSet();
  const extractPropValue = (el) => {
    if (el.hasAttribute('itemscope')) {
      return extractScope(el);
    }
    const tag = (el.tagName || '').toLowerCase();
    if (el.hasAttribute('content')) return el.getAttribute('content') || '';
    if (tag === 'a' || tag === 'area' || tag === 'link') return absUrl(el.getAttribute('href') || '');
    if (tag === 'img' || tag === 'audio' || tag === 'video' || tag === 'source' || tag === 'embed' || tag === 'iframe') {
      return absUrl(el.getAttribute('src') || '');
    }
    if (tag === 'time' && el.hasAttribute('datetime')) return el.getAttribute('datetime') || '';
    if ((tag === 'data' || tag === 'meter') && el.hasAttribute('value')) return el.getAttribute('value') || '';
    return (el.textContent || '').replace(/\s+/g, ' ').trim();
  };

  const extractScope = (scopeEl) => {
    if (!scopeEl || visitedScopes.has(scopeEl)) return {};
    visitedScopes.add(scopeEl);
    const typeAttr = (scopeEl.getAttribute('itemtype') || '').trim();
    const types = typeAttr ? typeAttr.split(/\s+/).filter(Boolean) : [];
    const itemId = scopeEl.getAttribute('itemid') || null;
    const properties = {};

    const walkProps = (root) => {
      for (const child of Array.from(root.children || [])) {
        const propAttr = (child.getAttribute('itemprop') || '').trim();
        if (propAttr) {
          const val = extractPropValue(child);
          for (const pname of propAttr.split(/\s+/).filter(Boolean)) {
            putMulti(properties, pname, val);
          }
        }
        if (!child.hasAttribute('itemscope')) {
          walkProps(child);
        }
      }
    };
    walkProps(scopeEl);

    const out = { properties };
    if (types.length === 1) out.type = types[0];
    else if (types.length > 1) out.type = types;
    if (itemId) out.id = itemId;
    return out;
  };

  const microdata = [];
  for (const el of Array.from(document.querySelectorAll('[itemscope]'))) {
    if (el.hasAttribute('itemprop')) continue;
    microdata.push(extractScope(el));
  }

  // 3. OpenGraph, Twitter Card, and generic <meta>
  const openGraph = {};
  const twitterCard = {};
  const meta = {};
  for (const m of Array.from(document.querySelectorAll('meta'))) {
    const content = m.getAttribute('content');
    if (content === null) continue;
    const prop = (m.getAttribute('property') || '').trim();
    const name = (m.getAttribute('name') || '').trim();
    const key = prop || name;
    if (!key) continue;
    const low = key.toLowerCase();
    if (low.startsWith('og:')) {
      putMulti(openGraph, key, content);
    } else if (low.startsWith('twitter:')) {
      putMulti(twitterCard, key, content);
    } else if (name) {
      putMulti(meta, name, content);
    }
  }

  // 4. <link rel=...> and <link rel="alternate">
  const links = {};
  const alternates = [];
  for (const ln of Array.from(document.querySelectorAll('link[rel]'))) {
    const relRaw = (ln.getAttribute('rel') || '').trim();
    const hrefRaw = ln.getAttribute('href') || '';
    const href = absUrl(hrefRaw);
    if (!relRaw || !href) continue;
    const relTokens = relRaw.toLowerCase().split(/\s+/).filter(Boolean);
    for (const rel of relTokens) {
      putMulti(links, rel, href);
      if (rel === 'alternate') {
        const alt = { href };
        const hl = ln.getAttribute('hreflang');
        const tp = ln.getAttribute('type');
        const ti = ln.getAttribute('title');
        const md = ln.getAttribute('media');
        if (hl) alt.hreflang = hl;
        if (tp) alt.type = tp;
        if (ti) alt.title = ti;
        if (md) alt.media = md;
        alternates.push(alt);
      }
    }
  }

  return {
    url: pageUrl,
    title: pageTitle,
    lang,
    json_ld: jsonLd,
    microdata,
    open_graph: openGraph,
    twitter_card: twitterCard,
    meta,
    links,
    alternates
  };
})()"#;

        let val = self.eval_js(js).await?;
        Ok(serde_json::from_value(val)?)
    }

    /// Advanced smart wait engine supporting lifecycle/network idle states (`domcontentloaded`,
    /// `load`, `networkidle`, `networkalmostidle`, `settled`) combined with optional `selector`,
    /// `text`, `url_contains`, and custom `wait_script` conditions.
    ///
    /// Timeout is clamped to `100..=60_000` ms.
    pub async fn wait_for_advanced(
        &self,
        wait_until: Option<&str>,
        selector: Option<&str>,
        text: Option<&str>,
        url_contains: Option<&str>,
        wait_script: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value> {
        let mode = match wait_until.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(m) => {
                let low = m.to_ascii_lowercase();
                match low.as_str() {
                    "domcontentloaded"
                    | "load"
                    | "networkidle"
                    | "networkalmostidle"
                    | "settled" => Some(low),
                    _ => {
                        return Err(AvkError::InvalidArg(format!(
                            "unsupported wait_until '{m}': expected domcontentloaded|load|networkidle|networkalmostidle|settled"
                        )));
                    }
                }
            }
            None => None,
        };

        let sel = selector.filter(|s| !s.trim().is_empty());
        let txt = text.filter(|s| !s.is_empty());
        let url_sub = url_contains.filter(|s| !s.trim().is_empty());
        let script = wait_script.filter(|s| !s.trim().is_empty());

        if mode.is_none()
            && sel.is_none()
            && txt.is_none()
            && url_sub.is_none()
            && script.is_none()
        {
            return Err(AvkError::InvalidArg(
                "wait_for_advanced requires at least one of wait_until, selector, text, url_contains, or wait_script".into(),
            ));
        }

        let max_wait_ms = timeout_ms.clamp(100, 60_000);
        let mode_j = serde_json::to_string(&mode)?;
        let sel_j = serde_json::to_string(&sel)?;
        let txt_j = serde_json::to_string(&txt)?;
        let url_j = serde_json::to_string(&url_sub)?;
        let script_j = serde_json::to_string(&script)?;

        let check_js = format!(
            r#"(async () => {{
  const mode = {mode_j};
  const sel = {sel_j};
  const txt = {txt_j};
  const urlSub = {url_j};
  const customScript = {script_j};

  const href = (typeof location !== 'undefined' && location.href) ? location.href : '';
  const title = (typeof document !== 'undefined' && document.title) ? document.title : '';
  const rs = (typeof document !== 'undefined' && document.readyState) ? document.readyState : 'complete';

  // Install lightweight, idempotent Fetch/XHR/PerformanceObserver/short-timer tracker once.
  if (mode === 'networkidle' || mode === 'networkalmostidle' || mode === 'settled') {{
    if (!window.__avkWaitTracker) {{
      const tracker = {{
        pendingRequests: 0,
        pendingShortTimers: 0,
        lastActivityTs: Date.now()
      }};
      try {{
        if (typeof performance !== 'undefined' && typeof performance.getEntriesByType === 'function') {{
          const entries = performance.getEntriesByType('resource') || [];
          const origin = typeof performance.timeOrigin === 'number' ? performance.timeOrigin : 0;
          let latestEnd = 0;
          for (const e of entries) {{
            if (typeof e.responseEnd === 'number' && e.responseEnd > latestEnd) {{
              latestEnd = e.responseEnd;
            }}
          }}
          if (origin > 0 && latestEnd > 0) {{
            tracker.lastActivityTs = Math.min(Date.now(), origin + latestEnd);
          }} else if (rs === 'complete') {{
            tracker.lastActivityTs = Date.now() - 450;
          }}
        }}
      }} catch (_) {{}}

      try {{
        if (typeof PerformanceObserver === 'function') {{
          const po = new PerformanceObserver((list) => {{
            if (list.getEntries().length > 0) {{
              tracker.lastActivityTs = Date.now();
            }}
          }});
          po.observe({{ entryTypes: ['resource'] }});
        }}
      }} catch (_) {{}}

      try {{
        if (typeof window.fetch === 'function') {{
          const origFetch = window.fetch.bind(window);
          window.fetch = function(...args) {{
            tracker.pendingRequests++;
            tracker.lastActivityTs = Date.now();
            return origFetch(...args).finally(() => {{
              tracker.pendingRequests = Math.max(0, tracker.pendingRequests - 1);
              tracker.lastActivityTs = Date.now();
            }});
          }};
        }}
      }} catch (_) {{}}

      try {{
        if (typeof XMLHttpRequest !== 'undefined' && XMLHttpRequest.prototype && XMLHttpRequest.prototype.send) {{
          const origSend = XMLHttpRequest.prototype.send;
          XMLHttpRequest.prototype.send = function(...args) {{
            tracker.pendingRequests++;
            tracker.lastActivityTs = Date.now();
            const done = () => {{
              tracker.pendingRequests = Math.max(0, tracker.pendingRequests - 1);
              tracker.lastActivityTs = Date.now();
            }};
            this.addEventListener('loadend', done, {{ once: true }});
            return origSend.apply(this, args);
          }};
        }}
      }} catch (_) {{}}

      try {{
        // Track only short one-shot setTimeout (<= 2000ms); ignore persistent setInterval & WebSockets.
        const origSetTimeout = window.setTimeout;
        const origClearTimeout = window.clearTimeout;
        const trackedTimers = new Set();
        window.setTimeout = function(fn, delay, ...rest) {{
          const ms = Number(delay) || 0;
          if (ms <= 2000 && typeof fn === 'function') {{
            let tid = 0;
            const wrapped = (...cbArgs) => {{
              if (trackedTimers.delete(tid)) {{
                tracker.pendingShortTimers = Math.max(0, tracker.pendingShortTimers - 1);
                tracker.lastActivityTs = Date.now();
              }}
              return fn(...cbArgs);
            }};
            tid = origSetTimeout.call(window, wrapped, delay, ...rest);
            trackedTimers.add(tid);
            tracker.pendingShortTimers++;
            tracker.lastActivityTs = Date.now();
            return tid;
          }}
          return origSetTimeout.call(window, fn, delay, ...rest);
        }};
        window.clearTimeout = function(tid) {{
          if (trackedTimers.delete(tid)) {{
            tracker.pendingShortTimers = Math.max(0, tracker.pendingShortTimers - 1);
          }}
          return origClearTimeout.call(window, tid);
        }};
      }} catch (_) {{}}

      window.__avkWaitTracker = tracker;
    }}
  }}

  // 1. Check wait_until lifecycle / network / settled state
  if (mode) {{
    if (mode === 'domcontentloaded') {{
      if (rs !== 'interactive' && rs !== 'complete') {{
        return {{ matched: false, reason: 'readyState:' + rs, url: href, title }};
      }}
    }} else if (mode === 'load') {{
      if (rs !== 'complete') {{
        return {{ matched: false, reason: 'readyState:' + rs, url: href, title }};
      }}
    }} else if (mode === 'networkidle' || mode === 'networkalmostidle' || mode === 'settled') {{
      if (rs !== 'complete') {{
        return {{ matched: false, reason: 'readyState:' + rs, url: href, title }};
      }}
      const tr = window.__avkWaitTracker || {{ pendingRequests: 0, pendingShortTimers: 0, lastActivityTs: 0 }};
      const maxPending = mode === 'networkalmostidle' ? 2 : 0;
      const idleMs = Date.now() - (tr.lastActivityTs || 0);
      if (tr.pendingRequests > maxPending) {{
        return {{ matched: false, reason: 'pending_requests:' + tr.pendingRequests, url: href, title }};
      }}
      if (mode === 'settled' && tr.pendingShortTimers > 0) {{
        return {{ matched: false, reason: 'pending_timers:' + tr.pendingShortTimers, url: href, title }};
      }}
      if (idleMs < 400) {{
        return {{ matched: false, reason: 'idle_window:' + idleMs, url: href, title }};
      }}
    }}
  }}

  // 2. Check selector
  if (sel) {{
    const esc = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
    let found = null;
    try {{ found = document.querySelector('[data-avk-ref="' + esc(sel) + '"]'); }} catch (_) {{}}
    if (!found) {{
      try {{ found = document.querySelector(sel); }} catch (_) {{ found = null; }}
    }}
    if (!found) return {{ matched: false, reason: 'selector', url: href, title }};
  }}

  // 3. Check text
  if (txt) {{
    const bodyText = (document.body && (document.body.innerText || document.body.textContent)) || '';
    if (!bodyText.includes(txt)) return {{ matched: false, reason: 'text', url: href, title }};
  }}

  // 4. Check url_contains
  if (urlSub && !href.includes(urlSub)) {{
    return {{ matched: false, reason: 'url_contains', url: href, title }};
  }}

  // 5. Check custom wait_script
  if (customScript) {{
    let ok = false;
    try {{
      let fn = null;
      try {{
        fn = new Function('return (async () => {{ return (' + customScript + '); }})()');
      }} catch (_) {{
        fn = new Function('return (async () => {{ ' + customScript + ' }})()');
      }}
      ok = Boolean(await fn());
    }} catch (_) {{
      ok = false;
    }}
    if (!ok) return {{ matched: false, reason: 'wait_script', url: href, title }};
  }}

  return {{ matched: true, reason: 'ok', url: href, title }};
}})()"#
        );

        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_millis(max_wait_ms);
        let mut last_reason = String::from("pending");

        loop {
            if let Ok(val) = self.eval_js(&check_js).await {
                if val
                    .get("matched")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    return Ok(json!({
                        "matched": true,
                        "wait_until": mode,
                        "elapsed_ms": started.elapsed().as_millis() as u64,
                        "url": val.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                        "title": val.get("title").and_then(|v| v.as_str()).unwrap_or("")
                    }));
                }
                if let Some(r) = val.get("reason").and_then(|v| v.as_str()) {
                    last_reason = r.to_string();
                }
            }

            if tokio::time::Instant::now() >= deadline {
                return Err(AvkError::Runtime(format!(
                    "wait_for_advanced timed out after {max_wait_ms}ms (last_reason={last_reason}, wait_until={mode:?}, selector={sel:?}, text={txt:?}, url_contains={url_sub:?})"
                )));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    /// Discover tools registered on the active page via WebMCP (`navigator.modelContext`).
    ///
    /// Honestly returns `{ "supported": false, "tools": [] }` when the page has no WebMCP context.
    pub async fn list_webmcp_tools(&self) -> Result<Value> {
        let js = r#"(async () => {
  const url = (typeof location !== 'undefined' && location.href) ? location.href : '';
  const mc = (typeof navigator !== 'undefined') ? (navigator.modelContext || navigator.modelContextTesting || null) : null;
  if (!mc) {
    return { supported: false, url, tools: [] };
  }
  try {
    let rawTools = [];
    if (typeof mc.listTools === 'function') {
      const res = await mc.listTools();
      rawTools = Array.isArray(res) ? res : (res && Array.isArray(res.tools) ? res.tools : []);
    } else if (typeof mc.getTools === 'function') {
      const res = await mc.getTools();
      rawTools = Array.isArray(res) ? res : (res && Array.isArray(res.tools) ? res.tools : []);
    } else if (Array.isArray(mc.tools)) {
      rawTools = mc.tools;
    } else if (mc.tools && typeof mc.tools.values === 'function') {
      rawTools = Array.from(mc.tools.values());
    }
    const tools = rawTools
      .filter((t) => t && typeof t.name === 'string')
      .map((t) => ({
        name: t.name,
        description: typeof t.description === 'string' ? t.description : '',
        inputSchema: t.inputSchema || t.input_schema || null,
        annotations: t.annotations || null
      }));
    return { supported: true, url, tools };
  } catch (err) {
    return { supported: true, url, tools: [], error: String(err && err.message ? err.message : err) };
  }
})()"#;

        let val = self.eval_js(js).await?;
        if val.is_object() {
            Ok(val)
        } else {
            Ok(json!({ "supported": false, "tools": [] }))
        }
    }

    /// Invoke a tool registered on the active page via WebMCP (`navigator.modelContext`).
    ///
    /// Returns `{ "supported": false, "ok": false, ... }` when `navigator.modelContext` is unavailable.
    pub async fn call_webmcp_tool(&self, tool_name: &str, arguments: Value) -> Result<Value> {
        let trimmed = tool_name.trim();
        if trimmed.is_empty() {
            return Err(AvkError::InvalidArg("tool_name must not be empty".into()));
        }
        let name_j = serde_json::to_string(trimmed)?;
        let args_j = serde_json::to_string(&arguments)?;

        let js = format!(
            r#"(async () => {{
  const toolName = {name_j};
  const toolArgs = {args_j};
  const mc = (typeof navigator !== 'undefined') ? (navigator.modelContext || navigator.modelContextTesting || null) : null;
  if (!mc) {{
    return {{ supported: false, ok: false, tool: toolName, error: 'navigator.modelContext is not available on this page' }};
  }}
  try {{
    if (typeof mc.executeTool === 'function') {{
      const result = await mc.executeTool(toolName, toolArgs);
      return {{ supported: true, ok: true, tool: toolName, result }};
    }}
    if (typeof mc.callTool === 'function') {{
      const result = await mc.callTool(toolName, toolArgs);
      return {{ supported: true, ok: true, tool: toolName, result }};
    }}
    let list = [];
    if (typeof mc.listTools === 'function') {{
      const r = await mc.listTools();
      list = Array.isArray(r) ? r : (r && Array.isArray(r.tools) ? r.tools : []);
    }} else if (Array.isArray(mc.tools)) {{
      list = mc.tools;
    }} else if (mc.tools && typeof mc.tools.values === 'function') {{
      list = Array.from(mc.tools.values());
    }}
    const found = list.find((t) => t && t.name === toolName);
    if (!found || typeof found.execute !== 'function') {{
      return {{ supported: true, ok: false, tool: toolName, error: 'WebMCP tool not found: ' + toolName }};
    }}
    const result = await found.execute(toolArgs);
    return {{ supported: true, ok: true, tool: toolName, result }};
  }} catch (err) {{
    return {{ supported: true, ok: false, tool: toolName, error: String(err && err.message ? err.message : err) }};
  }}
}})()"#
        );

        self.eval_js(&js).await
    }

    /// Handle an active JavaScript `alert`/`confirm`/`prompt`/`beforeunload` dialog via CDP
    /// `Page.handleJavaScriptDialog`, and optionally arm a non-blocking JS override for upcoming
    /// dialogs across current and future documents.
    pub async fn handle_js_dialog(
        &self,
        accept: bool,
        prompt_text: Option<&str>,
        arm_upcoming: bool,
    ) -> Result<Value> {
        let _ = self.send("Page.enable", json!({})).await;
        let mut params = json!({ "accept": accept });
        if let Some(pt) = prompt_text {
            params["promptText"] = json!(pt);
        }

        let active_res = self.send("Page.handleJavaScriptDialog", params).await;
        let handled_active = active_res.is_ok();

        if !arm_upcoming {
            active_res?;
            return Ok(json!({
                "ok": true,
                "handled_active": true,
                "armed_upcoming": false,
                "accept": accept,
                "prompt_text": prompt_text
            }));
        }

        let accept_js = if accept { "true" } else { "false" };
        let prompt_j = serde_json::to_string(&prompt_text)?;
        let override_js = format!(
            r#"(() => {{
  const accept = {accept_js};
  const promptText = {prompt_j};
  window.__avkLastDialogs = window.__avkLastDialogs || [];
  window.alert = function(msg) {{
    window.__avkLastDialogs.push({{ type: 'alert', message: String(msg ?? ''), handled: true }});
  }};
  window.confirm = function(msg) {{
    window.__avkLastDialogs.push({{ type: 'confirm', message: String(msg ?? ''), accept }});
    return accept;
  }};
  window.prompt = function(msg, defVal) {{
    const answer = accept ? (promptText !== null ? promptText : String(defVal ?? '')) : null;
    window.__avkLastDialogs.push({{ type: 'prompt', message: String(msg ?? ''), accept, answer }});
    return answer;
  }};
}})();"#
        );

        let _ = self
            .send(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": override_js }),
            )
            .await;
        let _ = self.eval_js(&override_js).await;

        Ok(json!({
            "ok": true,
            "handled_active": handled_active,
            "armed_upcoming": true,
            "accept": accept,
            "prompt_text": prompt_text
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn markdown_utf8_truncation_respects_char_boundaries_and_suffix() {
        let short = "# Hello\n\nShort text.";
        let (out, trunc) = truncate_markdown_utf8(short, 1024);
        assert!(!trunc);
        assert_eq!(out, short);

        // Multi-byte CJK string: each char is 3 bytes.
        let cjk = "观世音浏览器页面提取测试内容".repeat(20);
        for limit in [24usize, 25, 26, 27, 40, 64, 100] {
            let (out, trunc) = truncate_markdown_utf8(&cjk, limit);
            assert!(trunc, "expected truncation for limit={limit}");
            assert!(
                out.len() <= limit,
                "truncated length {} exceeded limit {}",
                out.len(),
                limit
            );
            assert!(
                out.ends_with(MARKDOWN_TRUNCATED_SUFFIX),
                "expected truncation suffix in {out:?}"
            );
        }

        // Exact boundary where limit <= suffix length still never panics on UTF-8 boundary.
        let (tiny, trunc_tiny) = truncate_markdown_utf8("中文测试", 5);
        assert!(trunc_tiny);
        assert!(tiny.len() <= 5);
        assert_eq!(tiny, "中");
    }

    #[tokio::test]
    async fn extract_markdown_structured_wait_webmcp_dialog_over_mock_ws() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let wait_calls = Arc::new(AtomicU32::new(0));
        let wait_calls_srv = wait_calls.clone();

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
                    "Page.handleJavaScriptDialog" => json!({ "id": id, "result": {} }),
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or("");
                        let value = if expr.contains("alternate_markdown_url") {
                            json!({
                                "url": "https://docs.example.test/guide",
                                "title": "Guide",
                                "strip_mode": "clutter",
                                "alternate_markdown_url": "https://docs.example.test/guide.md",
                                "markdown": "# Guide\n\n".to_string() + &"观世音内容段落。".repeat(80)
                            })
                        } else if expr.contains("json_ld: jsonLd") {
                            json!({
                                "url": "https://docs.example.test/guide",
                                "title": "Guide",
                                "lang": "zh-CN",
                                "json_ld": [{ "@type": "Article", "headline": "Guide" }],
                                "microdata": [{ "type": "https://schema.org/Person", "properties": { "name": "Henglie" } }],
                                "open_graph": { "og:title": "Guide", "og:image": ["https://a.test/1.png", "https://a.test/2.png"] },
                                "twitter_card": { "twitter:card": "summary_large_image" },
                                "meta": { "description": "Avalokite docs" },
                                "links": { "canonical": "https://docs.example.test/guide" },
                                "alternates": [{ "href": "https://docs.example.test/en/guide", "hreflang": "en" }]
                            })
                        } else if expr.contains("__avkWaitTracker") {
                            let n = wait_calls_srv.fetch_add(1, Ordering::SeqCst);
                            if n == 0 {
                                json!({ "matched": false, "reason": "idle_window:120", "url": "https://docs.example.test/guide", "title": "Guide" })
                            } else {
                                json!({ "matched": true, "reason": "ok", "url": "https://docs.example.test/guide", "title": "Guide" })
                            }
                        } else if expr.contains("navigator.modelContext") && expr.contains("listTools") && !expr.contains("toolArgs") {
                            json!({ "supported": false, "url": "https://docs.example.test/guide", "tools": [] })
                        } else if expr.contains("toolArgs") {
                            json!({ "supported": true, "ok": true, "tool": "search_docs", "result": { "hits": 3 } })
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

        // 1. dump_markdown with UTF-8 truncation at 512 bytes
        let md = sess
            .dump_markdown("clutter", None, 512, true)
            .await
            .unwrap();
        assert_eq!(md.title, "Guide");
        assert_eq!(
            md.alternate_markdown_url.as_deref(),
            Some("https://docs.example.test/guide.md")
        );
        assert!(md.truncated);
        assert!(md.byte_len <= 512);
        assert!(md.markdown.ends_with(MARKDOWN_TRUNCATED_SUFFIX));

        // 2. extract_structured_data
        let sd = sess.extract_structured_data().await.unwrap();
        assert_eq!(sd.lang.as_deref(), Some("zh-CN"));
        assert_eq!(sd.json_ld.len(), 1);
        assert_eq!(sd.microdata.len(), 1);
        assert!(sd.open_graph.get("og:image").unwrap().is_array());
        assert_eq!(sd.twitter_card.get("twitter:card").unwrap(), "summary_large_image");
        assert_eq!(sd.alternates.len(), 1);

        // 3. wait_for_advanced with settled + custom script
        let waited = sess
            .wait_for_advanced(
                Some("settled"),
                Some("#app"),
                None,
                Some("/guide"),
                Some("window.__ready === true"),
                3000,
            )
            .await
            .unwrap();
        assert_eq!(waited["matched"], true);
        assert_eq!(waited["wait_until"], "settled");
        assert!(wait_calls.load(Ordering::SeqCst) >= 2);

        // 4. WebMCP discovery & call
        let tools = sess.list_webmcp_tools().await.unwrap();
        assert_eq!(tools["supported"], false);
        assert_eq!(tools["tools"].as_array().unwrap().len(), 0);

        let call_res = sess
            .call_webmcp_tool("search_docs", json!({ "q": "cdp" }))
            .await
            .unwrap();
        assert_eq!(call_res["ok"], true);
        assert_eq!(call_res["result"]["hits"], 3);

        // 5. JS dialog handler with upcoming arming
        let dlg = sess
            .handle_js_dialog(true, Some("confirmed"), true)
            .await
            .unwrap();
        assert_eq!(dlg["ok"], true);
        assert_eq!(dlg["handled_active"], true);
        assert_eq!(dlg["armed_upcoming"], true);
    }

    #[test]
    fn parse_rfc8288_link_header_handles_multiple_links_quotes_and_relative_urls() {
        let header = concat!(
            r#"</api/items?page=2&tags=a,b>; rel="next"; title="Next, Page; Part 2", "#,
            r#"<../docs/guide.md>; rel="Alternate"; type="text/markdown; charset=utf-8"; "#,
            r#"title="Guide \"v2\""; hreflang="en"; hreflang="en-US", "#,
            r#"<https://cdn.example.test/app.css>; rel=preload; as=style; nopush"#
        );
        let parsed = parse_rfc8288_link_header(
            header,
            Some("https://avk.test/v1/items/index.html?page=1#top"),
        );

        assert_eq!(parsed.len(), 3);

        assert_eq!(
            parsed[0]["href"],
            "https://avk.test/api/items?page=2&tags=a,b"
        );
        assert_eq!(parsed[0]["rel"], "next");
        assert_eq!(parsed[0]["title"], "Next, Page; Part 2");

        assert_eq!(parsed[1]["href"], "https://avk.test/v1/docs/guide.md");
        assert_eq!(parsed[1]["rel"], "alternate");
        assert_eq!(parsed[1]["type"], "text/markdown; charset=utf-8");
        assert_eq!(parsed[1]["title"], r#"Guide "v2""#);
        assert_eq!(parsed[1]["hreflang"], json!(["en", "en-US"]));

        assert_eq!(parsed[2]["href"], "https://cdn.example.test/app.css");
        assert_eq!(parsed[2]["rel"], "preload");
        assert_eq!(parsed[2]["as"], "style");
        assert_eq!(parsed[2]["nopush"], true);

        // Protocol-relative, query-only, fragment-only, UTF-8 titles, and optional "Link:" prefix
        let prefixed = r#"Link: <//static.avk.test/feed.xml>; rel="alternate"; type="application/rss+xml"; title="中文订阅，测试", <?page=3>; rel="next", <#sec2>; rel="section""#;
        let parsed2 = parse_rfc8288_link_header(
            prefixed,
            Some("https://avk.test/blog/post?page=1#sec1"),
        );
        assert_eq!(parsed2.len(), 3);
        assert_eq!(parsed2[0]["href"], "https://static.avk.test/feed.xml");
        assert_eq!(parsed2[0]["title"], "中文订阅，测试");
        assert_eq!(parsed2[1]["href"], "https://avk.test/blog/post?page=3");
        assert_eq!(parsed2[2]["href"], "https://avk.test/blog/post?page=1#sec2");

        // Non-ASCII leading input never panics on UTF-8 boundaries.
        let non_ascii_noise = r#"中文前缀, </ok.md>; rel="alternate""#;
        let parsed3 = parse_rfc8288_link_header(non_ascii_noise, Some("https://avk.test/a"));
        assert_eq!(parsed3.len(), 1);
        assert_eq!(parsed3[0]["href"], "https://avk.test/ok.md");
    }

    #[test]
    fn resolve_link_headers_merges_into_structured_report_without_duplicates() {
        let mut report = StructuredDataReport {
            url: "https://avk.test/docs/guide".to_string(),
            title: "Guide".to_string(),
            lang: Some("en".to_string()),
            json_ld: Vec::new(),
            microdata: Vec::new(),
            open_graph: BTreeMap::new(),
            twitter_card: BTreeMap::new(),
            meta: BTreeMap::new(),
            links: BTreeMap::from([(
                "canonical".to_string(),
                json!("https://avk.test/docs/guide"),
            )]),
            alternates: Vec::new(),
            link_headers: Vec::new(),
        };

        let raw_headers = vec![
            r#"<https://avk.test/docs/guide>; rel="canonical", </docs/guide.md>; rel="alternate"; type="text/markdown"; title="Markdown Edition"; hreflang="en""#.to_string(),
            r#"Link: <./next>; rel="next""#.to_string(),
        ];

        resolve_link_headers_in_structured_report(&mut report, &raw_headers);

        assert_eq!(report.link_headers.len(), 3);
        // Canonical should stay deduplicated as a single string.
        assert_eq!(
            report.links.get("canonical"),
            Some(&json!("https://avk.test/docs/guide"))
        );
        assert_eq!(
            report.links.get("alternate"),
            Some(&json!("https://avk.test/docs/guide.md"))
        );
        assert_eq!(
            report.links.get("next"),
            Some(&json!("https://avk.test/docs/next"))
        );
        assert_eq!(report.alternates.len(), 1);
        assert_eq!(
            report.alternates[0]["href"],
            "https://avk.test/docs/guide.md"
        );
        assert_eq!(report.alternates[0]["type"], "text/markdown");
        assert_eq!(report.alternates[0]["title"], "Markdown Edition");
        assert_eq!(report.alternates[0]["hreflang"], "en");
    }

    #[tokio::test]
    async fn dump_markdown_ex_content_negotiation_alternate_and_dom_fallback_over_mock_ws() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let neg_attempt = Arc::new(AtomicU32::new(0));
        let neg_attempt_srv = neg_attempt.clone();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("");
                let params = &req["params"];

                let resp = if method == "Runtime.evaluate" {
                    let expr = params["expression"].as_str().unwrap_or("");
                    let value = if expr.contains("text/markdown, text/x-markdown;q=0.9") {
                        let n = neg_attempt_srv.fetch_add(1, Ordering::SeqCst);
                        match n {
                            0 => json!({
                                "ok": true,
                                "source": "content_negotiation",
                                "url": "https://docs.avk.test/intro",
                                "title": "Intro",
                                "alternate_markdown_url": null,
                                "markdown": "# Server Negotiated Markdown\n\nDirect text/markdown response."
                            }),
                            1 => json!({
                                "ok": true,
                                "source": "alternate_link",
                                "url": "https://docs.avk.test/api",
                                "title": "API",
                                "alternate_markdown_url": "https://docs.avk.test/api.md",
                                "markdown": "# Alternate Link Markdown\n\nFetched from rel=alternate."
                            }),
                            _ => json!({ "ok": false }),
                        }
                    } else if expr.contains("renderNode") {
                        json!({
                            "url": "https://docs.avk.test/legacy",
                            "title": "Legacy",
                            "strip_mode": "clutter",
                            "alternate_markdown_url": null,
                            "markdown": "# DOM Fallback\n\nRendered via DOM walker."
                        })
                    } else {
                        json!({})
                    };
                    json!({ "id": id, "result": { "result": { "value": value } } })
                } else {
                    json!({ "id": id, "result": {} })
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = CdpSession::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();

        // 1. Direct Content Negotiation hit
        let res1 = sess
            .dump_markdown_ex("clutter", None, 4096, false, true)
            .await
            .unwrap();
        assert_eq!(res1.source, "content_negotiation");
        assert_eq!(res1.url, "https://docs.avk.test/intro");
        assert!(!res1.truncated);
        assert!(res1.markdown.contains("Server Negotiated Markdown"));

        // 2. Alternate <link rel="alternate" type="text/markdown"> hit
        let res2 = sess
            .dump_markdown_ex("clutter", None, 4096, false, true)
            .await
            .unwrap();
        assert_eq!(res2.source, "alternate_link");
        assert_eq!(
            res2.alternate_markdown_url.as_deref(),
            Some("https://docs.avk.test/api.md")
        );
        assert!(res2.markdown.contains("Alternate Link Markdown"));

        // 3. Negotiation returns ok:false -> seamless fallback to DOM walker
        let res3 = sess
            .dump_markdown_ex("clutter", None, 4096, false, true)
            .await
            .unwrap();
        assert_eq!(res3.source, "dom");
        assert_eq!(res3.url, "https://docs.avk.test/legacy");
        assert!(res3.markdown.contains("DOM Fallback"));

        // 4. Explicit selector bypasses negotiation and goes straight to DOM walker
        let attempts_before = neg_attempt.load(Ordering::SeqCst);
        let res4 = sess
            .dump_markdown_ex("clutter", Some("main"), 4096, false, true)
            .await
            .unwrap();
        assert_eq!(res4.source, "dom");
        assert_eq!(neg_attempt.load(Ordering::SeqCst), attempts_before);
    }
}
