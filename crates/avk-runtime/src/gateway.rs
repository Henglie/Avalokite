//! Single-port loopback CDP / WebDriver BiDi reverse-proxy gateway with CSWSH Origin guard
//! and 30-second WebSocket Ping heartbeat.
//!
//! Exposed on the existing Pumen loopback HTTP server (`127.0.0.1:<pumen_port>`):
//! - `GET /cdp/<avatar_id>/json/version`
//! - `GET /cdp/<avatar_id>/json` and `GET /cdp/<avatar_id>/json/list`
//! - `GET /cdp/<avatar_id>/devtools/<rest>` (`Upgrade: websocket`, Chromium CDP)
//! - `GET /cdp/<avatar_id>/session` (`Upgrade: websocket`, Gecko WebDriver BiDi)

use crate::{now_epoch_secs, AvalokiteRuntime};
use avk_core::error::{AvkError, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

/// WebSocket heartbeat interval sent by the CDP gateway to detect dead/SIGKILLed clients.
pub const WS_HEARTBEAT_SECS: u64 = 30;

/// Resolved live CDP / WebDriver BiDi target metadata needed by the HTTP/WS reverse-proxy gateway.
#[derive(Clone)]
pub(crate) struct CdpGatewayTarget {
    pub cdp_port: u16,
    pub protocol: &'static str,
    pub active_ws_clients: Arc<AtomicUsize>,
    pub last_activity_epoch_secs: Arc<AtomicU64>,
}

fn strip_prefix_ascii_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() < prefix.len() {
        return None;
    }
    if input.is_char_boundary(prefix.len())
        && input[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&input[prefix.len()..])
    } else {
        None
    }
}

/// Parse a strict loopback `host[:port]` authority (`localhost`, `127.0.0.1`, or `[::1]`).
///
/// Rejects empty strings, whitespace, commas, path/query/fragment/userinfo delimiters,
/// non-loopback domains (such as `127.0.0.1.evil.com`), and malformed or zero ports.
pub fn parse_loopback_authority(raw: &str) -> Option<(String, Option<u16>)> {
    if raw.is_empty() {
        return None;
    }
    if raw
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | ',' | '\\'))
    {
        return None;
    }

    if let Some(after_open) = raw.strip_prefix('[') {
        let close_idx = after_open.find(']')?;
        let inner = &after_open[..close_idx];
        if inner != "::1" {
            return None;
        }
        let remainder = &after_open[close_idx + 1..];
        let port = if remainder.is_empty() {
            None
        } else if let Some(port_str) = remainder.strip_prefix(':') {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let p: u16 = port_str.parse().ok()?;
            if p == 0 {
                return None;
            }
            Some(p)
        } else {
            return None;
        };
        return Some(("[::1]".to_string(), port));
    }

    let (host_part, port) = if let Some((h, port_str)) = raw.split_once(':') {
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let p: u16 = port_str.parse().ok()?;
        if p == 0 {
            return None;
        }
        (h, Some(p))
    } else {
        (raw, None)
    };

    let host_low = host_part.to_ascii_lowercase();
    if host_low == "localhost" || host_low == "127.0.0.1" {
        Some((host_low, port))
    } else {
        None
    }
}

/// Returns `true` iff `host` is a valid loopback `Host` header value
/// (`localhost`, `127.0.0.1`, or `[::1]`, with optional `:port`).
pub fn is_loopback_host_header(host: &str) -> bool {
    parse_loopback_authority(host).is_some()
}

/// Cross-Site WebSocket Hijacking (CSWSH) Origin guard for the loopback CDP gateway.
///
/// Rules:
/// - `host` MUST be loopback (`localhost`, `127.0.0.1`, `[::1]`, optional `:port`).
/// - `origin == None` -> ALLOWED (Playwright / Puppeteer / CLI / SDK non-browser clients).
/// - `origin == Some(raw)`:
///   - Rejects empty, `"null"`, whitespace, commas, or origins with path/query/fragment
///     after authority (except exact `"devtools://devtools"` or `"chrome-devtools://devtools"`).
///   - For `http://` or `https://`: extracts loopback `(orig_host, orig_port)` and requires
///     exact case-insensitive host match + exact port match against `host`.
///   - Rejects everything else.
pub fn is_allowed_ws_origin(origin: Option<&str>, host: &str) -> bool {
    let Some((host_name, host_port)) = parse_loopback_authority(host) else {
        return false;
    };

    let Some(raw) = origin else {
        return true;
    };

    if raw.is_empty()
        || raw.chars().any(|c| c.is_whitespace())
        || raw.contains(',')
        || raw.eq_ignore_ascii_case("null")
    {
        return false;
    }

    if raw.eq_ignore_ascii_case("devtools://devtools")
        || raw.eq_ignore_ascii_case("chrome-devtools://devtools")
    {
        return true;
    }

    let (default_port, authority) = if let Some(rest) = strip_prefix_ascii_ci(raw, "http://") {
        (80u16, rest)
    } else if let Some(rest) = strip_prefix_ascii_ci(raw, "https://") {
        (443u16, rest)
    } else {
        return false;
    };

    if authority.is_empty() || authority.contains(['/', '?', '#', '@', '\\']) {
        return false;
    }

    let Some((orig_host, orig_port)) = parse_loopback_authority(authority) else {
        return false;
    };

    orig_host.eq_ignore_ascii_case(&host_name)
        && orig_port.unwrap_or(default_port) == host_port.unwrap_or(80)
}

/// Rewrite a Chromium `webSocketDebuggerUrl` (e.g. `ws://127.0.0.1:9222/devtools/browser/abc`)
/// onto the single-port Pumen gateway (`ws://<req_host>/cdp/<avatar_id>/devtools/browser/abc`).
pub fn rewrite_ws_debugger_url(raw_ws: &str, req_host: &str, avatar_id: &str) -> String {
    if let Some(idx) = raw_ws.find("/devtools/") {
        let suffix = &raw_ws[idx..];
        format!("ws://{req_host}/cdp/{avatar_id}{suffix}")
    } else {
        raw_ws.to_string()
    }
}

/// Rewrite a Chromium `devtoolsFrontendUrl` `ws=` query argument onto the Pumen gateway.
pub fn rewrite_devtools_frontend_url(raw_url: &str, req_host: &str, avatar_id: &str) -> String {
    let Some((base, query)) = raw_url.split_once('?') else {
        return raw_url.to_string();
    };
    let mut changed = false;
    let rebuilt: Vec<String> = query
        .split('&')
        .map(|part| {
            if let Some(ws_val) = part.strip_prefix("ws=") {
                if let Some(idx) = ws_val.find("/devtools/") {
                    changed = true;
                    return format!("ws={req_host}/cdp/{avatar_id}{}", &ws_val[idx..]);
                }
            }
            part.to_string()
        })
        .collect();
    if changed {
        format!("{base}?{}", rebuilt.join("&"))
    } else {
        raw_url.to_string()
    }
}

/// Minimal loopback-only HTTP/1.1 GET helper for Chromium `127.0.0.1:<port>/json/*`.
pub async fn loopback_http_get(port: u16, path: &str) -> Result<String> {
    let addr = format!("127.0.0.1:{port}");
    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr))
        .await
        .map_err(|_| AvkError::Runtime(format!("CDP port {port} connect timeout")))??;

    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(AvkError::Runtime(
                    "upstream CDP socket closed before HTTP headers".into(),
                ));
            }
            raw.extend_from_slice(&tmp[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(pos);
            }
            if raw.len() > 256 * 1024 {
                return Err(AvkError::Runtime("upstream CDP HTTP headers too large".into()));
            }
        }
    })
    .await
    .map_err(|_| AvkError::Runtime(format!("CDP port {port} header read timeout")))??;

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let status_code = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(502);

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in head.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                content_length = v.trim().parse::<usize>().ok();
            } else if k.trim().eq_ignore_ascii_case("Transfer-Encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let mut body = raw[header_end + 4..].to_vec();
    let body_text = if let Some(expected) = content_length {
        tokio::time::timeout(Duration::from_secs(5), async {
            while body.len() < expected {
                let n = stream.read(&mut tmp).await?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
            }
            Ok::<(), AvkError>(())
        })
        .await
        .map_err(|_| AvkError::Runtime(format!("CDP port {port} body read timeout")))??;
        body.truncate(expected);
        String::from_utf8_lossy(&body).to_string()
    } else if chunked {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !body.windows(5).any(|w| w == b"0\r\n\r\n") {
                let n = stream.read(&mut tmp).await?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
            }
            Ok::<(), AvkError>(())
        })
        .await
        .map_err(|_| AvkError::Runtime(format!("CDP port {port} chunked read timeout")))??;
        decode_chunked(&String::from_utf8_lossy(&body))
    } else {
        let _ = tokio::time::timeout(Duration::from_millis(800), stream.read_to_end(&mut body))
            .await;
        String::from_utf8_lossy(&body).to_string()
    };

    if !(200..300).contains(&status_code) {
        return Err(AvkError::Runtime(format!(
            "upstream CDP returned HTTP {status_code} for {path}"
        )));
    }
    Ok(body_text)
}

fn decode_chunked(mut s: &str) -> String {
    let mut out = String::new();
    while let Some((len_hex, rest)) = s.split_once("\r\n") {
        let len_str = len_hex.split(';').next().unwrap_or("").trim();
        let len = usize::from_str_radix(len_str, 16).unwrap_or(0);
        if len == 0 || rest.len() < len {
            break;
        }
        out.push_str(&rest[..len]);
        s = rest[len..].strip_prefix("\r\n").unwrap_or("");
    }
    out
}

/// Async stream wrapper that replays already-read HTTP upgrade bytes before reading from `TcpStream`.
struct PrefixedStream {
    prefix: Vec<u8>,
    pos: usize,
    inner: TcpStream,
}

impl PrefixedStream {
    fn new(prefix: Vec<u8>, inner: TcpStream) -> Self {
        Self {
            prefix,
            pos: 0,
            inner,
        }
    }
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos < self.prefix.len() {
            let remaining = &self.prefix[self.pos..];
            let to_copy = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..to_copy]);
            self.pos += to_copy;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// RAII guard guaranteeing `active_ws_clients` decrement and `last_activity_epoch_secs` stamp on exit.
struct WsClientGuard {
    active_ws_clients: Arc<AtomicUsize>,
    last_activity_epoch_secs: Arc<AtomicU64>,
}

impl WsClientGuard {
    fn acquire(
        active_ws_clients: Arc<AtomicUsize>,
        last_activity_epoch_secs: Arc<AtomicU64>,
    ) -> Self {
        active_ws_clients.fetch_add(1, Ordering::AcqRel);
        last_activity_epoch_secs.store(now_epoch_secs(), Ordering::Release);
        Self {
            active_ws_clients,
            last_activity_epoch_secs,
        }
    }
}

impl Drop for WsClientGuard {
    fn drop(&mut self) {
        self.active_ws_clients.fetch_sub(1, Ordering::AcqRel);
        self.last_activity_epoch_secs
            .store(now_epoch_secs(), Ordering::Release);
    }
}

async fn write_gateway_json(
    stream: &mut TcpStream,
    status: u16,
    body: &Value,
    cors_origin: Option<&str>,
) -> Result<()> {
    let bytes = serde_json::to_vec(body)?;
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        502 => "Bad Gateway",
        _ => "Internal Server Error",
    };
    let cors = cors_origin
        .map(|o| format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"))
        .unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

/// Handle HTTP discovery (`/cdp/<id>/json/version`, `/cdp/<id>/json`, `/cdp/<id>/json/list`)
/// and WebSocket reverse-proxy (`/cdp/<id>/devtools/<rest>`) requests.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_cdp_gateway_request(
    mut stream: TcpStream,
    rt: Arc<AvalokiteRuntime>,
    raw_request: Vec<u8>,
    method: &str,
    full_path: &str,
    req_host: &str,
    req_origin: Option<&str>,
    is_ws_upgrade: bool,
) -> Result<()> {
    let (path_only, query_opt) = match full_path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (full_path, None),
    };

    let Some(after_cdp) = path_only.strip_prefix("/cdp/") else {
        write_gateway_json(
            &mut stream,
            404,
            &json!({ "ok": false, "error": "invalid CDP gateway path" }),
            None,
        )
        .await?;
        return Ok(());
    };

    let Some((avatar_id, sub_path)) = after_cdp.split_once('/') else {
        write_gateway_json(
            &mut stream,
            404,
            &json!({ "ok": false, "error": "missing CDP gateway route suffix" }),
            None,
        )
        .await?;
        return Ok(());
    };

    if avatar_id.is_empty()
        || avatar_id.contains("..")
        || sub_path.is_empty()
        || sub_path.contains("..")
        || full_path.contains(['\r', '\n'])
    {
        write_gateway_json(
            &mut stream,
            400,
            &json!({ "ok": false, "error": "malformed CDP gateway path" }),
            None,
        )
        .await?;
        return Ok(());
    }

    // ─── WebSocket Reverse-Proxy: GET /cdp/<avatar_id>/devtools/<rest> or /session ─
    let is_ws_route = sub_path.starts_with("devtools/")
        || sub_path == "session"
        || sub_path.starts_with("session/");
    if method == "GET" && is_ws_route && is_ws_upgrade {
        if !is_allowed_ws_origin(req_origin, req_host) {
            write_gateway_json(
                &mut stream,
                403,
                &json!({
                    "ok": false,
                    "error": "WebSocket upgrade rejected by CSWSH Origin guard"
                }),
                None,
            )
            .await?;
            return Ok(());
        }

        let Some(target) = rt.lookup_cdp_gateway(avatar_id).await else {
            write_gateway_json(
                &mut stream,
                404,
                &json!({
                    "ok": false,
                    "error": format!("avatar '{avatar_id}' is not running or CDP gateway is disabled")
                }),
                None,
            )
            .await?;
            return Ok(());
        };

        let upstream_path = match query_opt {
            Some(q) if !q.is_empty() => format!("/{sub_path}?{q}"),
            _ => format!("/{sub_path}"),
        };
        let upstream_url = format!("ws://127.0.0.1:{}{}", target.cdp_port, upstream_path);

        let upstream_ws = match tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(&upstream_url),
        )
        .await
        {
            Ok(Ok((ws, _))) => ws,
            Ok(Err(e)) => {
                write_gateway_json(
                    &mut stream,
                    502,
                    &json!({
                        "ok": false,
                        "error": format!("failed to connect upstream CDP WebSocket: {e}")
                    }),
                    None,
                )
                .await?;
                return Ok(());
            }
            Err(_) => {
                write_gateway_json(
                    &mut stream,
                    502,
                    &json!({
                        "ok": false,
                        "error": "upstream CDP WebSocket connect timed out"
                    }),
                    None,
                )
                .await?;
                return Ok(());
            }
        };

        let prefixed = PrefixedStream::new(raw_request, stream);
        let client_ws = match tokio_tungstenite::accept_async(prefixed).await {
            Ok(ws) => ws,
            Err(_) => return Ok(()),
        };

        let _guard = WsClientGuard::acquire(
            target.active_ws_clients.clone(),
            target.last_activity_epoch_secs.clone(),
        );
        relay_cdp_websockets(client_ws, upstream_ws, target.last_activity_epoch_secs).await;
        return Ok(());
    }

    // ─── HTTP JSON Discovery Routes: /json/version, /json, /json/list ───────
    let cors_origin = match req_origin {
        None => None,
        Some(orig) if is_allowed_ws_origin(Some(orig), req_host) => Some(orig),
        Some(orig) if crate::pumen_bus::is_approved_loopback_origin(orig) => Some(orig),
        Some(_) => {
            write_gateway_json(
                &mut stream,
                403,
                &json!({ "ok": false, "error": "untrusted Origin for CDP gateway" }),
                None,
            )
            .await?;
            return Ok(());
        }
    };

    if method == "OPTIONS" {
        let cors = cors_origin
            .map(|o| {
                format!(
                    "Access-Control-Allow-Origin: {o}\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Max-Age: 600\r\nVary: Origin\r\n"
                )
            })
            .unwrap_or_default();
        let resp = format!(
            "HTTP/1.1 204 No Content\r\n{cors}Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    if method == "GET" && sub_path == "json/version" {
        let Some(target) = rt.lookup_cdp_gateway(avatar_id).await else {
            write_gateway_json(
                &mut stream,
                404,
                &json!({
                    "ok": false,
                    "error": format!("avatar '{avatar_id}' is not running or CDP gateway is disabled")
                }),
                cors_origin,
            )
            .await?;
            return Ok(());
        };

        if target.protocol == "webdriver_bidi" {
            let val = json!({
                "protocol": "webdriver_bidi",
                "webSocketDebuggerUrl": format!("ws://{req_host}/cdp/{avatar_id}/session")
            });
            target
                .last_activity_epoch_secs
                .store(now_epoch_secs(), Ordering::Release);
            write_gateway_json(&mut stream, 200, &val, cors_origin).await?;
            return Ok(());
        }

        let raw_json = match loopback_http_get(target.cdp_port, "/json/version").await {
            Ok(b) => b,
            Err(e) => {
                write_gateway_json(
                    &mut stream,
                    502,
                    &json!({ "ok": false, "error": e.to_string() }),
                    cors_origin,
                )
                .await?;
                return Ok(());
            }
        };

        let mut val: Value = match serde_json::from_str(&raw_json) {
            Ok(v) => v,
            Err(e) => {
                write_gateway_json(
                    &mut stream,
                    502,
                    &json!({ "ok": false, "error": format!("invalid upstream /json/version JSON: {e}") }),
                    cors_origin,
                )
                .await?;
                return Ok(());
            }
        };

        if let Some(obj) = val.as_object_mut() {
            if let Some(raw_ws) = obj
                .get("webSocketDebuggerUrl")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
            {
                let rewritten = rewrite_ws_debugger_url(&raw_ws, req_host, avatar_id);
                obj.insert("webSocketDebuggerUrl".into(), Value::String(rewritten));
            }
        }

        target
            .last_activity_epoch_secs
            .store(now_epoch_secs(), Ordering::Release);
        write_gateway_json(&mut stream, 200, &val, cors_origin).await?;
        return Ok(());
    }

    if method == "GET" && (sub_path == "json" || sub_path == "json/list") {
        let Some(target) = rt.lookup_cdp_gateway(avatar_id).await else {
            write_gateway_json(
                &mut stream,
                404,
                &json!({
                    "ok": false,
                    "error": format!("avatar '{avatar_id}' is not running or CDP gateway is disabled")
                }),
                cors_origin,
            )
            .await?;
            return Ok(());
        };

        let raw_json = match loopback_http_get(target.cdp_port, "/json/list").await {
            Ok(b) => b,
            Err(e) => {
                write_gateway_json(
                    &mut stream,
                    502,
                    &json!({ "ok": false, "error": e.to_string() }),
                    cors_origin,
                )
                .await?;
                return Ok(());
            }
        };

        let mut val: Value = match serde_json::from_str(&raw_json) {
            Ok(v) => v,
            Err(e) => {
                write_gateway_json(
                    &mut stream,
                    502,
                    &json!({ "ok": false, "error": format!("invalid upstream /json/list JSON: {e}") }),
                    cors_origin,
                )
                .await?;
                return Ok(());
            }
        };

        if let Some(arr) = val.as_array_mut() {
            for item in arr {
                if let Some(obj) = item.as_object_mut() {
                    if let Some(raw_ws) = obj
                        .get("webSocketDebuggerUrl")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                    {
                        let rewritten = rewrite_ws_debugger_url(&raw_ws, req_host, avatar_id);
                        obj.insert("webSocketDebuggerUrl".into(), Value::String(rewritten));
                    }
                    if let Some(raw_fe) = obj
                        .get("devtoolsFrontendUrl")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                    {
                        let rewritten = rewrite_devtools_frontend_url(&raw_fe, req_host, avatar_id);
                        obj.insert("devtoolsFrontendUrl".into(), Value::String(rewritten));
                    }
                }
            }
        }

        target
            .last_activity_epoch_secs
            .store(now_epoch_secs(), Ordering::Release);
        write_gateway_json(&mut stream, 200, &val, cors_origin).await?;
        return Ok(());
    }

    write_gateway_json(
        &mut stream,
        404,
        &json!({ "ok": false, "error": "CDP gateway route not found" }),
        cors_origin,
    )
    .await?;
    Ok(())
}

async fn relay_cdp_websockets<C, U>(
    mut client_ws: tokio_tungstenite::WebSocketStream<C>,
    mut upstream_ws: tokio_tungstenite::WebSocketStream<U>,
    last_activity: Arc<AtomicU64>,
) where
    C: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    let mut heartbeat = tokio::time::interval(Duration::from_secs(WS_HEARTBEAT_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await; // consume initial immediate tick
    let mut awaiting_pong = false;

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if awaiting_pong {
                    let _ = client_ws.close(None).await;
                    let _ = upstream_ws.close(None).await;
                    break;
                }
                awaiting_pong = true;
                if client_ws.send(Message::Ping(Vec::new().into())).await.is_err() {
                    let _ = upstream_ws.close(None).await;
                    break;
                }
            }
            client_frame = client_ws.next() => {
                match client_frame {
                    Some(Ok(msg)) => {
                        last_activity.store(now_epoch_secs(), Ordering::Release);
                        match msg {
                            Message::Pong(_) => {
                                awaiting_pong = false;
                            }
                            Message::Ping(payload) => {
                                if client_ws.send(Message::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Message::Close(frame) => {
                                let _ = upstream_ws.send(Message::Close(frame)).await;
                                break;
                            }
                            other => {
                                if upstream_ws.send(other).await.is_err() {
                                    let _ = client_ws.close(None).await;
                                    break;
                                }
                            }
                        }
                    }
                    _ => {
                        let _ = upstream_ws.close(None).await;
                        break;
                    }
                }
            }
            upstream_frame = upstream_ws.next() => {
                match upstream_frame {
                    Some(Ok(msg)) => {
                        last_activity.store(now_epoch_secs(), Ordering::Release);
                        match msg {
                            Message::Ping(payload) => {
                                if upstream_ws.send(Message::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Message::Pong(_) => {}
                            Message::Close(frame) => {
                                let _ = client_ws.send(Message::Close(frame)).await;
                                break;
                            }
                            other => {
                                if client_ws.send(other).await.is_err() {
                                    let _ = upstream_ws.close(None).await;
                                    break;
                                }
                            }
                        }
                    }
                    _ => {
                        let _ = client_ws.close(None).await;
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pumen_bus::start_pumen_http_server;
    use avk_core::pumen::PermissionTier;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    #[test]
    fn cswsh_origin_guard_enforces_loopback_host_and_strict_origin_matching() {
        // Allowed: no Origin (non-browser Playwright / Puppeteer / CLI / SDK clients)
        assert!(is_allowed_ws_origin(None, "127.0.0.1:17890"));
        assert!(is_allowed_ws_origin(None, "localhost:17890"));
        assert!(is_allowed_ws_origin(None, "[::1]:17890"));
        assert!(is_allowed_ws_origin(None, "127.0.0.1"));

        // Allowed: DevTools origins
        assert!(is_allowed_ws_origin(
            Some("devtools://devtools"),
            "127.0.0.1:17890"
        ));
        assert!(is_allowed_ws_origin(
            Some("chrome-devtools://devtools"),
            "localhost:17890"
        ));

        // Allowed: matching loopback host + exact port
        assert!(is_allowed_ws_origin(
            Some("http://127.0.0.1:17890"),
            "127.0.0.1:17890"
        ));
        assert!(is_allowed_ws_origin(
            Some("https://127.0.0.1:17890"),
            "127.0.0.1:17890"
        ));
        assert!(is_allowed_ws_origin(
            Some("http://LOCALHOST:17890"),
            "localhost:17890"
        ));
        assert!(is_allowed_ws_origin(
            Some("http://[::1]:17890"),
            "[::1]:17890"
        ));
        assert!(is_allowed_ws_origin(Some("http://127.0.0.1"), "127.0.0.1:80"));

        // Rejected: null, empty, whitespace, commas
        assert!(!is_allowed_ws_origin(Some(""), "127.0.0.1:17890"));
        assert!(!is_allowed_ws_origin(Some("null"), "127.0.0.1:17890"));
        assert!(!is_allowed_ws_origin(Some("NULL"), "127.0.0.1:17890"));
        assert!(!is_allowed_ws_origin(
            Some(" http://127.0.0.1:17890"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://127.0.0.1:17890,http://evil.com"),
            "127.0.0.1:17890"
        ));

        // Rejected: cross-origin, different port, different loopback alias
        assert!(!is_allowed_ws_origin(
            Some("http://evil.com"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://evil.com:17890"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://127.0.0.1:9999"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://localhost:17890"),
            "127.0.0.1:17890"
        ));

        // Rejected: path, query, fragment, userinfo, non-http scheme
        assert!(!is_allowed_ws_origin(
            Some("http://127.0.0.1:17890/"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://127.0.0.1:17890/page"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://127.0.0.1:17890?a=1"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("http://127.0.0.1:17890#frag"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("devtools://devtools/extra"),
            "127.0.0.1:17890"
        ));
        assert!(!is_allowed_ws_origin(
            Some("ws://127.0.0.1:17890"),
            "127.0.0.1:17890"
        ));

        // Rejected: non-loopback Host (even when Origin is None)
        assert!(!is_allowed_ws_origin(None, "evil.com:17890"));
        assert!(!is_allowed_ws_origin(None, "127.0.0.1.evil.com:17890"));
        assert!(!is_allowed_ws_origin(None, "0.0.0.0:17890"));
        assert!(!is_allowed_ws_origin(
            Some("http://evil.com:17890"),
            "evil.com:17890"
        ));
    }

    #[test]
    fn rewrites_ws_debugger_and_devtools_frontend_urls() {
        assert_eq!(
            rewrite_ws_debugger_url(
                "ws://127.0.0.1:9222/devtools/browser/abc-123",
                "127.0.0.1:17890",
                "av-1"
            ),
            "ws://127.0.0.1:17890/cdp/av-1/devtools/browser/abc-123"
        );
        assert_eq!(
            rewrite_devtools_frontend_url(
                "/devtools/inspector.html?ws=127.0.0.1:9222/devtools/page/PAGE1&experiments=true",
                "127.0.0.1:17890",
                "av-1"
            ),
            "/devtools/inspector.html?ws=127.0.0.1:17890/cdp/av-1/devtools/page/PAGE1&experiments=true"
        );
    }

    #[tokio::test]
    async fn live_cdp_gateway_rewrites_discovery_blocks_cswsh_and_relays_ws_with_client_count() {
        // 1. Start a local mock Chromium CDP server supporting /json/version, /json/list, and WS /devtools/page/T1
        let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_cdp_port = mock_listener.local_addr().unwrap().port();

        let mock_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = mock_listener.accept().await {
                tokio::spawn(async move {
                    let mut raw = Vec::with_capacity(2048);
                    let mut tmp = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let first = head.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("/");
                    let is_ws = head.to_ascii_lowercase().contains("upgrade: websocket");

                    if is_ws && path.starts_with("/devtools/") {
                        let prefixed = PrefixedStream::new(raw, sock);
                        let Ok(mut ws) = tokio_tungstenite::accept_async(prefixed).await else {
                            return;
                        };
                        while let Some(Ok(msg)) = ws.next().await {
                            match msg {
                                Message::Text(txt) => {
                                    let req: Value =
                                        serde_json::from_str(&txt).unwrap_or_else(|_| json!({}));
                                    let id = req["id"].as_u64().unwrap_or(0);
                                    let method = req["method"].as_str().unwrap_or("");
                                    let resp = json!({
                                        "id": id,
                                        "result": {
                                            "echo_method": method,
                                            "mock_port": mock_cdp_port
                                        }
                                    });
                                    if ws.send(Message::Text(resp.to_string().into())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Message::Close(_) => break,
                                _ => {}
                            }
                        }
                        return;
                    }

                    let body = if path == "/json/version" {
                        json!({
                            "Browser": "Chrome/134.0.0.0",
                            "Protocol-Version": "1.3",
                            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{mock_cdp_port}/devtools/browser/MOCK_B")
                        })
                        .to_string()
                    } else if path == "/json/list" {
                        json!([{
                            "id": "T1",
                            "type": "page",
                            "title": "Mock Tab",
                            "url": "https://example.test/",
                            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{mock_cdp_port}/devtools/page/T1"),
                            "devtoolsFrontendUrl": format!("/devtools/inspector.html?ws=127.0.0.1:{mock_cdp_port}/devtools/page/T1")
                        }])
                        .to_string()
                    } else {
                        "not found".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        // 2. Open AvalokiteRuntime, register mock live instance, start Pumen HTTP + Gateway server
        let base = std::env::temp_dir().join(format!(
            "avk-gw-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        let (active_ws_clients, _last_act) = rt
            .insert_test_live_instance("av-gw-1", Some(mock_cdp_port), true, 0)
            .await;

        let (pumen_port, server_handle) =
            start_pumen_http_server(rt.clone(), 0, PermissionTier::FullAdmin)
                .await
                .unwrap();
        assert_eq!(rt.pumen_port.load(Ordering::Relaxed), pumen_port);

        // 3. Verify GET /cdp/av-gw-1/json/version rewrites webSocketDebuggerUrl
        let ver_body = loopback_http_get(pumen_port, "/cdp/av-gw-1/json/version")
            .await
            .unwrap();
        let ver_json: Value = serde_json::from_str(&ver_body).unwrap();
        assert_eq!(
            ver_json["webSocketDebuggerUrl"],
            format!("ws://127.0.0.1:{pumen_port}/cdp/av-gw-1/devtools/browser/MOCK_B")
        );

        // 4. Verify GET /cdp/av-gw-1/json/list and /cdp/av-gw-1/json rewrite webSocketDebuggerUrl & devtoolsFrontendUrl
        for list_path in ["/cdp/av-gw-1/json/list", "/cdp/av-gw-1/json"] {
            let list_body = loopback_http_get(pumen_port, list_path).await.unwrap();
            let list_json: Value = serde_json::from_str(&list_body).unwrap();
            assert_eq!(
                list_json[0]["webSocketDebuggerUrl"],
                format!("ws://127.0.0.1:{pumen_port}/cdp/av-gw-1/devtools/page/T1")
            );
            assert_eq!(
                list_json[0]["devtoolsFrontendUrl"],
                format!("/devtools/inspector.html?ws=127.0.0.1:{pumen_port}/cdp/av-gw-1/devtools/page/T1")
            );
        }

        // 4b. Disabled gateway avatar returns 404
        let _ = rt
            .insert_test_live_instance("av-gw-disabled", Some(mock_cdp_port), false, 0)
            .await;
        let disabled_res = loopback_http_get(pumen_port, "/cdp/av-gw-disabled/json/version").await;
        assert!(disabled_res.is_err());

        // 5. Verify cross-origin WS upgrade is rejected with HTTP 403 BEFORE WS upgrade
        let mut evil_req = format!("ws://127.0.0.1:{pumen_port}/cdp/av-gw-1/devtools/page/T1")
            .into_client_request()
            .unwrap();
        evil_req
            .headers_mut()
            .insert("Origin", "http://evil.example.com".parse().unwrap());
        let evil_res = tokio_tungstenite::connect_async(evil_req).await;
        match evil_res {
            Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
                assert_eq!(resp.status().as_u16(), 403);
            }
            other => panic!("expected HTTP 403 rejection for cross-origin WS, got {other:?}"),
        }
        assert_eq!(active_ws_clients.load(Ordering::Acquire), 0);

        // 5b. Verify devtools://devtools Origin is allowed on WS upgrade
        let mut dt_req = format!("ws://127.0.0.1:{pumen_port}/cdp/av-gw-1/devtools/page/T1")
            .into_client_request()
            .unwrap();
        dt_req
            .headers_mut()
            .insert("Origin", "devtools://devtools".parse().unwrap());
        let (mut dt_ws, _) = tokio_tungstenite::connect_async(dt_req).await.unwrap();
        let _ = dt_ws.close(None).await;
        drop(dt_ws);
        for _ in 0..30 {
            if active_ws_clients.load(Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(active_ws_clients.load(Ordering::Acquire), 0);

        // 6. Verify valid non-browser WS client relays JSON-RPC bidirectionally & updates active_ws_clients
        let ws_url = format!("ws://127.0.0.1:{pumen_port}/cdp/av-gw-1/devtools/page/T1");
        let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

        // Wait briefly for server accept task to register active_ws_clients == 1
        for _ in 0..20 {
            if active_ws_clients.load(Ordering::Acquire) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(active_ws_clients.load(Ordering::Acquire), 1);

        ws.send(Message::Text(
            json!({ "id": 42, "method": "Runtime.evaluate", "params": { "expression": "1+1" } })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Text(reply_txt) = reply else {
            panic!("expected text frame reply, got {reply:?}");
        };
        let reply_json: Value = serde_json::from_str(&reply_txt).unwrap();
        assert_eq!(reply_json["id"], 42);
        assert_eq!(reply_json["result"]["echo_method"], "Runtime.evaluate");
        assert_eq!(reply_json["result"]["mock_port"], mock_cdp_port);

        // Close WS and confirm RAII drop guard decrements active_ws_clients back to 0
        let _ = ws.close(None).await;
        drop(ws);
        for _ in 0..30 {
            if active_ws_clients.load(Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(active_ws_clients.load(Ordering::Acquire), 0);

        let _ = rt.stop_all_avatars().await;
        server_handle.abort();
        mock_task.abort();
        let _ = avk_win::send_to_recycle_bin(&base);
    }
}
