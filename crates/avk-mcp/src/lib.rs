//! `avk-mcp` — Native Model Context Protocol (MCP) JSON-RPC 2.0 server for Avalokite (观世音).
//!
//! Exposes 108 hypervisor tools over `--stdio` (default) or loopback `--http <port>` (`POST /mcp`),
//! with MCP tool behavior annotations, `--tools <csv>` allowlist filtering, HTTP `Mcp-Session-Id`
//! multi-agent session routing, standard MCP `structuredContent` `PageState` envelopes, `$AVK_*`
//! placeholder resolution, and strict `avk_core::pumen::PermissionTier` (`ReadOnly` / `Manage` /
//! `FullAdmin`) enforcement in both local `AvalokiteRuntime` mode and remote `--pumen-url` proxy mode.

use avk_core::error::{AvkError, Result};
use avk_core::pumen::{PermissionTier, PumenRequest, PumenResponse};
use avk_core::scripts::resolve_avk_env_placeholders;
use avk_core::{APP_VERSION, DEFAULT_PUMEN_PORT};
use avk_runtime::pumen_bus::{execute_pumen, required_tier};
use avk_runtime::AvalokiteRuntime;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const MCP_SERVER_NAME: &str = "avalokite-mcp";

/// Standard MCP tool behavior annotations serialized in camelCase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

/// Configuration for `McpServer` (tool allowlist filtering).
#[derive(Debug, Clone, Default)]
pub struct McpConfig {
    /// Allowed tool names, prefixes (e.g. `avk_page_*`), or group aliases
    /// (`core`, `agent`, `extract`, `fast`, `bidi`, `script`, `proxy`, `geek`). Empty allows all tools.
    pub allowed_tools: Vec<String>,
}

static SESSION_UUID_SEQ: AtomicU64 = AtomicU64::new(1);

fn generate_session_uuid() -> String {
    let seq = SESSION_UUID_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(seq);
    h1.write_u128(nanos);
    let hi = h1.finish();

    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    h2.write_u64(hi);
    let lo = h2.finish();

    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..].copy_from_slice(&lo.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn now_rfc3339_utc() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Validate a client-supplied `Mcp-Session-Id` header value (safe ASCII token, max 128 chars).
pub fn is_valid_session_id(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Per-client HTTP MCP session state routed via the `Mcp-Session-Id` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpHttpSession {
    pub session_id: String,
    pub default_avatar_id: Option<String>,
    pub created_at: String,
    pub last_seen: String,
    pub request_count: u64,
}

/// Thread-safe in-memory session registry for HTTP `Mcp-Session-Id` multi-agent routing.
#[derive(Debug, Clone, Default)]
pub struct McpSessionStore {
    sessions: Arc<Mutex<HashMap<String, McpHttpSession>>>,
}

impl McpSessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach/reuse an existing valid session ID, or mint a fresh UUID session when omitted/invalid.
    pub fn ensure_session(&self, requested_id: Option<&str>) -> McpHttpSession {
        let now = now_rfc3339_utc();
        let sid = requested_id
            .map(str::trim)
            .filter(|s| is_valid_session_id(s))
            .map(str::to_string)
            .unwrap_or_else(generate_session_uuid);

        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = guard.entry(sid.clone()).or_insert_with(|| McpHttpSession {
            session_id: sid,
            default_avatar_id: None,
            created_at: now.clone(),
            last_seen: now.clone(),
            request_count: 0,
        });
        entry.last_seen = now;
        entry.request_count = entry.request_count.saturating_add(1);
        entry.clone()
    }

    /// Fetch a snapshot of an existing session by ID.
    pub fn get(&self, session_id: &str) -> Option<McpHttpSession> {
        let guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.get(session_id.trim()).cloned()
    }

    /// Read the remembered default `avatar_id` for a session, if any.
    pub fn default_avatar_id(&self, session_id: &str) -> Option<String> {
        self.get(session_id).and_then(|s| s.default_avatar_id)
    }

    /// Remember or update the default `avatar_id` associated with a session.
    pub fn set_default_avatar_id(&self, session_id: &str, avatar_id: impl Into<String>) {
        let sid = session_id.trim();
        let aid = avatar_id.into();
        let aid_trimmed = aid.trim();
        if !is_valid_session_id(sid) || aid_trimmed.is_empty() {
            return;
        }
        let now = now_rfc3339_utc();
        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = guard
            .entry(sid.to_string())
            .or_insert_with(|| McpHttpSession {
                session_id: sid.to_string(),
                default_avatar_id: None,
                created_at: now.clone(),
                last_seen: now.clone(),
                request_count: 0,
            });
        entry.default_avatar_id = Some(aid_trimmed.to_string());
        entry.last_seen = now;
    }

    /// Remove a session cleanly (used by `DELETE /mcp`).
    pub fn remove(&self, session_id: &str) -> Option<McpHttpSession> {
        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.remove(session_id.trim())
    }

    /// Return the current number of active HTTP sessions.
    pub fn len(&self) -> usize {
        let guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Parse a comma-separated `--tools` filter string into normalized lowercase tokens.
pub fn parse_tool_filter(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Resolve the effective required permission tier for any Pumen command exposed via MCP.
pub fn effective_required_tier(command: &str) -> PermissionTier {
    match command {
        "page.markdown"
        | "page.structured_data"
        | "page.webmcp_list"
        | "page.semantic_tree"
        | "page.state"
        | "fast.session_list"
        | "bidi.status"
        | "snapshot.visual_diff"
        | "script.list"
        | "script.export"
        | "gateway.endpoints"
        | "system.doctor"
        | "system.env_keys" => PermissionTier::ReadOnly,
        "fast.fetch"
        | "fast.session_clear"
        | "proxy.set_easylist"
        | "proxy.set_rate_limit" => PermissionTier::Manage,
        "bidi.raw" => PermissionTier::FullAdmin,
        other => required_tier(other),
    }
}

/// Derive standard MCP behavior annotations from permission tier and Pumen command semantics.
pub fn annotations_for_tool(_name: &str, pumen_command: &str) -> McpToolAnnotations {
    let tier = effective_required_tier(pumen_command);

    // Certain FullAdmin inspection commands are strictly read-only (gated for security/anti-cheat).
    let read_only_inspection_admin = matches!(
        pumen_command,
        "debug.modules" | "debug.memory_map" | "debug.search_memory" | "debug.extract_strings"
    );

    let read_only_hint = tier == PermissionTier::ReadOnly || read_only_inspection_admin;

    let destructive_hint = if read_only_hint {
        false
    } else {
        matches!(
            pumen_command,
            "avatar.stop"
                | "avatar.batch_stop"
                | "debug.eval"
                | "debug.replace_page"
                | "debug.suspend"
                | "snapshot.restore"
                | "snapshot.hot_thaw"
                | "home.transplant"
                | "storage.clear_browsing_data"
                | "storage.cache_delete"
                | "proxy.traffic_clear"
                | "fast.session_clear"
                | "recipe.delete"
                | "script.delete"
                | "script.run"
                | "page.handle_dialog"
                | "page.webmcp_call"
                | "bidi.raw"
        )
    };

    let idempotent_hint = if read_only_hint {
        true
    } else {
        matches!(
            pumen_command,
            "avatar.stop"
                | "avatar.batch_stop"
                | "tab.activate"
                | "cookie.set"
                | "proxy.seclusion"
                | "proxy.rules_set"
                | "proxy.set_host_overrides"
                | "proxy.set_blocked_hosts"
                | "proxy.set_latency"
                | "proxy.set_resource_block"
                | "proxy.set_ssrf_guard"
                | "proxy.set_easylist"
                | "proxy.set_rate_limit"
                | "proxy.traffic_clear"
                | "fast.session_clear"
                | "prefs.set"
                | "page.emulate_media"
                | "page.set_download_dir"
                | "storage.cache_put"
                | "storage.cache_delete"
                | "storage.clear_browsing_data"
                | "library.apply"
                | "avatar.batch_apply_library"
                | "recipe.upsert"
                | "recipe.delete"
                | "script.delete"
        )
    };

    let open_world_hint = if matches!(
        pumen_command,
        "page.set_download_dir"
            | "snapshot.diff"
            | "snapshot.visual_diff"
            | "fast.session_list"
            | "fast.session_clear"
            | "bidi.status"
            | "debug.procs"
            | "debug.suspend"
            | "debug.resume"
            | "debug.modules"
            | "debug.memory_map"
            | "debug.search_memory"
            | "debug.metrics"
            | "debug.extract_strings"
    ) {
        false
    } else {
        pumen_command.starts_with("tab.")
            || pumen_command.starts_with("page.")
            || pumen_command.starts_with("agent.")
            || pumen_command.starts_with("cookie.")
            || pumen_command.starts_with("storage.")
            || pumen_command.starts_with("network.")
            || pumen_command.starts_with("proxy.")
            || pumen_command.starts_with("takeover.")
            || pumen_command.starts_with("route.")
            || pumen_command.starts_with("identity.")
            || matches!(
                pumen_command,
                "fast.fetch"
                    | "bidi.raw"
                    | "debug.screenshot"
                    | "debug.eval"
                    | "debug.replace_page"
                    | "debug.toggle_inpage_devtools"
                    | "avatar.launch"
                    | "avatar.batch_launch"
                    | "snapshot.freeze"
                    | "snapshot.restore"
                    | "snapshot.hot_freeze"
                    | "snapshot.hot_thaw"
                    | "script.run"
            )
    };

    McpToolAnnotations {
        read_only_hint,
        destructive_hint,
        idempotent_hint,
        open_world_hint,
    }
}

fn tool_in_group(tool_name: &str, group: &str) -> bool {
    match group {
        "core" => {
            matches!(
                tool_name,
                "avk_ping"
                    | "avk_gateway_endpoints"
                    | "avk_system_doctor"
                    | "avk_system_env_keys"
                    | "avk_dispatch_url"
                    | "avk_discover_profiles"
                    | "avk_page_state"
                    | "avk_bidi_status"
            ) || tool_name.starts_with("avk_avatar_")
                || tool_name.starts_with("avk_tab_")
                || tool_name.starts_with("avk_library_")
                || tool_name.starts_with("avk_recipe_")
                || tool_name.starts_with("avk_takeover_")
        }
        "agent" => {
            matches!(
                tool_name,
                "avk_dom_snapshot"
                    | "avk_page_semantic_tree"
                    | "avk_page_state"
                    | "avk_page_wait_for"
                    | "avk_page_scroll"
                    | "avk_page_handle_dialog"
                    | "avk_page_webmcp_list"
                    | "avk_page_webmcp_call"
                    | "avk_screenshot"
                    | "avk_tab_list"
                    | "avk_tab_open"
                    | "avk_tab_navigate"
                    | "avk_tab_activate"
            ) || tool_name.starts_with("avk_agent_")
        }
        "extract" => matches!(
            tool_name,
            "avk_page_markdown"
                | "avk_page_structured_data"
                | "avk_page_semantic_tree"
                | "avk_page_state"
                | "avk_fast_fetch"
                | "avk_page_mirror_capture"
                | "avk_page_pdf"
                | "avk_dom_snapshot"
                | "avk_network_export_har"
                | "avk_screenshot"
                | "avk_snapshot_visual_diff"
        ),
        "fast" => tool_name.starts_with("avk_fast_"),
        "bidi" => tool_name.starts_with("avk_bidi_"),
        "script" => tool_name.starts_with("avk_script_"),
        "proxy" => {
            tool_name.starts_with("avk_proxy_") || tool_name == "avk_network_export_har"
        }
        "geek" => {
            matches!(
                tool_name,
                "avk_eval_js"
                    | "avk_replace_page"
                    | "avk_page_time_pump"
                    | "avk_identity_verify"
                    | "avk_indexeddb_list"
                    | "avk_bidi_raw"
            ) || tool_name.starts_with("avk_debug_")
                || tool_name.starts_with("avk_snapshot_")
                || tool_name.starts_with("avk_prefs_")
                || tool_name.starts_with("avk_home_")
                || tool_name.starts_with("avk_cookie_")
                || tool_name.starts_with("avk_storage_")
                || tool_name.starts_with("avk_cache_storage_")
                || tool_name.starts_with("avk_bookmark_")
                || tool_name.starts_with("avk_history_")
                || tool_name.starts_with("avk_extension_")
        }
        _ => false,
    }
}

/// Returns `true` when `tool_name` satisfies the configured `--tools` filter list.
/// An empty `filters` slice allows every tool.
pub fn tool_matches_filter(tool_name: &str, filters: &[String]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let lower = tool_name.to_ascii_lowercase();
    for raw in filters {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "*" || token == "all" {
            return true;
        }
        if lower == token {
            return true;
        }
        if tool_in_group(&lower, &token) {
            return true;
        }
        if let Some(prefix) = token.strip_suffix('*') {
            if !prefix.is_empty() && lower.starts_with(prefix) {
                return true;
            }
        } else if token.starts_with("avk_") && token.ends_with('_') && lower.starts_with(&token) {
            return true;
        } else if !token.starts_with("avk_") && lower.starts_with(&format!("avk_{token}_")) {
            return true;
        }
    }
    false
}

/// Build the JSON catalog summary printed by `avk-mcp --list-tools`.
pub fn list_tools_summary(filters: &[String]) -> Value {
    let items: Vec<Value> = build_tool_catalog()
        .into_iter()
        .filter(|t| tool_matches_filter(t.name, filters))
        .map(|t| {
            let req_tier = effective_required_tier(t.pumen_command);
            json!({
                "name": t.name,
                "pumen_command": t.pumen_command,
                "tier": tier_label(req_tier),
                "description": t.description,
                "annotations": t.annotations
            })
        })
        .collect();
    json!({
        "server": MCP_SERVER_NAME,
        "version": APP_VERSION,
        "total": items.len(),
        "tools": items
    })
}

/// Parse a CLI/config permission tier string (`readonly` | `manage` | `admin`).
pub fn parse_permission_tier(raw: &str) -> std::result::Result<PermissionTier, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "readonly" | "read_only" | "read-only" => Ok(PermissionTier::ReadOnly),
        "manage" => Ok(PermissionTier::Manage),
        "admin" | "full_admin" | "full-admin" | "fulladmin" => Ok(PermissionTier::FullAdmin),
        other => Err(format!(
            "invalid permission tier '{other}' (expected: readonly, manage, or admin)"
        )),
    }
}

/// Human-readable short label for a permission tier.
pub fn tier_label(tier: PermissionTier) -> &'static str {
    match tier {
        PermissionTier::ReadOnly => "readonly",
        PermissionTier::Manage => "manage",
        PermissionTier::FullAdmin => "admin",
    }
}

/// Execution backend for `McpServer`: direct in-process runtime or remote loopback Pumen daemon.
#[derive(Clone)]
pub enum McpBackend {
    Local(Arc<AvalokiteRuntime>),
    RemotePumen { base_url: String },
}

/// Metadata for a single MCP tool exposed by Avalokite.
#[derive(Debug, Clone, Serialize)]
pub struct McpToolDef {
    pub name: &'static str,
    pub pumen_command: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub annotations: McpToolAnnotations,
}

/// Error type returned by loopback Pumen HTTP client calls.
#[derive(Debug, Clone)]
pub enum HttpClientError {
    /// Failed to establish TCP connection (e.g., daemon is not running).
    Connect(String),
    /// Connected, but HTTP/JSON protocol or timeout error occurred.
    Protocol(String),
}

impl fmt::Display for HttpClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(msg) => write!(f, "connect error: {msg}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
        }
    }
}

impl std::error::Error for HttpClientError {}

/// Parse a loopback HTTP base URL (`http://127.0.0.1:17890` or `http://localhost:17890`).
pub fn parse_loopback_http_url(
    base_url: &str,
    default_path: &str,
) -> std::result::Result<(String, u16, String), String> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err("empty server URL".to_string());
    }
    if trimmed.starts_with("https://") {
        return Err("Pumen loopback server uses plain http:// on 127.0.0.1".to_string());
    }
    let without_scheme = trimmed.strip_prefix("http://").unwrap_or(trimmed);
    let (authority, rest_path) = match without_scheme.find('/') {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let port = p
                .parse::<u16>()
                .map_err(|_| format!("invalid port in URL '{base_url}'"))?;
            (h.to_string(), port)
        }
        None => (authority.to_string(), DEFAULT_PUMEN_PORT),
    };
    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
        return Err(format!(
            "refusing non-loopback Pumen host '{host}' (only 127.0.0.1 and localhost are allowed)"
        ));
    }
    let path = if rest_path.is_empty() || rest_path == "/" {
        default_path.to_string()
    } else {
        rest_path.to_string()
    };
    Ok((host, port, path))
}

/// Send a `PumenRequest` over HTTP/1.1 to a loopback Pumen server (`POST /pumen`),
/// preserving connection-vs-protocol error distinction for fallback logic.
pub async fn post_pumen_http_detailed(
    base_url: &str,
    req: &PumenRequest,
    connect_timeout: Duration,
    io_timeout: Duration,
) -> std::result::Result<PumenResponse, HttpClientError> {
    let (host, port, path) =
        parse_loopback_http_url(base_url, "/pumen").map_err(HttpClientError::Protocol)?;
    let addr = format!("{host}:{port}");

    let mut stream = tokio::time::timeout(connect_timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| HttpClientError::Connect(format!("timeout connecting to {addr}")))?
        .map_err(|e| HttpClientError::Connect(format!("failed to connect to {addr}: {e}")))?;

    let payload =
        serde_json::to_vec(req).map_err(|e| HttpClientError::Protocol(format!("json: {e}")))?;

    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );

    tokio::time::timeout(io_timeout, async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&payload).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| HttpClientError::Protocol(format!("timeout writing request to {addr}")))?
    .map_err(|e| HttpClientError::Protocol(format!("write failed: {e}")))?;

    let mut raw = Vec::with_capacity(4096);
    tokio::time::timeout(io_timeout, stream.read_to_end(&mut raw))
        .await
        .map_err(|_| HttpClientError::Protocol(format!("timeout reading response from {addr}")))?
        .map_err(|e| HttpClientError::Protocol(format!("read failed: {e}")))?;

    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| HttpClientError::Protocol("malformed HTTP response (missing header end)".into()))?;

    let head_str = String::from_utf8_lossy(&raw[..header_end]);
    let body_raw = &raw[header_end + 4..];
    let body_bytes = if head_str
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked_bytes(body_raw)
    } else {
        body_raw.to_vec()
    };

    serde_json::from_slice::<PumenResponse>(&body_bytes).map_err(|e| {
        let preview = String::from_utf8_lossy(&body_bytes);
        HttpClientError::Protocol(format!(
            "invalid Pumen JSON response: {e} (body: {})",
            preview.chars().take(200).collect::<String>()
        ))
    })
}

/// Send a `PumenRequest` over HTTP/1.1 to a loopback Pumen server (`POST /pumen`).
pub async fn post_pumen_http(
    base_url: &str,
    req: &PumenRequest,
    timeout: Duration,
) -> std::result::Result<PumenResponse, String> {
    let connect_timeout = timeout.min(Duration::from_secs(5));
    post_pumen_http_detailed(base_url, req, connect_timeout, timeout)
        .await
        .map_err(|e| e.to_string())
}

fn decode_chunked_bytes(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let line = String::from_utf8_lossy(&input[..pos]);
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        input = &input[pos + 2..];
        if len == 0 || input.len() < len {
            break;
        }
        out.extend_from_slice(&input[..len]);
        input = &input[len..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    out
}

/// Avalokite MCP JSON-RPC 2.0 Server.
pub struct McpServer {
    backend: McpBackend,
    tier: PermissionTier,
    config: McpConfig,
    sessions: McpSessionStore,
}

impl McpServer {
    pub fn new_local(rt: Arc<AvalokiteRuntime>, tier: PermissionTier) -> Self {
        Self::new_local_with_config(rt, tier, McpConfig::default())
    }

    pub fn new_local_with_config(
        rt: Arc<AvalokiteRuntime>,
        tier: PermissionTier,
        config: McpConfig,
    ) -> Self {
        Self {
            backend: McpBackend::Local(rt),
            tier,
            config,
            sessions: McpSessionStore::new(),
        }
    }

    pub fn new_remote(base_url: impl Into<String>, tier: PermissionTier) -> Self {
        Self::new_remote_with_config(base_url, tier, McpConfig::default())
    }

    pub fn new_remote_with_config(
        base_url: impl Into<String>,
        tier: PermissionTier,
        config: McpConfig,
    ) -> Self {
        Self {
            backend: McpBackend::RemotePumen {
                base_url: base_url.into(),
            },
            tier,
            config,
            sessions: McpSessionStore::new(),
        }
    }

    pub fn with_config(mut self, config: McpConfig) -> Self {
        self.config = config;
        self
    }

    pub fn tier(&self) -> PermissionTier {
        self.tier
    }

    pub fn config(&self) -> &McpConfig {
        &self.config
    }

    pub fn session_store(&self) -> &McpSessionStore {
        &self.sessions
    }

    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        tool_matches_filter(tool_name, &self.config.allowed_tools)
    }

    /// Return the canonical catalog of 108 Avalokite MCP tools.
    pub fn tool_definitions() -> Vec<McpToolDef> {
        build_tool_catalog()
    }

    /// Handle a single line of JSON-RPC 2.0 input (used by stdio transport).
    pub async fn handle_raw_line(&self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let val: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                return Some(jsonrpc_error(Value::Null, -32700, format!("parse error: {e}")).to_string());
            }
        };
        self.handle_jsonrpc_value(val).await.map(|v| v.to_string())
    }

    /// Handle a parsed JSON-RPC 2.0 payload (single request or batch array) without an HTTP session.
    /// Returns `None` for notifications that expect no reply.
    pub async fn handle_jsonrpc_value(&self, payload: Value) -> Option<Value> {
        self.handle_jsonrpc_inner(payload, None, false).await.0
    }

    /// Handle a parsed JSON-RPC 2.0 payload with optional HTTP `Mcp-Session-Id` routing.
    /// Returns `(optional_jsonrpc_reply, optional_response_session_id)`.
    pub async fn handle_jsonrpc_value_with_session(
        &self,
        payload: Value,
        session_id: Option<&str>,
    ) -> (Option<Value>, Option<String>) {
        let valid_sid = session_id
            .map(str::trim)
            .filter(|s| is_valid_session_id(s));
        self.handle_jsonrpc_inner(payload, valid_sid, true).await
    }

    async fn handle_jsonrpc_inner(
        &self,
        payload: Value,
        session_id: Option<&str>,
        http_session_mode: bool,
    ) -> (Option<Value>, Option<String>) {
        match payload {
            Value::Array(items) => {
                if items.is_empty() {
                    return (
                        Some(jsonrpc_error(Value::Null, -32600, "empty batch request".into())),
                        session_id.map(str::to_string),
                    );
                }
                let mut responses = Vec::new();
                let mut active_sid = session_id.map(str::to_string);
                for item in items {
                    let (resp, next_sid) = self
                        .handle_single_request(item, active_sid.as_deref(), http_session_mode)
                        .await;
                    if let Some(sid) = next_sid {
                        active_sid = Some(sid);
                    }
                    if let Some(r) = resp {
                        responses.push(r);
                    }
                }
                let out = if responses.is_empty() {
                    None
                } else {
                    Some(Value::Array(responses))
                };
                (out, active_sid)
            }
            other => {
                self.handle_single_request(other, session_id, http_session_mode)
                    .await
            }
        }
    }

    async fn handle_single_request(
        &self,
        msg: Value,
        session_id: Option<&str>,
        http_session_mode: bool,
    ) -> (Option<Value>, Option<String>) {
        let echoed_sid = session_id.map(str::to_string);
        let Some(obj) = msg.as_object() else {
            return (
                Some(jsonrpc_error(
                    Value::Null,
                    -32600,
                    "invalid JSON-RPC request object".into(),
                )),
                echoed_sid,
            );
        };

        let has_id = obj.contains_key("id");
        let id = obj.get("id").cloned().unwrap_or(Value::Null);

        if obj.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
            return (
                Some(jsonrpc_error(id, -32600, "jsonrpc field must be '2.0'".into())),
                echoed_sid,
            );
        }

        let Some(method) = obj.get("method").and_then(|v| v.as_str()) else {
            return (
                Some(jsonrpc_error(id, -32600, "missing string 'method'".into())),
                echoed_sid,
            );
        };

        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

        match method {
            "initialize" => {
                let mut result = json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": MCP_SERVER_NAME,
                        "version": APP_VERSION
                    },
                    "instructions": format!(
                        "Avalokite (观世音) v{} Browser Hypervisor MCP Server (active permission tier: {}).",
                        APP_VERSION,
                        tier_label(self.tier)
                    )
                });
                let resp_sid = if http_session_mode {
                    let sess = self.sessions.ensure_session(session_id);
                    if let Some(map) = result.as_object_mut() {
                        map.insert("_meta".to_string(), json!({ "sessionId": sess.session_id }));
                    }
                    Some(sess.session_id)
                } else {
                    None
                };
                (Some(jsonrpc_ok(id, result)), resp_sid)
            }

            "notifications/initialized" | "initialized" | "notifications/cancelled" => {
                if let Some(sid) = session_id {
                    self.sessions.ensure_session(Some(sid));
                }
                let resp = if has_id {
                    Some(jsonrpc_ok(id, json!({})))
                } else {
                    None
                };
                (resp, echoed_sid)
            }

            "ping" => {
                if let Some(sid) = session_id {
                    self.sessions.ensure_session(Some(sid));
                }
                (Some(jsonrpc_ok(id, json!({}))), echoed_sid)
            }

            "tools/list" => {
                if let Some(sid) = session_id {
                    self.sessions.ensure_session(Some(sid));
                }
                let tools: Vec<Value> = build_tool_catalog()
                    .into_iter()
                    .filter(|t| self.is_tool_allowed(t.name))
                    .map(|t| {
                        let req_tier = effective_required_tier(t.pumen_command);
                        json!({
                            "name": t.name,
                            "description": format!("{} [tier: {}]", t.description, tier_label(req_tier)),
                            "inputSchema": t.input_schema,
                            "annotations": t.annotations
                        })
                    })
                    .collect();
                (Some(jsonrpc_ok(id, json!({ "tools": tools }))), echoed_sid)
            }

            "tools/call" => {
                if let Some(sid) = session_id {
                    self.sessions.ensure_session(Some(sid));
                }
                let resp = match self.handle_tool_call(params, session_id).await {
                    Ok(result) => Some(jsonrpc_ok(id, result)),
                    Err((code, message)) => Some(jsonrpc_error(id, code, message)),
                };
                (resp, echoed_sid)
            }

            other => {
                if !has_id && other.starts_with("notifications/") {
                    (None, echoed_sid)
                } else {
                    (
                        Some(jsonrpc_error(id, -32601, format!("method not found: {other}"))),
                        echoed_sid,
                    )
                }
            }
        }
    }

    async fn handle_tool_call(
        &self,
        params: Value,
        session_id: Option<&str>,
    ) -> std::result::Result<Value, (i64, String)> {
        let tool_name = params
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| (-32602, "missing string 'name' in tools/call params".to_string()))?;

        let raw_args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        if !raw_args.is_object() {
            return Err((-32602, "'arguments' must be a JSON object".to_string()));
        }

        // Resolve $AVK_<KEY> / ${AVK_<KEY>} secret placeholders strictly restricted to AVK_ prefix.
        let mut args = resolve_avk_env_placeholders(&raw_args, &|key| std::env::var(key).ok());

        // When a valid HTTP Mcp-Session-Id is present, inherit omitted avatar_id for avatar-scoped
        // tools and capture any explicit avatar_id passed by the caller. When session_id is None,
        // zero cross-request sharing occurs (strict isolation).
        let explicit_avatar_id = if let Some(sid) = session_id {
            let scope = avatar_scope_for_tool(tool_name);
            let mut explicit: Option<String> = None;
            if let Some(obj) = args.as_object_mut() {
                let passed_avatar_id = obj
                    .get("avatar_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let passed_id = if scope != AvatarScopeKind::None {
                    obj.get("id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                } else {
                    None
                };

                explicit = passed_avatar_id.or(passed_id);

                if explicit.is_none() && scope != AvatarScopeKind::None {
                    if let Some(default_aid) = self.sessions.default_avatar_id(sid) {
                        match scope {
                            AvatarScopeKind::ById => {
                                obj.insert("id".to_string(), Value::String(default_aid));
                            }
                            AvatarScopeKind::ByAvatarId => {
                                obj.insert("avatar_id".to_string(), Value::String(default_aid));
                            }
                            AvatarScopeKind::None => {}
                        }
                    }
                }
            }
            explicit
        } else {
            None
        };

        let pumen_req = map_tool_to_pumen(tool_name, args)
            .ok_or_else(|| (-32602, format!("unknown tool: {tool_name}")))?;

        // Enforce --tools allowlist when configured.
        if !self.is_tool_allowed(tool_name) {
            return Ok(tool_error_result(format!(
                "tool not enabled: '{}' is excluded by active --tools filter",
                tool_name
            )));
        }

        // Always enforce permission tier locally before executing OR forwarding to Pumen HTTP.
        let needed = effective_required_tier(&pumen_req.command);
        if self.tier < needed {
            return Ok(tool_error_result(format!(
                "permission denied: tool '{}' (command '{}') requires {:?} (granted {:?})",
                tool_name, pumen_req.command, needed, self.tier
            )));
        }

        // Remember caller's explicit avatar_id on the session once tool & tier checks succeed.
        if let (Some(sid), Some(aid)) = (session_id, explicit_avatar_id) {
            self.sessions.set_default_avatar_id(sid, aid);
        }

        let pumen_resp = match &self.backend {
            McpBackend::Local(rt) => execute_pumen(rt, pumen_req.clone(), self.tier).await,
            McpBackend::RemotePumen { base_url } => {
                match post_pumen_http(base_url, &pumen_req, Duration::from_secs(60)).await {
                    Ok(resp) => resp,
                    Err(e) => PumenResponse::err(format!("remote Pumen error: {e}")),
                }
            }
        };

        if !pumen_resp.ok {
            let msg = pumen_resp
                .error
                .unwrap_or_else(|| format!("tool '{tool_name}' failed"));
            return Ok(tool_error_result(msg));
        }

        let data = pumen_resp.data.unwrap_or(Value::Null);

        // Remember avatar ID returned by avatar launch or preset creation in the active session.
        if let Some(sid) = session_id {
            if matches!(pumen_req.command.as_str(), "preset.create" | "avatar.launch") {
                if let Some(returned_aid) = data
                    .get("avatar_id")
                    .or_else(|| data.get("id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.sessions.set_default_avatar_id(sid, returned_aid);
                }
            }
        }

        Ok(build_tool_success_result(tool_name, data))
    }
}

/// Extract a standardized MCP `PageState` (`{ url, title, http_status }`) from tool results
/// carrying page metadata (`avk_page_state`, `avk_page_semantic_tree`, `avk_page_markdown`,
/// `avk_page_structured_data`, `avk_fast_fetch`, `avk_dom_snapshot`, `avk_tab_navigate`,
/// `avk_agent_act`).
pub fn extract_page_state_from_data(tool_name: &str, data: &Value) -> Option<Value> {
    if !matches!(
        tool_name,
        "avk_page_state"
            | "avk_page_semantic_tree"
            | "avk_page_markdown"
            | "avk_page_structured_data"
            | "avk_fast_fetch"
            | "avk_dom_snapshot"
            | "avk_tab_navigate"
            | "avk_agent_act"
    ) {
        return None;
    }

    let obj = data.as_object()?;
    let nested = obj.get("page_state").and_then(|v| v.as_object());

    let pick_str = |keys: &[&str]| -> Option<String> {
        for key in keys {
            if let Some(s) = obj.get(*key).and_then(|v| v.as_str()) {
                return Some(s.to_string());
            }
        }
        if let Some(ps) = nested {
            for key in keys {
                if let Some(s) = ps.get(*key).and_then(|v| v.as_str()) {
                    return Some(s.to_string());
                }
            }
        }
        None
    };

    let pick_u64 = |keys: &[&str]| -> Option<u64> {
        for key in keys {
            if let Some(n) = obj.get(*key).and_then(|v| v.as_u64()) {
                return Some(n);
            }
        }
        if let Some(ps) = nested {
            for key in keys {
                if let Some(n) = ps.get(*key).and_then(|v| v.as_u64()) {
                    return Some(n);
                }
            }
        }
        None
    };

    let url = if tool_name == "avk_fast_fetch" {
        pick_str(&["final_url", "url"])
    } else {
        pick_str(&["url", "final_url", "page_url"])
    };

    let title = pick_str(&["title"]).or_else(|| {
        obj.get("structured")
            .and_then(|v| v.get("title"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| {
                obj.get("meta")
                    .and_then(|v| v.get("title"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
    });

    let http_status = if tool_name == "avk_fast_fetch" {
        pick_u64(&["status", "http_status", "status_code"])
    } else {
        pick_u64(&["http_status", "status", "status_code"])
    };

    if url.is_none() && title.is_none() && http_status.is_none() {
        return None;
    }

    Some(json!({
        "url": url,
        "title": title,
        "http_status": http_status
    }))
}

/// Build the standard MCP `tools/call` success envelope, preserving `content` text/image items
/// and attaching `structuredContent: { page_state, data }` for page/extract/fast tools.
pub fn build_tool_success_result(tool_name: &str, data: Value) -> Value {
    if tool_name == "avk_screenshot" {
        if let Some(b64) = data.get("base64").and_then(|v| v.as_str()) {
            let fmt = data
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("png");
            let mime = match fmt {
                "jpeg" | "jpg" => "image/jpeg",
                "webp" => "image/webp",
                _ => "image/png",
            };
            let summary = json!({
                "format": fmt,
                "mime_type": mime,
                "base64_length": b64.len()
            });
            return json!({
                "content": [
                    {
                        "type": "image",
                        "data": b64,
                        "mimeType": mime
                    },
                    {
                        "type": "text",
                        "text": summary.to_string()
                    }
                ],
                "isError": false
            });
        }
    }

    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
    let mut result = Map::new();
    result.insert(
        "content".to_string(),
        json!([
            {
                "type": "text",
                "text": text
            }
        ]),
    );
    if let Some(page_state) = extract_page_state_from_data(tool_name, &data) {
        result.insert(
            "structuredContent".to_string(),
            json!({
                "page_state": page_state,
                "data": data
            }),
        );
    }
    result.insert("isError".to_string(), json!(false));
    Value::Object(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AvatarScopeKind {
    None,
    ById,
    ByAvatarId,
}

fn avatar_scope_for_tool(tool_name: &str) -> AvatarScopeKind {
    match tool_name {
        "avk_avatar_launch"
        | "avk_avatar_stop"
        | "avk_avatar_clone"
        | "avk_tab_list"
        | "avk_tab_open"
        | "avk_tab_navigate"
        | "avk_cookie_list"
        | "avk_cookie_set"
        | "avk_storage_get"
        | "avk_screenshot"
        | "avk_agent_click"
        | "avk_agent_type"
        | "avk_agent_key"
        | "avk_eval_js"
        | "avk_replace_page"
        | "avk_proxy_seclusion"
        | "avk_proxy_rules_set"
        | "avk_proxy_traffic"
        | "avk_snapshot_freeze"
        | "avk_debug_procs"
        | "avk_debug_suspend"
        | "avk_debug_resume"
        | "avk_debug_modules"
        | "avk_debug_memory_map"
        | "avk_identity_verify"
        | "avk_dom_snapshot"
        | "avk_agent_act"
        | "avk_bookmark_list"
        | "avk_bookmark_add"
        | "avk_history_list"
        | "avk_extension_list"
        | "avk_cookie_export_netscape"
        | "avk_cookie_import_netscape"
        | "avk_snapshot_hot_freeze"
        | "avk_snapshot_hot_thaw"
        | "avk_debug_search_memory" => AvatarScopeKind::ById,

        "avk_library_apply"
        | "avk_prefs_get"
        | "avk_prefs_set"
        | "avk_cache_storage_list"
        | "avk_cache_storage_put"
        | "avk_cache_storage_delete"
        | "avk_indexeddb_list"
        | "avk_network_export_har"
        | "avk_page_pdf"
        | "avk_page_wait_for"
        | "avk_page_scroll"
        | "avk_page_emulate_media"
        | "avk_page_set_download_dir"
        | "avk_proxy_set_host_overrides"
        | "avk_proxy_set_blocked_hosts"
        | "avk_proxy_set_latency"
        | "avk_proxy_traffic_clear"
        | "avk_debug_metrics"
        | "avk_debug_extract_strings"
        | "avk_extension_install_archive"
        | "avk_storage_clear_browsing_data"
        | "avk_page_markdown"
        | "avk_page_structured_data"
        | "avk_page_semantic_tree"
        | "avk_page_state"
        | "avk_page_mirror_capture"
        | "avk_page_handle_dialog"
        | "avk_page_webmcp_list"
        | "avk_page_webmcp_call"
        | "avk_page_time_pump"
        | "avk_tab_activate"
        | "avk_agent_scroll_wheel"
        | "avk_debug_toggle_inpage_devtools"
        | "avk_proxy_set_resource_block"
        | "avk_proxy_set_ssrf_guard"
        | "avk_proxy_set_easylist"
        | "avk_proxy_set_rate_limit"
        | "avk_bidi_status"
        | "avk_bidi_raw" => AvatarScopeKind::ByAvatarId,

        _ => AvatarScopeKind::None,
    }
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn tool_error_result(message: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}

/// Normalize optional `avatar_id` alias to `id` for avatar-scoped Pumen commands.
fn normalize_avatar_id(mut map: Map<String, Value>) -> Value {
    if !map.contains_key("id") {
        if let Some(aid) = map.remove("avatar_id") {
            map.insert("id".to_string(), aid);
        }
    }
    Value::Object(map)
}

/// Normalize optional `id` alias to `avatar_id` for `avatar_id`-keyed Pumen commands.
fn ensure_avatar_id(mut map: Map<String, Value>) -> Value {
    if !map.contains_key("avatar_id") {
        if let Some(aid) = map.remove("id") {
            map.insert("avatar_id".to_string(), aid);
        }
    }
    Value::Object(map)
}

/// Map an MCP tool invocation `(tool_name, arguments)` to its exact `PumenRequest`.
pub fn map_tool_to_pumen(tool_name: &str, args: Value) -> Option<PumenRequest> {
    let map = match args {
        Value::Object(m) => m,
        _ => Map::new(),
    };

    let (command, params) = match tool_name {
        "avk_ping" => ("ping", Value::Object(map)),
        "avk_avatar_list" => ("avatar.list", Value::Object(map)),
        "avk_avatar_create_preset" => ("preset.create", Value::Object(map)),
        "avk_avatar_launch" => ("avatar.launch", normalize_avatar_id(map)),
        "avk_avatar_stop" => ("avatar.stop", normalize_avatar_id(map)),
        "avk_avatar_clone" => ("avatar.clone", normalize_avatar_id(map)),
        "avk_tab_list" => ("tab.list", normalize_avatar_id(map)),
        "avk_tab_open" => ("tab.open", normalize_avatar_id(map)),
        "avk_tab_navigate" => ("tab.navigate", normalize_avatar_id(map)),
        "avk_cookie_list" => ("cookie.list", normalize_avatar_id(map)),
        "avk_cookie_set" => {
            let mut m = match normalize_avatar_id(map) {
                Value::Object(o) => o,
                _ => Map::new(),
            };
            // Allow flat fields (name, value, domain, url, path, secure, httpOnly) as ergonomic sugar.
            if !m.contains_key("cookies") && !m.contains_key("cookie") && m.contains_key("name") {
                let mut cookie_obj = Map::new();
                for field in ["name", "value", "domain", "url", "path", "secure", "httpOnly", "sameSite", "expires"] {
                    if let Some(v) = m.remove(field) {
                        cookie_obj.insert(field.to_string(), v);
                    }
                }
                m.insert("cookie".to_string(), Value::Object(cookie_obj));
            }
            ("cookie.set", Value::Object(m))
        }
        "avk_storage_get" => ("storage.get", normalize_avatar_id(map)),
        "avk_screenshot" => ("debug.screenshot", normalize_avatar_id(map)),
        "avk_agent_click" => ("agent.click", normalize_avatar_id(map)),
        "avk_agent_type" => ("agent.type", normalize_avatar_id(map)),
        "avk_agent_key" => ("agent.key", normalize_avatar_id(map)),
        "avk_eval_js" => ("debug.eval", normalize_avatar_id(map)),
        "avk_replace_page" => ("debug.replace_page", normalize_avatar_id(map)),
        "avk_proxy_seclusion" => ("proxy.seclusion", normalize_avatar_id(map)),
        "avk_proxy_rules_set" => ("proxy.rules_set", normalize_avatar_id(map)),
        "avk_proxy_traffic" => ("proxy.traffic", normalize_avatar_id(map)),
        "avk_snapshot_freeze" => ("snapshot.freeze", normalize_avatar_id(map)),
        "avk_snapshot_restore" => ("snapshot.restore", Value::Object(map)),
        "avk_takeover_inspect" => ("takeover.inspect", Value::Object(map)),
        "avk_dispatch_url" => ("route.dispatch", Value::Object(map)),
        "avk_debug_procs" => ("debug.procs", normalize_avatar_id(map)),
        "avk_debug_suspend" => ("debug.suspend", normalize_avatar_id(map)),
        "avk_debug_resume" => ("debug.resume", normalize_avatar_id(map)),
        "avk_debug_modules" => ("debug.modules", normalize_avatar_id(map)),
        "avk_debug_memory_map" => ("debug.memory_map", normalize_avatar_id(map)),
        "avk_identity_verify" => ("identity.verify", normalize_avatar_id(map)),
        "avk_dom_snapshot" => ("agent.dom_snapshot", normalize_avatar_id(map)),
        "avk_agent_act" => ("agent.act", normalize_avatar_id(map)),
        "avk_bookmark_list" => ("bookmark.list", normalize_avatar_id(map)),
        "avk_bookmark_add" => ("bookmark.add", normalize_avatar_id(map)),
        "avk_history_list" => ("history.list", normalize_avatar_id(map)),
        "avk_extension_list" => ("extension.list", normalize_avatar_id(map)),
        "avk_cookie_export_netscape" => ("cookie.export_netscape", normalize_avatar_id(map)),
        "avk_cookie_import_netscape" => ("cookie.import_netscape", normalize_avatar_id(map)),
        "avk_library_list" => ("library.list", Value::Object(map)),
        "avk_library_apply" => ("library.apply", Value::Object(map)),
        "avk_discover_profiles" => ("takeover.discover_profiles", Value::Object(map)),
        "avk_snapshot_diff" => ("snapshot.diff", Value::Object(map)),
        "avk_snapshot_hot_freeze" => ("snapshot.hot_freeze", normalize_avatar_id(map)),
        "avk_snapshot_hot_thaw" => ("snapshot.hot_thaw", normalize_avatar_id(map)),
        "avk_debug_search_memory" => ("debug.search_memory", normalize_avatar_id(map)),
        "avk_prefs_get" => ("prefs.get", Value::Object(map)),
        "avk_prefs_set" => ("prefs.set", Value::Object(map)),
        "avk_home_deconstruct" => ("home.deconstruct", Value::Object(map)),
        "avk_home_transplant" => ("home.transplant", Value::Object(map)),
        "avk_avatar_batch_clone" => ("avatar.batch_clone", Value::Object(map)),
        "avk_avatar_batch_launch" => ("avatar.batch_launch", Value::Object(map)),
        "avk_avatar_batch_stop" => ("avatar.batch_stop", Value::Object(map)),
        "avk_avatar_batch_apply_library" => ("avatar.batch_apply_library", Value::Object(map)),
        "avk_cache_storage_list" => ("storage.cache_list", Value::Object(map)),
        "avk_cache_storage_put" => ("storage.cache_put", Value::Object(map)),
        "avk_cache_storage_delete" => ("storage.cache_delete", Value::Object(map)),
        "avk_indexeddb_list" => ("storage.indexeddb_list", Value::Object(map)),
        "avk_network_export_har" => ("network.export_har", Value::Object(map)),
        "avk_page_pdf" => ("page.pdf", Value::Object(map)),
        "avk_page_wait_for" => ("page.wait_for", Value::Object(map)),
        "avk_page_scroll" => ("page.scroll", Value::Object(map)),
        "avk_page_emulate_media" => ("page.emulate_media", Value::Object(map)),
        "avk_page_set_download_dir" => ("page.set_download_dir", Value::Object(map)),
        "avk_proxy_set_host_overrides" => ("proxy.set_host_overrides", Value::Object(map)),
        "avk_proxy_set_blocked_hosts" => ("proxy.set_blocked_hosts", Value::Object(map)),
        "avk_proxy_set_latency" => ("proxy.set_latency", Value::Object(map)),
        "avk_proxy_traffic_clear" => ("proxy.traffic_clear", Value::Object(map)),
        "avk_debug_metrics" => ("debug.metrics", Value::Object(map)),
        "avk_debug_extract_strings" => ("debug.extract_strings", Value::Object(map)),
        "avk_extension_install_archive" => ("extension.install_archive", Value::Object(map)),
        "avk_storage_clear_browsing_data" => ("storage.clear_browsing_data", Value::Object(map)),
        "avk_takeover_probe_binary" => ("takeover.probe_binary", Value::Object(map)),
        "avk_takeover_live_probe" => ("takeover.live_probe", Value::Object(map)),
        "avk_recipe_upsert" => ("recipe.upsert", Value::Object(map)),
        "avk_recipe_delete" => ("recipe.delete", Value::Object(map)),
        "avk_recipe_mobile_ua_presets" => ("recipe.mobile_ua_presets", Value::Object(map)),
        "avk_page_markdown" => ("page.markdown", ensure_avatar_id(map)),
        "avk_page_structured_data" => ("page.structured_data", ensure_avatar_id(map)),
        "avk_page_mirror_capture" => ("page.mirror_capture", ensure_avatar_id(map)),
        "avk_page_handle_dialog" => ("page.handle_dialog", ensure_avatar_id(map)),
        "avk_page_webmcp_list" => ("page.webmcp_list", ensure_avatar_id(map)),
        "avk_page_webmcp_call" => ("page.webmcp_call", ensure_avatar_id(map)),
        "avk_page_time_pump" => ("page.time_pump", ensure_avatar_id(map)),
        "avk_tab_activate" => ("tab.activate", ensure_avatar_id(map)),
        "avk_agent_scroll_wheel" => ("agent.scroll_wheel", ensure_avatar_id(map)),
        "avk_snapshot_visual_diff" => ("snapshot.visual_diff", ensure_avatar_id(map)),
        "avk_debug_toggle_inpage_devtools" => ("debug.toggle_inpage_devtools", ensure_avatar_id(map)),
        "avk_proxy_set_resource_block" => ("proxy.set_resource_block", ensure_avatar_id(map)),
        "avk_proxy_set_ssrf_guard" => ("proxy.set_ssrf_guard", ensure_avatar_id(map)),
        "avk_script_record_start" => ("script.record_start", Value::Object(map)),
        "avk_script_record_stop" => ("script.record_stop", Value::Object(map)),
        "avk_script_list" => ("script.list", Value::Object(map)),
        "avk_script_delete" => ("script.delete", Value::Object(map)),
        "avk_script_export" => ("script.export", Value::Object(map)),
        "avk_script_run" => ("script.run", Value::Object(map)),
        "avk_gateway_endpoints" => ("gateway.endpoints", ensure_avatar_id(map)),
        "avk_system_doctor" => ("system.doctor", Value::Object(map)),
        "avk_system_env_keys" => ("system.env_keys", Value::Object(map)),
        "avk_page_semantic_tree" => ("page.semantic_tree", ensure_avatar_id(map)),
        "avk_page_state" => ("page.state", ensure_avatar_id(map)),
        "avk_fast_fetch" => ("fast.fetch", Value::Object(map)),
        "avk_fast_session_list" => ("fast.session_list", Value::Object(map)),
        "avk_fast_session_clear" => ("fast.session_clear", Value::Object(map)),
        "avk_proxy_set_easylist" => ("proxy.set_easylist", ensure_avatar_id(map)),
        "avk_proxy_set_rate_limit" => ("proxy.set_rate_limit", ensure_avatar_id(map)),
        "avk_bidi_status" => ("bidi.status", ensure_avatar_id(map)),
        "avk_bidi_raw" => ("bidi.raw", ensure_avatar_id(map)),
        _ => return None,
    };

    Some(PumenRequest {
        command: command.to_string(),
        params,
    })
}

/// Run the MCP server over line-delimited JSON-RPC 2.0 on stdin/stdout.
/// Never writes logs to stdout so MCP clients receive pure JSON-RPC frames.
pub async fn run_stdio(server: Arc<McpServer>) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        if let Some(reply) = server.handle_raw_line(&line).await {
            stdout.write_all(reply.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

/// Start the MCP HTTP server bound strictly to `127.0.0.1:<port>`, serving `POST /mcp` and `GET /health`.
pub async fn start_http_server(
    server: Arc<McpServer>,
    port: u16,
) -> Result<(u16, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let actual_port = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let srv = server.clone();
            tokio::spawn(async move {
                let _ = handle_mcp_http_conn(stream, srv).await;
            });
        }
    });
    Ok((actual_port, handle))
}

/// Run the MCP HTTP server on `127.0.0.1:<port>` until Ctrl-C.
pub async fn run_http(server: Arc<McpServer>, port: u16) -> Result<()> {
    let (actual_port, handle) = start_http_server(server.clone(), port).await?;
    tracing::info!(
        "Avalokite MCP HTTP listening on http://127.0.0.1:{}/mcp (tier={})",
        actual_port,
        tier_label(server.tier())
    );
    let _ = tokio::signal::ctrl_c().await;
    handle.abort();
    Ok(())
}

async fn handle_mcp_http_conn(mut stream: TcpStream, server: Arc<McpServer>) -> Result<()> {
    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if raw.len() > 256 * 1024 {
            return Err(AvkError::SecurityBlocked("HTTP headers too large".into()));
        }
    }

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut content_len = 0usize;
    let mut host_ok = false;
    let mut req_session_id: Option<String> = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let key = k.trim();
            if key.eq_ignore_ascii_case("Content-Length") {
                content_len = v.trim().parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("Host") {
                let hv = v.trim().to_ascii_lowercase();
                if hv.starts_with("127.0.0.1") || hv.starts_with("localhost") {
                    host_ok = true;
                }
            } else if key.eq_ignore_ascii_case("Mcp-Session-Id") {
                let candidate = v.trim();
                if is_valid_session_id(candidate) {
                    req_session_id = Some(candidate.to_string());
                }
            }
        }
    }

    if !host_ok {
        let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 19\r\nConnection: close\r\n\r\nLoopback Host Only\n";
        let _ = stream.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < content_len && body.len() < 16 * 1024 * 1024 {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    if method == "OPTIONS" && path == "/mcp" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: http://127.0.0.1\r\nAccess-Control-Allow-Methods: POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Mcp-Session-Id\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    if method == "GET" && (path == "/health" || path == "/ping") {
        let info = json!({
            "ok": true,
            "server": MCP_SERVER_NAME,
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "version": APP_VERSION,
            "tier": tier_label(server.tier()),
            "active_sessions": server.session_store().len()
        });
        write_http_json(&mut stream, 200, &info, None).await?;
        return Ok(());
    }

    if method == "DELETE" && path == "/mcp" {
        let Some(sid) = req_session_id else {
            write_http_json(
                &mut stream,
                400,
                &json!({ "ok": false, "error": "missing or invalid Mcp-Session-Id header" }),
                None,
            )
            .await?;
            return Ok(());
        };
        if server.session_store().remove(&sid).is_some() {
            write_http_json(
                &mut stream,
                200,
                &json!({ "ok": true, "removed": true, "session_id": sid }),
                None,
            )
            .await?;
        } else {
            write_http_json(
                &mut stream,
                404,
                &json!({ "ok": false, "removed": false, "error": "session not found" }),
                None,
            )
            .await?;
        }
        return Ok(());
    }

    if method == "POST" && path == "/mcp" {
        let parsed: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                let err_val = jsonrpc_error(Value::Null, -32700, format!("parse error: {e}"));
                write_http_json(&mut stream, 400, &err_val, req_session_id.as_deref()).await?;
                return Ok(());
            }
        };
        let (reply_opt, resp_sid) = server
            .handle_jsonrpc_value_with_session(parsed, req_session_id.as_deref())
            .await;
        match reply_opt {
            Some(reply) => {
                write_http_json(&mut stream, 200, &reply, resp_sid.as_deref()).await?;
            }
            None => {
                let sid_hdr = resp_sid
                    .as_deref()
                    .map(|sid| format!("Mcp-Session-Id: {sid}\r\n"))
                    .unwrap_or_default();
                let resp = format!(
                    "HTTP/1.1 202 Accepted\r\n{sid_hdr}Content-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(resp.as_bytes()).await?;
            }
        }
        return Ok(());
    }

    write_http_json(
        &mut stream,
        404,
        &json!({ "error": "not found; send JSON-RPC 2.0 POST to /mcp" }),
        None,
    )
    .await?;
    Ok(())
}

async fn write_http_json<T: Serialize>(
    stream: &mut TcpStream,
    status: u16,
    body: &T,
    session_id: Option<&str>,
) -> Result<()> {
    let bytes = serde_json::to_vec(body)?;
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        _ => "Not Found",
    };
    let sid_hdr = session_id
        .map(|sid| format!("Mcp-Session-Id: {sid}\r\n"))
        .unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\n{sid_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

fn build_tool_catalog() -> Vec<McpToolDef> {
    struct RawToolDef {
        name: &'static str,
        pumen_command: &'static str,
        description: &'static str,
        input_schema: Value,
    }

    let raw = vec![
        RawToolDef {
            name: "avk_ping",
            pumen_command: "ping",
            description: "Check Avalokite runtime health, version, data root, kernels directory, and hook availability.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_avatar_list",
            pumen_command: "avatar.list",
            description: "List all configured browser avatars and their live runtime states (PID, CDP port, proxy port, memory).",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_avatar_create_preset",
            pumen_command: "preset.create",
            description: "Create a new avatar from one of the 4 official presets: headless, agent_headed, bare_chromium, or game_wasm.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Display name for the new avatar." },
                    "preset": {
                        "type": "string",
                        "enum": ["headless", "agent_headed", "bare_chromium", "game_wasm"],
                        "description": "Official preset identifier."
                    }
                },
                "required": ["name", "preset"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_launch",
            pumen_command: "avatar.launch",
            description: "Launch an avatar browser instance with isolated data dir, optional local micro-proxy, and CDP endpoint.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID to launch." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_stop",
            pumen_command: "avatar.stop",
            description: "Stop a running avatar browser process tree and its per-avatar micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID to stop." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_clone",
            pumen_command: "avatar.clone",
            description: "Clone an existing avatar profile (and optionally its home data files) into a fresh isolated avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Source avatar ID to clone." },
                    "name": { "type": "string", "description": "Optional name for the cloned avatar." },
                    "copy_home_files": { "type": "boolean", "default": true, "description": "Copy user-data profile files into the clone." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_tab_list",
            pumen_command: "tab.list",
            description: "List open page tabs of a running avatar via CDP.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_tab_open",
            pumen_command: "tab.open",
            description: "Open a new browser tab at the given URL inside a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "url": { "type": "string", "description": "URL to open in the new tab." }
                },
                "required": ["id", "url"]
            }),
        },
        RawToolDef {
            name: "avk_tab_navigate",
            pumen_command: "tab.navigate",
            description: "Navigate an existing tab (or first page tab) of a running avatar to a new URL.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "url": { "type": "string", "description": "Destination URL." },
                    "tab_id": { "type": "string", "description": "Optional specific CDP target/tab ID." }
                },
                "required": ["id", "url"]
            }),
        },
        RawToolDef {
            name: "avk_cookie_list",
            pumen_command: "cookie.list",
            description: "Read all live browser cookies from a running avatar via CDP.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_cookie_set",
            pumen_command: "cookie.set",
            description: "Inject one or more cookies into a running avatar via CDP. Pass 'cookies' array, 'cookie' object, or flat name/value/domain fields.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "cookie": { "type": "object", "description": "Single CDP cookie object (name, value, domain/url, path, secure, httpOnly)." },
                    "cookies": {
                        "type": "array",
                        "items": { "type": "object" },
                        "description": "Batch of CDP cookie objects."
                    },
                    "name": { "type": "string", "description": "Shortcut single-cookie name." },
                    "value": { "type": "string", "description": "Shortcut single-cookie value." },
                    "domain": { "type": "string", "description": "Shortcut single-cookie domain." },
                    "url": { "type": "string", "description": "Shortcut single-cookie URL." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_storage_get",
            pumen_command: "storage.get",
            description: "Read localStorage and sessionStorage for the current page origin of a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_screenshot",
            pumen_command: "debug.screenshot",
            description: "Capture a screenshot (PNG/JPEG/WebP) of a running avatar page without stealing desktop focus (auto-falls back to JPEG q=92 if PNG > 3 MiB).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID (or alias avatar_id)." },
                    "avatar_id": { "type": "string", "description": "Alias for id." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." },
                    "format": { "type": "string", "enum": ["png", "jpeg", "webp"], "default": "png" },
                    "quality": { "type": "integer", "minimum": 1, "maximum": 100, "description": "JPEG/WebP compression quality (1-100)." },
                    "full_page": { "type": "boolean", "default": false },
                    "auto_jpeg_fallback": { "type": "boolean", "default": true, "description": "Automatically fall back to JPEG quality 92 when PNG exceeds 3 MiB." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_agent_click",
            pumen_command: "agent.click",
            description: "Dispatch a non-stealing CDP mouse click at viewport coordinates (x, y) inside a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "x": { "type": "number", "description": "Viewport X coordinate in CSS pixels." },
                    "y": { "type": "number", "description": "Viewport Y coordinate in CSS pixels." },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id", "x", "y"]
            }),
        },
        RawToolDef {
            name: "avk_agent_type",
            pumen_command: "agent.type",
            description: "Dispatch non-stealing CDP text input into the currently focused element of a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "text": { "type": "string", "description": "Text string to type." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id", "text"]
            }),
        },
        RawToolDef {
            name: "avk_agent_key",
            pumen_command: "agent.key",
            description: "Dispatch a non-stealing CDP keyboard key event (e.g. Enter, Tab, Escape, Backspace).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "key": { "type": "string", "description": "Key name (e.g. Enter, Escape, Tab, ArrowDown)." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id", "key"]
            }),
        },
        RawToolDef {
            name: "avk_eval_js",
            pumen_command: "debug.eval",
            description: "Evaluate an arbitrary JavaScript expression inside a running avatar page context.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "expression": { "type": "string", "description": "JavaScript expression to evaluate." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id", "expression"]
            }),
        },
        RawToolDef {
            name: "avk_replace_page",
            pumen_command: "debug.replace_page",
            description: "Replace the live HTML document content of a running avatar tab in place.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "html": { "type": "string", "description": "Replacement HTML document markup." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id", "html"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_seclusion",
            pumen_command: "proxy.seclusion",
            description: "Toggle Seclusion (offline) mode on an avatar's local loopback micro-proxy without stopping the browser.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." },
                    "offline": { "type": "boolean", "description": "True to block all non-loopback traffic; false to resume." }
                },
                "required": ["id", "offline"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_rules_set",
            pumen_command: "proxy.rules_set",
            description: "Set programmable HTTP request/response/body rewrite rules for an avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." },
                    "rules": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "name": { "type": "string" },
                                "enabled": { "type": "boolean" },
                                "url_pattern": { "type": "string" },
                                "set_request_headers": { "type": "object" },
                                "set_response_headers": { "type": "object" },
                                "replace_status": { "type": "integer" },
                                "replace_content_type": { "type": "string" },
                                "replace_body": { "type": "string" }
                            }
                        },
                        "description": "Ordered list of RewriteRule objects."
                    }
                },
                "required": ["id", "rules"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_traffic",
            pumen_command: "proxy.traffic",
            description: "Retrieve recent HTTP/CONNECT traffic entries captured by a running avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "limit": { "type": "integer", "default": 50, "minimum": 1, "maximum": 1000 }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_snapshot_freeze",
            pumen_command: "snapshot.freeze",
            description: "Freeze an avatar's profile config, semantic state (tabs, cookies, storage), and optional profile files into a snapshot.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID to freeze." },
                    "name": { "type": "string", "description": "Snapshot display name." },
                    "include_files": { "type": "boolean", "default": true, "description": "Include profile data files on disk." },
                    "notes": { "type": "string", "description": "Optional snapshot notes." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_snapshot_restore",
            pumen_command: "snapshot.restore",
            description: "Thaw and restore a previously frozen snapshot back into its avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "snapshot_id": { "type": "string", "description": "Snapshot ID to restore." }
                },
                "required": ["snapshot_id"]
            }),
        },
        RawToolDef {
            name: "avk_takeover_inspect",
            pumen_command: "takeover.inspect",
            description: "Inspect an existing external or portable browser profile directory (cookies, bookmarks, extensions, ABE key, size).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dir": { "type": "string", "description": "Path to external browser user-data directory." }
                },
                "required": ["dir"]
            }),
        },
        RawToolDef {
            name: "avk_dispatch_url",
            pumen_command: "route.dispatch",
            description: "Dispatch a URL through protocol routing rules (or directly into a specific avatar_id), auto-launching or opening a tab.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "URL or custom-scheme link to dispatch." },
                    "avatar_id": { "type": "string", "description": "Optional target avatar ID overriding route rules." }
                },
                "required": ["url"]
            }),
        },
        RawToolDef {
            name: "avk_debug_procs",
            pumen_command: "debug.procs",
            description: "Inspect the live OS process tree (PID, PPID, memory) belonging to a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_suspend",
            pumen_command: "debug.suspend",
            description: "Suspend all processes in a running avatar's process tree to freeze CPU usage.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_resume",
            pumen_command: "debug.resume",
            description: "Resume a previously suspended avatar process tree.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_modules",
            pumen_command: "debug.modules",
            description: "Inspect loaded DLL/shared modules of a process strictly inside a managed avatar's process tree.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "pid": { "type": "integer", "description": "Optional child PID inside the avatar's process tree." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_memory_map",
            pumen_command: "debug.memory_map",
            description: "Inspect virtual memory regions of a process strictly inside a managed avatar's process tree.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "pid": { "type": "integer", "description": "Optional child PID inside the avatar's process tree." },
                    "limit": { "type": "integer", "default": 64, "minimum": 1, "maximum": 1024 }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_identity_verify",
            pumen_command: "identity.verify",
            description: "Probe a live running avatar tab and compare observed browser identity (UA, timezone, language, hardware, screen, WebGL, webdriver, fonts, battery) against configured IdentityComponent.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_dom_snapshot",
            pumen_command: "agent.dom_snapshot",
            description: "Capture a compact AI-Agent structured DOM snapshot with stable data-avk-ref IDs (e1, e2, ...) and visible text excerpt.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." },
                    "max_nodes": { "type": "integer", "default": 120, "minimum": 1, "maximum": 500 }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_agent_act",
            pumen_command: "agent.act",
            description: "Locate a DOM element by data-avk-ref (e.g. 'e1') or CSS selector (piercing Shadow DOM and same-origin iframes) and dispatch a non-stealing CDP action (15 actions, optional smooth Bezier/paced mode and actionability auto-wait).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID (or alias avatar_id)." },
                    "avatar_id": { "type": "string", "description": "Alias for id." },
                    "target": { "type": "string", "description": "Element ref ID (e.g. 'e1') or CSS selector (optional for back/forward/reload)." },
                    "action": {
                        "type": "string",
                        "enum": [
                            "click", "double_click", "right_click", "hover", "focus",
                            "type", "fill", "press", "select_option", "check", "uncheck",
                            "upload_file", "back", "forward", "reload"
                        ],
                        "description": "Action to perform on the target element or page."
                    },
                    "text": { "type": "string", "description": "Text to type/fill or key combo for 'press' (e.g. 'Control+A', 'Enter')." },
                    "value": { "type": "string", "description": "Option value/label for 'select_option' or text value for 'fill'." },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Local filesystem paths for 'upload_file'."
                    },
                    "smooth": { "type": "boolean", "default": false, "description": "Use Fitts' law cubic Bezier mouse trajectories and paced typing." },
                    "wait_actionable": { "type": "boolean", "default": false, "description": "Auto-wait for visibility, enabled state, 2-rAF layout stability, and hit-target readiness." },
                    "timeout_ms": { "type": "integer", "default": 5000, "minimum": 100, "maximum": 30000, "description": "Actionability wait timeout in milliseconds." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["id", "action"]
            }),
        },
        RawToolDef {
            name: "avk_bookmark_list",
            pumen_command: "bookmark.list",
            description: "List flattened bookmarks stored in an avatar's Chromium Default/Bookmarks file.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_bookmark_add",
            pumen_command: "bookmark.add",
            description: "Add a bookmark into an avatar's Chromium Default/Bookmarks file.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." },
                    "folder": { "type": "string", "default": "bookmark_bar", "description": "Target bookmark folder path (e.g. 'bookmark_bar/AI')." },
                    "name": { "type": "string", "description": "Bookmark title." },
                    "url": { "type": "string", "description": "Bookmark URL." }
                },
                "required": ["id", "name", "url"]
            }),
        },
        RawToolDef {
            name: "avk_history_list",
            pumen_command: "history.list",
            description: "Safely read browsing history and top visited domains from a non-locking copy of an avatar's Chromium History SQLite DB.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." },
                    "query": { "type": "string", "description": "Optional case-insensitive URL/title substring filter." },
                    "limit": { "type": "integer", "default": 200, "minimum": 1, "maximum": 10000 }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_extension_list",
            pumen_command: "extension.list",
            description: "List and inspect unpacked and profile-installed browser extensions configured on an avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_cookie_export_netscape",
            pumen_command: "cookie.export_netscape",
            description: "Export all live CDP cookies from a running avatar in standard Netscape cookies.txt format.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_cookie_import_netscape",
            pumen_command: "cookie.import_netscape",
            description: "Parse a Netscape cookies.txt string and inject the cookies into a running avatar via CDP.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "text": { "type": "string", "description": "Netscape cookies.txt formatted content." }
                },
                "required": ["id", "text"]
            }),
        },
        RawToolDef {
            name: "avk_library_list",
            pumen_command: "library.list",
            description: "List built-in and custom Component Library templates (identity, network, script, rewrite).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["identity", "network", "script", "rewrite"],
                        "description": "Optional component template kind filter."
                    }
                }
            }),
        },
        RawToolDef {
            name: "avk_library_apply",
            pumen_command: "library.apply",
            description: "Apply a Component Library template onto an avatar profile (and hot-update live micro-proxy rules if running).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Target avatar ID." },
                    "template_id": { "type": "string", "description": "Component Library template ID to apply." }
                },
                "required": ["avatar_id", "template_id"]
            }),
        },
        RawToolDef {
            name: "avk_discover_profiles",
            pumen_command: "takeover.discover_profiles",
            description: "Auto-discover existing desktop browser profiles on disk (Chrome, Edge, Firefox) strictly read-only.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_snapshot_diff",
            pumen_command: "snapshot.diff",
            description: "Compare two persisted semantic snapshots and return added/removed tabs, added/removed/modified cookies, and storage origin diffs.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "snapshot_a": { "type": "string", "description": "Baseline snapshot ID." },
                    "snapshot_b": { "type": "string", "description": "Comparison snapshot ID." }
                },
                "required": ["snapshot_a", "snapshot_b"]
            }),
        },
        RawToolDef {
            name: "avk_snapshot_hot_freeze",
            pumen_command: "snapshot.hot_freeze",
            description: "Capture a live semantic snapshot and immediately suspend the avatar's OS process tree.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "name": { "type": "string", "description": "Optional snapshot name." },
                    "include_files": { "type": "boolean", "default": false, "description": "Also back up profile files on disk." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_snapshot_hot_thaw",
            pumen_command: "snapshot.hot_thaw",
            description: "Resume a suspended avatar process tree and optionally restore a specific snapshot.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Avatar ID." },
                    "snapshot_id": { "type": "string", "description": "Optional snapshot ID to restore after resuming." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_search_memory",
            pumen_command: "debug.search_memory",
            description: "Perform a bounded read-only ASCII or hex pattern search strictly inside a managed avatar's process tree (Anti-Cheat guarded).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Running avatar ID." },
                    "query": { "type": "string", "description": "ASCII text or hex byte sequence to search for." },
                    "pid": { "type": "integer", "description": "Optional child PID inside the avatar's process tree." },
                    "hex_mode": { "type": "boolean", "default": false, "description": "Interpret query as hex bytes (e.g. '41 56 4b')." },
                    "max_matches": { "type": "integer", "default": 32, "minimum": 1, "maximum": 64 }
                },
                "required": ["id", "query"]
            }),
        },
        RawToolDef {
            name: "avk_prefs_get",
            pumen_command: "prefs.get",
            description: "Read structured Chromium Default/Preferences summary or a specific dot-separated preference path offline.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "dot_path": { "type": "string", "description": "Optional dot-separated JSON path (e.g. 'browser.show_home_button')." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_prefs_set",
            pumen_command: "prefs.set",
            description: "Atomically patch Chromium Default/Preferences (structured fields and/or custom dot-paths) while preserving all unrelated keys.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "patch": {
                        "type": "object",
                        "description": "ChromiumPrefsPatch object (homepage, download_dir, spellcheck_enabled, do_not_track, accept_languages, autofill_enabled, password_manager_enabled, translate_enabled, custom_paths)."
                    }
                },
                "required": ["avatar_id", "patch"]
            }),
        },
        RawToolDef {
            name: "avk_home_deconstruct",
            pumen_command: "home.deconstruct",
            description: "Inspect an avatar's data_dir or an external browser profile directory read-only into typed physical component slices.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID whose home directory to deconstruct." },
                    "source_dir": { "type": "string", "description": "External browser profile directory path to deconstruct." }
                }
            }),
        },
        RawToolDef {
            name: "avk_home_transplant",
            pumen_command: "home.transplant",
            description: "Safely transplant selected physical profile slices (bookmarks, preferences, extensions, local_storage, indexed_db, cache, history, cookies_db) into a target avatar without mutating the source.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "source_avatar_id": { "type": "string", "description": "Source avatar ID." },
                    "source_dir": { "type": "string", "description": "Alternative external source profile directory." },
                    "target_avatar_id": { "type": "string", "description": "Target avatar ID." },
                    "slices": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["bookmarks", "preferences", "extensions", "local_storage", "indexed_db", "cache", "history", "cookies_db"]
                        },
                        "description": "Physical home slices to transplant."
                    },
                    "force": { "type": "boolean", "default": false, "description": "Allow transplanting into a currently running avatar with a warning." }
                },
                "required": ["target_avatar_id", "slices"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_batch_clone",
            pumen_command: "avatar.batch_clone",
            description: "Clone a source avatar N times (clamped 1..=20) with unique names, isolated data dirs, and optional home data copy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "source_avatar_id": { "type": "string", "description": "Source avatar ID to clone." },
                    "count": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Number of clones to create (1..=20)." },
                    "name_prefix": { "type": "string", "description": "Optional name prefix for cloned avatars." },
                    "copy_data": { "type": "boolean", "default": true, "description": "Copy physical home profile files into each clone." }
                },
                "required": ["source_avatar_id", "count"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_batch_launch",
            pumen_command: "avatar.batch_launch",
            description: "Launch multiple avatars and return per-avatar launch results ({ id, ok, pid, error }).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "List of avatar IDs to launch."
                    }
                },
                "required": ["avatar_ids"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_batch_stop",
            pumen_command: "avatar.batch_stop",
            description: "Stop multiple avatars and return per-avatar stop results (including ephemeral_recycled status).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "List of avatar IDs to stop."
                    }
                },
                "required": ["avatar_ids"]
            }),
        },
        RawToolDef {
            name: "avk_avatar_batch_apply_library",
            pumen_command: "avatar.batch_apply_library",
            description: "Apply a Component Library template across multiple avatars in one call.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Target avatar IDs."
                    },
                    "template_id": { "type": "string", "description": "Component Library template ID to apply." }
                },
                "required": ["avatar_ids", "template_id"]
            }),
        },
        RawToolDef {
            name: "avk_cache_storage_list",
            pumen_command: "storage.cache_list",
            description: "Inspect live Cache Storage caches and cached response entries for the active origin of a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "origin": { "type": "string", "description": "Optional security origin override (defaults to active page origin)." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_cache_storage_put",
            pumen_command: "storage.cache_put",
            description: "Inject or replace a cached HTTP response inside a running avatar's live Cache Storage.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "cache_name": { "type": "string", "description": "Target Cache Storage name." },
                    "url": { "type": "string", "description": "Request URL key stored in cache." },
                    "status": { "type": "integer", "default": 200, "minimum": 200, "maximum": 599 },
                    "content_type": { "type": "string", "default": "text/plain; charset=utf-8" },
                    "body": { "type": "string", "description": "Cached response body text." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id", "cache_name", "url", "body"]
            }),
        },
        RawToolDef {
            name: "avk_cache_storage_delete",
            pumen_command: "storage.cache_delete",
            description: "Delete a specific URL entry from a named Cache Storage in a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "cache_name": { "type": "string", "description": "Cache Storage name." },
                    "url": { "type": "string", "description": "Cached request URL to delete." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id", "cache_name", "url"]
            }),
        },
        RawToolDef {
            name: "avk_indexeddb_list",
            pumen_command: "storage.indexeddb_list",
            description: "List live IndexedDB databases, versions, object stores, and indexes for a running avatar's origin.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "origin": { "type": "string", "description": "Optional security origin override." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_network_export_har",
            pumen_command: "network.export_har",
            description: "Export active page navigation and resource timings as a standard HAR 1.2 JSON archive.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_pdf",
            pumen_command: "page.pdf",
            description: "Print the active page of a running avatar to PDF via CDP Page.printToPDF (returns pdf_base64 and byte_len).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "landscape": { "type": "boolean", "default": false },
                    "print_background": { "type": "boolean", "default": true },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_wait_for",
            pumen_command: "page.wait_for",
            description: "Smart wait until lifecycle/network state (domcontentloaded, load, networkidle, networkalmostidle, settled), CSS selector, text substring, URL substring, and/or custom JS predicate matches.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "wait_until": {
                        "type": "string",
                        "enum": ["domcontentloaded", "load", "networkidle", "networkalmostidle", "settled"],
                        "description": "Optional lifecycle/network quiescence wait condition."
                    },
                    "selector": { "type": "string", "description": "CSS selector to wait for." },
                    "text": { "type": "string", "description": "Visible text substring to wait for." },
                    "url_contains": { "type": "string", "description": "URL substring to wait for." },
                    "wait_script": { "type": "string", "description": "Custom JavaScript expression that must evaluate to a truthy value." },
                    "timeout_ms": { "type": "integer", "default": 5000, "minimum": 100, "maximum": 30000 },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_scroll",
            pumen_command: "page.scroll",
            description: "Scroll an element (by data-avk-ref or CSS selector) into view or scroll the window by absolute (x, y) or relative (delta_x, delta_y).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "delta_x": { "type": "number" },
                    "delta_y": { "type": "number" },
                    "selector": { "type": "string", "description": "Element ref ID or CSS selector to scroll into view." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_emulate_media",
            pumen_command: "page.emulate_media",
            description: "Emulate CSS media type (screen/print) and media features (prefers-color-scheme, prefers-reduced-motion) on a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "media": { "type": "string", "description": "Media type (e.g. 'screen', 'print', '')." },
                    "color_scheme": { "type": "string", "enum": ["light", "dark", "no-preference"] },
                    "reduced_motion": { "type": "string", "enum": ["reduce", "no-preference"] },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_set_download_dir",
            pumen_command: "page.set_download_dir",
            description: "Configure an isolated downloads directory for an avatar and apply it live via CDP if running.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "download_path": { "type": "string", "description": "Target directory path for browser downloads." }
                },
                "required": ["avatar_id", "download_path"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_host_overrides",
            pumen_command: "proxy.set_host_overrides",
            description: "Configure per-avatar virtual /etc/hosts overrides (host -> ip:port) and hot-apply to the avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "host_overrides": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Map of hostname (or wildcard) to target ip[:port]."
                    }
                },
                "required": ["avatar_id", "host_overrides"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_blocked_hosts",
            pumen_command: "proxy.set_blocked_hosts",
            description: "Configure per-avatar wildcard host blocklist patterns and hot-apply to the avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "blocked_hosts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Wildcard host patterns to block with 403 Forbidden."
                    }
                },
                "required": ["avatar_id", "blocked_hosts"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_latency",
            pumen_command: "proxy.set_latency",
            description: "Configure simulated per-avatar proxy network latency in milliseconds (0 disables) and hot-apply if running.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "latency_ms": { "type": "integer", "minimum": 0, "maximum": 10000 }
                },
                "required": ["avatar_id", "latency_ms"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_traffic_clear",
            pumen_command: "proxy.traffic_clear",
            description: "Clear the ring-buffer traffic log captured by a running avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_metrics",
            pumen_command: "debug.metrics",
            description: "Collect live OS process tree resource metrics (process count, threads, working set MB, private MB) for a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_debug_extract_strings",
            pumen_command: "debug.extract_strings",
            description: "Extract deduplicated printable ASCII and UTF-16LE strings strictly inside a managed avatar's process tree (FullAdmin, Anti-Cheat guarded).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "pid": { "type": "integer", "description": "Optional child PID inside the avatar's process tree." },
                    "min_len": { "type": "integer", "default": 6, "minimum": 4, "maximum": 64 },
                    "max_results": { "type": "integer", "default": 100, "minimum": 1, "maximum": 200 }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_extension_install_archive",
            pumen_command: "extension.install_archive",
            description: "Install a Chrome/Chromium .crx (CRX2/CRX3) or .zip extension archive into an avatar's isolated avk_extensions directory with Zip-Slip protection and register it in extension_dirs.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Target avatar ID." },
                    "archive_path": { "type": "string", "description": "Local filesystem path to a .crx or .zip extension archive." }
                },
                "required": ["avatar_id", "archive_path"]
            }),
        },
        RawToolDef {
            name: "avk_storage_clear_browsing_data",
            pumen_command: "storage.clear_browsing_data",
            description: "Granularly clear cookies, HTTP cache, and/or origin storage (localStorage, sessionStorage, IndexedDB, Cache Storage, Service Workers) on a running avatar via CDP.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "clear_cookies": { "type": "boolean", "default": true, "description": "Clear all browser cookies." },
                    "clear_cache": { "type": "boolean", "default": true, "description": "Clear browser HTTP cache." },
                    "clear_storage": { "type": "boolean", "default": false, "description": "Clear origin storage (localStorage, sessionStorage, IndexedDB, Cache Storage, Service Workers)." },
                    "origin": { "type": "string", "description": "Optional security origin override for storage clearing (defaults to active page origin)." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_takeover_probe_binary",
            pumen_command: "takeover.probe_binary",
            description: "Strictly read-only universal browser binary/folder static prober: detects engine family (chromium, dualcore_chromium, electron_cef, gecko, webkit, unknown), matches built-in/custom recipes, and synthesizes a usable AdapterRecipe.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to a browser executable (.exe) or portable browser installation folder." }
                },
                "required": ["path"]
            }),
        },
        RawToolDef {
            name: "avk_takeover_live_probe",
            pumen_command: "takeover.live_probe",
            description: "Run a safe, isolated ~4-second temp-dir live takeover probe inside a Windows Job Object to verify process launch, loopback CDP /json/version connectivity, and User-Agent override (never touches user profiles; Anti-Cheat guarded).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "executable_path": { "type": "string", "description": "Path to the browser executable (.exe) to probe." },
                    "isolate_env_dirs": { "type": "boolean", "description": "Redirect LOCALAPPDATA/APPDATA/TEMP into the ephemeral probe folder (defaults to static probe recommendation)." }
                },
                "required": ["executable_path"]
            }),
        },
        RawToolDef {
            name: "avk_recipe_upsert",
            pumen_command: "recipe.upsert",
            description: "Create or update a custom universal browser takeover AdapterRecipe persisted in SQLite.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "recipe": {
                        "type": "object",
                        "description": "AdapterRecipe object (requires id and name; optional kernel_kind, detect_exe_names, flags, isolate_env_dirs, recommend_local_proxy, default_mobile_ua)."
                    }
                },
                "required": ["recipe"]
            }),
        },
        RawToolDef {
            name: "avk_recipe_delete",
            pumen_command: "recipe.delete",
            description: "Delete a user-defined custom browser takeover AdapterRecipe by ID.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Custom recipe ID to delete." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_recipe_mobile_ua_presets",
            pumen_command: "recipe.mobile_ua_presets",
            description: "List reusable mobile User-Agent and viewport emulation presets across browser engines.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_page_markdown",
            pumen_command: "page.markdown",
            description: "Extract clean, non-mutating DOM-to-Markdown from a running avatar tab with Shadow DOM, same-origin iframe traversal, clutter pruning, optional Accept: text/markdown content negotiation, and UTF-8 safe truncation.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "strip_mode": {
                        "type": "string",
                        "enum": ["clutter", "shell", "none"],
                        "default": "clutter",
                        "description": "Boilerplate stripping mode (clutter strips nav/footer/ads, shell strips chrome only, none preserves raw DOM)."
                    },
                    "selector": { "type": "string", "description": "Optional CSS selector or data-avk-ref subtree root." },
                    "max_bytes": { "type": "integer", "default": 65536, "minimum": 512, "maximum": 524288, "description": "Maximum UTF-8 output byte budget." },
                    "include_frames": { "type": "boolean", "default": false, "description": "Recursively traverse accessible same-origin iframes." },
                    "prefer_content_negotiation": { "type": "boolean", "default": false, "description": "Prefer server-negotiated text/markdown when available." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_structured_data",
            pumen_command: "page.structured_data",
            description: "Extract structured page metadata in a single pass: JSON-LD, HTML5 Microdata, OpenGraph, Twitter Card, meta tags, canonical/icon links, and alternates.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_mirror_capture",
            pumen_command: "page.mirror_capture",
            description: "Capture a read-only forensic offline site mirror (index.html, snapshot.mhtml, assets/, mirror-manifest.json) with SHA-256 digests and MIME vs magic-byte authenticity checks.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "out_dir": { "type": "string", "description": "Optional output directory path (defaults to avatar mirrors folder)." },
                    "max_assets": { "type": "integer", "default": 64, "minimum": 1, "maximum": 500, "description": "Maximum number of sub-resources to save." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_handle_dialog",
            pumen_command: "page.handle_dialog",
            description: "Accept or dismiss an active JavaScript dialog (alert/confirm/prompt/beforeunload) or arm automatic handling for upcoming dialogs.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "accept": { "type": "boolean", "default": true, "description": "True to accept/OK the dialog; false to dismiss/Cancel." },
                    "prompt_text": { "type": "string", "description": "Optional text to enter into a JS prompt() dialog." },
                    "arm_upcoming": { "type": "boolean", "default": false, "description": "Arm an automatic handler for the next upcoming JS dialog." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_webmcp_list",
            pumen_command: "page.webmcp_list",
            description: "Discover WebMCP tools registered by the active web page via navigator.modelContext.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_webmcp_call",
            pumen_command: "page.webmcp_call",
            description: "Invoke a WebMCP tool exposed by the active web page via navigator.modelContext.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "tool_name": { "type": "string", "description": "Registered WebMCP tool name on the page." },
                    "arguments": { "type": "object", "description": "JSON arguments object passed to the WebMCP tool." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id", "tool_name"]
            }),
        },
        RawToolDef {
            name: "avk_page_time_pump",
            pumen_command: "page.time_pump",
            description: "Advance the deterministic frozen clock and flush queued requestAnimationFrame callbacks via window.__avkPump(dt_ms, frames), and optionally reseed Math.random.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID with deterministic_freeze enabled." },
                    "dt_ms": { "type": "number", "default": 16, "description": "Virtual milliseconds to advance per frame." },
                    "frames": { "type": "integer", "default": 1, "minimum": 1, "maximum": 1000, "description": "Number of animation frames to pump." },
                    "reseed": { "type": "integer", "description": "Optional new Mulberry32 PRNG seed passed to window.__avkReseed." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_tab_activate",
            pumen_command: "tab.activate",
            description: "Bring a specific browser tab target to the foreground inside a running avatar via CDP.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "CDP target/tab ID to activate." }
                },
                "required": ["avatar_id", "tab_id"]
            }),
        },
        RawToolDef {
            name: "avk_agent_scroll_wheel",
            pumen_command: "agent.scroll_wheel",
            description: "Dispatch non-stealing CDP mouse-wheel scroll events at (x, y) with optional smooth platform-notch acceleration/deceleration.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "x": { "type": "number", "default": 400, "description": "Viewport X coordinate for wheel event." },
                    "y": { "type": "number", "default": 300, "description": "Viewport Y coordinate for wheel event." },
                    "delta_x": { "type": "number", "default": 0, "description": "Horizontal wheel delta in CSS pixels." },
                    "delta_y": { "type": "number", "default": 300, "description": "Vertical wheel delta in CSS pixels (positive scrolls down)." },
                    "smooth": { "type": "boolean", "default": true, "description": "Emit smooth paced multi-notch wheel bursts." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_snapshot_visual_diff",
            pumen_command: "snapshot.visual_diff",
            description: "Compute a quantitative 64x40 coarse RGB+luma pixel diff between two base64-encoded PNG/JPEG screenshots with blank-frame detection and top hotspots.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Optional avatar ID context." },
                    "image_a_base64": { "type": "string", "description": "Baseline screenshot encoded in base64 (PNG/JPEG)." },
                    "image_b_base64": { "type": "string", "description": "Comparison screenshot encoded in base64 (PNG/JPEG)." }
                },
                "required": ["image_a_base64", "image_b_base64"]
            }),
        },
        RawToolDef {
            name: "avk_debug_toggle_inpage_devtools",
            pumen_command: "debug.toggle_inpage_devtools",
            description: "Toggle the Shadow-DOM-isolated Material 3 In-Page Floating DevTools overlay (Console/Network/Storage/DOM Picker/Identity HUD) inside a running avatar tab.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "enable": { "type": "boolean", "description": "True to mount/show, false to hide/disable (omit to toggle)." },
                    "persist": { "type": "boolean", "default": false, "description": "Also persist auto-injection across navigations." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_resource_block",
            pumen_command: "proxy.set_resource_block",
            description: "Configure per-avatar resource-type blocking (e.g. image, stylesheet, font, media, beacon) and hot-apply to the running avatar via CDP/network rules.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "blocked_resource_types": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Resource types to block (e.g. ['image', 'font', 'media']; empty array clears)."
                    }
                },
                "required": ["avatar_id", "blocked_resource_types"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_ssrf_guard",
            pumen_command: "proxy.set_ssrf_guard",
            description: "Configure post-DNS SSRF egress protection (blocking loopback, RFC1918, link-local, CGNAT, ULA, and optional custom CIDRs) on an avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "block_private_networks": { "type": "boolean", "description": "True to block private/loopback/link-local IP egress after DNS resolution." },
                    "blocked_cidrs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional extra IPv4/IPv6 CIDR deny rules (e.g. ['10.0.0.0/8', 'fc00::/7'])."
                    }
                },
                "required": ["avatar_id", "block_private_networks"]
            }),
        },
        RawToolDef {
            name: "avk_script_record_start",
            pumen_command: "script.record_start",
            description: "Start recording subsequent Pumen actions into a deterministic zero-token replay script with automatic $AVK_* reverse secret scrubbing.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Optional avatar ID scope for recording." },
                    "name": { "type": "string", "description": "Optional display name for the recorded script." },
                    "description": { "type": "string", "description": "Optional script description." }
                }
            }),
        },
        RawToolDef {
            name: "avk_script_record_stop",
            pumen_command: "script.record_stop",
            description: "Stop the active action recording session, reverse-scrub any $AVK_* secret literals, and optionally persist the RecordedScript in SQLite.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "save": { "type": "boolean", "default": true, "description": "Persist the recorded script in SQLite." },
                    "name": { "type": "string", "description": "Optional override name when saving." },
                    "description": { "type": "string", "description": "Optional override description when saving." }
                }
            }),
        },
        RawToolDef {
            name: "avk_script_list",
            pumen_command: "script.list",
            description: "List all saved deterministic replay scripts with step counts and read-only safety flags.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_script_delete",
            pumen_command: "script.delete",
            description: "Delete a saved deterministic replay script by ID.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "RecordedScript ID to delete." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_script_export",
            pumen_command: "script.export",
            description: "Export a saved RecordedScript as a standalone zero-dependency Node.js (ESM) or Python 3 deterministic replay script.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "RecordedScript ID to export." },
                    "format": {
                        "type": "string",
                        "enum": ["js", "python"],
                        "default": "js",
                        "description": "Target export language ('js' or 'python')."
                    },
                    "pumen_port": { "type": "integer", "default": 17890, "description": "Default Pumen daemon loopback port embedded in the script." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_script_run",
            pumen_command: "script.run",
            description: "Deterministically replay a saved RecordedScript without LLM tokens, resolving $AVK_* placeholders at execution time.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "RecordedScript ID to replay." },
                    "avatar_id": { "type": "string", "description": "Optional avatar ID overriding recorded avatar targets." },
                    "read_only": { "type": "boolean", "default": false, "description": "Refuse to replay any non-read-only mutating step." },
                    "stop_on_error": { "type": "boolean", "default": true, "description": "Abort replay immediately on the first failed step." }
                },
                "required": ["id"]
            }),
        },
        RawToolDef {
            name: "avk_gateway_endpoints",
            pumen_command: "gateway.endpoints",
            description: "List single-port loopback CDP Gateway HTTP/WebSocket endpoints (/cdp/<avatar_id>/...) for running avatars.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Optional specific avatar ID to filter endpoints." }
                }
            }),
        },
        RawToolDef {
            name: "avk_system_doctor",
            pumen_command: "system.doctor",
            description: "Run offline environment, SQLite storage, kernel discovery, and runtime health diagnostics.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_system_env_keys",
            pumen_command: "system.env_keys",
            description: "List sorted names (NEVER values) of AVK_* environment variables currently defined in the daemon process for secret placeholder substitution.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_page_semantic_tree",
            pumen_command: "page.semantic_tree",
            description: "Extract a compact, LLM-optimized semantic accessibility/DOM tree with stable refs, roles, labels, and optional link URLs from a running avatar tab.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "max_bytes": { "type": "integer", "default": 32768, "minimum": 512, "maximum": 524288, "description": "Maximum UTF-8 byte budget for the semantic tree output." },
                    "include_urls": { "type": "boolean", "default": true, "description": "Include href/action URLs on interactive elements." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_page_state",
            pumen_command: "page.state",
            description: "Inspect the current active page state (URL, title, HTTP status code, readyState, and document metadata) of a running avatar tab.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "tab_id": { "type": "string", "description": "Optional specific tab ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_fast_fetch",
            pumen_command: "fast.fetch",
            description: "Browserless fast HTTP/HTTPS fetch with Markdown/structured extraction, content negotiation, optional SSRF private-network blocking, EasyList filtering, cookie session persistence, and per-host rate limiting.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Target HTTP or HTTPS URL to fetch." },
                    "mode": {
                        "type": "string",
                        "enum": ["markdown", "structured", "html", "raw"],
                        "default": "markdown",
                        "description": "Extraction mode for the fetched response."
                    },
                    "strip_mode": {
                        "type": "string",
                        "enum": ["clutter", "shell", "none"],
                        "default": "clutter",
                        "description": "HTML boilerplate stripping mode."
                    },
                    "max_bytes": { "type": "integer", "default": 65536, "minimum": 512, "maximum": 2097152, "description": "Maximum UTF-8 response/output byte budget." },
                    "prefer_markdown": { "type": "boolean", "default": true, "description": "Send Accept: text/markdown preference for content negotiation." },
                    "user_agent": { "type": "string", "description": "Optional User-Agent header override." },
                    "headers": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Optional extra HTTP request headers."
                    },
                    "proxy_url": { "type": "string", "description": "Optional HTTP/HTTPS upstream proxy URL." },
                    "block_private_networks": { "type": "boolean", "default": true, "description": "Block loopback/RFC1918/link-local SSRF targets after DNS resolution." },
                    "blocked_cidrs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional additional IPv4/IPv6 CIDR deny rules."
                    },
                    "easylist_enabled": { "type": "boolean", "default": false, "description": "Enable EasyList tracker/ad URL filtering." },
                    "easylist_rules": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional custom EasyList filter rules."
                    },
                    "session_id": { "type": "string", "description": "Optional cookie-jar session ID for stateful fast fetches." },
                    "rate_limit_ms": { "type": "integer", "minimum": 0, "description": "Minimum per-host request spacing in milliseconds." },
                    "insecure_tls": { "type": "boolean", "default": false, "description": "Allow self-signed or invalid TLS certificates (testing only)." },
                    "timeout_ms": { "type": "integer", "default": 15000, "minimum": 500, "maximum": 120000, "description": "HTTP request timeout in milliseconds." }
                },
                "required": ["url"]
            }),
        },
        RawToolDef {
            name: "avk_fast_session_list",
            pumen_command: "fast.session_list",
            description: "List active browserless fast-fetch cookie sessions and their cookie counts.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RawToolDef {
            name: "avk_fast_session_clear",
            pumen_command: "fast.session_clear",
            description: "Clear a specific fast-fetch cookie session (or all sessions when session_id is omitted).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": { "type": "string", "description": "Optional session ID to clear; omit to clear all sessions." }
                }
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_easylist",
            pumen_command: "proxy.set_easylist",
            description: "Enable or disable EasyList ad/tracker filtering (with optional custom rules and built-in tracker list) on an avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "enabled": { "type": "boolean", "description": "True to enable EasyList filtering; false to disable." },
                    "rules": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional EasyList filter rules (e.g. ['||ads.example.com^'])."
                    },
                    "use_builtin_trackers": { "type": "boolean", "description": "Include Avalokite's built-in tracker blocklist." }
                },
                "required": ["avatar_id", "enabled"]
            }),
        },
        RawToolDef {
            name: "avk_proxy_set_rate_limit",
            pumen_command: "proxy.set_rate_limit",
            description: "Configure per-host token-bucket request pacing (delay_ms and optional burst) on an avatar's local micro-proxy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Avatar ID." },
                    "host_rate_limit_ms": { "type": "integer", "minimum": 0, "description": "Minimum interval between requests to the same host in milliseconds (0 disables)." },
                    "host_rate_limit_burst": { "type": "integer", "minimum": 1, "description": "Optional token-bucket burst allowance per host." }
                },
                "required": ["avatar_id", "host_rate_limit_ms"]
            }),
        },
        RawToolDef {
            name: "avk_bidi_status",
            pumen_command: "bidi.status",
            description: "Inspect WebDriver BiDi connection availability, endpoint URL, and capabilities for a running avatar.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." }
                },
                "required": ["avatar_id"]
            }),
        },
        RawToolDef {
            name: "avk_bidi_raw",
            pumen_command: "bidi.raw",
            description: "Send a raw WebDriver BiDi JSON command (method + params) directly to a running avatar's BiDi endpoint (FullAdmin).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "avatar_id": { "type": "string", "description": "Running avatar ID." },
                    "method": { "type": "string", "description": "WebDriver BiDi method name (e.g. 'browsingContext.getTree', 'session.status')." },
                    "params": { "type": "object", "description": "Optional JSON params object for the BiDi method." }
                },
                "required": ["avatar_id", "method"]
            }),
        },
    ];

    raw.into_iter()
        .map(|t| McpToolDef {
            annotations: annotations_for_tool(t.name, t.pumen_command),
            name: t.name,
            pumen_command: t.pumen_command,
            description: t.description,
            input_schema: t.input_schema,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use tempfile::tempdir;

    async fn make_local_server(tier: PermissionTier) -> (tempfile::TempDir, Arc<McpServer>) {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let kernels_dir = tmp.path().join("kernels");
        let rt = AvalokiteRuntime::open(data_dir, kernels_dir, None).unwrap();
        (tmp, Arc::new(McpServer::new_local(rt, tier)))
    }

    #[tokio::test]
    async fn initialize_ping_and_notifications_work() {
        let (_tmp, srv) = make_local_server(PermissionTier::Manage).await;

        let init_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "unit-test", "version": "1.0" }
                }
            }))
            .await
            .expect("initialize must return a response");

        assert_eq!(init_resp["jsonrpc"], "2.0");
        assert_eq!(init_resp["id"], 1);
        assert_eq!(init_resp["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init_resp["result"]["serverInfo"]["name"], MCP_SERVER_NAME);
        assert_eq!(init_resp["result"]["serverInfo"]["version"], APP_VERSION);
        assert!(init_resp["result"]["capabilities"]["tools"].is_object());

        let notif = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .await;
        assert!(notif.is_none(), "notification must not emit a response");

        let ping_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": "p-1",
                "method": "ping"
            }))
            .await
            .expect("ping must respond");
        assert_eq!(ping_resp["id"], "p-1");
        assert!(ping_resp["result"].is_object());
    }

    #[tokio::test]
    async fn tools_list_exposes_all_108_tools_with_annotations() {
        let (_tmp, srv) = make_local_server(PermissionTier::Manage).await;
        let resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            }))
            .await
            .unwrap();

        let tools = resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 108);

        let names: HashSet<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 108);

        // Every tool in tools/list MUST carry standard camelCase MCP annotations.
        for t in tools {
            let ann = t.get("annotations").expect("missing annotations object");
            assert!(ann["readOnlyHint"].is_boolean(), "readOnlyHint missing on {}", t["name"]);
            assert!(ann["destructiveHint"].is_boolean(), "destructiveHint missing on {}", t["name"]);
            assert!(ann["idempotentHint"].is_boolean(), "idempotentHint missing on {}", t["name"]);
            assert!(ann["openWorldHint"].is_boolean(), "openWorldHint missing on {}", t["name"]);
        }

        // Verify representative annotation semantics including Route-A additions.
        let by_name = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap();
        assert_eq!(by_name("avk_page_markdown")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_page_markdown")["annotations"]["destructiveHint"], false);
        assert!(
            by_name("avk_page_markdown")["inputSchema"]["properties"]
                .get("prefer_content_negotiation")
                .is_some(),
            "avk_page_markdown must advertise prefer_content_negotiation"
        );
        assert_eq!(by_name("avk_page_semantic_tree")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_page_state")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_fast_fetch")["annotations"]["readOnlyHint"], false);
        assert_eq!(by_name("avk_fast_fetch")["annotations"]["openWorldHint"], true);
        assert_eq!(by_name("avk_fast_session_list")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_fast_session_list")["annotations"]["openWorldHint"], false);
        assert_eq!(by_name("avk_fast_session_clear")["annotations"]["destructiveHint"], true);
        assert_eq!(by_name("avk_fast_session_clear")["annotations"]["idempotentHint"], true);
        assert_eq!(by_name("avk_proxy_set_easylist")["annotations"]["idempotentHint"], true);
        assert_eq!(by_name("avk_proxy_set_rate_limit")["annotations"]["idempotentHint"], true);
        assert_eq!(by_name("avk_bidi_status")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_bidi_raw")["annotations"]["readOnlyHint"], false);
        assert_eq!(by_name("avk_bidi_raw")["annotations"]["destructiveHint"], true);
        assert_eq!(by_name("avk_bidi_raw")["annotations"]["openWorldHint"], true);
        assert_eq!(by_name("avk_system_doctor")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_system_doctor")["annotations"]["openWorldHint"], false);
        assert_eq!(by_name("avk_script_delete")["annotations"]["readOnlyHint"], false);
        assert_eq!(by_name("avk_script_delete")["annotations"]["destructiveHint"], true);
        assert_eq!(by_name("avk_eval_js")["annotations"]["destructiveHint"], true);
        assert_eq!(by_name("avk_debug_search_memory")["annotations"]["readOnlyHint"], true);
        assert_eq!(by_name("avk_debug_search_memory")["annotations"]["destructiveHint"], false);

        // Verify exact Route-A permission tier classification.
        assert_eq!(effective_required_tier("page.semantic_tree"), PermissionTier::ReadOnly);
        assert_eq!(effective_required_tier("page.state"), PermissionTier::ReadOnly);
        assert_eq!(effective_required_tier("fast.fetch"), PermissionTier::Manage);
        assert_eq!(effective_required_tier("fast.session_list"), PermissionTier::ReadOnly);
        assert_eq!(effective_required_tier("fast.session_clear"), PermissionTier::Manage);
        assert_eq!(effective_required_tier("proxy.set_easylist"), PermissionTier::Manage);
        assert_eq!(effective_required_tier("proxy.set_rate_limit"), PermissionTier::Manage);
        assert_eq!(effective_required_tier("bidi.status"), PermissionTier::ReadOnly);
        assert_eq!(effective_required_tier("bidi.raw"), PermissionTier::FullAdmin);

        // Ensure every advertised tool maps cleanly to a Pumen command.
        for def in McpServer::tool_definitions() {
            let mapped = map_tool_to_pumen(def.name, json!({}))
                .unwrap_or_else(|| panic!("tool {} missing from map_tool_to_pumen", def.name));
            assert_eq!(mapped.command, def.pumen_command);
        }

        for expected in [
            "avk_ping",
            "avk_avatar_list",
            "avk_avatar_create_preset",
            "avk_avatar_launch",
            "avk_avatar_stop",
            "avk_avatar_clone",
            "avk_tab_list",
            "avk_tab_open",
            "avk_tab_navigate",
            "avk_cookie_list",
            "avk_cookie_set",
            "avk_storage_get",
            "avk_screenshot",
            "avk_agent_click",
            "avk_agent_type",
            "avk_agent_key",
            "avk_eval_js",
            "avk_replace_page",
            "avk_proxy_seclusion",
            "avk_proxy_rules_set",
            "avk_proxy_traffic",
            "avk_snapshot_freeze",
            "avk_snapshot_restore",
            "avk_takeover_inspect",
            "avk_dispatch_url",
            "avk_debug_procs",
            "avk_debug_suspend",
            "avk_debug_resume",
            "avk_debug_modules",
            "avk_debug_memory_map",
            "avk_identity_verify",
            "avk_dom_snapshot",
            "avk_agent_act",
            "avk_bookmark_list",
            "avk_bookmark_add",
            "avk_history_list",
            "avk_extension_list",
            "avk_cookie_export_netscape",
            "avk_cookie_import_netscape",
            "avk_library_list",
            "avk_library_apply",
            "avk_discover_profiles",
            "avk_snapshot_diff",
            "avk_snapshot_hot_freeze",
            "avk_snapshot_hot_thaw",
            "avk_debug_search_memory",
            "avk_prefs_get",
            "avk_prefs_set",
            "avk_home_deconstruct",
            "avk_home_transplant",
            "avk_avatar_batch_clone",
            "avk_avatar_batch_launch",
            "avk_avatar_batch_stop",
            "avk_avatar_batch_apply_library",
            "avk_cache_storage_list",
            "avk_cache_storage_put",
            "avk_cache_storage_delete",
            "avk_indexeddb_list",
            "avk_network_export_har",
            "avk_page_pdf",
            "avk_page_wait_for",
            "avk_page_scroll",
            "avk_page_emulate_media",
            "avk_page_set_download_dir",
            "avk_proxy_set_host_overrides",
            "avk_proxy_set_blocked_hosts",
            "avk_proxy_set_latency",
            "avk_proxy_traffic_clear",
            "avk_debug_metrics",
            "avk_debug_extract_strings",
            "avk_extension_install_archive",
            "avk_storage_clear_browsing_data",
            "avk_takeover_probe_binary",
            "avk_takeover_live_probe",
            "avk_recipe_upsert",
            "avk_recipe_delete",
            "avk_recipe_mobile_ua_presets",
            "avk_page_markdown",
            "avk_page_structured_data",
            "avk_page_mirror_capture",
            "avk_page_handle_dialog",
            "avk_page_webmcp_list",
            "avk_page_webmcp_call",
            "avk_page_time_pump",
            "avk_tab_activate",
            "avk_agent_scroll_wheel",
            "avk_snapshot_visual_diff",
            "avk_debug_toggle_inpage_devtools",
            "avk_proxy_set_resource_block",
            "avk_proxy_set_ssrf_guard",
            "avk_script_record_start",
            "avk_script_record_stop",
            "avk_script_list",
            "avk_script_delete",
            "avk_script_export",
            "avk_script_run",
            "avk_gateway_endpoints",
            "avk_system_doctor",
            "avk_system_env_keys",
            "avk_page_semantic_tree",
            "avk_page_state",
            "avk_fast_fetch",
            "avk_fast_session_list",
            "avk_fast_session_clear",
            "avk_proxy_set_easylist",
            "avk_proxy_set_rate_limit",
            "avk_bidi_status",
            "avk_bidi_raw",
        ] {
            assert!(names.contains(expected), "missing tool {expected}");
        }
    }

    #[tokio::test]
    async fn tool_filtering_restricts_list_and_call() {
        let tmp = tempdir().unwrap();
        let rt = AvalokiteRuntime::open(
            tmp.path().join("data"),
            tmp.path().join("kernels"),
            None,
        )
        .unwrap();
        let cfg = McpConfig {
            allowed_tools: parse_tool_filter("avk_ping,avk_page_markdown,script"),
        };
        let srv = McpServer::new_local_with_config(rt, PermissionTier::Manage, cfg);

        let list_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "tools/list"
            }))
            .await
            .unwrap();
        let listed: Vec<&str> = list_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        // avk_ping + avk_page_markdown + 6 avk_script_* tools = 8
        assert_eq!(listed.len(), 8);
        assert!(listed.contains(&"avk_ping"));
        assert!(listed.contains(&"avk_page_markdown"));
        assert!(listed.contains(&"avk_script_list"));
        assert!(!listed.contains(&"avk_avatar_list"));

        // Allowed tool succeeds
        let ping_ok = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 101,
                "method": "tools/call",
                "params": { "name": "avk_ping", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(ping_ok["result"]["isError"], false);

        // Filtered-out tool is cleanly rejected
        let blocked = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 102,
                "method": "tools/call",
                "params": { "name": "avk_avatar_list", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(blocked["result"]["isError"], true);
        assert!(blocked["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("excluded by active --tools filter"));

        // Group aliases + --list-tools summary helper
        let extract_summary = list_tools_summary(&parse_tool_filter("extract"));
        let extract_names: Vec<&str> = extract_summary["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(extract_names.contains(&"avk_page_markdown"));
        assert!(extract_names.contains(&"avk_page_structured_data"));
        assert!(extract_names.contains(&"avk_page_semantic_tree"));
        assert!(extract_names.contains(&"avk_page_state"));
        assert!(extract_names.contains(&"avk_fast_fetch"));
        assert!(extract_names.contains(&"avk_snapshot_visual_diff"));
        assert!(!extract_names.contains(&"avk_script_delete"));

        // New Route-A group aliases: fast & bidi
        let fast_summary = list_tools_summary(&parse_tool_filter("fast"));
        let fast_names: Vec<&str> = fast_summary["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(fast_names.len(), 3);
        assert!(fast_names.contains(&"avk_fast_fetch"));
        assert!(fast_names.contains(&"avk_fast_session_list"));
        assert!(fast_names.contains(&"avk_fast_session_clear"));

        let bidi_summary = list_tools_summary(&parse_tool_filter("bidi"));
        let bidi_names: Vec<&str> = bidi_summary["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(bidi_names.len(), 2);
        assert!(bidi_names.contains(&"avk_bidi_status"));
        assert!(bidi_names.contains(&"avk_bidi_raw"));

        let core_summary = list_tools_summary(&parse_tool_filter("core"));
        let core_names: Vec<&str> = core_summary["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(core_names.contains(&"avk_page_state"));
        assert!(core_names.contains(&"avk_bidi_status"));

        let geek_summary = list_tools_summary(&parse_tool_filter("geek"));
        let geek_names: Vec<&str> = geek_summary["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(geek_names.contains(&"avk_bidi_raw"));
    }

    #[tokio::test]
    async fn avk_env_placeholder_resolution_only_expands_avk_prefix() {
        let (_tmp, srv) = make_local_server(PermissionTier::Manage).await;
        // Set a test AVK_* env var and verify tools/call expands it while leaving non-AVK_ untouched.
        std::env::set_var("AVK_UNIT_TEST_NAME", "Expanded-Avatar-Name");
        let create_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 200,
                "method": "tools/call",
                "params": {
                    "name": "avk_avatar_create_preset",
                    "arguments": {
                        "name": "${AVK_UNIT_TEST_NAME}-$PATH",
                        "preset": "headless"
                    }
                }
            }))
            .await
            .unwrap();
        std::env::remove_var("AVK_UNIT_TEST_NAME");

        assert_eq!(create_resp["result"]["isError"], false);
        let created: Value = serde_json::from_str(
            create_resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(created["name"], "Expanded-Avatar-Name-$PATH");
    }

    #[tokio::test]
    async fn permission_tier_readonly_enforced() {
        let (_tmp, srv) = make_local_server(PermissionTier::ReadOnly).await;

        // ReadOnly allows avk_ping and avk_avatar_list
        let list_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "avk_avatar_list", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(list_resp["result"]["isError"], false);

        // ReadOnly denies avk_eval_js (FullAdmin)
        let eval_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "avk_eval_js",
                    "arguments": { "id": "avatar-1", "expression": "1+1" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(eval_resp["result"]["isError"], true);
        let eval_text = eval_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(eval_text.contains("permission denied"));

        // ReadOnly denies avk_avatar_stop (Manage)
        let stop_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "avk_avatar_stop",
                    "arguments": { "id": "avatar-1" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(stop_resp["result"]["isError"], true);
        let stop_text = stop_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(stop_text.contains("permission denied"));

        // ReadOnly denies avk_prefs_set (Manage) and avk_debug_extract_strings (FullAdmin)
        let prefs_set_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": {
                    "name": "avk_prefs_set",
                    "arguments": { "avatar_id": "avatar-1", "patch": { "do_not_track": true } }
                }
            }))
            .await
            .unwrap();
        assert_eq!(prefs_set_resp["result"]["isError"], true);
        assert!(prefs_set_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        let extract_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": {
                    "name": "avk_debug_extract_strings",
                    "arguments": { "avatar_id": "avatar-1" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(extract_resp["result"]["isError"], true);
        assert!(extract_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        // ReadOnly passes permission gate for avk_debug_metrics (ReadOnly)
        let metrics_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 15,
                "method": "tools/call",
                "params": {
                    "name": "avk_debug_metrics",
                    "arguments": { "avatar_id": "missing-av" }
                }
            }))
            .await
            .unwrap();
        let metrics_text = metrics_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!metrics_text.contains("permission denied"));

        // ReadOnly denies avk_extension_install_archive (Manage) and avk_storage_clear_browsing_data (Manage)
        let ext_install_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 16,
                "method": "tools/call",
                "params": {
                    "name": "avk_extension_install_archive",
                    "arguments": { "avatar_id": "avatar-1", "archive_path": "demo.crx" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(ext_install_resp["result"]["isError"], true);
        assert!(ext_install_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        let clear_data_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 17,
                "method": "tools/call",
                "params": {
                    "name": "avk_storage_clear_browsing_data",
                    "arguments": { "avatar_id": "avatar-1", "clear_cookies": true }
                }
            }))
            .await
            .unwrap();
        assert_eq!(clear_data_resp["result"]["isError"], true);
        assert!(clear_data_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        // ReadOnly allows avk_recipe_mobile_ua_presets and denies avk_takeover_live_probe / avk_recipe_upsert / avk_recipe_delete
        let ua_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 18,
                "method": "tools/call",
                "params": { "name": "avk_recipe_mobile_ua_presets", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(ua_resp["result"]["isError"], false);

        for (req_id, tool_name, args) in [
            (19, "avk_takeover_live_probe", json!({ "executable_path": "chrome.exe" })),
            (20, "avk_recipe_upsert", json!({ "recipe": { "id": "custom:x", "name": "X" } })),
            (21, "avk_recipe_delete", json!({ "id": "custom:x" })),
        ] {
            let denied = srv
                .handle_jsonrpc_value(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": "tools/call",
                    "params": { "name": tool_name, "arguments": args }
                }))
                .await
                .unwrap();
            assert_eq!(denied["result"]["isError"], true);
            assert!(denied["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("permission denied"));
        }
    }

    #[tokio::test]
    async fn permission_tier_manage_and_full_admin_enforced() {
        // Manage allows avatar_list & avatar_create_preset, denies eval_js
        let (_tmp_m, manage_srv) = make_local_server(PermissionTier::Manage).await;

        let create_resp = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "avk_avatar_create_preset",
                    "arguments": { "name": "Agent-MCP", "preset": "agent_headed" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(create_resp["result"]["isError"], false);
        let created_json: Value =
            serde_json::from_str(create_resp["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(created_json["name"], "Agent-MCP");
        assert_eq!(created_json["preset"], "agent_headed");

        let list_resp = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": { "name": "avk_avatar_list", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(list_resp["result"]["isError"], false);
        let list_json: Value =
            serde_json::from_str(list_resp["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(list_json["avatars"].as_array().unwrap().len(), 1);

        let denied_eval = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 22,
                "method": "tools/call",
                "params": {
                    "name": "avk_eval_js",
                    "arguments": { "id": created_json["id"], "expression": "document.title" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(denied_eval["result"]["isError"], true);
        assert!(denied_eval["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        // Manage must also deny avk_debug_search_memory and avk_debug_extract_strings (FullAdmin)
        let denied_search = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 23,
                "method": "tools/call",
                "params": {
                    "name": "avk_debug_search_memory",
                    "arguments": { "id": created_json["id"], "query": "test" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(denied_search["result"]["isError"], true);
        assert!(denied_search["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        let denied_extract = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 24,
                "method": "tools/call",
                "params": {
                    "name": "avk_debug_extract_strings",
                    "arguments": { "avatar_id": created_json["id"] }
                }
            }))
            .await
            .unwrap();
        assert_eq!(denied_extract["result"]["isError"], true);
        assert!(denied_extract["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        // Manage allows avk_prefs_set + avk_prefs_get roundtrip
        let set_prefs = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 25,
                "method": "tools/call",
                "params": {
                    "name": "avk_prefs_set",
                    "arguments": {
                        "avatar_id": created_json["id"],
                        "patch": { "do_not_track": true, "homepage": "https://avalokite.local/" }
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(set_prefs["result"]["isError"], false);

        // Manage passes permission gate for avk_extension_install_archive & avk_storage_clear_browsing_data
        let manage_ext = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 26,
                "method": "tools/call",
                "params": {
                    "name": "avk_extension_install_archive",
                    "arguments": {
                        "avatar_id": created_json["id"],
                        "archive_path": "nonexistent_demo.crx"
                    }
                }
            }))
            .await
            .unwrap();
        let manage_ext_msg = manage_ext["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            !manage_ext_msg.contains("permission denied"),
            "Manage must pass permission gate for avk_extension_install_archive; got: {manage_ext_msg}"
        );

        let manage_clear = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 27,
                "method": "tools/call",
                "params": {
                    "name": "avk_storage_clear_browsing_data",
                    "arguments": {
                        "avatar_id": created_json["id"],
                        "clear_cookies": true,
                        "clear_cache": true,
                        "clear_storage": true
                    }
                }
            }))
            .await
            .unwrap();
        let manage_clear_msg = manage_clear["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            !manage_clear_msg.contains("permission denied"),
            "Manage must pass permission gate for avk_storage_clear_browsing_data; got: {manage_clear_msg}"
        );
        assert!(
            manage_clear_msg.contains("not running"),
            "expected runtime 'not running' error; got: {manage_clear_msg}"
        );

        // Manage allows avk_recipe_upsert + avk_recipe_delete roundtrip
        let up_rec = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 28,
                "method": "tools/call",
                "params": {
                    "name": "avk_recipe_upsert",
                    "arguments": {
                        "recipe": {
                            "id": "custom:mcp-test",
                            "name": "MCP Custom Browser",
                            "kernel_kind": "external_chromium"
                        }
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(up_rec["result"]["isError"], false);

        let del_rec = manage_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 29,
                "method": "tools/call",
                "params": {
                    "name": "avk_recipe_delete",
                    "arguments": { "id": "custom:mcp-test" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(del_rec["result"]["isError"], false);

        // FullAdmin passes the permission gate for admin commands (reaches runtime error, not permission denied)
        let (_tmp_a, admin_srv) = make_local_server(PermissionTier::FullAdmin).await;
        let admin_eval = admin_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 30,
                "method": "tools/call",
                "params": {
                    "name": "avk_eval_js",
                    "arguments": { "id": "nonexistent", "expression": "1+1" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(admin_eval["result"]["isError"], true);
        let msg = admin_eval["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            !msg.contains("permission denied"),
            "FullAdmin must pass permission gate; got: {msg}"
        );
        assert!(
            msg.contains("not running"),
            "expected runtime 'not running' error; got: {msg}"
        );

        let admin_search = admin_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {
                    "name": "avk_debug_search_memory",
                    "arguments": { "id": "nonexistent", "query": "test" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(admin_search["result"]["isError"], true);
        let search_msg = admin_search["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            !search_msg.contains("permission denied"),
            "FullAdmin must pass permission gate for avk_debug_search_memory; got: {search_msg}"
        );
        assert!(
            search_msg.contains("not running"),
            "expected runtime 'not running' error; got: {search_msg}"
        );

        let admin_extract = admin_srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 32,
                "method": "tools/call",
                "params": {
                    "name": "avk_debug_extract_strings",
                    "arguments": { "avatar_id": "nonexistent", "min_len": 8, "max_results": 20 }
                }
            }))
            .await
            .unwrap();
        assert_eq!(admin_extract["result"]["isError"], true);
        let extract_msg = admin_extract["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            !extract_msg.contains("permission denied"),
            "FullAdmin must pass permission gate for avk_debug_extract_strings; got: {extract_msg}"
        );
        assert!(
            extract_msg.contains("not running"),
            "expected runtime 'not running' error; got: {extract_msg}"
        );
    }

    #[tokio::test]
    async fn http_mcp_loopback_roundtrip() {
        let (_tmp, srv) = make_local_server(PermissionTier::Manage).await;
        let (port, handle) = start_http_server(srv, 0).await.unwrap();

        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": { "name": "avk_ping", "arguments": {} }
        }))
        .unwrap();

        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        handle.abort();

        let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let resp: Value = serde_json::from_slice(&raw[sep + 4..]).unwrap();
        assert_eq!(resp["id"], 99);
        assert_eq!(resp["result"]["isError"], false);
        let payload: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["version"], APP_VERSION);
    }

    async fn send_http_mcp_request(
        port: u16,
        method: &str,
        session_header: Option<(&str, &str)>,
        body: Option<&Value>,
    ) -> (u16, HashMap<String, String>, Value) {
        let body_bytes = body
            .map(|v| serde_json::to_vec(v).unwrap())
            .unwrap_or_default();
        let sid_line = session_header
            .map(|(name, val)| format!("{name}: {val}\r\n"))
            .unwrap_or_default();
        let content_type_line = if body.is_some() {
            "Content-Type: application/json\r\n"
        } else {
            ""
        };
        let req = format!(
            "{method} /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{content_type_line}{sid_line}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body_bytes.len()
        );

        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        if !body_bytes.is_empty() {
            stream.write_all(&body_bytes).await.unwrap();
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();

        let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&raw[..sep]);
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let parsed: Value = if raw.len() > sep + 4 {
            serde_json::from_slice(&raw[sep + 4..]).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        (status, headers, parsed)
    }

    async fn start_mock_pumen_server() -> (u16, Arc<Mutex<Vec<PumenRequest>>>, tokio::task::JoinHandle<()>) {
        let recorded: Arc<Mutex<Vec<PumenRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = recorded.clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let rec = rec_clone.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos;
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&raw[..header_end]);
                    let mut content_len = 0usize;
                    for line in head.split("\r\n") {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("Content-Length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    let mut body = raw[header_end + 4..].to_vec();
                    while body.len() < content_len {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        body.extend_from_slice(&tmp[..n]);
                    }
                    body.truncate(content_len);
                    let req: PumenRequest = serde_json::from_slice(&body).unwrap();
                    rec.lock().unwrap().push(req.clone());

                    let resp = match req.command.as_str() {
                        "preset.create" => PumenResponse::ok(json!({
                            "id": "av-session-9000",
                            "name": req.params.get("name").cloned().unwrap_or(json!("Agent")),
                            "preset": "headless"
                        })),
                        "page.state" => {
                            let aid = req.params.get("avatar_id").and_then(|v| v.as_str());
                            if let Some(a) = aid {
                                PumenResponse::ok(json!({
                                    "avatar_id": a,
                                    "url": "https://docs.avalokite.local/guide",
                                    "title": "Avalokite Guide",
                                    "http_status": 200
                                }))
                            } else {
                                PumenResponse::err("missing avatar_id")
                            }
                        }
                        "page.semantic_tree" => PumenResponse::ok(json!({
                            "url": "https://docs.avalokite.local/tree",
                            "title": "Semantic Tree Page",
                            "http_status": 200,
                            "tree": "document\n  heading \"Welcome\"\n  link \"Docs\" [https://docs.avalokite.local/]"
                        })),
                        "fast.fetch" => PumenResponse::ok(json!({
                            "final_url": "https://example.org/missing-page",
                            "status": 404,
                            "title": "404 Not Found",
                            "content": "# Not Found"
                        })),
                        "tab.navigate" => {
                            let aid = req.params.get("id").and_then(|v| v.as_str());
                            if let Some(a) = aid {
                                PumenResponse::ok(json!({
                                    "id": a,
                                    "url": req.params.get("url").cloned().unwrap_or(json!("about:blank")),
                                    "title": "Navigated Page"
                                }))
                            } else {
                                PumenResponse::err("missing id")
                            }
                        }
                        _ => PumenResponse::ok(json!({ "echo_command": req.command, "echo_params": req.params })),
                    };

                    let resp_bytes = serde_json::to_vec(&resp).unwrap();
                    let http = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_bytes.len()
                    );
                    let _ = stream.write_all(http.as_bytes()).await;
                    let _ = stream.write_all(&resp_bytes).await;
                });
            }
        });
        (port, recorded, handle)
    }

    #[tokio::test]
    async fn http_mcp_session_routing_inherits_avatar_and_isolates_when_omitted() {
        let (pumen_port, recorded, pumen_handle) = start_mock_pumen_server().await;
        let srv = Arc::new(McpServer::new_remote(
            format!("http://127.0.0.1:{pumen_port}"),
            PermissionTier::FullAdmin,
        ));
        let (mcp_port, mcp_handle) = start_http_server(srv.clone(), 0).await.unwrap();

        // 1. initialize without Mcp-Session-Id mints a fresh UUID in HTTP header AND result._meta.sessionId
        let (st1, hdr1, body1) = send_http_mcp_request(
            mcp_port,
            "POST",
            None,
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": MCP_PROTOCOL_VERSION, "capabilities": {} }
            })),
        )
        .await;
        assert_eq!(st1, 200);
        let minted_sid = hdr1
            .get("mcp-session-id")
            .expect("initialize must return Mcp-Session-Id header")
            .clone();
        assert_eq!(minted_sid.len(), 36, "minted session id should be a UUID");
        assert_eq!(body1["result"]["_meta"]["sessionId"], minted_sid);

        // 2. initialize with existing Mcp-Session-Id (lowercase header) attaches/reuses it
        let (st2, hdr2, body2) = send_http_mcp_request(
            mcp_port,
            "POST",
            Some(("mcp-session-id", &minted_sid)),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": {}
            })),
        )
        .await;
        assert_eq!(st2, 200);
        assert_eq!(hdr2.get("mcp-session-id").map(String::as_str), Some(minted_sid.as_str()));
        assert_eq!(body2["result"]["_meta"]["sessionId"], minted_sid);
        assert_eq!(srv.session_store().get(&minted_sid).unwrap().request_count, 2);

        // 3. avk_avatar_create_preset returns id -> stored as session.default_avatar_id
        let (st3, hdr3, body3) = send_http_mcp_request(
            mcp_port,
            "POST",
            Some(("Mcp-Session-Id", &minted_sid)),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "avk_avatar_create_preset",
                    "arguments": { "name": "Agent-Session", "preset": "headless" }
                }
            })),
        )
        .await;
        assert_eq!(st3, 200);
        assert_eq!(hdr3.get("mcp-session-id").map(String::as_str), Some(minted_sid.as_str()));
        assert_eq!(body3["result"]["isError"], false);
        assert_eq!(
            srv.session_store().default_avatar_id(&minted_sid).as_deref(),
            Some("av-session-9000")
        );

        // 4. Subsequent call with SAME Mcp-Session-Id omitting avatar_id inherits "av-session-9000"
        let (st4, hdr4, body4) = send_http_mcp_request(
            mcp_port,
            "POST",
            Some(("Mcp-Session-Id", &minted_sid)),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "avk_page_state",
                    "arguments": {}
                }
            })),
        )
        .await;
        assert_eq!(st4, 200);
        assert_eq!(hdr4.get("mcp-session-id").map(String::as_str), Some(minted_sid.as_str()));
        assert_eq!(body4["result"]["isError"], false);
        assert_eq!(
            body4["result"]["structuredContent"]["page_state"]["url"],
            "https://docs.avalokite.local/guide"
        );
        assert_eq!(
            body4["result"]["structuredContent"]["page_state"]["http_status"],
            200
        );

        // 5. Explicit avatar_id updates the session default, and ById tools also inherit it
        let (st5, _, body5) = send_http_mcp_request(
            mcp_port,
            "POST",
            Some(("Mcp-Session-Id", &minted_sid)),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "avk_page_state",
                    "arguments": { "avatar_id": "av-explicit-42" }
                }
            })),
        )
        .await;
        assert_eq!(st5, 200);
        assert_eq!(body5["result"]["isError"], false);
        assert_eq!(
            srv.session_store().default_avatar_id(&minted_sid).as_deref(),
            Some("av-explicit-42")
        );

        let (st6, _, body6) = send_http_mcp_request(
            mcp_port,
            "POST",
            Some(("Mcp-Session-Id", &minted_sid)),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "avk_tab_navigate",
                    "arguments": { "url": "https://example.org/next" }
                }
            })),
        )
        .await;
        assert_eq!(st6, 200);
        assert_eq!(body6["result"]["isError"], false);
        assert_eq!(
            recorded.lock().unwrap().last().unwrap().params["id"],
            "av-explicit-42"
        );

        // 6. Strict isolation: omitting Mcp-Session-Id does NOT inherit default_avatar_id
        let (st7, hdr7, body7) = send_http_mcp_request(
            mcp_port,
            "POST",
            None,
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "avk_page_state",
                    "arguments": {}
                }
            })),
        )
        .await;
        assert_eq!(st7, 200);
        assert!(
            !hdr7.contains_key("mcp-session-id"),
            "stateless call must not echo a session header"
        );
        assert_eq!(body7["result"]["isError"], true);
        assert!(body7["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("missing avatar_id"));

        // 7. Strict isolation: a different Mcp-Session-Id does NOT see Agent A's avatar_id
        let (st8, hdr8, body8) = send_http_mcp_request(
            mcp_port,
            "POST",
            Some(("Mcp-Session-Id", "agent-b-isolated")),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "avk_page_state",
                    "arguments": {}
                }
            })),
        )
        .await;
        assert_eq!(st8, 200);
        assert_eq!(hdr8.get("mcp-session-id").map(String::as_str), Some("agent-b-isolated"));
        assert_eq!(body8["result"]["isError"], true);

        // 8. DELETE /mcp cleanly removes the session
        let (st_del, _, body_del) = send_http_mcp_request(
            mcp_port,
            "DELETE",
            Some(("Mcp-Session-Id", &minted_sid)),
            None,
        )
        .await;
        assert_eq!(st_del, 200);
        assert_eq!(body_del["removed"], true);
        assert!(srv.session_store().get(&minted_sid).is_none());

        let (st_del2, _, body_del2) = send_http_mcp_request(
            mcp_port,
            "DELETE",
            Some(("Mcp-Session-Id", &minted_sid)),
            None,
        )
        .await;
        assert_eq!(st_del2, 404);
        assert_eq!(body_del2["removed"], false);

        mcp_handle.abort();
        pumen_handle.abort();
    }

    #[tokio::test]
    async fn structured_content_page_state_extracted_for_page_fast_and_semantic_tree() {
        // Direct helper unit tests
        let ps_state = extract_page_state_from_data(
            "avk_page_state",
            &json!({
                "url": "https://avalokite.dev/",
                "title": "Avalokite",
                "http_status": 200
            }),
        )
        .unwrap();
        assert_eq!(ps_state["url"], "https://avalokite.dev/");
        assert_eq!(ps_state["title"], "Avalokite");
        assert_eq!(ps_state["http_status"], 200);

        let ps_fast_404 = extract_page_state_from_data(
            "avk_fast_fetch",
            &json!({
                "final_url": "https://example.org/missing-page",
                "status": 404,
                "title": "404 Not Found",
                "content": "# Not Found"
            }),
        )
        .unwrap();
        assert_eq!(ps_fast_404["url"], "https://example.org/missing-page");
        assert_eq!(ps_fast_404["title"], "404 Not Found");
        assert_eq!(ps_fast_404["http_status"], 404);

        let ps_tree = extract_page_state_from_data(
            "avk_page_semantic_tree",
            &json!({
                "url": "https://docs.avalokite.local/tree",
                "title": "Semantic Tree Page",
                "http_status": 200,
                "tree": "document"
            }),
        )
        .unwrap();
        assert_eq!(ps_tree["url"], "https://docs.avalokite.local/tree");
        assert_eq!(ps_tree["title"], "Semantic Tree Page");
        assert_eq!(ps_tree["http_status"], 200);

        // Non-page tools do not attach page_state
        assert!(extract_page_state_from_data("avk_ping", &json!({ "version": APP_VERSION })).is_none());

        // End-to-end tools/call verification via mock loopback Pumen server
        let (pumen_port, _rec, pumen_handle) = start_mock_pumen_server().await;
        let srv = McpServer::new_remote(
            format!("http://127.0.0.1:{pumen_port}"),
            PermissionTier::Manage,
        );

        let fast_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 501,
                "method": "tools/call",
                "params": {
                    "name": "avk_fast_fetch",
                    "arguments": { "url": "https://example.org/missing-page", "mode": "markdown" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(fast_resp["result"]["isError"], false);
        assert!(fast_resp["result"]["content"][0]["text"].is_string());
        assert_eq!(
            fast_resp["result"]["structuredContent"]["page_state"],
            json!({
                "url": "https://example.org/missing-page",
                "title": "404 Not Found",
                "http_status": 404
            })
        );
        assert_eq!(
            fast_resp["result"]["structuredContent"]["data"]["status"],
            404
        );

        let tree_resp = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 502,
                "method": "tools/call",
                "params": {
                    "name": "avk_page_semantic_tree",
                    "arguments": { "avatar_id": "av-1", "max_bytes": 4096, "include_urls": true }
                }
            }))
            .await
            .unwrap();
        assert_eq!(tree_resp["result"]["isError"], false);
        assert!(tree_resp["result"]["content"][0]["text"].is_string());
        assert_eq!(
            tree_resp["result"]["structuredContent"]["page_state"],
            json!({
                "url": "https://docs.avalokite.local/tree",
                "title": "Semantic Tree Page",
                "http_status": 200
            })
        );
        assert!(tree_resp["result"]["structuredContent"]["data"]["tree"]
            .as_str()
            .unwrap()
            .contains("Welcome"));

        // Verify FullAdmin gate on avk_bidi_raw under Manage tier
        let bidi_denied = srv
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 503,
                "method": "tools/call",
                "params": {
                    "name": "avk_bidi_raw",
                    "arguments": { "avatar_id": "av-1", "method": "session.status" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(bidi_denied["result"]["isError"], true);
        assert!(bidi_denied["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission denied"));

        pumen_handle.abort();
    }
}
